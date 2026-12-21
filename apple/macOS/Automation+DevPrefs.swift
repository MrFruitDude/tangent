#if DEBUG
import Foundation
import TangentKit

/// Developer preferences (wave 19, `git-dev-prefs`), through the same calls the settings and
/// the Work on issue menu make. Nothing here writes the system clipboard (automated runs copy
/// into a `RecordingPasteboard`) or opens a URL (`DevPrefsUI.openExternal` only records it).
///
///     open-in-tool <KEY> prompt|script|<tool name> [skip]   Work on issue › that tool (skip: ⌥ held)
///     devprefs state <KEY>                       status, assignee, branch name, last copied
///     devprefs settings                          my Code & reviews settings
///     devprefs set key=value ...                 Settings › Code & reviews (the same updateSettings calls)
///     devprefs tool-add <name>|<url template>    Coding tools › Add link
///     devprefs branch-format <format>|default    Settings › Integrations › GitHub › Branch format (Save format / a preset)
///     devprefs format-edit [format]              opens the Custom branch format editor with that draft
///     devprefs script-config <absolute path>     where the custom script's file is read from (evidence: a temp dir)
///     devprefs scroll <section id>               a settings section into view (code-start, integrations-github-branch, …)
///     devprefs script on|off                     Coding tools › Custom script
///     devprefs attachments <KEY>                 each attachment as its row reads with my format
///     devprefs pr-click <KEY>                    a click on the issue's pull request row: in-app, or the URL it opens
///     devprefs last                              what was copied, opened and run
extension Automation {
    func devPrefsVerb(_ command: String, _ arg: String) async -> String? {
        switch command {
        case "open-in-tool": return await openInTool(arg)
        case "devprefs": return await devPrefs(arg)
        default: return nil
        }
    }

    private func issue(_ key: String) -> Issue? {
        let ws = app.workspace
        return ws.issues.values.first { ws.identifier($0).lowercased() == key.lowercased() }
    }

    private func pasteboardLine() -> String {
        if let r = app.pasteboard as? RecordingPasteboard { return "pasteboard=recording(\(r.strings.count))" }
        return "pasteboard=system"
    }

    private func openInTool(_ arg: String) async -> String {
        var words = arg.split(separator: " ").map(String.init)
        guard words.count >= 2, let issue = issue(words.removeFirst()) else { return "error usage: open-in-tool <KEY> prompt|script|<tool name> [skip]" }
        let skip = words.last == "skip"
        if skip { words.removeLast() }
        let tool = words.joined(separator: " ")
        app.open(issue.id)
        try? await Task.sleep(for: .milliseconds(100))
        let ws = app.workspace
        let before = ws.states[issue.stateId]?.name ?? "-"
        var out: String
        switch tool.lowercased() {
        case "prompt":
            guard let p = app.copyIssuePrompt(skipStart: skip) else { return "error no issue" }
            out = "copied prompt (\(p.split(separator: "\n").first ?? ""))"
        case "script":
            out = CodingScript.shared.run(app, skipStart: skip)
            if let s = DevPrefsUI.shared.lastScript { out += " argv=\(s.launch.arguments) env=\(s.launch.environment.keys.sorted())" }
        default:
            guard let link = ws.mySettings.codingTools.first(where: { $0.name.lowercased() == tool.lowercased() }) else { return "error no tool named \(tool)" }
            guard let url = app.openIssue(in: link, skipStart: skip) else { return "error the link didn't make a URL" }
            out = "opened \(url.absoluteString)"
        }
        try? await Task.sleep(for: .milliseconds(150))
        let after = ws.issues[issue.id].flatMap { ws.states[$0.stateId]?.name } ?? "-"
        return "ok \(out) status \(before) -> \(after) \(pasteboardLine())"
    }

    private func devPrefs(_ arg: String) async -> String {
        let ws = app.workspace
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: devprefs <sub>" }
        let rest = words.count > 1 ? words[1] : ""
        switch sub {
        case "state":
            guard let i = issue(rest) else { return "error unknown issue" }
            let assignee = i.assigneeId.flatMap { ws.users[$0]?.name } ?? "-"
            return "\(ws.identifier(i))|\(ws.states[i.stateId]?.name ?? "-")|\(assignee)|branch \(ws.branchName(i))|copied \(app.lastCopied ?? "-")|\(pasteboardLine())|probe \(ActivityProbe.log.suffix(6).joined(separator: ", "))|updated \(i.updatedAt.timeIntervalSince1970)"
        case "settings":
            let s = ws.mySettings
            return "format=\(s.gitAttachmentFormat.rawValue) start_on_branch_copy=\(s.startOnBranchCopy) start_on_open_in_tool=\(s.startOnOpenInTool) pr_open_in=\(s.prOpenIn.rawValue) assign_on_start=\(s.assignOnStart) tools=\(s.codingTools.map { "\($0.name)=\($0.url)" }) branch_format=\(ws.info?.gitBranchFormat ?? "default") script=\(CodingScript.shared.enabled ? "on" : "off")"
        case "set":
            var fields: Row = [:]
            for pair in rest.split(separator: " ") {
                let kv = pair.split(separator: "=", maxSplits: 1).map(String.init)
                guard kv.count == 2 else { return "error usage: devprefs set key=value" }
                fields[kv[0]] = kv[1] == "true" ? .bool(true) : kv[1] == "false" ? .bool(false) : .string(kv[1])
            }
            ws.updateSettings(fields)
            try? await Task.sleep(for: .milliseconds(300))
            return await devPrefs("settings")
        case "tool-add":
            let parts = rest.split(separator: "|", maxSplits: 1).map(String.init)
            guard parts.count == 2 else { return "error usage: devprefs tool-add <name>|<url>" }
            if let p = ToolTemplate.linkProblem(name: parts[0], url: parts[1]) { return "error \(p)" }
            ws.updateSettings(["coding_tools": .array((ws.mySettings.codingTools + [CodingToolLink(name: parts[0], url: parts[1])]).map(\.json))])
            try? await Task.sleep(for: .milliseconds(300))
            return await devPrefs("settings")
        case "branch-format":
            let format: String? = rest == "default" ? nil : rest
            if let e = await BranchFormatUI.shared.save(app, format) { return "error \(e)" }
            for _ in 0..<20 where ws.info?.gitBranchFormat != format { try? await Task.sleep(for: .milliseconds(100)) }
            return "ok branch_format=\(ws.info?.gitBranchFormat ?? "default")"
        case "format-edit":
            if app.destination != .settings(.integrations) {
                app.go(.settings(.integrations))
                try? await Task.sleep(for: .milliseconds(900))
            }
            BranchFormatUI.shared.open(ws)
            if !rest.isEmpty { BranchFormatUI.shared.draft = rest }
            try? await Task.sleep(for: .milliseconds(200))
            app.settingsScrollTarget = "integrations-github-branch"
            return "ok draft=\(BranchFormatUI.shared.draft) problem=\(BranchFormat.problem(BranchFormatUI.shared.draft) ?? "-")"
        case "scroll":
            // A settings section into view: code-pull-requests, code-tools, code-attachments, code-start, integrations-github-branch.
            app.settingsScrollTarget = rest
            return "ok"
        case "script-config":
            guard rest.hasPrefix("/") else { return "error usage: devprefs script-config <absolute path>" }
            CodingScript.shared.configPath = rest
            _ = CodingScript.shared.load()
            return "ok config=\(rest) problem=\(CodingScript.shared.problem ?? "-")"
        case "script":
            CodingScript.shared.setEnabled(rest == "on")
            return "ok script=\(CodingScript.shared.enabled ? "on" : "off") problem=\(CodingScript.shared.problem ?? "-")"
        case "attachments":
            guard let i = issue(rest) else { return "error unknown issue" }
            let f = ws.mySettings.gitAttachmentFormat
            let rows = ws.visibleAttachments(for: i.id).map { "\($0.title ?? "-") · \(AttachmentRow.subtitle($0, channelNames: app.slackChannelNames, format: f) ?? "-")" }
            return rows.isEmpty ? "none" : rows.joined(separator: " | ")
        case "pr-click":
            guard let i = issue(rest), let a = ws.visibleAttachments(for: i.id).first(where: { $0.kind == .pullRequest }) else { return "error no pull request on \(rest)" }
            await GitHubUI.shared.load(app)
            let inApp = a.prRepo.map { GitHubUI.shared.state?.codeAccess($0) ?? false } ?? false
            if let url = app.pullRequestDestination(a, inAppAvailable: inApp) {
                DevPrefsUI.shared.openExternal(url)
                return "ok opens \(url.absoluteString) (pr_open_in=\(ws.mySettings.prOpenIn.rawValue), recorded, not opened)"
            }
            app.open(i.id)
            if let ref = PRRef(attachment: a) { await PRDetailUI.shared.open(ref, app) }
            return "ok in-app \(PRDetailUI.shared.detail?.title ?? PRDetailUI.shared.status ?? "")"
        case "last":
            let r = app.pasteboard as? RecordingPasteboard
            return "copied=\(r?.strings.count ?? -1) last_copied=\((r?.last ?? "-").split(separator: "\n").first ?? "") opened=\(DevPrefsUI.shared.lastOpened?.absoluteString ?? "-") script=\(DevPrefsUI.shared.lastScript?.result ?? "-")"
        default:
            return "error devprefs state|settings|set|tool-add|branch-format|format-edit|script-config|script|attachments|pr-click|last"
        }
    }
}
#endif
