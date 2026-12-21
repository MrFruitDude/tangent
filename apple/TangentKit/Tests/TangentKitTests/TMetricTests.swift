import Foundation
import Testing
@testable import TangentKit

@Test func timerStartsAtThePresentAndLinksTheExternalTaskToTheIssue() throws {
    let link = "https://tracker.test/issue/MAC-7"
    let body = try TMetric.startBody(identifier: "MAC-7", title: String(repeating: "a", count: 440), link: link)
    let object = try #require(JSONSerialization.jsonObject(with: body) as? [String: Any])
    #expect(object["startTime"] is NSNull)
    #expect(object["endTime"] is NSNull)
    let task = try #require(object["task"] as? [String: Any])
    #expect((task["name"] as? String)?.count == 400)
    let external = try #require(task["externalLink"] as? [String: Any])
    #expect(external["issueId"] as? String == "MAC-7")
    #expect(external["link"] as? String == link)
    #expect(external["iconUrl"] is NSNull)
}

@Test func timerWithoutAnExternalTaskStillCountsAsRunning() throws {
    let entry = try JSONDecoder().decode(TMetric.Entry.self, from: Data(#"{"id":4294967299,"task":null,"endTime":null}"#.utf8))
    #expect(entry.endTime == nil && entry.link == nil && entry.id == 4294967299)
}

@Test func timerDirectoryHealthIsLocalAndDoesNotDuplicateEntries() {
    var directory = IntegrationDirectory(categories: [], entries: [])
    directory.showTMetric(connected: false)
    #expect(directory.entries.first?.health.state == .available)
    directory.showTMetric(connected: true)
    #expect(directory.categories.count == 1 && directory.entries.count == 1)
    #expect(directory.entries.first?.health.state == .connected)
    #expect(directory.entries.first?.install.target == "tmetric")
}
