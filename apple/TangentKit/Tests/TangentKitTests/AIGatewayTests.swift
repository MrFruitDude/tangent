import Foundation
import Testing
@testable import TangentKit

private let settingsJSON = #"""
{"providers":[{"id":"p1","kind":"anthropic","kind_label":"Anthropic (Messages API)","family":"anthropic","name":"Acme Anthropic","base_url":null,"region":null,
"has_key":true,"default_model":null,"enabled":true,"created_at":"2026-12-08T10:00:00.000Z","updated_at":"2026-12-08T10:00:00.000Z",
"last_test_at":"2026-12-08T10:00:00.000Z","last_test_ok":false,"last_test_error":"HTTP 401"}],
"models":[{"id":"claude-opus-5-5","family":"anthropic","label":"Claude Opus 5.5","input_per_mtok":4.0,"output_per_mtok":20.0,"open_weight":false,"recommended":true,"enabled":true,"builtin":true},
{"id":"gpt-5","family":"openai","label":"GPT-5","input_per_mtok":1.25,"output_per_mtok":10.0,"open_weight":false,"recommended":false,"enabled":true,"builtin":true},
{"id":"glm-4.6","family":"open_weight","label":"GLM 4.6","input_per_mtok":0.6,"output_per_mtok":2.2,"open_weight":true,"recommended":true,"enabled":false,"builtin":true}],
"coding_model":"auto","resolved":{"ok":true,"model":"claude-opus-5-5","label":"Claude Opus 5.5","family":"anthropic","source":"p1","kind":"anthropic"},
"families":[{"family":"anthropic","source":"connection","provider_id":"p1"},{"family":"openai","source":"none","provider_id":null},{"family":"open_weight","source":"server","provider_id":null}],
"server_default":null,"kinds":[{"kind":"anthropic","label":"Anthropic (Messages API)","family":"anthropic"}]}
"""#

@Test func aiSettingsDecodeAndSummarise() throws {
    let d = JSONDecoder()
    d.keyDecodingStrategy = .convertFromSnakeCase
    let s = try d.decode(AISettingsSnapshot.self, from: Data(settingsJSON.utf8))
    #expect(s.providers.first?.hasKey == true)
    #expect(AIRules.choiceLabel(s) == "Auto · Claude Opus 5.5")
    #expect(AIRules.routeSummary(s) == "Claude Opus 5.5 through Acme Anthropic")
    // Only enabled models of a family with a connection are offered (GPT-5: no OpenAI
    // connection; GLM: switched off).
    #expect(AIRules.selectableModels(s).map(\.id) == ["claude-opus-5-5"])
    #expect(AIRules.testStatus(s.providers[0]).hasPrefix("Test failed"))
    #expect(AIRules.testStatus(s.providers[0]).hasSuffix("HTTP 401"))
}

@Test func providerFormsAskForWhatEachKindNeeds() {
    #expect(AIRules.fields("bedrock").region)
    #expect(!AIRules.fields("openai_compatible").keyRequired && AIRules.fields("openai_compatible").baseURLRequired)
    #expect(!AIRules.canSave(kind: "anthropic", baseURL: "", region: "", key: "", editingWithKey: false))
    #expect(AIRules.canSave(kind: "anthropic", baseURL: "", region: "", key: "", editingWithKey: true), "editing keeps the saved key")
    #expect(!AIRules.canSave(kind: "bedrock", baseURL: "", region: "", key: "k", editingWithKey: false))
    #expect(AIRules.canSave(kind: "bedrock", baseURL: "", region: "us-east-1", key: "k", editingWithKey: false))
    #expect(!AIRules.canSave(kind: "openai_compatible", baseURL: "", region: "", key: "", editingWithKey: false))
    #expect(!AIRules.canSave(kind: "openai", baseURL: "ftp://x", region: "", key: "k", editingWithKey: false))
    let update = AIRules.providerBody(kind: "anthropic", name: " Org ", baseURL: "", region: "", key: "", defaultModel: nil, forUpdate: true)
    #expect(update["api_key"] == nil, "an empty key field keeps the saved key")
    #expect(update["name"] as? String == "Org")
    let create = AIRules.providerBody(kind: "openai", name: "", baseURL: "https://gw/v1", region: "", key: "sk", defaultModel: "gpt-5", forUpdate: false)
    #expect(create["api_key"] as? String == "sk" && create["default_model"] as? String == "gpt-5")
}

@Test func moneyAndLimitsRoundTrip() {
    #expect(AIRules.money(28_000) == "$0.03")
    #expect(AIRules.money(1_400) == "$0.0014")
    #expect(AIRules.money(12_400_000) == "$12.40")
    #expect(AIRules.money(1_234_560_000) == "$1,234.56")
    #expect(AIRules.limitLabel(nil) == "No limit")
    #expect(AIRules.parseDollars("$20") == .some(.some(20_000_000)))
    #expect(AIRules.parseDollars("12.5") == .some(.some(12_500_000)))
    #expect(AIRules.parseDollars("") == .some(nil))
    #expect(AIRules.parseDollars("lots") == nil)
    #expect(AIRules.parseDollars("-1") == nil)
    #expect(AIRules.dollarsText(20_000_000) == "20")
    #expect(AIRules.dollarsText(12_500_000) == "12.50")
    let body = AIRules.overrideBody(scope: "person", ids: ["a", "b"], limitMicros: nil, clear: false)
    #expect(body["limit_micros"] is NSNull && (body["ids"] as? [String]) == ["a", "b"])
}

@Test func resetSchedulesReadAsSentences() {
    #expect(AIRules.resetSummary(ResetSchedule()) == "Resets every month on day 1 at 00:00 (UTC)")
    #expect(AIRules.resetSummary(ResetSchedule(period: "weekly", time: "09:00", weekday: 1, timeZone: "Europe/Zurich")) == "Resets every Monday at 09:00 (Europe/Zurich)")
    #expect(AIRules.resetSummary(ResetSchedule(period: "monthly", monthDay: 31)) == "Resets every month on day 31 (or the month's last day) at 00:00 (UTC)")
    #expect(AIRules.resetSummary(ResetSchedule(period: "daily", time: "06:30")) == "Resets every day at 06:30 (UTC)")
    #expect(AIRules.validTime("23:59") && !AIRules.validTime("24:00") && !AIRules.validTime("9:00"))
}

@Test func chartSegmentsKeepColourSlotsAndFoldTheRest() throws {
    var groups: [String] = []
    var points: [String] = []
    for i in 0..<9 {
        groups.append(#"{"key":"g\#(i)","label":"G\#(i)","spend_micros":\#(1_000_000 * (9 - i)),"sessions":1,"runs":1,"avg_session_micros":0,"input_tokens":0,"output_tokens":0}"#)
        points.append(#"{"bucket":"2026-12-08","key":"g\#(i)","spend_micros":\#(1_000_000 * (9 - i)),"sessions":1,"runs":1,"avg_session_micros":0}"#)
    }
    let json = #"{"from":"2026-12-08","to":"2026-12-08","bucket":"day","group":"team","time_zone":"UTC","buckets":["2026-12-08"],"#
        + #""groups":[\#(groups.joined(separator: ","))],"points":[\#(points.joined(separator: ","))],"#
        + #""total":{"spend_micros":45000000,"sessions":9,"runs":9,"avg_session_micros":5000000,"input_tokens":0,"output_tokens":0}}"#
    let d = JSONDecoder()
    d.keyDecodingStrategy = .convertFromSnakeCase
    let r = try d.decode(UsageReport.self, from: Data(json.utf8))
    let segs = AIRules.segments(r, metric: "spend")
    #expect(segs.count == 8, "seven series and Other")
    #expect(segs.first?.label == "G0" && segs.first?.slot == 0 && segs.first?.value == 9)
    let other = try #require(segs.last)
    #expect(other.label == "Other" && other.slot == AIRules.maxSeries && other.value == 3, "G7 ($2) + G8 ($1)")
    let sessions = AIRules.segments(r, metric: "sessions")
    #expect(sessions.first { $0.key == "other" }?.value == 2)
    #expect(AIRules.segments(r, metric: "average").first?.value == 9)
}

@Test func usageQueriesAndRanges() {
    #expect(AIRules.usageQuery(from: "2026-12-01", to: "2026-12-08", bucket: "week", group: "actor", kind: "sessions") == "from=2026-12-01&to=2026-12-08&bucket=week&group=actor&kind=sessions")
    let now = ISO8601DateFormatter().date(from: "2026-12-08T12:00:00Z")!
    let utc = TimeZone(identifier: "UTC")!
    #expect(AIRules.range("7d", now: now, tz: utc) == ("2026-12-02", "2026-12-08"))
    #expect(AIRules.range("month", now: now, tz: utc) == ("2026-12-01", "2026-12-08"))
    #expect(AIRules.range("30d", now: now, tz: utc).from == "2026-11-09")
}
