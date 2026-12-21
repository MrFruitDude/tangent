#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Wave 31 `ai-agents` verbs, through the same calls the menus, fields and buttons make.
/// Nothing here opens another app: built-in tools only record the link or write the
/// `.command` file (`TerminalLauncher`, automated runs never open it).
///
///     ai tool <KEY> cursor|claude_code|codex [skip]   Work on issue › Open in <tool> (ISS-39)
///     ai tool-last <KEY>                              the Work on issue click / ⌘⌥.
///     ai builtin <tool> on|off                        Settings › Code & reviews › the tool's switch
///     ai prompt <template>|reset                      Settings › Code & reviews › Prompt (\n for new lines)
///     ai terminal default|ghostty|warp|iterm          Settings › Code & reviews › Terminal
///     ai workdir <absolute path>|none                 Settings › Code & reviews › Folder
///     ai prompt-of <KEY>                              the prompt the tools get for the issue
///     ai filter-open                                  the filter menu's "Filter with AI…" (opens the bar)
///     ai filter <text>                                type into the AI filter bar and press Return (VIEW-38)
///     ai filter-state                                 the bar's note or error, and the view's filter
///     ai summaries <TEAM KEY> on|off                  team settings › Resolved thread summaries (ISS-30)
///     ai team-settings <TEAM KEY>                     a team's settings, scrolled to Discussions
///     ai thread <KEY>                                 per thread: resolved, summary status and text
///     ai expand <KEY>                                 unfold the issue's resolved threads
///     ai caption <KEY> <absolute video path>          upload a video into the issue's description as the
///                                                     editor does, then wait for its captions (EDIT-26)
///     ai captions <KEY>                               the issue's caption rows and what the player shows
///     ai resolve <KEY>                                Resolve on the issue's first open thread (its last reply the answer)
///     ai thread-wait <KEY>                            wait until its resolved threads' summaries are written
///     ai search <text>                                the Search page with <text>: hits with snippet source
extension Automation {
    func aiAgentsVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "ai" else { return nil }
        let ws = app.workspace
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return nil }  // Bare ai opens Settings via aiGatewayVerb.
        let rest = words.count > 1 ? words[1] : ""
        func issue(_ key: String) -> Issue? { ws.issues.values.first { ws.identifier($0).lowercased() == key.lowercased() } }
        func team(_ key: String) -> Team? { ws.teams.values.first { $0.key.lowercased() == key.lowercased() } }
        func settle(_ ms: Int = 600) async { try? await Task.sleep(for: .milliseconds(ms)) }
        func status(_ i: Issue) -> String { ws.issues[i.id].flatMap { ws.states[$0.stateId]?.name } ?? "-" }

        switch sub {
        case "tool":
            var p = rest.split(separator: " ").map(String.init)
            guard p.count >= 2, let i = issue(p.removeFirst()), let tool = BuiltinCodingTool(rawValue: p.removeFirst()) else { return "error usage: ai tool <KEY> cursor|claude_code|codex [skip]" }
            let skip = p.first == "skip"
            app.open(i.id)
            await settle(150)
            let before = status(i)
            guard let launch = app.openIssue(inBuiltin: tool, skipStart: skip) else { return "error nothing to open" }
            await settle(300)
            var out = "ok status \(before) -> \(status(i)) "
            switch launch {
            case .url(let u): out += "opened-url \(u.absoluteString) (recorded=\(DevPrefsUI.shared.lastOpened == u))"
            case .terminal(let t):
                let r = TerminalLauncher.last
                out += "terminal=\(t.terminal.rawValue) app=\(r?.app?.path ?? "system default") file=\(r?.file.path ?? "-") opened=\(r?.opened ?? false) problem=\(r?.problem ?? "-") command=\(t.command.replacingOccurrences(of: "\n", with: "\\n"))"
            }
            return out
        case "tool-last":
            guard let i = issue(rest) else { return "error unknown issue" }
            app.open(i.id)
            await settle(150)
            _ = KeyMonitor.handle(key: ".", keyCode: 47, modifiers: [.command, .option], app)
            await settle(200)
            return "ok last=\(DevPrefsUI.shared.lastTool ?? "-") \(DevPrefsUI.shared.lastBuiltin?.summary.prefix(160) ?? "-")"
        case "builtin":
            let p = rest.split(separator: " ").map(String.init)
            guard p.count == 2, let tool = BuiltinCodingTool(rawValue: p[0]) else { return "error usage: ai builtin <tool> on|off" }
            ws.setBuiltinTool(tool, on: p[1] == "on")
            await settle()
            return "ok builtin=\(ws.mySettings.codingBuiltin) error=\(ws.lastError ?? "-")"
        case "prompt":
            let value: JSON = rest == "reset" ? .null : .string(rest.replacingOccurrences(of: "\\n", with: "\n"))
            if case .string(let s) = value, let p = PromptTemplate.problem(s) { return "error \(p)" }
            ws.updateSettings(["coding_prompt": value])
            await settle()
            return "ok prompt=\(ws.mySettings.codingPrompt?.replacingOccurrences(of: "\n", with: "\\n") ?? "default") error=\(ws.lastError ?? "-")"
        case "terminal":
            ws.updateSettings(["coding_terminal": .string(rest)])
            await settle()
            return "ok terminal=\(ws.mySettings.codingTerminal) error=\(ws.lastError ?? "-")"
        case "workdir":
            DevPrefsUI.shared.terminalWorkDir = rest == "none" ? nil : rest
            return "ok workdir=\(DevPrefsUI.shared.terminalWorkDir ?? "home")"
        case "prompt-of":
            guard let i = issue(rest) else { return "error unknown issue" }
            return ws.issuePrompt(i, url: ws.issueWebURL(i, server: app.sync.config?.url)).replacingOccurrences(of: "\n", with: "\\n")
        case "filter-open":
            app.filterPanelOpen = false
            AIFilterUI.shared.show(app)
            await settle(200)
            return "ok open=\(AIFilterUI.shared.open)"
        case "filter":
            let ui = AIFilterUI.shared
            ui.show(app)
            ui.text = rest
            await ui.run(app)
            await settle(300)
            return "ok note=\(ui.note ?? "-") error=\(ui.error ?? "-") filter=\(String(data: (try? JSONEncoder().encode(app.viewFilter)) ?? Data(), encoding: .utf8) ?? "-") visible=\(app.visibleIssueIds.count)"
        case "filter-state":
            let ui = AIFilterUI.shared
            return "open=\(ui.open) note=\(ui.note ?? "-") error=\(ui.error ?? "-") dropped=\(ui.last?.dropped.map(\.reason) ?? []) visible=\(app.visibleIssueIds.map { id in ws.issues[id].map { ws.identifier($0) } ?? id })"
        case "summaries":
            let p = rest.split(separator: " ").map(String.init)
            guard p.count == 2, let t = team(p[0]) else { return "error usage: ai summaries <TEAM> on|off" }
            ws.setResolvedThreadSummaries(team: t.id, p[1] == "on")
            await settle()
            return "ok resolved_thread_summaries=\(ws.teams[t.id]?.resolvedThreadSummaries ?? false) error=\(ws.lastError ?? "-")"
        case "team-settings":
            guard let t = team(rest) else { return "error unknown team" }
            app.go(.settings(.team(t.id)))
            await settle(400)
            app.settingsScrollTarget = "thread-summaries"
            await settle(300)
            return "ok"
        case "thread":
            guard let i = issue(rest) else { return "error unknown issue" }
            let roots = ws.comments.values.filter { $0.issueId == i.id && $0.parentId == nil }.sorted { $0.createdAt < $1.createdAt }
            return roots.map { c in "\(c.body.prefix(40))|resolved=\(c.isResolved)|summary=\(c.threadSummary.map { "\($0.status.rawValue):\($0.line)" } ?? "-")" }.joined(separator: " ;; ").ifEmpty("none")
        case "expand":
            guard let i = issue(rest) else { return "error unknown issue" }
            for c in ws.comments.values where c.issueId == i.id && c.parentId == nil && c.isResolved { app.expandedResolved.insert(c.id) }
            return "ok"
        case "caption":
            let p = rest.split(separator: " ", maxSplits: 1).map(String.init)
            guard p.count == 2, let i = issue(p[0]), p[1].hasPrefix("/") else { return "error usage: ai caption <KEY> <absolute video path>" }
            let url = URL(fileURLWithPath: p[1])
            guard let data = try? Data(contentsOf: url) else { return "error can't read \(p[1])" }
            let type = url.pathExtension.lowercased() == "mov" ? "video/quicktime" : "video/mp4"
            // The editor's upload path (MarkdownEditorController.uploader), then the Markdown it inserts.
            guard let uploader = MarkdownEditorController.uploader, let file = try? await uploader(data, url.lastPathComponent, type) else { return "error upload failed" }
            let current = ws.issues[i.id]?.description ?? ""
            ws.updateIssues([i.id], ["description": .string(current + (current.isEmpty ? "" : "\n\n") + "![\(url.lastPathComponent)](\(file.url))")])
            var line = "-"
            for _ in 0..<240 {
                try? await Task.sleep(for: .milliseconds(500))
                line = VideoCaptions.shared.status[file.id] ?? "-"
                if line.hasPrefix("captioned") || line.hasPrefix("failed") || line.hasPrefix("no speech") { break }
            }
            for _ in 0..<20 where ws.captions(forFileURL: "/api/files/\(file.id)") == nil { try? await Task.sleep(for: .milliseconds(250)) }
            return "ok file=\(file.id) status=\(line) synced=\(ws.captions(forFileURL: "/api/files/\(file.id)") != nil) text=\(ws.captions(forFileURL: "/api/files/\(file.id)")?.text.replacingOccurrences(of: "\n", with: " / ") ?? "-")"
        case "captions":
            guard let i = issue(rest) else { return "error unknown issue" }
            let rows = ws.mediaCaptions.values.filter { $0.issueId == i.id }
            let window = NSApp.windows.filter { $0.isVisible && $0.contentView != nil }.max { $0.frame.width * $0.frame.height < $1.frame.width * $1.frame.height }
            let showing = window?.contentView.flatMap(CaptionOverlay.showing)
            return rows.map { "\($0.id)|\($0.language)|cues=\($0.cues.count)|vtt=\($0.vttFileId ?? "-")|\($0.text.replacingOccurrences(of: "\n", with: " / "))" }.joined(separator: " ;; ").ifEmpty("none") + " | player shows: \(showing ?? "no player") | caption_observers=\(CaptionOverlay.observerCount)"
        case "resolve":
            // The thread card's Resolve button on the issue's first open thread.
            guard let i = issue(rest), let root = ws.comments.values.filter({ $0.issueId == i.id && $0.parentId == nil && !$0.isResolved }).min(by: { $0.createdAt < $1.createdAt }) else { return "error no open thread" }
            ws.resolveThread(root.id, answer: ws.replies(to: root.id).last?.id)
            await settle(800)
            return "ok resolved=\(ws.comments[root.id]?.isResolved ?? false) summary=\(ws.comments[root.id]?.threadSummary?.status.rawValue ?? "-") error=\(ws.lastError ?? "-")"
        case "thread-wait":
            guard let i = issue(rest) else { return "error unknown issue" }
            for _ in 0..<60 {
                let roots = ws.comments.values.filter { $0.issueId == i.id && $0.parentId == nil && $0.isResolved }
                if !roots.isEmpty, roots.allSatisfy({ $0.threadSummary.map { $0.status != .pending } ?? true }) { break }
                try? await Task.sleep(for: .milliseconds(250))
            }
            return "ok"
        case "search":
            app.go(.search)
            app.searchQuery = rest
            await settle(500)
            let r = ws.searchIssues(rest)
            return r.hits.map { "\(ws.identifier($0.issue))|\($0.snippet.map { "\($0.source.rawValue): \($0.text)" } ?? "-")" }.joined(separator: " ;; ").ifEmpty("none")
        default:
            return "error unknown ai verb \(sub)"
        }
    }
}

private extension String {
    func ifEmpty(_ s: String) -> String { isEmpty ? s : self }
}
#endif
