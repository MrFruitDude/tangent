//! How much agents did over time (`GET /api/agent-activity/graph`), for the graph above the feed.
//!
//! - `?last=3h` (the default) or `?last=7d`: up to now, starting at the beginning of a bucket.
//!   `?from=&to=` (RFC 3339): exactly that period; without `to` up to now. At most a year.
//!   `time_zone` is an IANA name (UTC when missing or unknown). The filter is the feed's.
//! - One action is one entry of the feed: `Reader::entry` decides here too, so the graph and the
//!   list agree on what counts and on what the caller may see now.
//! - Buckets follow the clock and the calendar of the time zone, so they stay put while the
//!   period moves on, and a day is a day when the clocks change. `starts` has the beginning of
//!   each; the last one ends at `to`. `cut_first` and `cut_last` say that the period begins or
//!   ends inside a bucket, which then holds less than a whole one would.
//! - The most active agents have counts of their own, the rest are added up in `others`.
//! - One request looks at a limited number of ops, newest first. When there are more,
//!   `counted_from` is how far back it got, and the buckets before that are null, not 0.
//! - The filter runs once, at the start. The database is free for others between two batches.

use super::{BATCH, Now, Reader, listed, load};
use crate::Store;
use crate::access::Access;
use crate::agent_filter::{Clause, Filter, Pairs};
use crate::time::{format_ts, parse_ts};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use rusqlite::{Connection, ToSql};
use serde_json::{Value as Json, json};
use std::collections::HashMap;
use std::sync::Arc;

/// Ops one request looks at.
pub const MOST_OPS: usize = 20_000;
/// Agents with counts of their own.
const LINES: usize = 5;
const LONGEST_DAYS: i64 = 366;
const MINUTE: i64 = 60_000;
/// Bucket lengths in minutes: the first with which a period has at most `BUCKETS` of them.
const STEPS: &[i64] = &[1, 2, 5, 10, 15, 30, 60, 120, 180, 360, 720];
const BUCKETS: i64 = 50;
/// Then days for up to `DAYS` of them, then weeks.
const DAY: i64 = 1440;
const DAYS: i64 = 100;

pub(super) fn migrate(c: &Connection) -> rusqlite::Result<()> {
    // Finds agents' ops in a period without reading the rows of everyone else's. By time and not
    // by seq: the clock can have been set back.
    c.execute_batch("CREATE INDEX IF NOT EXISTS ops_by_time ON ops(created_at, seq, agent_id, actor_id);")
}

#[derive(serde::Deserialize, Default)]
pub struct Ask {
    pub last: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub time_zone: Option<String>,
}

pub(super) async fn get_graph(State(store): State<Arc<Store>>, headers: HeaderMap, Query(ask): Query<Ask>, Query(q): Query<Pairs>) -> Response {
    let user = match crate::auth::signed_in(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let filter = match Filter::read(&q) {
        Ok(f) => f,
        Err(why) => return crate::auth::error(StatusCode::BAD_REQUEST, &why),
    };
    match tokio::task::spawn_blocking(move || graph(&store, &user, &ask, &filter, MOST_OPS)).await {
        Ok(Ok(Some(g))) => crate::auth::reply(StatusCode::OK, g),
        Ok(Ok(None)) => crate::auth::error(StatusCode::FORBIDDEN, "guests don't get agent activity"),
        Ok(Err(Refused::Ask(why))) => crate::auth::error(StatusCode::BAD_REQUEST, &why),
        Ok(Err(Refused::Database(e))) => crate::auth::internal(e),
        Err(e) => crate::auth::internal(e),
    }
}

#[derive(Debug)]
pub enum Refused {
    /// What is wrong with the period asked for.
    Ask(String),
    Database(rusqlite::Error),
}

impl From<rusqlite::Error> for Refused {
    fn from(e: rusqlite::Error) -> Self {
        Refused::Database(e)
    }
}

impl From<jiff::Error> for Refused {
    fn from(e: jiff::Error) -> Self {
        Refused::Ask(e.to_string())
    }
}

/// A period and its buckets, in epoch ms.
struct Period {
    from: i64,
    to: i64,
    /// Where counting ends: after `to` when that is now, so that what just happened is in.
    end: i64,
    /// Minutes.
    step: i64,
    starts: Vec<i64>,
    cut_first: bool,
    cut_last: bool,
}

impl Period {
    fn new(ask: &Ask, now: i64, tz: &TimeZone) -> Result<Period, Refused> {
        let refuse = |why: &str| Err(Refused::Ask(why.into()));
        let time = |key: &str, v: &str| parse_ts(v).ok_or_else(|| Refused::Ask(format!("{key} must be a time such as 2026-12-29T09:00:00Z")));
        if let Some(from) = &ask.from {
            if ask.last.is_some() {
                return refuse("give either last or from and to");
            }
            let from = time("from", from)?;
            let asked = ask.to.as_deref().map(|t| time("to", t)).transpose()?;
            let to = asked.map_or(now, |t| t.min(now));
            if asked.is_some_and(|t| t <= from) {
                return refuse("from must be before to");
            }
            if from >= to {
                return refuse("from must be in the past");
            }
            if to - from > (LONGEST_DAYS + 1) * DAY * MINUTE {
                return refuse("a period can be at most 366 days long");
            }
            return Ok(Period::cut(from, to, if to == now { now + 1 } else { to }, tz)?);
        }
        if ask.to.is_some() {
            return refuse("to needs from");
        }
        let last = ask.last.as_deref().unwrap_or("3h");
        let number = |unit: char| last.strip_suffix(unit).and_then(|n| n.parse::<i64>().ok()).filter(|n| *n > 0);
        let from = match (number('h'), number('d')) {
            (Some(h), _) if h <= LONGEST_DAYS * 24 => now - h * 60 * MINUTE,
            (_, Some(d)) if d <= LONGEST_DAYS => Timestamp::from_millisecond(now)?.to_zoned(tz.clone()).checked_sub(d.days())?.timestamp().as_millisecond(),
            _ => return refuse("last must be hours or days such as 3h or 7d, at most 366d"),
        };
        let mut p = Period::cut(from, now, now + 1, tz)?;
        // Back to the beginning of its bucket: the first one is a whole one too.
        (p.from, p.cut_first) = (p.starts[0], false);
        Ok(p)
    }

    fn cut(from: i64, to: i64, end: i64, tz: &TimeZone) -> Result<Period, jiff::Error> {
        let fits = |step: i64, most: i64| to - from <= step * MINUTE * most;
        let step = STEPS.iter().copied().find(|s| fits(*s, BUCKETS)).unwrap_or(if fits(DAY, DAYS) { DAY } else { 7 * DAY });
        let mut starts = marks(from, end, step, tz)?;
        let after = starts.pop().unwrap_or(end);
        Ok(Period { from, to, end, step, cut_first: starts[0] < from, cut_last: after > to, starts })
    }

    fn bucket(&self, at: i64) -> usize {
        self.starts.partition_point(|s| *s <= at).saturating_sub(1)
    }
}

/// Where buckets begin, from the last mark at or before `from` to the first at or after `to`.
fn marks(from: i64, to: i64, step: i64, tz: &TimeZone) -> Result<Vec<i64>, jiff::Error> {
    let at = |d: Date, hour: i8| d.at(hour, 0, 0, 0).to_zoned(tz.clone()).map(|z| z.timestamp().as_millisecond());
    let mut day = Timestamp::from_millisecond(from)?.to_zoned(tz.clone()).date();
    if step > DAY {
        // Weeks begin on Monday.
        day = day.checked_sub(i64::from(day.weekday().to_monday_zero_offset()).days())?;
    }
    let mut out = vec![];
    loop {
        let (start, next) = (at(day, 0)?, day.checked_add((step / DAY).max(1).days())?);
        if start >= to || step >= DAY {
            out.push(start);
        } else if step <= 60 {
            // Of equal length, also where the clocks change.
            out.extend((start..at(next, 0)?).step_by((step * MINUTE) as usize));
        } else {
            // At the same hours every day: 0:00, 6:00, 12:00, 18:00.
            for hour in (0..24).step_by((step / 60) as usize) {
                out.push(at(day, hour as i8)?);
            }
        }
        if start >= to {
            break;
        }
        day = next;
    }
    out.sort_unstable();
    out.dedup();
    let end = out.iter().position(|m| *m >= to).map_or(out.len(), |i| i + 1);
    out.truncate(end);
    let first = out.iter().rposition(|m| *m <= from).unwrap_or(0);
    out.drain(..first);
    Ok(out)
}

/// Agents' ops from `since` to before `end` that the filter takes, newest first, `most` of them.
fn matching(c: &Connection, viewer: &str, clause: &Clause, since: &str, end: &str, most: usize) -> rusqlite::Result<Vec<i64>> {
    let (most, installed) = (most as i64, json!(clause.installed).to_string());
    let mut values: Vec<(&str, &dyn ToSql)> = vec![(":since", &since), (":end", &end), (":viewer", &viewer), (":most", &most), (":installed", &installed)];
    values.extend(clause.values());
    c.prepare_cached(&format!(
        "SELECT seq FROM ops INDEXED BY ops_by_time WHERE created_at >= :since AND created_at < :end \
         AND (agent_id IS NOT NULL OR actor_id IN (SELECT value FROM json_each(:installed))) \
         AND entity IN ({}){} AND (audience IS NULL OR audience = :viewer) AND client_id IS NOT 'access' ORDER BY created_at DESC, seq DESC LIMIT :most",
        listed(),
        clause.sql
    ))?
    .query_map(values.as_slice(), |r| r.get(0))?
    .collect()
}

struct Line {
    agent: Option<String>,
    actor: Option<String>,
    total: i64,
    counts: Vec<i64>,
}

/// The counts for `viewer`, looking at `most` ops at most; `None` for guests.
pub fn graph(store: &Store, viewer: &str, ask: &Ask, filter: &Filter, most: usize) -> Result<Option<Json>, Refused> {
    if store.with_conn(|c| Access::for_user(c, viewer))?.guest {
        return Ok(None);
    }
    let (tz, zone) = match ask.time_zone.as_deref().and_then(|z| TimeZone::get(z).ok().map(|tz| (tz, z))) {
        Some(known) => known,
        None => (TimeZone::UTC, "UTC"),
    };
    let period = Period::new(ask, store.now_ms(), &tz)?;
    let since = format_ts(period.from);
    let found = store.with_conn(|c| -> rusqlite::Result<Option<Vec<i64>>> {
        let access = Access::for_user(c, viewer)?;
        if access.guest {
            return Ok(None);
        }
        let clause = filter.clause(c, &access, || crate::agent_board::states(store, c, &access))?;
        // One more than are counted, to know that there are more.
        matching(c, viewer, &clause, &since, &format_ts(period.end), most + 1).map(Some)
    })?;
    let Some(mut found) = found else { return Ok(None) };
    let too_many = found.len() > most;
    found.truncate(most);
    let mut lines: HashMap<String, Line> = HashMap::new();
    let mut seen: HashMap<(String, String), Option<Now>> = HashMap::new();
    let mut sees: Option<Access> = None;
    let mut counted_from = None;
    for seqs in found.chunks(BATCH) {
        let allowed = store.with_conn(|c| -> rusqlite::Result<bool> {
            let access = Access::for_user(c, viewer)?;
            if access.guest {
                return Ok(false);
            }
            if sees.as_ref() != Some(&access) {
                seen.clear();
                sees = Some(access.clone());
            }
            let mut reader = Reader { c, access, viewer, seen: std::mem::take(&mut seen) };
            for op in &load(c, seqs)? {
                if too_many {
                    counted_from = Some(op.at.clone());
                }
                let (Some(who), Some(at)) = (op.agent.as_ref().or(op.actor.as_ref()), parse_ts(&op.at)) else { continue };
                if reader.entry(op)?.is_none() {
                    continue;
                }
                let line = lines.entry(who.clone()).or_insert_with(|| Line { agent: op.agent.clone(), actor: op.actor.clone(), total: 0, counts: vec![0; period.starts.len()] });
                line.total += 1;
                line.counts[period.bucket(at)] += 1;
            }
            seen = reader.seen;
            Ok(true)
        })?;
        if !allowed {
            return Ok(None);
        }
        // A thread that takes the lock again at once can keep everyone else waiting.
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let reached = counted_from.as_deref().and_then(parse_ts);
    let shown = |counts: &[i64]| -> Vec<Option<i64>> {
        counts.iter().enumerate().map(|(i, n)| (!reached.is_some_and(|r| period.starts.get(i + 1).is_some_and(|end| *end <= r))).then_some(*n)).collect()
    };
    let mut ranked: Vec<(String, Line)> = lines.into_iter().collect();
    ranked.sort_by(|(a, x), (b, y)| y.total.cmp(&x.total).then_with(|| a.cmp(b)));
    let total: i64 = ranked.iter().map(|(_, l)| l.total).sum();
    let rest = ranked.split_off(ranked.len().min(LINES));
    let others = (!rest.is_empty()).then(|| {
        let mut counts = vec![0; period.starts.len()];
        for (_, line) in &rest {
            line.counts.iter().zip(&mut counts).for_each(|(n, sum)| *sum += n);
        }
        json!({ "agents": rest.len(), "total": counts.iter().sum::<i64>(), "counts": shown(&counts) })
    });
    Ok(Some(json!({
        "from": since,
        "to": format_ts(period.to),
        "time_zone": zone,
        "step_minutes": period.step,
        "starts": period.starts.iter().enumerate().map(|(i, s)| format_ts(if i == 0 { period.from } else { *s })).collect::<Vec<_>>(),
        "cut_first": period.cut_first,
        "cut_last": period.cut_last,
        "counted_from": counted_from,
        "total": total,
        "agents": ranked.iter().map(|(_, l)| json!({ "agent_id": l.agent, "actor_id": l.actor, "total": l.total, "counts": shown(&l.counts) })).collect::<Vec<_>>(),
        "others": others,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn period(ask: Ask, now: &str, zone: &str) -> Period {
        match Period::new(&ask, parse_ts(now).unwrap(), &TimeZone::get(zone).unwrap()) {
            Ok(p) => p,
            Err(e) => panic!("{e:?}"),
        }
    }

    fn last(last: &str, now: &str, zone: &str) -> Period {
        period(Ask { last: Some(last.into()), ..Ask::default() }, now, zone)
    }

    fn hours(p: &Period) -> Vec<i64> {
        p.starts.windows(2).map(|w| (w[1] - w[0]) / (60 * MINUTE)).collect()
    }

    #[test]
    fn each_preset_has_buckets_that_follow_the_clock() {
        for (ask, step, buckets, from) in [
            ("1h", 2, 31, "2026-12-29T13:36:00.000Z"),
            ("3h", 5, 37, "2026-12-29T11:35:00.000Z"),
            ("24h", 30, 49, "2026-12-28T14:30:00.000Z"),
            ("7d", 360, 29, "2026-12-22T11:00:00.000Z"),
            ("30d", DAY, 31, "2026-11-28T23:00:00.000Z"),
            ("366d", 7 * DAY, 54, "2025-12-21T23:00:00.000Z"),
        ] {
            let p = last(ask, "2026-12-29T14:37:12.000Z", "Europe/Zurich");
            assert_eq!((p.step, p.starts.len(), format_ts(p.from).as_str()), (step, buckets, from), "{ask}");
            assert!(!p.cut_first && p.cut_last, "{ask}");
        }
    }

    #[test]
    fn a_day_is_a_day_when_the_clocks_change() {
        // Zurich: 23 hours on 29 March 2026, 25 on 25 October.
        let spring = last("30d", "2026-04-10T12:00:00Z", "Europe/Zurich");
        assert_eq!((hours(&spring).iter().filter(|h| **h == 24).count(), hours(&spring).iter().filter(|h| **h == 23).count()), (29, 1));
        let autumn = last("30d", "2026-11-05T12:00:00Z", "Europe/Zurich");
        assert_eq!((hours(&autumn).iter().filter(|h| **h == 24).count(), hours(&autumn).iter().filter(|h| **h == 25).count()), (29, 1));
        // Quarters of a day stay at the same hours; the night of the change is shorter.
        assert_eq!(hours(&last("7d", "2026-03-30T10:00:00Z", "Europe/Zurich")).iter().filter(|h| **h == 5).count(), 1);
        // Half hours stay half hours.
        let night = last("24h", "2026-10-25T12:00:00Z", "Europe/Zurich");
        assert!(night.starts.windows(2).all(|w| w[1] - w[0] == 30 * MINUTE));
        // Midnight itself is skipped in Santiago.
        assert!(hours(&last("30d", "2026-09-20T12:00:00Z", "America/Santiago")).contains(&23));
        // Buckets begin on the local clock where it is not whole hours from UTC.
        assert_eq!(format_ts(last("30d", "2026-12-29T14:37:00Z", "Asia/Kathmandu").starts[0]), "2026-11-28T18:15:00.000Z");
    }

    #[test]
    fn a_period_of_ones_own_is_kept_exactly() {
        let ask = |from: &str, to: Option<&str>| Ask { from: Some(from.into()), to: to.map(str::to_string), ..Ask::default() };
        let p = period(ask("2026-12-01T09:03:00Z", Some("2026-12-01T11:50:00Z")), "2026-12-29T14:37:12Z", "UTC");
        assert_eq!((p.step, format_ts(p.from).as_str(), p.starts.len(), p.cut_first, p.cut_last), (5, "2026-12-01T09:03:00.000Z", 34, true, false));
        assert_eq!((p.bucket(p.from), p.bucket(p.to - 1)), (0, 33));
        // An end in the future is now.
        let p = period(ask("2026-12-29T14:00:00Z", Some("2027-01-05T00:00:00Z")), "2026-12-29T14:37:12Z", "UTC");
        assert_eq!((format_ts(p.to).as_str(), p.cut_first, p.cut_last), ("2026-12-29T14:37:12.000Z", false, true));
        assert_eq!(p.bucket(p.to), p.starts.len() - 1);
    }
}
