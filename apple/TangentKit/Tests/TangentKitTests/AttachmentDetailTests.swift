import Foundation
import Testing
@testable import TangentKit

private let en = Locale(identifier: "en_US_POSIX")
private let now = Dates.parse("2026-12-08T12:00:00Z")!

@Test func attachmentDetailParsesMessagesAndAttributes() throws {
    let row: Row = [
        "id": "a1", "issue_id": "i1", "kind": "link", "title": "Ticket #4821", "url": "https://support.example.com/t/4821",
        "subtitle": "Waiting on customer · updated {{date:2026-12-06T12:00:00Z}}",
        "metadata": [
            "messages": [
                ["subject": "Export fails", "body": "The CSV export stops at 10,000 rows.", "author": "Dana Ortiz", "timestamp": "2026-12-05T09:30:00Z"],
                ["body": "Thanks, we can reproduce it."],
                ["subject": "No body is skipped"],
                "not an object",
            ],
            "attributes": [
                ["name": "Priority", "value": "Urgent"],
                ["name": "Seats", "value": 42],
                ["name": "Enterprise", "value": true],
                ["name": "Missing value"],
            ],
            "state": "open",
        ],
    ]
    let a = try #require(Attachment(row: row))
    let d = a.detail
    #expect(d.messages.count == 2)
    #expect(d.messages[0].subject == "Export fails")
    #expect(d.messages[0].author == "Dana Ortiz")
    #expect(d.messages[0].date == Dates.parse("2026-12-05T09:30:00Z"))
    #expect(d.messages[1].subject == nil && d.messages[1].date == nil)
    #expect(d.attributes.map(\.name) == ["Priority", "Seats", "Enterprise"])
    #expect(d.attributes.map(\.value) == ["Urgent", "42", "Yes"])
    #expect(!d.isEmpty)
    #expect(a.displaySubtitle(now: now, locale: en) == "Waiting on customer · updated 2 days ago")
}

@Test func attachmentsWithoutDetailAreEmpty() throws {
    let a = try #require(Attachment(row: ["id": "a2", "issue_id": "i1", "kind": "pull_request", "metadata": ["state": "merged", "number": 12]]))
    #expect(a.detail.isEmpty)
    #expect(a.displaySubtitle(now: now, locale: en) == nil)
}

@Test func relativeDatesInSubtitles() {
    #expect(RelativeDates.expand("Due {{date:2026-12-10T12:00:00Z}}", now: now, locale: en) == "Due in 2 days")
    #expect(RelativeDates.expand("{{date:2026-12-08T11:00:00Z}} and {{date:2026-11-08T12:00:00Z}}", now: now, locale: en) == "1 hour ago and last month")
    #expect(RelativeDates.expand("Seen {{date:2026-12-08T12:00:20Z}}", now: now, locale: en) == "Seen now")
    // Plain text, unparseable dates and unclosed tokens are kept as written.
    #expect(RelativeDates.expand("No dates here", now: now, locale: en) == "No dates here")
    #expect(RelativeDates.expand("Bad {{date:yesterday}}", now: now, locale: en) == "Bad {{date:yesterday}}")
    #expect(RelativeDates.expand("Open {{date:2026-12-10", now: now, locale: en) == "Open {{date:2026-12-10")
}

@Test func clicksShowDetailsBeforeOpeningLinks() throws {
    let detailed = try #require(Attachment(row: ["id": "a1", "issue_id": "i1", "kind": "link", "url": "https://support.example.com/t/1",
                                                 "metadata": ["attributes": [["name": "Status", "value": "Open"]]]]))
    #expect(detailed.click == .showDetail)
    let plain = try #require(Attachment(row: ["id": "a2", "issue_id": "i1", "kind": "link", "url": "https://example.com/doc", "metadata": [:]]))
    #expect(plain.click == .openLink(URL(string: "https://example.com/doc")!))
    let file = try #require(Attachment(row: ["id": "a3", "issue_id": "i1", "kind": "file", "url": "/api/files/f1", "file_id": "f1", "metadata": [:]]))
    #expect(file.click == .openFile("/api/files/f1"))
    let pr = try #require(Attachment(row: ["id": "a4", "issue_id": "i1", "kind": "pull_request", "url": "https://git.example.com/pr/1", "metadata": ["state": "open"]]))
    #expect(pr.click == .openLink(URL(string: "https://git.example.com/pr/1")!), "a pull request's state is not a detail")
}
