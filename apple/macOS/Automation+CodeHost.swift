#if DEBUG
import Foundation
import TangentKit

/// Pull request extras and code-host settings, through the same calls the views make. One
/// verb, `pr <sub> <args>`:
///
///     pr list <ISSUE-ID>                        the PR and commit rows as shown: title [subtitle] state, link,
///                                               reviewers (login:state, team marked), previews, checks
///     pr accept|dismiss <ISSUE-ID>|<title>      a suggested match's Link / Dismiss buttons
///     pr branch-rules <KEY>                     the team's target-branch rules
///     pr branch-rule <KEY> <pattern> <stage> none|team|<status name>
///     pr branch-rule-add <KEY> <pattern>        the "Add a branch" field
///     pr branch-rule-remove <KEY> <pattern>
///     pr settings                               loads and prints the workspace linking options
///     pr settings-set key=value …               auto_link=true|false auto_create=<KEY>|off merge_label=<text> repos=<a/b,c/d>
///                                               (saved like the section's Save button)
extension Automation {
    func codeHostVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "pr" else { return nil }
        let ws = app.workspace
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: pr <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""

        func issue(_ ident: String) -> String? {
            ws.issues.values.first { ws.identifier($0).lowercased() == ident.trimmingCharacters(in: .whitespaces).lowercased() }?.id
        }
        func describe(_ a: Attachment) -> String {
            var parts = ["\(a.kind.rawValue) \(a.title ?? "-") [\(AttachmentRow.subtitle(a, channelNames: app.slackChannelNames) ?? "-")]"]
            if a.kind == .pullRequest {
                parts.append("state=\(a.prState ?? "-") (\(PRState.title(a.prState)))")
                parts.append("link=\(a.prLink?.rawValue ?? "-")")
                let r = a.reviewers.map { "\($0.isTeam ? "team:" : "")\($0.login):\($0.state.rawValue)" }
                if !r.isEmpty { parts.append("reviewers=" + r.joined(separator: ",")) }
                let p = a.previews().map { "\($0.label)(\($0.provider))" }
                if !p.isEmpty { parts.append("previews=" + p.joined(separator: ",")) }
                if let c = a.checks { parts.append("checks=\(c)") }
                if a.mergedByQueue { parts.append("merged-by-queue") }
            } else if a.kind == .commit {
                parts.append("link=\(a.prLink?.rawValue ?? "-")")
            }
            return parts.joined(separator: " ")
        }
        func team(_ key: String) -> Team? { ws.team(forKey: key) }

        switch sub {
        case "list":
            guard let id = issue(rest) else { return "error unknown issue" }
            let items = ws.visibleAttachments(for: id).filter { $0.kind == .pullRequest || $0.kind == .commit }
            return items.isEmpty ? "none" : items.map(describe).joined(separator: " | ")
        case "accept", "dismiss":
            let f = rest.components(separatedBy: "|")
            guard f.count == 2, let id = issue(f[0]) else { return "error usage: pr \(sub) <ISSUE-ID>|<title>" }
            guard let a = ws.attachments(for: id).first(where: { ($0.title ?? "").lowercased() == f[1].lowercased() && $0.isSuggestion }) else { return "error no suggestion '\(f[1])'" }
            if sub == "accept" { ws.acceptSuggestion(a.id) } else { ws.dismissSuggestion(a.id) }
            return "ok"
        case "branch-rules":
            guard let t = team(rest) else { return "error unknown team" }
            return t.prBranchRules.map { r in
                let s = Team.prStages.compactMap { stage -> String? in
                    guard let v = r.states[stage] else { return nil }
                    return "\(stage)=\(v.flatMap { ws.states[$0]?.name } ?? "none")"
                }
                return "\(r.pattern): " + (s.isEmpty ? "-" : s.joined(separator: ","))
            }.joined(separator: " | ").orIfEmpty("none")
        case "branch-rule":
            let p = rest.split(separator: " ", maxSplits: 3).map(String.init)
            guard p.count == 4, let t = team(p[0]), Team.prStages.contains(p[2]) else { return "error usage: pr branch-rule <KEY> <pattern> <stage> none|team|<status>" }
            guard PRBranchRule(pattern: p[1]).isValid else { return "error invalid pattern" }
            switch p[3].lowercased() {
            case "none": ws.setPRBranchRule(team: t.id, pattern: p[1], stage: p[2], stateId: nil)
            case "team": ws.setPRBranchRule(team: t.id, pattern: p[1], stage: p[2], stateId: nil, useTeamRule: true)
            default:
                guard let st = ws.workflowStates(t.id).first(where: { $0.name.lowercased() == p[3].lowercased() }) else { return "error unknown status" }
                ws.setPRBranchRule(team: t.id, pattern: p[1], stage: p[2], stateId: st.id)
            }
            return "ok"
        case "branch-rule-add", "branch-rule-remove":
            let p = rest.split(separator: " ", maxSplits: 1).map(String.init)
            guard p.count == 2, let t = team(p[0]) else { return "error usage: pr \(sub) <KEY> <pattern>" }
            if sub == "branch-rule-remove" { ws.removePRBranchRule(team: t.id, pattern: p[1]); return "ok" }
            guard PRBranchRule(pattern: p[1]).isValid else { return "error invalid pattern" }
            ws.setPRBranchRules(team: t.id, t.prBranchRules + [PRBranchRule(pattern: p[1])])
            return "ok"
        case "settings":
            await CodeHostUI.shared.load(app)
            guard let s = CodeHostUI.shared.settings else { return "error not loaded" }
            return "auto_link=\(s.autoLink) auto_create=\(s.autoCreateTeamId.flatMap { ws.teams[$0]?.key } ?? "off") merge_label=\(s.mergeLabel) repos=\(s.automationRepos.joined(separator: ",").orIfEmpty("-")) editable=\(s.editable)"
        case "settings-set":
            if CodeHostUI.shared.settings == nil { await CodeHostUI.shared.load(app) }
            guard var s = CodeHostUI.shared.settings else { return "error not loaded" }
            for pair in rest.split(separator: " ") {
                let kv = pair.split(separator: "=", maxSplits: 1).map(String.init)
                guard kv.count == 2 else { return "error bad pair '\(pair)'" }
                switch kv[0] {
                case "auto_link": s.autoLink = kv[1] == "true"
                case "auto_create": s.autoCreateTeamId = kv[1] == "off" ? nil : team(kv[1])?.id
                case "merge_label": s.mergeLabel = kv[1]
                case "repos": s.automationRepos = CodeHostSettings.repos(from: kv[1])
                default: return "error unknown key '\(kv[0])'"
                }
            }
            return await CodeHostUI.shared.save(app, s) ? "ok" : "error \(CodeHostUI.shared.status ?? "")"
        default:
            return "error unknown pr command '\(sub)'"
        }
    }
}
private extension String {
    func orIfEmpty(_ s: String) -> String { isEmpty ? s : self }
}
#endif
