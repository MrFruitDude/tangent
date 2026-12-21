import Foundation
import TangentKit

/// Automation verbs for triage suggestions (AI-43 to AI-50; TriageSuggestionViews.swift). They
/// call the same model methods the pane's buttons, the command menu, the composer and the
/// settings menus do.
///
///   suggestions <ID>                          refresh the issue's pane; status, log lines, reasoning, chips
///   suggestions-wait <ID>                     wait (up to 20 s) until the run is done or failed, then as above
///   suggestions-find <ID>                     the command menu's Find suggestions on that issue
///   suggestion-accept <ID>|<kind>|<value>     the chip's ✓ (value: a name or identifier)
///   suggestion-decline <ID>|<kind>|<value>    the chip's ✕
///   suggestion-why <ID>|<kind>|<value>        the chip's chevron: expand or collapse its reason
///   suggestions-reasoning <ID>|open|close     Show / Hide reasoning
///   triage-ai-scroll                          scroll the open settings page to Triage suggestions
///   triage-ai                                 open Settings › AI on the Triage suggestions section
///   triage-ai-set on|off|guidance <text>      the workspace switch or guidance
///   triage-ai-similarity [off | <connection name>|<model>]  how similar issues are found (AI-47): the
///                                             "Find similar issues" menu and its Save model button
///   triage-ai-team <KEY>                      the team's settings and what applies after inheritance
///   triage-ai-team <KEY>|enabled|on|off|inherit
///   triage-ai-team <KEY>|scope|workspace|team|inherit
///   triage-ai-team <KEY>|<team|project|assignee|label>|show|hide|auto_apply|inherit
///   triage-ai-team <KEY>|value|<property>|<name>|show|hide|auto_apply|clear
///   triage-ai-team <KEY>|guidance|<text>
///   issue-hints <ID>                          what that issue's assignee and labels menus list first
///   quick-hint-apply <property>:<name>        click a composer suggestion chip
///   quick-hints                               the composer's quick suggestions and what its menus list first
extension Automation {
    func triageAIVerb(_ command: String, _ arg: String) async -> String? {
        let model = TriageSuggestionsModel.shared
        let ws = app.workspace
        let f = arg.split(separator: "|", omittingEmptySubsequences: false).map { $0.trimmingCharacters(in: .whitespaces) }
        let issue = { (key: String) in ws.issue(forKey: key) }
        switch command {
        case "suggestions", "suggestions-wait":
            guard let i = issue(f[0]) else { return "error unknown issue" }
            await model.refresh(app, issue: i.id)
            if command == "suggestions-wait" {
                for _ in 0..<80 where TriageSuggestionRules.shouldPoll(model.pane(app, issue: i.id)) {
                    try? await Task.sleep(for: .milliseconds(250))
                    await model.refresh(app, issue: i.id)
                }
            }
            return readout(i.id)
        case "suggestions-find":
            guard let i = issue(f[0]) else { return "error unknown issue" }
            TriageSuggestionsUI.findSuggestions(app, issue: i.id)
            try? await Task.sleep(for: .milliseconds(300))
            return model.errors[i.id].map { "error \($0)" } ?? readout(i.id)
        case "suggestion-accept", "suggestion-decline", "suggestion-why":
            guard f.count >= 3, let i = issue(f[0]) else { return "error usage: \(command) <ID>|<kind>|<value>" }
            if model.byIssue[i.id] == nil { await model.refresh(app, issue: i.id) }
            guard let s = model.byIssue[i.id]?.suggestions.first(where: { $0.kind.rawValue == f[1] && ($0.valueName.lowercased() == f[2].lowercased() || $0.identifier?.lowercased() == f[2].lowercased()) })
            else { return "error no \(f[1]) suggestion \(f[2])" }
            if command == "suggestion-why" {
                model.chips.toggleReason(s.id)
                return "ok \(model.chips.expanded.contains(s.id) ? "open" : "closed"): \(TriageSuggestionRules.reason(s))"
            }
            await model.decide(app, issue: i.id, suggestion: s.id, accept: command == "suggestion-accept")
            if let e = model.chips.errors[s.id] { return "error \(e)" }
            try? await Task.sleep(for: .milliseconds(500))
            return "ok " + readout(i.id)
        case "triage-ai-scroll":
            // Team settings (or Settings › AI): bring the Triage suggestions section into view.
            app.settingsScrollTarget = "triage-suggestions"
            try? await Task.sleep(for: .milliseconds(400))
            return "ok"
        case "suggestions-reasoning":
            guard let i = issue(f[0]) else { return "error unknown issue" }
            if f.count > 1, f[1] == "close" { model.reasoningOpen.remove(i.id) } else { model.reasoningOpen.insert(i.id) }
            return "ok"
        case "triage-ai":
            app.go(.settings(.ai))
            await model.loadWorkspace(app)
            try? await Task.sleep(for: .milliseconds(400))
            app.settingsScrollTarget = "triage-suggestions"
            try? await Task.sleep(for: .milliseconds(300))
            let w = model.workspace ?? TriageAIWorkspace()
            return model.settingsError.map { "error \($0)" } ?? "ok enabled=\(w.enabled) guidance=\(w.guidance.isEmpty ? "-" : w.guidance)"
        case "triage-ai-set":
            switch f[0] {
            case "on": await model.setWorkspace(app, enabled: true)
            case "off": await model.setWorkspace(app, enabled: false)
            default:
                guard f[0].hasPrefix("guidance") else { return "error usage: triage-ai-set on|off|guidance <text>" }
                await model.setWorkspace(app, guidance: String(arg.dropFirst("guidance".count)).trimmingCharacters(in: .whitespaces))
            }
            let w = model.workspace ?? TriageAIWorkspace()
            return model.settingsError.map { "error \($0)" } ?? "ok enabled=\(w.enabled) guidance=\(w.guidance.isEmpty ? "-" : w.guidance)"
        case "triage-ai-similarity":
            if f[0] == "off" {
                await model.setSimilarity(app, providerId: nil, model: "")
            } else if !f[0].isEmpty {
                let conns = AIGatewayModel.shared.settings.providers.filter { TriageSimilarity.servesEmbeddings($0.kind) }
                guard let c = conns.first(where: { $0.name.lowercased() == f[0].lowercased() }) else { return "error no OpenAI or OpenAI-compatible connection named \(f[0])" }
                await model.setSimilarity(app, providerId: c.id, model: f.count > 1 ? f[1] : "text-embedding-3-small")
            } else {
                await model.loadWorkspace(app)
            }
            if let e = model.settingsError { return "error \(e)" }
            return "ok \((model.similarity ?? TriageSimilarity()).line)"
        case "triage-ai-team":
            guard let team = ws.team(forKey: f[0]) else { return "error unknown team" }
            if f.count > 1 {
                var body: [String: Any] = [:]
                let v = f.count > 2 ? f[2] : ""
                switch f[1] {
                case "enabled": body["enabled"] = v == "inherit" ? NSNull() : (v == "on") as Any
                case "scope": body["scope"] = v == "inherit" ? NSNull() : v as Any
                case "guidance": body["guidance"] = f.dropFirst(2).joined(separator: "|")
                case "team", "project", "assignee", "label":
                    if model.teams[team.id] == nil { await model.loadTeam(app, team.id) }
                    let current = model.teams[team.id]?.own.behaviours[f[1]]?.values ?? [:]
                    body = TriageAIRules.behaviourBody(property: f[1], mode: v == "inherit" ? nil : TriageAIMode(rawValue: v), values: v == "inherit" ? [:] : current)
                case "value":
                    guard f.count >= 5 else { return "error usage: triage-ai-team <KEY>|value|<property>|<name>|<mode|clear>" }
                    if model.teams[team.id] == nil { await model.loadTeam(app, team.id) }
                    let eff = model.teams[team.id]?.effective.behaviours[f[2]] ?? TriageAIBehaviour()
                    guard let id = valueId(f[2], f[3], team: team.id) else { return "error unknown \(f[2]) \(f[3])" }
                    var vals = eff.values
                    vals[id] = f[4] == "clear" ? nil : TriageAIMode(rawValue: f[4])
                    body = TriageAIRules.behaviourBody(property: f[2], mode: eff.mode, values: vals)
                default: return "error unknown setting \(f[1])"
                }
                await model.updateTeam(app, team.id, body)
            } else {
                await model.loadTeam(app, team.id)
            }
            if let e = model.settingsError { return "error \(e)" }
            guard let t = model.teams[team.id] else { return "error not loaded" }
            var names: [String: String] = [:]
            for u in ws.users.values { names[u.id] = u.name }
            for l in ws.labels.values { names[l.id] = l.name }
            for p in ws.projects.values { names[p.id] = p.name }
            for t in ws.teams.values { names[t.id] = t.name }
            let props = TriageAIRules.properties.map { p -> String in
                let b = t.effective.behaviours[p] ?? TriageAIBehaviour()
                let vals = b.values.map { "\(names[$0.key] ?? $0.key)=\($0.value.rawValue)" }.sorted().joined(separator: ",")
                return "\(p)=\(b.mode.rawValue)\(vals.isEmpty ? "" : "[\(vals)]")\(b.fromName.map { "(from \($0))" } ?? "")"
            }
            return "ok enabled=\(t.effective.enabled)\(t.effective.enabledFromName.map { "(from \($0))" } ?? "") scope=\(t.effective.scope)\(t.effective.scopeFromName.map { "(from \($0))" } ?? "") \(props.joined(separator: " ")) guidance=\(t.effective.guidance.map { "\($0.level): \($0.text)" }.joined(separator: " / "))"
        case "quick-hints":
            guard let d = app.newIssue else { return "error no new-issue dialog" }
            await model.loadHints(app, team: d.teamId, text: "\(d.title)\n\(d.description.prefix(2000))")
            let chips = QuickHintRules.chips(model.hints, assigneeId: d.assigneeId, labelIds: d.labelIds, projectId: d.projectId)
            let menuA = QuickHintRules.suggested(model.hints, property: "assignee").compactMap { ws.users[$0]?.name }
            let menuL = QuickHintRules.suggested(model.hints, property: "label").compactMap { ws.labels[$0]?.name }
            return "ok chips=\(chips.map { "\($0.property):\($0.valueName)" }.joined(separator: ",")) assignee-menu=\(menuA.joined(separator: ",")) label-menu=\(menuL.joined(separator: ",")) similar=\(model.hints.similar.map(\.identifier).joined(separator: ","))"
        case "issue-hints":
            // What the open issue's assignee and labels menus list first (the same call they make).
            guard let i = issue(f[0]) else { return "error unknown issue" }
            await model.loadIssueHints(app, issue: i.id)
            let a = model.issueHints(i.id, "assignee").compactMap { ws.users[$0]?.name }
            let l = model.issueHints(i.id, "label").compactMap { ws.labels[$0]?.name }
            return "ok assignee-menu=\(a.joined(separator: ",")) label-menu=\(l.joined(separator: ","))"
        case "quick-hint-apply":
            guard app.newIssue != nil else { return "error no new-issue dialog" }
            guard let h = model.hints.hints.first(where: { "\($0.property):\($0.valueName)".lowercased() == arg.lowercased() }) else { return "error no hint \(arg)" }
            ComposerQuickSuggestions.apply(h, app)
            return "ok"
        default:
            return nil
        }
    }

    private func valueId(_ property: String, _ name: String, team: String) -> String? {
        let ws = app.workspace
        let n = name.lowercased()
        switch property {
        case "team": return ws.teams.values.first { $0.name.lowercased() == n || $0.key.lowercased() == n }?.id
        case "project": return ws.projects.values.first { $0.name.lowercased() == n }?.id
        case "assignee": return ws.users.values.first { $0.name.lowercased() == n }?.id
        default: return ws.labels.values.first { $0.name.lowercased() == n && ($0.teamId == nil || $0.teamId == team) }?.id
        }
    }

    private func readout(_ issue: String) -> String {
        let model = TriageSuggestionsModel.shared
        guard let s = model.byIssue[issue] else { return model.errors[issue].map { "error \($0)" } ?? "none" }
        let run = s.run.map { "run=\($0.status.rawValue)/\($0.trigger) log=\($0.log.count)" } ?? "run=none"
        let chips = s.suggestions.map { "\($0.kind.rawValue):\(TriageSuggestionRules.title($0)):\($0.state.rawValue)" }.joined(separator: ", ")
        let pane: String
        switch model.pane(app, issue: issue) {
        case .hidden: pane = "hidden"
        case .waiting: pane = "waiting"
        case .notLooked: pane = "not-looked(Find suggestions)"
        case .processing(let l): pane = "processing(\(l.count) lines)"
        case .ready(let c): pane = "ready(\(c.count) chips)"
        case .empty: pane = "empty"
        case .failed(let m): pane = "failed(\(m))"
        }
        let polls = TriageSuggestionRules.shouldPoll(model.pane(app, issue: issue))
        return "enabled=\(s.enabled) expected=\(s.runExpected) pane=\(pane) polls=\(polls) fetches=\(model.fetches[issue, default: 0]) \(run) reasoning=\(s.run?.reasoning ?? "-") chips=[\(chips)] last-log=\(s.run?.log.last ?? "-")"
    }
}

