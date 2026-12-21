import Foundation
import Testing
@testable import TangentKit

// AI-43 to AI-50: what the issue's suggestion pane, the composer's quick suggestions and the
// suggestion settings read from `/api/issues/{id}/suggestions`, `/api/triage-ai/hints` and
// `/api/teams/{id}/triage-ai` (shapes from server/src/triage_ai/mod.rs).

private let ready = """
{"issue_id": "i1", "enabled": true, "workspace_enabled": true,
 "run": {"id": "r1", "trigger": "triage", "status": "done", "log": ["Compared ENG-9 with recent issues in all teams.", "Closest: ENG-1 Sync drops offline edits (71%)."],
         "reasoning": "Matches earlier sync reports.", "error": null, "model": "claude-opus-5-5", "created_ms": 1, "finished_ms": 2},
 "suggestions": [
   {"id": "s-dup", "kind": "duplicate", "value_id": "i-old", "value": {"name": "Sync drops offline edits", "identifier": "ENG-1", "state_type": "completed", "state": "Done", "color": "#6E79D6"}, "reason": "Same problem.", "score": 0.93, "mode": "show", "state": "pending", "decided_by": null},
   {"id": "s-team", "kind": "team", "value_id": "t-mob", "value": {"name": "Mobile", "key": "MOB", "color": "#111"}, "reason": "Crash reports go to Mobile.", "score": 0.8, "mode": "show", "state": "pending", "decided_by": null},
   {"id": "s-bo", "kind": "assignee", "value_id": "u-bo", "value": {"name": "Bo", "color": "#123"}, "reason": "3 of 3 similar issues have Bo.", "score": 0.9, "mode": "auto_apply", "state": "auto_applied", "decided_by": "system-triage-ai"},
   {"id": "s-sync", "kind": "label", "value_id": "l-sync", "value": {"name": "Sync", "color": "#f00"}, "reason": "", "score": null, "mode": "show", "state": "pending", "decided_by": null},
   {"id": "s-old", "kind": "project", "value_id": "p1", "value": {"name": "Offline mode"}, "reason": "x", "score": 0.5, "mode": "show", "state": "declined", "decided_by": "u-bo"}
 ]}
"""

@Test func suggestionsDecodeWithTheirValuesReasonsAndRun() throws {
    let s = try TriageSuggestions.decode(Data(ready.utf8))
    #expect(s.enabled && s.workspaceEnabled)
    #expect(s.run?.status == .done && s.run?.reasoning == "Matches earlier sync reports." && s.run?.log.count == 2)
    #expect(s.suggestions.map(\.kind) == [.duplicate, .team, .assignee, .label, .project])
    let dup = s.suggestions[0]
    #expect(dup.valueName == "Sync drops offline edits" && dup.identifier == "ENG-1" && dup.state == .pending)
    #expect(TriageSuggestionRules.title(dup) == "Duplicate of ENG-1")
    #expect(TriageSuggestionRules.title(s.suggestions[1]) == "Mobile")
    #expect(TriageSuggestionRules.propertyName(.team) == "Team" && TriageSuggestionRules.propertyName(.related) == "Related")
    // An empty reason reads as one.
    #expect(TriageSuggestionRules.reason(s.suggestions[3]) == "No reason given.")
}

@Test func paneShowsPendingChipsAndAutoAppliedOnesButNotDecidedOnes() throws {
    let s = try TriageSuggestions.decode(Data(ready.utf8))
    let pane = TriageSuggestionRules.pane(s, inTriage: true)
    guard case .ready(let chips) = pane else { Issue.record("\(pane)"); return }
    #expect(chips.map(\.id) == ["s-dup", "s-team", "s-bo", "s-sync"])
    #expect(chips.map(\.actionable) == [true, true, false, true])
    #expect(TriageSuggestionRules.badge(chips[2]) == "Applied automatically")
    #expect(TriageSuggestionRules.badge(chips[0]) == "93% similar")
}

@Test func paneStatesFollowTheRun() throws {
    var s = try TriageSuggestions.decode(Data(ready.utf8))
    // Processing: the reasoning so far is what the pane shows.
    s.run?.status = .processing
    s.run?.reasoning = nil
    #expect(TriageSuggestionRules.pane(s, inTriage: true) == .processing(lines: ["Compared ENG-9 with recent issues in all teams.", "Closest: ENG-1 Sync drops offline edits (71%)."]))
    s.run?.status = .queued
    s.run?.log = []
    #expect(TriageSuggestionRules.pane(s, inTriage: true) == .processing(lines: []))
    s.run?.status = .failed
    s.run?.error = "The AI spend limit is reached (person)."
    #expect(TriageSuggestionRules.pane(s, inTriage: false) == .failed("The AI spend limit is reached (person)."))
    // Done with nothing left to decide.
    s.run?.status = .done
    s.suggestions = s.suggestions.map { var x = $0; x.state = .declined; return x }
    #expect(TriageSuggestionRules.pane(s, inTriage: true) == .empty)
    // Switched on, in triage, its run on the way; switched off and never run: hidden.
    s.run = nil
    s.runExpected = true
    #expect(TriageSuggestionRules.pane(s, inTriage: true) == .waiting)
    #expect(TriageSuggestionRules.pane(s, inTriage: false) == .hidden)
    s.enabled = false
    #expect(TriageSuggestionRules.pane(s, inTriage: true) == .hidden)
}

@Test func acceptingAndDecliningMoveAChipThroughItsStates() throws {
    var chips = TriageChipState()
    #expect(chips.phase("s1") == .idle)
    chips.begin("s1", accept: true)
    #expect(chips.phase("s1") == .accepting && chips.busy("s1"))
    chips.finished("s1", error: nil)
    #expect(chips.phase("s1") == .idle && chips.errors["s1"] == nil)
    chips.begin("s2", accept: false)
    #expect(chips.phase("s2") == .declining)
    chips.finished("s2", error: "this suggestion was already accepted")
    #expect(chips.phase("s2") == .idle && chips.errors["s2"] == "this suggestion was already accepted")
    // The reason expands and collapses per chip.
    chips.toggleReason("s1")
    #expect(chips.expanded == ["s1"])
    chips.toggleReason("s1")
    #expect(chips.expanded.isEmpty)
    // Polling while the run processes, never once it is done.
    #expect(TriageSuggestionRules.shouldPoll(.processing(lines: [])) && TriageSuggestionRules.shouldPoll(.waiting))
    #expect(!TriageSuggestionRules.shouldPoll(.empty) && !TriageSuggestionRules.shouldPoll(.hidden))
}

@Test func quickHintsLeaveOutWhatTheDraftAlreadyHas() throws {
    let served = """
    {"hints": [
      {"property": "assignee", "value_id": "u-bo", "value": {"name": "Bo"}, "weight": 0.9, "count": 3, "of": 3},
      {"property": "assignee", "value_id": "u-cy", "value": {"name": "Cy"}, "weight": 0.2, "count": 1, "of": 3},
      {"property": "label", "value_id": "l-sync", "value": {"name": "Sync", "color": "#f00"}, "weight": 0.9, "count": 3, "of": 3},
      {"property": "label", "value_id": "l-bug", "value": {"name": "Bug", "color": "#0f0"}, "weight": 0.5, "count": 2, "of": 3},
      {"property": "project", "value_id": "p1", "value": {"name": "Offline mode"}, "weight": 0.6, "count": 2, "of": 3},
      {"property": "team", "value_id": "t1", "value": {"name": "Engineering"}, "weight": 1.0, "count": 3, "of": 3}
    ], "similar": [{"issue_id": "i-old", "identifier": "ENG-1", "title": "Sync drops offline edits", "score": 0.71}]}
    """
    let h = try QuickHints.decode(Data(served.utf8))
    #expect(h.similar.first?.identifier == "ENG-1")
    let shown = QuickHintRules.chips(h, assigneeId: nil, labelIds: ["l-sync"], projectId: nil)
    #expect(shown.map(\.valueName) == ["Bo", "Offline mode", "Bug"])
    #expect(QuickHintRules.chips(h, assigneeId: "u-bo", labelIds: [], projectId: "p1").map(\.valueName) == ["Sync", "Bug"])
    #expect(QuickHintRules.suggested(h, property: "label") == ["l-sync", "l-bug"])
    #expect(QuickHintRules.suggested(h, property: "assignee") == ["u-bo"])
    // Too little text asks for nothing.
    #expect(!QuickHintRules.worthAsking("ab") && QuickHintRules.worthAsking("sync drops edits"))
}

@Test func teamSettingsDecodeInheritanceAndBuildBodies() throws {
    let served = """
    {"team_id": "t-sub", "parent_team_id": "t-eng", "may_edit": true,
     "own": {"enabled": null, "scope": null, "guidance": "Never suggest Offline mode.", "behaviours": {"assignee": {"mode": "show", "values": {}}}},
     "effective": {"workspace_enabled": true, "enabled": false, "enabled_from": "t-eng", "enabled_from_name": "Engineering", "scope": "team", "scope_from": "t-eng", "scope_from_name": "Engineering",
       "behaviours": {"team": {"mode": "show", "values": {}, "from": null, "from_name": null},
                      "project": {"mode": "show", "values": {}, "from": null, "from_name": null},
                      "assignee": {"mode": "show", "values": {}, "from": "t-sub", "from_name": "Sync squad"},
                      "label": {"mode": "hide", "values": {"l-sync": "show"}, "from": "t-eng", "from_name": "Engineering"}},
       "guidance": [{"level": "team", "team_id": "t-sub", "text": "Never suggest Offline mode."}, {"level": "workspace", "team_id": null, "text": "Prefer labels."}]}}
    """
    let t = try TriageAITeam.decode(Data(served.utf8))
    #expect(t.mayEdit && t.parentTeamId == "t-eng")
    #expect(t.own.enabled == nil && t.own.behaviours["assignee"]?.mode == .show)
    #expect(t.effective.enabled == false && t.effective.enabledFromName == "Engineering" && t.effective.scope == "team")
    let label = t.effective.behaviours["label"]!
    #expect(label.mode == .hide && label.values == ["l-sync": .show] && label.fromName == "Engineering")
    #expect(TriageAIRules.inheritedLine(t, property: "label") == "Inherited from Engineering")
    #expect(TriageAIRules.inheritedLine(t, property: "assignee") == nil)
    #expect(TriageAIRules.inheritedLine(t, property: "team") == nil)
    #expect(TriageAIRules.optOutLine(t) == "Turned off by Engineering")
    #expect(TriageAIRules.scopeTitle("team") == "This team and its sub-teams" && TriageAIRules.scopeTitle("workspace") == "All teams")
    #expect(TriageAIRules.modeTitle(.autoApply) == "Auto-apply")
    // Bodies: a mode, a narrowed value, clearing back to inherited.
    let body = TriageAIRules.behaviourBody(property: "label", mode: .hide, values: ["l-sync": .show])
    #expect((body["behaviours"] as? [String: Any]).flatMap { $0["label"] as? [String: Any] }?["mode"] as? String == "hide")
    let clear = TriageAIRules.behaviourBody(property: "label", mode: nil, values: [:])
    #expect((clear["behaviours"] as? [String: Any])?["label"] is NSNull)
    #expect(TriageAIRules.guidanceFits(String(repeating: "x", count: 2000)) && !TriageAIRules.guidanceFits(String(repeating: "x", count: 2001)))
}

/// Wave 24 fix: a triage issue from before suggestions were switched on gets no run by itself.
/// Its pane offers "Find suggestions" instead of waiting forever, and stops asking the server.
@Test func aTriageIssueWithNoRunComingOffersFindSuggestionsAndStopsPolling() throws {
    let old = try TriageSuggestions.decode(Data(#"{"issue_id": "i1", "enabled": true, "workspace_enabled": true, "run_expected": false, "run": null, "suggestions": []}"#.utf8))
    #expect(!old.runExpected)
    let pane = TriageSuggestionRules.pane(old, inTriage: true)
    #expect(pane == .notLooked)
    #expect(!TriageSuggestionRules.shouldPoll(pane), "nothing is coming: no polling")
    let arriving = try TriageSuggestions.decode(Data(#"{"issue_id": "i2", "enabled": true, "workspace_enabled": true, "run_expected": true, "run": null, "suggestions": []}"#.utf8))
    #expect(TriageSuggestionRules.pane(arriving, inTriage: true) == .waiting)
    #expect(TriageSuggestionRules.shouldPoll(.waiting) && TriageSuggestionRules.shouldPoll(.processing(lines: [])))
    // Not in triage, or switched off: still hidden.
    #expect(TriageSuggestionRules.pane(old, inTriage: false) == .hidden)
}
