//! Where a person's notifications go (INBOX-15, INBOX-18, INBOX-19, INBOX-21).
//!
//! Every notification lands in the inbox. Each person also chooses, per channel, whether it
//! alerts them outside the inbox and for which groups of events. The choice is one private,
//! synced `user_preferences` row with key `notification_channels`, so the apps edit it like any
//! other personal setting and the server reads it when it emails or pushes:
//!
//! ```json
//! { "desktop": {"enabled": true,  "off": ["views"]},
//!   "mobile":  {"enabled": true,  "off": []},
//!   "email":   {"enabled": true,  "off": [], "format": "digest"},
//!   "slack":   {"off": []},
//!   "schedule": {"enabled": true, "days": [1,2,3,4,5], "start": "09:00", "end": "18:00",
//!                "timezone": "Europe/Zurich"},
//!   "news": {"changelog": false, "announcements": true, "policy": true} }
//! ```
//!
//! Groups are listed as turned *off*, so a group added later starts on. Missing keys take the
//! defaults: desktop, mobile and email on for every group, email as a digest, no schedule (push
//! at any hour), changelog mail off, announcements and policy mail on. Slack's on/off is the
//! person's Slack direct-message switch (chat/), not this row. `schedule` is the reachable hours
//! that mobile push honours (INBOX-18).

use jiff::tz::TimeZone;
use rusqlite::{Connection, OptionalExtension};
use serde_json::Value as Json;

pub const PREF_KEY: &str = "notification_channels";

/// Channels with a settings page. Slack's events are filtered by the Slack connector.
pub const CHANNELS: &[&str] = &["desktop", "mobile", "email", "slack"];

/// Event groups (id, the notification kinds in it). A group is switched as a whole.
pub const CATEGORIES: &[(&str, &[&str])] = &[
    ("assignments", &["assigned", "triage_duty", "issue_shared"]),
    ("mentions", &["mention", "update_mention", "document_mention", "discussion_mention", "initiative_update_mention"]),
    ("comments", &["coding_input", "agent_work", "comment", "update_comment", "document_comment", "initiative_update_comment", "discussion_comment"]),
    ("status", &["status", "priority"]),
    ("projects", &["project_issue", "project_description", "project_document", "project_closed", "project_update", "initiative_owner", "initiative_update", "pulse_digest"]),
    ("documents", &["document_edit", "document_share"]),
    // Customer requests (customers.rs): a new request on what you follow, and customer pages you follow.
    ("customers", &["customer_request", "customer_request_added", "customer_request_important", "customer_request_completed", "customer_request_canceled"]),
    ("reminders", &["reminder", "update_reminder", "initiative_update_reminder"]),
    // Pull request activity in Reviews (reviews.rs).
    ("reviews", &["pr_review_requested", "pr_team_review_requested", "pr_comment", "pr_review", "pr_checks", "pr_queue"]),
    ("views", &["view_entered", "view_closed", "project_view_entered", "project_view_changed", "auto_archived", "project_auto_archived"]),
    ("workspace", &["announcement", "app_request", "app_request_approved", "app_request_declined", "webhook_disabled", "automation_run_failed"]),
];

/// The group a notification kind belongs to (`other` for kinds no group lists).
pub fn category_of(kind: &str) -> &'static str {
    CATEGORIES.iter().find(|(_, kinds)| kinds.contains(&kind)).map(|(c, _)| *c).unwrap_or("other")
}

/// Kinds of server mail a person can opt in to or out of (INBOX-21).
pub const NEWS: &[(&str, bool)] = &[("changelog", false), ("announcements", true), ("policy", true)];

#[derive(Clone, Debug, PartialEq)]
pub struct Schedule {
    /// ISO weekdays, 1 Monday to 7 Sunday.
    pub days: Vec<u8>,
    /// Minutes after midnight; `end` before `start` runs past midnight.
    pub start: u32,
    pub end: u32,
    pub timezone: String,
}

impl Schedule {
    /// Whether `ms` (epoch) falls inside the reachable hours. An overnight window belongs to the
    /// day it starts on.
    pub fn reachable(&self, ms: i64) -> bool {
        let tz = TimeZone::get(&self.timezone).unwrap_or(TimeZone::UTC);
        let Ok(ts) = jiff::Timestamp::from_millisecond(ms) else { return true };
        let z = ts.to_zoned(tz);
        let day = z.weekday().to_monday_one_offset() as u8;
        let minute = z.hour() as u32 * 60 + z.minute() as u32;
        let prev = if day == 1 { 7 } else { day - 1 };
        if self.start == self.end {
            return self.days.contains(&day); // the whole day
        }
        if self.start < self.end {
            self.days.contains(&day) && minute >= self.start && minute < self.end
        } else {
            (self.days.contains(&day) && minute >= self.start) || (self.days.contains(&prev) && minute < self.end)
        }
    }
}

fn hhmm(s: &str) -> Option<u32> {
    let (h, m) = s.trim().split_once(':')?;
    let (h, m) = (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// One person's choices, with the defaults filled in.
#[derive(Clone, Debug)]
pub struct Prefs {
    raw: Json,
}

impl Prefs {
    pub fn from_json(raw: Json) -> Self {
        Prefs { raw }
    }

    /// The person's row, or the defaults when they never changed anything.
    pub fn load(c: &Connection, user_id: &str) -> rusqlite::Result<Self> {
        let raw: Option<Option<String>> = c.query_row("SELECT value FROM user_preferences WHERE user_id = ?1 AND key = ?2", [user_id, PREF_KEY], |r| r.get(0)).optional()?;
        Ok(Self::from_json(raw.flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Json::Null)))
    }

    /// Whether `channel` is on (desktop, mobile and email default on).
    pub fn enabled(&self, channel: &str) -> bool {
        self.raw[channel]["enabled"].as_bool().unwrap_or(channel != "slack")
    }

    /// Whether `channel` alerts for this notification kind.
    pub fn wants(&self, channel: &str, kind: &str) -> bool {
        self.enabled(channel) && self.group_on(channel, kind)
    }

    /// Whether the event group of `kind` is on for `channel`, whatever the channel's own switch
    /// (Slack's on/off is the person's direct-message switch, kept with their Slack link).
    pub fn group_on(&self, channel: &str, kind: &str) -> bool {
        let cat = category_of(kind);
        !self.raw[channel]["off"].as_array().is_some_and(|off| off.iter().any(|c| c.as_str() == Some(cat)))
    }

    /// `digest` (the default) or `each`.
    pub fn email_format(&self) -> &str {
        match self.raw["email"]["format"].as_str() {
            Some("each") => "each",
            _ => "digest",
        }
    }

    /// The reachable hours, when the person set and enabled them.
    pub fn schedule(&self) -> Option<Schedule> {
        let s = &self.raw["schedule"];
        if !s["enabled"].as_bool().unwrap_or(false) {
            return None;
        }
        let days: Vec<u8> = s["days"].as_array().map(|d| d.iter().filter_map(Json::as_u64).filter(|d| (1..=7).contains(d)).map(|d| d as u8).collect()).unwrap_or_else(|| vec![1, 2, 3, 4, 5]);
        Some(Schedule {
            days,
            start: s["start"].as_str().and_then(hhmm).unwrap_or(9 * 60),
            end: s["end"].as_str().and_then(hhmm).unwrap_or(18 * 60),
            timezone: s["timezone"].as_str().unwrap_or("UTC").to_string(),
        })
    }

    /// Whether the person wants server mail of this kind (INBOX-21).
    pub fn wants_news(&self, kind: &str) -> bool {
        let default = NEWS.iter().find(|(k, _)| *k == kind).map(|(_, d)| *d).unwrap_or(false);
        self.raw["news"][kind].as_bool().unwrap_or(default)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn defaults_are_on_except_slack_and_changelog() {
        let p = Prefs::from_json(Json::Null);
        assert!(p.wants("email", "comment") && p.wants("mobile", "assigned") && p.wants("desktop", "view_entered"));
        assert!(!p.enabled("slack"));
        assert_eq!(p.email_format(), "digest");
        assert!(p.schedule().is_none());
        assert!(!p.wants_news("changelog") && p.wants_news("announcements") && p.wants_news("policy"));
    }

    #[test]
    fn groups_switch_off_as_a_whole() {
        let p = Prefs::from_json(json!({"email": {"off": ["comments"], "format": "each"}, "mobile": {"enabled": false}}));
        assert!(!p.wants("email", "comment") && !p.wants("email", "update_comment") && !p.wants("email", "document_comment"));
        assert!(p.wants("email", "mention"));
        assert!(!p.wants("mobile", "mention"));
        assert_eq!(p.email_format(), "each");
        assert_eq!(category_of("something_new"), "other");
    }

    #[test]
    fn reachable_hours_follow_the_time_zone_and_wrap_midnight() {
        // 2027-01-15 is a Friday. 08:30 UTC is 09:30 in Zurich (UTC+1 in winter).
        let at = |s: &str| s.parse::<jiff::Timestamp>().unwrap().as_millisecond();
        let day = Schedule { days: vec![1, 2, 3, 4, 5], start: 9 * 60, end: 18 * 60, timezone: "Europe/Zurich".into() };
        assert!(day.reachable(at("2027-01-15T08:30:00Z")));
        assert!(!day.reachable(at("2027-01-15T07:30:00Z")), "08:30 in Zurich is before 09:00");
        assert!(!day.reachable(at("2027-01-16T10:00:00Z")), "Saturday");
        let night = Schedule { days: vec![5], start: 22 * 60, end: 6 * 60, timezone: "UTC".into() };
        assert!(night.reachable(at("2027-01-15T23:00:00Z")));
        assert!(night.reachable(at("2027-01-16T05:00:00Z")), "Friday night runs into Saturday morning");
        assert!(!night.reachable(at("2027-01-16T23:00:00Z")));
    }
}
