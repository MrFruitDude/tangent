//! Timestamps without a date library. Every timestamp Tangent writes has the fixed form
//! `YYYY-MM-DDTHH:MM:SS.mmmZ` (UTC), so stored values sort correctly as strings.

pub const DAY_MS: i64 = 86_400_000;

pub fn system_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Days since 1970-01-01 for a civil date (Howard Hinnant's algorithm).
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Civil date for days since 1970-01-01.
pub fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

/// Day of the week for days since 1970-01-01: 0 = Sunday … 6 = Saturday.
pub fn weekday(days: i64) -> i64 {
    (days + 4).rem_euclid(7)
}

/// Format epoch milliseconds as `YYYY-MM-DDTHH:MM:SS.mmmZ`.
pub fn format_ts(ms: i64) -> String {
    let (days, rem) = (ms.div_euclid(DAY_MS), ms.rem_euclid(DAY_MS));
    let (y, m, d) = civil_from_days(days);
    let secs = rem / 1000;
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z", secs / 3600, secs % 3600 / 60, secs % 60, rem % 1000)
}

/// Parse `YYYY-MM-DD` or an RFC 3339 timestamp into epoch milliseconds.
pub fn parse_ts(s: &str) -> Option<i64> {
    crate::compat::db::parse_ts(s)
}

/// True for a plain calendar date `YYYY-MM-DD`.
pub fn is_date(s: &str) -> bool {
    s.len() == 10 && parse_ts(s).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        assert_eq!(format_ts(0), "1970-01-01T00:00:00.000Z");
        let t = parse_ts("2026-12-07T10:11:12.345Z").unwrap();
        assert_eq!(format_ts(t), "2026-12-07T10:11:12.345Z");
        assert_eq!(weekday(days_from_civil(2026, 12, 7)), 1, "2026-12-07 is a Monday");
        assert!(is_date("2026-02-28") && !is_date("2026-02-28T00:00:00Z"));
    }
}
