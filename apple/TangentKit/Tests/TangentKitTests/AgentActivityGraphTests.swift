import Foundation
import Testing
@testable import TangentKit

private let zurich = TimeZone(identifier: "Europe/Zurich")!
private let english = Locale(identifier: "en_GB")

private func time(_ s: String) -> Date { Dates.parse(s)! }

private func calendar(_ zone: TimeZone) -> Calendar {
    var c = Calendar(identifier: .gregorian)
    c.timeZone = zone
    return c
}

/// A graph with buckets of `step` minutes from `from`; `agents` as JSON.
private func graph(_ from: String, to: String, step: Int, cutFirst: Bool = false, cutLast: Bool = false, countedFrom: String? = nil,
                   agents: (Int) -> String = { _ in "" }, others: (Int) -> String = { _ in "null" }, total: Int = 0) throws -> AgentActivityGraph {
    var starts: [Date] = [], at = time(from)
    while at < time(to) { starts.append(at); at += TimeInterval(step * 60) }
    let list = starts.map { "\"\(Dates.fractional.string(from: $0))\"" }.joined(separator: ",")
    let json = """
    {"from":"\(from)","to":"\(to)","time_zone":"UTC","step_minutes":\(step),"starts":[\(list)],"cut_first":\(cutFirst),"cut_last":\(cutLast),
     "counted_from":\(countedFrom.map { "\"\($0)\"" } ?? "null"),"total":\(total),"agents":[\(agents(starts.count))],"others":\(others(starts.count))}
    """
    return try JSONDecoder().decode(AgentActivityGraph.self, from: Data(json.utf8))
}

private func counts(_ n: Int, _ some: [Int: Int], from first: Int = 0) -> String {
    "[" + (0..<n).map { $0 < first ? "null" : String(some[$0] ?? 0) }.joined(separator: ",") + "]"
}

@Test func theGraphIsReadAsTheServerSendsIt() throws {
    let g = try graph("2026-12-29T11:35:00.000Z", to: "2026-12-29T14:37:12.000Z", step: 5, cutLast: true, countedFrom: "2026-12-29T11:47:00.000Z",
                      agents: { n in #"{"agent_id":"a1","actor_id":"u1","total":7,"counts":\#(counts(n, [3: 5, 36: 2], from: 2))},{"agent_id":null,"actor_id":"bot","total":2,"counts":\#(counts(n, [36: 2], from: 2))}"# },
                      others: { n in #"{"agents":3,"total":4,"counts":\#(counts(n, [3: 4], from: 2))}"# }, total: 13)
    #expect(g.starts.count == 37 && g.agents.map(\.who) == ["a1", "bot"] && g.highest == 5)
    #expect(g.agents[0].counts[1] == nil && g.agents[0].counts[2] == 0)
    // Counted from the middle of the third bucket on; the last one isn't over.
    #expect(g.counted == 2...36 && g.whole == 3...35)
    #expect(g.bucket(at: time("2026-12-29T11:36:00Z")) == 2 && g.bucket(at: time("2026-12-29T11:52:00Z")) == 3 && g.bucket(at: time("2026-12-30T00:00:00Z")) == 36)
    #expect(g.middle(3) == time("2026-12-29T11:52:30Z") && g.end(36) == g.to)
    #expect(g.row(3).lines.map(\.count) == [5] && g.row(3).others == 4)
    #expect(g.row(36).lines.map(\.line.who) == ["a1", "bot"])
    let name = { (l: AgentActivityGraph.Line) in l.agentId == nil ? "Reviewer" : "Harbor" }
    #expect(g.summary(name) == "13 actions. Harbor 7, Reviewer 2, 3 other agents 4.")
    #expect(g.spoken(3, upToNow: true, timeZone: zurich, locale: english, name) == "12:50 – 12:55: Harbor 5, 3 other agents 4")
    #expect(g.spoken(36, upToNow: true, timeZone: zurich, locale: english, name) == "15:35 – now: Harbor 2, Reviewer 2")
    #expect(g.spoken(10, upToNow: true, timeZone: zurich, locale: english, name).hasSuffix(": no activity"))
}

@Test func aGraphWhoseLinesDontFitItsBucketsIsRefused() {
    #expect(throws: DecodingError.self) { try graph("2026-12-29T11:35:00.000Z", to: "2026-12-29T14:35:00.000Z", step: 5, agents: { n in #"{"agent_id":"a1","actor_id":"u1","total":0,"counts":\#(counts(n - 1, [:]))}"# }) }
    #expect(throws: DecodingError.self) { try graph("2026-12-29T11:35:00.000Z", to: "2026-12-29T11:35:00.000Z", step: 5) }
}

@Test func onlyBucketsThatAreOverCountAsWhole() throws {
    let past = try graph("2026-12-01T09:00:00.000Z", to: "2026-12-01T10:00:00.000Z", step: 5)
    #expect(past.counted == 0...11 && past.whole == 0...11)
    #expect(try graph("2026-12-01T09:00:00.000Z", to: "2026-12-01T09:07:00.000Z", step: 5, cutFirst: true, cutLast: true).whole == nil)
    #expect(past.summary { _ in "" } == "No activity.")
}

@Test func aPeriodIsAskedForAndRemembered() {
    #expect(AgentActivityPeriod.standard == .threeHours)
    #expect(AgentActivityPeriod.presets.map(\.stored) == ["1h", "3h", "24h", "7d", "30d"])
    #expect(AgentActivityPeriod.week.query == [URLQueryItem(name: "last", value: "7d")])
    let own = AgentActivityPeriod.custom(from: time("2026-12-01T09:00:00Z"), to: time("2026-12-03T17:30:00Z"))
    let open = AgentActivityPeriod.custom(from: time("2026-12-01T09:00:00Z"), to: nil)
    #expect(own.query.map(\.value) == ["2026-12-01T09:00:00.000Z", "2026-12-03T17:30:00.000Z"] && open.query.map(\.name) == ["from"])
    for p in AgentActivityPeriod.presets + [own, open] { #expect(AgentActivityPeriod(stored: p.stored) == p) }
    for bad in [nil, "", "2h", "x/y", "2026-12-03T00:00:00Z/2026-12-01T00:00:00Z"] { #expect(AgentActivityPeriod(stored: bad) == nil) }
    #expect(AgentActivityPeriod.day.phrase() == "in the last 24 hours")
    #expect(own.phrase(timeZone: zurich, locale: english).hasPrefix("from 1 Dec"))
    #expect(open.phrase(timeZone: zurich, locale: english).contains("10:00"))
}

@Test func aPeriodTheServerWouldRefuseIsNotAskedFor() {
    let now = time("2026-12-29T12:00:00Z")
    #expect(AgentActivityPeriod.trouble(from: time("2026-12-28T12:00:00Z"), to: nil, now: now) == nil)
    #expect(AgentActivityPeriod.trouble(from: now, to: nil, now: now) != nil)
    #expect(AgentActivityPeriod.trouble(from: time("2026-12-28T12:00:00Z"), to: time("2026-12-28T12:00:00Z"), now: now) != nil)
    #expect(AgentActivityPeriod.trouble(from: time("2025-12-01T12:00:00Z"), to: nil, now: now) != nil)
    #expect(AgentActivityPeriod.trouble(from: time("2025-12-01T12:00:00Z"), to: time("2026-06-01T12:00:00Z"), now: now) == nil)
}

@Test func theGraphMovesOnAtAPaceThatFitsItsPeriod() {
    let now = time("2026-12-29T12:00:00Z")
    func due(_ p: AgentActivityPeriod, _ waited: TimeInterval, changed: Bool = false) -> Bool { p.isDue(waited: waited, changed: changed, now: now) }
    #expect(!due(.threeHours, 2, changed: true) && due(.threeHours, 3, changed: true))
    #expect(!due(.month, 59, changed: true) && due(.month, 60, changed: true))
    #expect(!due(.threeHours, 59) && due(.threeHours, 60) && due(.hour, 30) && due(.month, 1800))
    // A period that is over changes only when what is in it does.
    let over = AgentActivityPeriod.custom(from: time("2026-12-01T00:00:00Z"), to: time("2026-12-01T03:00:00Z"))
    #expect(!due(over, 100_000) && due(over, 3, changed: true))
}

@Test func theVerticalAxisHasFewWholeNumbers() {
    #expect(AgentActivityGraph.ticks(0) == [0, 1])
    #expect(AgentActivityGraph.ticks(3) == [0, 1, 2, 3])
    #expect(AgentActivityGraph.ticks(5) == [0, 2, 4, 6])
    #expect(AgentActivityGraph.ticks(12) == [0, 5, 10, 15])
    #expect(AgentActivityGraph.ticks(230) == [0, 100, 200, 300])
    for n in 0...3000 {
        let t = AgentActivityGraph.ticks(n)
        #expect(t.count <= 5 && t.last! >= n && t.count >= 2)
    }
}

@Test func marksStandAtRoundTimesAndDays() throws {
    let zone = calendar(zurich)
    func says(_ g: AgentActivityGraph, _ most: Int) -> [String] {
        g.marks(most: most, calendar: zone).map { m in
            let c = zone.dateComponents([.day, .hour, .minute], from: m.says)
            return m.isDay ? "\(c.day!)." : String(format: "%d:%02d", c.hour!, c.minute!)
        }
    }
    let hours = try graph("2026-12-29T11:35:00.000Z", to: "2026-12-29T14:37:12.000Z", step: 5, cutLast: true)
    #expect(says(hours, 6) == ["13:00", "13:30", "14:00", "14:30", "15:00", "15:30"])
    #expect(says(hours, 4) == ["13:00", "14:00", "15:00"])
    let day = try graph("2026-12-28T14:30:00.000Z", to: "2026-12-29T14:37:12.000Z", step: 30, cutLast: true)
    #expect(says(day, 5) == ["18:00", "0:00", "6:00", "12:00"])
    let week = try graph("2026-12-22T11:00:00.000Z", to: "2026-12-29T14:37:12.000Z", step: 360, cutLast: true)
    #expect(says(week, 7) == ["23.", "24.", "25.", "26.", "27.", "28.", "29."])
    #expect(says(week, 4) == ["23.", "25.", "27.", "29."])
    #expect(week.marks(most: 7, calendar: zone)[0].at == time("2026-12-22T23:00:00Z"))
    let month = try graph("2026-11-28T23:00:00.000Z", to: "2026-12-29T14:37:12.000Z", step: 1440, cutLast: true)
    let marks = month.marks(most: 5, calendar: zone)
    #expect(marks.count <= 5 && marks.last?.says == month.starts.last && marks.allSatisfy(\.isDay))
    // A day's label stands below its point.
    #expect(marks[0].at == month.middle(month.starts.firstIndex(of: marks[0].says)!))
}

@Test func bucketsAreNamedByTheirTime() throws {
    func title(_ g: AgentActivityGraph, _ i: Int, upToNow: Bool = true) -> String { g.title(i, upToNow: upToNow, timeZone: zurich, locale: english).replacingOccurrences(of: ",", with: "") }
    let week = try graph("2026-12-22T11:00:00.000Z", to: "2026-12-29T14:37:12.000Z", step: 360, cutLast: true)
    #expect(title(week, 0) == "Tue 22 Dec 12:00 – 18:00")
    #expect(title(week, 28).hasSuffix("12:00 – now") && title(week, 28, upToNow: false).hasSuffix("12:00 – 15:37"))
    let month = try graph("2026-11-28T23:00:00.000Z", to: "2026-12-29T14:37:12.000Z", step: 1440, cutLast: true)
    #expect(title(month, 0) == "Sun 29 Nov" && title(month, 30) == "Tue 29 Dec so far" && title(month, 30, upToNow: false) == "Tue 29 Dec")
    let year = try graph("2025-12-28T23:00:00.000Z", to: "2026-12-29T14:37:12.000Z", step: 10080, cutLast: true)
    #expect(title(year, 0) == "Mon 29 Dec – Sun 4 Jan")
}

@Test func everyAgentsLineShowsOnThePage() {
    // The colours agents get when they choose none, and the hardest to see.
    let colors = ["#F88C49", "#69D2E7", "#F1F4DC", "#1C799F", "#F49AC1", "#7BC47F", "#FFD15C", "#B9A5F0", "#D9534F", "#0E7C66", "#6B6F76", "#FFFFFF", "#000000", "nonsense"]
    for surface in [SharedLook.panel.light, SharedLook.panel.dark] {
        for c in colors { #expect(SharedLook.contrast(AgentLineColor.shown(c, on: surface), surface) >= 3) }
    }
    // One that shows anyway stays as it is.
    #expect(AgentLineColor.shown("#1C799F", on: SharedLook.panel.light) == 0x1C799F && AgentLineColor.shown("#69D2E7", on: SharedLook.panel.dark) == 0x69D2E7)
    // The same, nearly the same, and two the eye mixes up in thin lines: blue-green beside blue.
    let some: [UInt32] = [0x1C799F, 0xD9534F, 0x1C799F, 0x1D7AA0, 0xFFD15C]
    #expect(AgentLineColor.dashes(light: some, dark: some) == [0, 0, 1, 2, 0])
    #expect(AgentLineColor.dashes(light: [0x1C799F, 0x0E7C66], dark: [0x1C799F, 0x0E7C66]) == [0, 1])
    // Alike in one of the two appearances is enough.
    #expect(AgentLineColor.dashes(light: [0x1C799F, 0xD9534F], dark: [0x69D2E7, 0x69D2E7]) == [0, 1])
}
