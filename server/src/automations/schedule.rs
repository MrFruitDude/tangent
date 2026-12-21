//! The schedule trigger (AUTO-11): hourly, daily, weekly (on one or more weekdays), monthly or
//! yearly, every N of those, from a start date and time in an IANA time zone. The first run can't
//! be in the past. Times are computed with jiff on the store clock, so tests inject "now".

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, Zoned};
use serde::{Deserialize, Serialize};

pub const FREQUENCIES: &[&str] = &["hourly", "daily", "weekly", "monthly", "yearly"];
/// The largest "every N" a schedule takes.
pub const MAX_INTERVAL: u32 = 99;

fn one() -> u32 {
    1
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Schedule {
    pub frequency: String,
    /// Every N hours, days, weeks, months or years.
    #[serde(default = "one")]
    pub interval: u32,
    /// `YYYY-MM-DD`: the first day it may run.
    pub start_date: String,
    /// `HH:MM`, 24-hour, in `timezone`.
    pub time: String,
    pub timezone: String,
    /// Weekly: 1 = Monday … 7 = Sunday, one or more.
    #[serde(default)]
    pub weekdays: Vec<u8>,
}

impl Schedule {
    fn tz(&self) -> TimeZone {
        TimeZone::get(&self.timezone).unwrap_or(TimeZone::UTC)
    }

    fn hm(&self) -> Option<(i8, i8)> {
        let (h, m) = self.time.split_once(':')?;
        let (h, m) = (h.parse::<i8>().ok()?, m.parse::<i8>().ok()?);
        ((0..24).contains(&h) && (0..60).contains(&m) && self.time.len() == 5).then_some((h, m))
    }

    fn start(&self) -> Option<Date> {
        self.start_date.parse::<Date>().ok()
    }

    fn at(&self, d: Date) -> Option<Zoned> {
        let (h, m) = self.hm()?;
        d.at(h, m, 0, 0).to_zoned(self.tz()).ok()
    }

    /// Check the fields. `now_ms` set: the start date may not be before today in the schedule's
    /// time zone (checked when a schedule is created or changed, not on every later save).
    pub fn validate(&mut self, now_ms: Option<i64>) -> Result<(), String> {
        if !FREQUENCIES.contains(&self.frequency.as_str()) {
            return Err("frequency must be hourly, daily, weekly, monthly or yearly".into());
        }
        if !(1..=MAX_INTERVAL).contains(&self.interval) {
            return Err(format!("interval must be 1 to {MAX_INTERVAL}"));
        }
        let start = self.start().ok_or("start_date must be a date like 2027-01-31")?;
        self.hm().ok_or("time must be HH:MM (24-hour)")?;
        TimeZone::get(&self.timezone).map_err(|_| format!("unknown time zone {}", self.timezone))?;
        if self.frequency == "weekly" {
            self.weekdays.sort_unstable();
            self.weekdays.dedup();
            if self.weekdays.is_empty() || self.weekdays.iter().any(|d| !(1..=7).contains(d)) {
                return Err("a weekly schedule runs on one or more weekdays, 1 (Monday) to 7 (Sunday)".into());
            }
        } else {
            self.weekdays.clear();
        }
        if let Some(now) = now_ms {
            let today = Timestamp::from_millisecond(now).map_err(|e| e.to_string())?.to_zoned(self.tz()).date();
            if start < today {
                return Err(format!("the start date can't be in the past (today is {today} in {})", self.timezone));
            }
        }
        Ok(())
    }

    /// The first run strictly after `after_ms` (epoch ms), never before the start.
    pub fn next_after(&self, after_ms: i64) -> Option<i64> {
        let start_day = self.start()?;
        let first = self.at(start_day)?;
        let first_ms = first.timestamp().as_millisecond();
        if self.frequency == "hourly" {
            if first_ms > after_ms {
                return Some(first_ms);
            }
            let step = self.interval as i64 * 3_600_000;
            let k = (after_ms - first_ms) / step + 1;
            return Some(first_ms + k * step);
        }
        let after = Timestamp::from_millisecond(after_ms).ok()?.to_zoned(self.tz()).date();
        let mut day = if after.yesterday().ok()? > start_day { after.yesterday().ok()? } else { start_day };
        let n = self.interval as i64;
        for _ in 0..(400 * n.max(1) + 800) {
            if self.matches(start_day, day, n)
                && let Some(z) = self.at(day)
            {
                let ms = z.timestamp().as_millisecond();
                if ms > after_ms && ms >= first_ms {
                    return Some(ms);
                }
            }
            day = day.tomorrow().ok()?;
        }
        None
    }

    fn matches(&self, s: Date, d: Date, n: i64) -> bool {
        let clamp = |d: Date| (s.day()).min(d.days_in_month());
        match self.frequency.as_str() {
            "daily" => (ord(d) - ord(s)).rem_euclid(n) == 0,
            "weekly" => {
                let wd = d.weekday().to_monday_one_offset() as u8;
                let monday = |x: Date| ord(x) - (x.weekday().to_monday_one_offset() as i64 - 1);
                self.weekdays.contains(&wd) && ((monday(d) - monday(s)) / 7).rem_euclid(n) == 0
            }
            "monthly" => {
                let months = (d.year() as i64 - s.year() as i64) * 12 + (d.month() as i64 - s.month() as i64);
                months.rem_euclid(n) == 0 && d.day() == clamp(d)
            }
            "yearly" => {
                let years = d.year() as i64 - s.year() as i64;
                years.rem_euclid(n) == 0 && d.month() == s.month() && d.day() == clamp(d)
            }
            _ => false,
        }
    }

    /// "Every Monday and Wednesday at 09:00 (Europe/Zurich), from 2027-01-04".
    pub fn describe(&self) -> String {
        const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
        let every = |unit: &str| if self.interval == 1 { format!("Every {unit}") } else { format!("Every {} {unit}s", self.interval) };
        let head = match self.frequency.as_str() {
            "hourly" => every("hour"),
            "daily" => every("day"),
            "weekly" => {
                let days: Vec<&str> = self.weekdays.iter().filter_map(|d| DAYS.get((*d as usize).wrapping_sub(1)).copied()).collect();
                let list = match days.len() {
                    0 => String::new(),
                    1 => days[0].to_string(),
                    _ => format!("{} and {}", days[..days.len() - 1].join(", "), days[days.len() - 1]),
                };
                if self.interval == 1 { format!("Every {list}") } else { format!("Every {} weeks on {list}", self.interval) }
            }
            "monthly" => every("month"),
            _ => every("year"),
        };
        format!("{head} at {} ({}), from {}", self.time, self.timezone, self.start_date)
    }
}

/// Days since the epoch, for a civil date.
fn ord(d: Date) -> i64 {
    d.to_zoned(TimeZone::UTC).map(|z| z.timestamp().as_second().div_euclid(86_400)).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(s: &str) -> i64 {
        crate::time::parse_ts(s).unwrap()
    }
    fn fmt(ms: Option<i64>) -> String {
        crate::time::format_ts(ms.unwrap())
    }
    fn sch(freq: &str, interval: u32, start: &str, time: &str, tz: &str, weekdays: &[u8]) -> Schedule {
        Schedule { frequency: freq.into(), interval, start_date: start.into(), time: time.into(), timezone: tz.into(), weekdays: weekdays.to_vec() }
    }

    #[test]
    fn schedules_run_hourly_to_yearly_in_their_time_zone() {
        // Hourly every 2 hours from 2027-01-04 09:00 UTC.
        let h = sch("hourly", 2, "2027-01-04", "09:00", "UTC", &[]);
        assert_eq!(fmt(h.next_after(ts("2027-01-01T00:00:00.000Z"))), "2027-01-04T09:00:00.000Z");
        assert_eq!(fmt(h.next_after(ts("2027-01-04T09:00:00.000Z"))), "2027-01-04T11:00:00.000Z");
        assert_eq!(fmt(h.next_after(ts("2027-01-04T10:30:00.000Z"))), "2027-01-04T11:00:00.000Z");
        // Daily at 09:00 Zurich (UTC+1 in winter, UTC+2 in summer).
        let d = sch("daily", 1, "2027-01-04", "09:00", "Europe/Zurich", &[]);
        assert_eq!(fmt(d.next_after(ts("2027-01-04T08:00:00.000Z"))), "2027-01-05T08:00:00.000Z");
        assert_eq!(fmt(d.next_after(ts("2027-07-01T06:00:00.000Z"))), "2027-07-01T07:00:00.000Z");
        // Weekly on Monday and Wednesday (2027-01-04 is a Monday).
        let w = sch("weekly", 1, "2027-01-04", "09:00", "UTC", &[1, 3]);
        assert_eq!(fmt(w.next_after(ts("2027-01-04T09:00:00.000Z"))), "2027-01-06T09:00:00.000Z");
        assert_eq!(fmt(w.next_after(ts("2027-01-06T09:00:00.000Z"))), "2027-01-11T09:00:00.000Z");
        // Every 2 weeks on Friday: the week of the start, then two weeks later.
        let w2 = sch("weekly", 2, "2027-01-04", "17:00", "UTC", &[5]);
        assert_eq!(fmt(w2.next_after(ts("2027-01-04T00:00:00.000Z"))), "2027-01-08T17:00:00.000Z");
        assert_eq!(fmt(w2.next_after(ts("2027-01-08T17:00:00.000Z"))), "2027-01-22T17:00:00.000Z");
        // Monthly on the 31st: the last day in shorter months.
        let m = sch("monthly", 1, "2027-01-31", "08:00", "UTC", &[]);
        assert_eq!(fmt(m.next_after(ts("2027-01-31T08:00:00.000Z"))), "2027-02-28T08:00:00.000Z");
        assert_eq!(fmt(m.next_after(ts("2027-02-28T08:00:00.000Z"))), "2027-03-31T08:00:00.000Z");
        // Yearly.
        let y = sch("yearly", 1, "2027-03-15", "10:00", "America/New_York", &[]);
        assert_eq!(fmt(y.next_after(ts("2027-03-15T14:00:00.000Z"))), "2028-03-15T14:00:00.000Z");
        assert_eq!(y.describe(), "Every year at 10:00 (America/New_York), from 2027-03-15");
        assert_eq!(w.describe(), "Every Monday and Wednesday at 09:00 (UTC), from 2027-01-04");
    }

    #[test]
    fn schedules_refuse_past_starts_and_bad_fields() {
        let now = ts("2027-01-04T12:00:00.000Z");
        assert!(sch("daily", 1, "2027-01-03", "09:00", "UTC", &[]).validate(Some(now)).unwrap_err().contains("can't be in the past"));
        // Today is fine (the first run is the next time it comes round).
        assert!(sch("daily", 1, "2027-01-04", "09:00", "UTC", &[]).validate(Some(now)).is_ok());
        // Still 2027-01-03 in Los Angeles.
        assert!(sch("daily", 1, "2027-01-03", "09:00", "America/Los_Angeles", &[]).validate(Some(ts("2027-01-04T05:00:00.000Z"))).is_ok());
        assert!(sch("weekly", 1, "2027-01-04", "09:00", "UTC", &[]).validate(None).is_err());
        assert!(sch("weekly", 1, "2027-01-04", "09:00", "UTC", &[8]).validate(None).is_err());
        assert!(sch("minutely", 1, "2027-01-04", "09:00", "UTC", &[]).validate(None).is_err());
        assert!(sch("daily", 1, "2027-01-04", "9am", "UTC", &[]).validate(None).is_err());
        assert!(sch("daily", 1, "2027-01-04", "09:00", "Mars/Olympus", &[]).validate(None).is_err());
        let mut w = sch("weekly", 1, "2027-01-04", "09:00", "UTC", &[3, 1, 3]);
        w.validate(None).unwrap();
        assert_eq!(w.weekdays, vec![1, 3]);
    }
}
