#if DEBUG
import Foundation
import TangentKit

/// Guided reviews and agent coding-session review (AgentReviewViews.swift), through the same
/// calls the buttons, switches and menus make. One verb, `areview <sub> <args>`:
///
///     areview settings                       the workspace's review settings as the app has them
///     areview set key=value …                Settings › Integrations › GitHub › Pull requests / Coding sessions
///                                            (guides_enabled, guide_model, require_signed_commits)
///     areview guide [refresh]                the Guide tab's load (or its Rewrite button); `prview tab guide` shows it
///     areview guide-state                    sections with their files (category, folded, preview, reviewed), hidden, progress
///     areview display open|close             the Guide's Display button
///     areview display minimize-tests|hide-generated|hide-reviewed on|off
///     areview display test-files preview|source
///     areview reviewed <path> on|off         a file's Reviewed check
///     areview fold <path>                    a file header's chevron in the Guide
///     areview source <path>                  a test preview's Show source
///     areview section <n>                    a section in the Guide's outline
///     areview tests <path>                   what the test preview lists for a file
///     areview key [create|remove]            Settings › Code & reviews › Commit signing
///     areview live <session id>              poll a session's live diff once, as the card does; its state
///     areview live-newest                    the same for the open issue's newest session
///     areview live-state <session id>        the card's state as it is, without polling: its own poll count
///     areview live-state-newest              the same for the open issue's newest session
///     areview live-open <session id>         the card's Changes row (opens or closes the diff)
///     areview live-open-newest               open the Changes row of the open issue's newest session
///     areview live-sessions <TNG-n>          the issue's sessions
///     areview conflicts                      the header's Resolve conflicts: the agent chat draft
extension Automation {
    func agentReviewVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "areview" else { return nil }
        let ui = AgentReviewUI.shared
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: areview <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""
        func settle() async { try? await Task.sleep(for: .milliseconds(250)) }
        func onOff(_ s: String) -> Bool? { s == "on" ? true : s == "off" ? false : nil }

        switch sub {
        case "settings":
            await ui.loadSettings(app)
            guard let s = ui.settings else { return "error \(ui.settingsStatus ?? "not loaded")" }
            return "guides_enabled=\(s.guidesEnabled) guide_model=\(s.guideModel ?? "workspace") require_signed_commits=\(s.requireSignedCommits) models=\(ui.models.map(\.id).joined(separator: ","))"
        case "set":
            let words = rest.split(separator: " ").map { $0.split(separator: "=", maxSplits: 1).map(String.init) }
            guard words.allSatisfy({ $0.count == 2 }), let change = CodeReviewSettingsChange(words: words.map { ($0[0], $0[1]) }) else { return "error key=value (guides_enabled, guide_model, require_signed_commits)" }
            if let e = await ui.updateSettings(app, change) { return "error \(e)" }
            let s = ui.settings!
            return "ok guides_enabled=\(s.guidesEnabled) guide_model=\(s.guideModel ?? "workspace") require_signed_commits=\(s.requireSignedCommits)"
        case "guide":
            guard let r = PRDetailUI.shared.ref else { return "error open a pull request first (prview open)" }
            await DiffViewerUI.shared.open(r, app)
            await ui.loadGuide(r, app, refresh: rest == "refresh")
            guard let g = ui.guide else { return "error \(ui.guideStatus ?? "no guide")" }
            if !g.enabled { return "ok enabled=false" }
            return "ok enabled=true model=\(g.model ?? "-") head=\(g.headSha?.prefix(7) ?? "-") sections=[\(g.sections.map { "\($0.kind):\($0.title)(\($0.files.joined(separator: ",")))" }.joined(separator: " | "))] reviewed=\(g.reviewed)"
        case "guide-state":
            guard let g = ui.guide else { return "error no guide loaded" }
            let l = ui.layout
            let sections = l.map { s in "\(s.section.id) \(s.section.kind) \"\(s.section.title)\": " + s.rows.map { "\($0.path)[\($0.category.rawValue)\($0.collapsed ? ",folded" : "")\($0.testPreview ? ",preview" : "")\($0.reviewed ? ",reviewed" : "")]" }.joined(separator: " ") + (s.hidden > 0 ? " +\(s.hidden) hidden" : "") }
            let d = ui.display
            return "display=minimize_tests:\(d.minimizeTests),test_files:\(d.testFiles.rawValue),hide_generated:\(d.hideGenerated),hide_reviewed:\(d.hideReviewed) panel=\(ui.displayOpen) hidden=\(GuideLayout.hiddenText(l) ?? "none") progress=\"\(GuideLayout.progress(g, reviewed: ui.reviewed))\" tab=\(PRDetailUI.shared.tab)\n" + sections.joined(separator: "\n")
        case "display":
            let p = rest.split(separator: " ").map(String.init)
            switch (p.first, p.count > 1 ? p[1] : nil) {
            case ("open", _): ui.displayOpen = true
            case ("close", _): ui.displayOpen = false
            case ("minimize-tests", let v?): guard let b = onOff(v) else { return "error on|off" }; ui.display.minimizeTests = b
            case ("hide-generated", let v?): guard let b = onOff(v) else { return "error on|off" }; ui.display.hideGenerated = b
            case ("hide-reviewed", let v?): guard let b = onOff(v) else { return "error on|off" }; ui.display.hideReviewed = b
            case ("test-files", let v?): guard let m = GuideTestFiles(rawValue: v) else { return "error preview|source" }; ui.display.testFiles = m
            default: return "error usage: areview display open|close|minimize-tests|hide-generated|hide-reviewed on|off|test-files preview|source"
            }
            await settle()
            return "ok"
        case "reviewed":
            let p = rest.split(separator: " ").map(String.init)
            guard p.count == 2, let on = onOff(p[1]), let r = PRDetailUI.shared.ref else { return "error usage: areview reviewed <path> on|off" }
            if let e = await ui.setReviewed(app, ref: r, path: p[0], on) { return "error \(e)" }
            return "ok reviewed=\(ui.reviewed.sorted())"
        case "fold":
            guard let row = ui.layout.flatMap(\.rows).first(where: { $0.path == rest }) else { return "error no file \(rest) in the guide" }
            ui.toggleFold(row)
            await settle()
            return "ok folded=\(ui.layout.flatMap(\.rows).first { $0.path == rest }?.collapsed ?? false)"
        case "source":
            ui.sourceShown.insert(rest)
            return "ok"
        case "section":
            guard let n = Int(rest), let g = ui.guide, n >= 1, n <= g.sections.count else { return "error section number" }
            ui.currentSection = g.sections[n - 1].id
            ui.scrollTarget = "section:\(g.sections[n - 1].id)"
            await settle()
            return "ok \(g.sections[n - 1].title)"
        case "tests":
            guard let f = DiffViewerUI.shared.files.first(where: { $0.path == rest }) else { return "error no file \(rest)" }
            return "ok \(TestPreview.cases(in: f))"
        case "key":
            switch rest {
            case "create": await ui.createKey(app)
            case "remove": await ui.removeKey(app)
            default: await ui.loadKey(app)
            }
            return ui.key.map { "key=\($0.publicKey.prefix(40))… fingerprint=\($0.fingerprint) status=\(ui.keyStatus ?? "-")" } ?? "key=none status=\(ui.keyStatus ?? "-")"
        case "live", "live-newest":
            var id = rest
            if sub == "live-newest" {
                guard let i = app.openIssueId, let s = app.workspace.agentSessions(issue: i).last else { return "error open an issue with a session" }
                id = s.id
            }
            let rest = id
            let changed = await ui.pollLive(app, session: rest)
            guard let s = ui.live[rest] else { return "error \(ui.liveStatus[rest] ?? "no diff")" }
            return "revision=\(s.revision) changed=\(changed) refreshes=\(s.refreshes) working=\(s.working) summary=\"\(s.summary)\" files=\(s.files.map(\.path)) uncommitted=\(s.uncommitted.sorted()) commits=\(s.commits.map { "\($0.short):\($0.message):verified=\($0.verified)" }) branch=\(s.branch ?? "-") refusal=\(s.refusal ?? "-") signing=\(s.signing.map { "required:\($0.required),can_commit:\($0.canCommit),person:\($0.person ?? "-")" } ?? "-") open=\(ui.liveOpen.contains(rest))"
        case "live-state", "live-state-newest":
            var id = rest
            if sub == "live-state-newest" {
                guard let i = app.openIssueId, let s = app.workspace.agentSessions(issue: i).last else { return "error open an issue with a session" }
                id = s.id
            }
            let status = app.workspace.agentSessions.first { $0.id == id }?.status.rawValue ?? "-"
            guard let s = ui.live[id] else { return "error the card hasn't read session \(id) yet (card_polls=\(ui.cardPolls[id] ?? 0))" }
            return "revision=\(s.revision) refreshes=\(s.refreshes) card_polls=\(ui.cardPolls[id] ?? 0) working=\(s.working) session=\(status) summary=\"\(s.summary)\" files=\(s.files.map(\.path)) uncommitted=\(s.uncommitted.sorted())"
        case "live-open-newest":
            guard let i = app.openIssueId, let s = app.workspace.agentSessions(issue: i).last else { return "error open an issue with a session" }
            ui.liveOpen.insert(s.id)
            await settle()
            return "ok open=true session=\(s.id)"
        case "live-open":
            if ui.liveOpen.contains(rest) { ui.liveOpen.remove(rest) } else { ui.liveOpen.insert(rest) }
            await settle()
            return "ok open=\(ui.liveOpen.contains(rest))"
        case "live-sessions":
            let ws = app.workspace
            guard let issue = ws.issues.values.first(where: { ws.identifier($0) == rest }) else { return "error no issue \(rest)" }
            return ws.agentSessions(issue: issue.id).map { "\($0.id) \($0.status.rawValue)" }.joined(separator: "\n")
        case "conflicts":
            guard let d = PRDetailUI.shared.detail else { return "error open a pull request first" }
            guard ConflictDraft.shows(d) else { return "error no Resolve conflicts button: merge state \(d.merge.state)" }
            guard let text = await ui.resolveConflicts(app) else { return "error \(ui.conflictStatus ?? "")" }
            await settle()
            let chat = AgentChatModel.shared
            return "ok chat_open=\(chat.open) draft_matches=\(chat.draft == text) sent=\(chat.sending)\n\(text)"
        default:
            return "error unknown areview command \(sub)"
        }
    }
}
#endif
