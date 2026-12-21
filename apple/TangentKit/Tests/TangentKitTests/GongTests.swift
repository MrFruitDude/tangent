import Foundation
import Testing
@testable import TangentKit

// INT-81, INT-82: what Settings › Integrations › Gong reads from `GET|POST|PUT /api/integrations/gong`
// (shape from server/src/gong.rs `summary`), and the link Gong's issues carry.

@Test func gongStatusDecodesSettingsCountsAndRecentCalls() throws {
    let served = """
    {"connected": true, "agent_enabled": true,
     "connection": {"id": "c1", "provider": "gong", "user_id": null, "scope": "workspace", "account": "Acme Sales", "status": "active", "last_error": null, "has_credentials": true},
     "settings": {"intake": true, "team_id": "t1", "guidance": "Billing goes to OPS.", "mention_participants": true, "since_ms": 1894665600000},
     "counts": {"reviewed": 2, "skipped": 3, "issues": 2},
     "recent": [
       {"call_id": "c-acme", "title": "Acme quarterly review", "status": "filed", "reason": null, "issues": ["TNG-15", "TNG-16"], "reviewed_at": "2030-01-16T00:00:00.000Z"},
       {"call_id": "c-short", "title": "Quick check-in", "status": "skipped", "reason": "shorter than 10 minutes", "issues": [], "reviewed_at": "2030-01-16T00:00:00.000Z"},
       {"call_id": "c-initech", "title": "Initech onboarding", "status": "no findings", "reason": null, "issues": [], "reviewed_at": "2030-01-16T00:00:00.000Z"}
     ],
     "sync": {"calls": 5, "reviewed": 2, "skipped": 3, "issues": ["TNG-15", "TNG-16"], "waiting": null}}
    """
    let s = try GongStatus.decode(Data(served.utf8))
    #expect(s.connected && s.account == "Acme Sales" && s.status == "active")
    #expect(s.settings == .init(intake: true, teamId: "t1", guidance: "Billing goes to OPS.", mentionParticipants: true))
    #expect(s.summary == "2 calls reviewed · 2 issues filed · 3 skipped")
    #expect(s.recent.map(\.outcome) == ["Filed TNG-15, TNG-16", "Skipped: shorter than 10 minutes", "Nothing actionable"])
    #expect(s.lastSync == .init(calls: 5, reviewed: 2, skipped: 3, issues: ["TNG-15", "TNG-16"], waiting: nil))
}

@Test func gongStatusSaysWhyNothingHappens() throws {
    let off = try GongStatus.decode(Data(#"{"connected": false, "connection": null, "settings": {}, "counts": {}, "recent": []}"#.utf8))
    #expect(!off.connected && off.summary == "Recording intake is off")
    #expect(!GongRules.mayTurnOnIntake(off.settings))
    let agentOff = try GongStatus.decode(Data(#"{"connected": true, "agent_enabled": false, "connection": {"account": "Acme", "status": "active"}, "settings": {"intake": true, "team_id": "t1"}, "counts": {}, "recent": []}"#.utf8))
    #expect(agentOff.summary == "The workspace agent is off; calls wait until it is on")
    #expect(GongRules.mayTurnOnIntake(agentOff.settings))
    let failing = try GongStatus.decode(Data(#"{"connected": true, "connection": {"account": "Acme", "status": "error", "last_error": "Gong refused the access key (HTTP 401)"}, "settings": {"intake": true, "team_id": "t1"}, "counts": {}, "recent": []}"#.utf8))
    #expect(failing.summary == "Polling failed: Gong refused the access key (HTTP 401)")
}

@Test func gongLinksAreNamedGong() throws {
    #expect(LinkSource.name("gong") == "Gong")
    #expect(InboundSetup.adapters.isSuperset(of: ["fireflies", "readai", "circleback"]))
}

/// Wave 21 fix: guidance is counted as the server counts it (Unicode scalars), so the Mac never
/// offers to save guidance the server refuses. "👍🏽" is one character on screen, two scalars.
@Test func gongGuidanceLengthCountsLikeTheServer() throws {
    #expect(GongRules.guidanceLength("👍🏽") == 2)
    #expect(GongRules.guidanceFits(String(repeating: "👍🏽", count: 2000)))
    #expect(!GongRules.guidanceFits(String(repeating: "👍🏽", count: 2001)), "4,002 scalars: the server refuses this")
    #expect(GongRules.guidanceFits(String(repeating: "a", count: 4000)))
}

@Test func gongFailedCallsSayTheyWillBeRetried() throws {
    let c = try GongStatus.decode(Data(#"{"connected": true, "connection": {"account": "Acme", "status": "active"}, "settings": {}, "counts": {}, "recent": [{"call_id": "c1", "title": "Initech onboarding", "status": "failed", "reason": "the model failed: transient", "issues": [], "reviewed_at": "x"}]}"#.utf8))
    #expect(c.recent.map(\.outcome) == ["Failed, will retry: the model failed: transient"])
}
