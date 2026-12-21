import Foundation
import Testing
@testable import TangentKit

/// Channel settings (INBOX-15): defaults, groups switched as a whole, the JSON the server reads
/// (server/src/notify_channels.rs reads the same keys), reachable hours and server mail.
@Test func channelDefaultsMatchTheServer() {
    let c = NotificationChannels()
    #expect(c.isEnabled(.desktop) && c.isEnabled(.mobile) && c.isEnabled(.email))
    #expect(!c.isEnabled(.slack))
    #expect(c.emailDigest)
    #expect(c.wants("comment", on: .email))
    #expect(c.enabledCount(.desktop) == NotificationCategory.all.count)
    #expect(!c.schedule.enabled)
    #expect(!c.wantsMail(.changelog) && c.wantsMail(.announcements) && c.wantsMail(.policy))
}

@Test func groupsSwitchOffAsAWholeAndEncodeForTheServer() throws {
    var c = NotificationChannels()
    c.setCategory("comments", for: .email, on: false)
    c.setEmailDigest(false)
    c.setEnabled(.mobile, false)
    c.setMail(.changelog, true)
    #expect(!c.wants("comment", on: .email) && !c.wants("document_comment", on: .email))
    #expect(c.wants("mention", on: .email))
    #expect(!c.wants("mention", on: .mobile))
    #expect(c.enabledCount(.email) == NotificationCategory.all.count - 1)
    let data = try JSONEncoder().encode(c.json)
    let object = try JSONSerialization.jsonObject(with: data) as? [String: Any]
    let email = object?["email"] as? [String: Any]
    #expect(email?["off"] as? [String] == ["comments"])
    #expect(email?["format"] as? String == "each")
    #expect((object?["mobile"] as? [String: Any])?["enabled"] as? Bool == false)
    #expect((object?["news"] as? [String: Any])?["changelog"] as? Bool == true)
    // Round trip through the synced row's value.
    let back = NotificationChannels(raw: try JSONDecoder().decode(JSON.self, from: data))
    #expect(back == c)
    c.setCategory("comments", for: .email, on: true)
    #expect(c.offCategories(.email).isEmpty)
}

@Test func everyKnownKindHasAGroup() {
    for kind in NotificationKind.allCases where kind != .unknown {
        #expect(NotificationCategory.of(kind: kind.rawValue) != "other", "\(kind.rawValue) has no group")
    }
}

@Test func reachableHoursFollowTheTimeZoneAndWrapMidnight() throws {
    let iso = ISO8601DateFormatter()
    var day = ReachableHours()
    day.enabled = true
    day.timeZone = "Europe/Zurich"
    // 2027-01-15 is a Friday; Zurich is UTC+1 in winter.
    #expect(day.reachable(at: iso.date(from: "2027-01-15T08:30:00Z")!))
    #expect(!day.reachable(at: iso.date(from: "2027-01-15T07:30:00Z")!))
    #expect(!day.reachable(at: iso.date(from: "2027-01-16T10:00:00Z")!), "Saturday")
    #expect(day.summary == "Weekdays, 09:00–18:00")
    var night = ReachableHours()
    night.enabled = true
    night.days = [5]
    night.start = "22:00"
    night.end = "06:00"
    night.timeZone = "UTC"
    #expect(night.reachable(at: iso.date(from: "2027-01-16T05:00:00Z")!), "Friday night runs into Saturday")
    #expect(!night.reachable(at: iso.date(from: "2027-01-16T23:00:00Z")!))
    var c = NotificationChannels()
    c.setSchedule(day)
    #expect(c.schedule == day)
}

@Test func intakeAddressesDecode() throws {
    let json = """
    {"domain": "intake.example.com", "webhook": true, "smtp": "0.0.0.0:2525", "max_bytes": 26214400, "addresses": [
      {"id": "a", "team_id": "t1", "team_key": "TNG", "kind": "team", "template_id": null, "email_alias": "tng-1a2b3c4d", "email_address": "tng-1a2b3c4d@intake.example.com"},
      {"id": "b", "team_id": "t1", "team_key": "TNG", "kind": "template", "template_id": "tp", "template_name": "Bug report", "email_alias": "tng-bug-report-9f", "email_address": null}
    ]}
    """
    let list = try JSONDecoder().decode(IntakeEmailList.self, from: Data(json.utf8))
    #expect(list.team("t1")?.display == "tng-1a2b3c4d@intake.example.com")
    #expect(list.template("tp")?.templateName == "Bug report")
    #expect(list.template("tp")?.display == "tng-bug-report-9f@…")
    let status = try JSONDecoder().decode(DeliveryStatus.self, from: Data(#"{"email":"smtp","email_address":"a@b.c","push":"not_configured","push_devices":0}"#.utf8))
    #expect(status.emailReady && !status.pushReady)
}
