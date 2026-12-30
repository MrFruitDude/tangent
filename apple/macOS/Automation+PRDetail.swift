#if DEBUG
import AppKit
import Foundation
import TangentKit

/// The pull request view (PRDetailViews.swift), through the same calls its buttons make. One
/// verb, `prview <sub> <args>`:
///
///     prview open <owner/name#n>|<github url>    opens the view
///     prview open-issue <ISSUE-ID>                a click on the issue's pull request row (needs code access)
///     prview state                                what the view shows: entries, threads, checks, merge, labels, stack, risk
///     prview comment <text>                       the comment field's send
///     prview reply <thread id> <text>             a thread's reply field
///     prview thread <path>:<line> <text>          a new thread on a line (the call the line composer makes)
///     prview tab overview|timeline|guide|changes                 the header's tabs (Changes loads the diff)
///     prview line <path>:<line>[:LEFT|RIGHT]     a click on that diff line (a side picks a removed line): opens the comment box
///     prview line-type <text> | line-submit       types into that box / its Comment button
///     prview react <comment id> comment|review_comment <+1|heart|…>   a reaction chip / the emoji picker (mine: removes it)
///     prview diff-rows                            the Changes tab's rows: kind, and whether a click comments
///     prview review-open approve|request_changes|comment   the Review menu (opens the composer)
///     prview review <approve|request_changes|comment> [text]   the composer's Submit review
///     prview merge [method]                       the Merge / Bypass and merge button (a blocked PR shows the confirm)
///     prview bypass                               the confirm's "Confirm bypass and merge"
///     prview labels-open                          the Labels section's +
///     prview label <name>                         toggles a label (the ••• › Labels menu and the picker)
///     prview stack <number>                       a stack member's chip
///     prview back | close
///     prview method squash|merge|rebase|ask       Settings › Preferences › Merge method
///     prview scroll top|activity|bottom|<points>
extension Automation {
    func prDetailVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "prview" else { return nil }
        let ui = PRDetailUI.shared
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: prview <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""
        func done(_ r: String?) async -> String {
            try? await Task.sleep(for: .milliseconds(150))
            return r.map { "error \($0)" } ?? "ok \(ui.status ?? "")"
        }

        switch sub {
        case "open":
            guard let ref = PRRef(rest) else { return "error usage: prview open owner/name#n" }
            await ui.open(ref, app)
            return ui.detail == nil ? "error \(ui.status ?? "not loaded")" : "ok \(ref) \(ui.detail?.title ?? "")"
        case "playback":
            return "playback=\(PRDetailUI.playbackSeconds)"
        case "verification":
            guard let d = ui.detail else { return "error no pull request" }
            let sessions = ReviewEvidence.sessions(app.workspace.agentSessions, for: d.ref)
            let files = ui.reviewFiles(d, sessions, app)
            if rest == "open" || rest == "close" { ui.evidenceOpen = rest == "open" }
            return "open=\(ui.evidenceOpen) sessions=\(sessions.count) files=\(files.map(\.label))"
        case "open-issue":
            let ws = app.workspace
            guard let id = ws.issues.values.first(where: { ws.identifier($0).lowercased() == rest.lowercased() })?.id else { return "error unknown issue" }
            guard let a = ws.visibleAttachments(for: id).first(where: { $0.kind == .pullRequest }) else { return "error no pull request on \(rest)" }
            await GitHubUI.shared.load(app)
            guard let repo = a.prRepo, GitHubUI.shared.state?.codeAccess(repo) == true, let ref = PRRef(attachment: a) else { return "error code access is off: the row opens GitHub" }
            app.open(id)
            await ui.open(ref, app)
            return ui.detail == nil ? "error \(ui.status ?? "not loaded")" : "ok \(ref) \(ui.detail?.title ?? "")"
        case "state":
            guard let d = ui.detail else { return "error \(ui.status ?? "no pull request open")" }
            let entries = d.activity.map { e -> String in
                let p = e.parsed
                var s = "\(e.kind):\(e.id):\(e.author.login)"
                if let st = e.state { s += ":\(st)" }
                if e.hidden { s += "(hidden)" }
                if let a = p.onBehalfOf { s += "[\(a.name)\(a.model.map { "/\($0)" } ?? "")]" }
                if !e.reactions.isEmpty { s += "{\(e.reactions.sorted { $0.key < $1.key }.map { "\($0.key)=\($0.value)" }.joined(separator: ","))}" }
                let mine = ui.myReactions(kind: "comment", commentId: e.id, server: e.myReactions)
                if e.kind == "comment", !mine.isEmpty { s += " mine=\(mine.sorted().joined(separator: ","))" }
                if !e.threads.isEmpty { s += " threads=\(e.threads.map(String.init).joined(separator: ","))" }
                return s
            }
            let threads = d.threads.map { t in "\(t.id)@\(t.path):\(t.line.map(String.init) ?? "-") comments=\(t.comments.count)\(t.comments.flatMap { $0.reactions.map { "\($0.key)=\($0.value)" } }.isEmpty ? "" : " reactions=" + t.comments.flatMap { $0.reactions.map { "\($0.key)=\($0.value)" } }.joined(separator: ","))" }
            let m = d.merge
            let stack = d.stack.map { s in s.items.map { "#\($0.number)\($0.current == true ? "*" : "")(\($0.state),\($0.review ?? "-"),\($0.checks ?? "-"))" }.joined(separator: " > ") + " position=\(s.position + 1)/\(s.items.count)" } ?? "none"
            let risk = d.risk.map { r in "\(r.level) \(r.title) areas=\(r.areas.map { "\($0.name):\($0.level)" }.joined(separator: ",")) by=\(r.reporter?.login ?? "-")" } ?? "none"
            return "title=\"\(d.title)\" state=\(d.stateTitle) as=\(d.actingAs.mode)\(d.actingAs.login.map { ":\($0)" } ?? "") entries=[\(entries.joined(separator: " | "))] threads=[\(threads.joined(separator: " | "))] checks=\(d.checks.state) \"\(d.checks.summary)\" merge=ready:\(m.ready) can_bypass:\(m.canBypass) unmet:[\(m.unmet.joined(separator: "; "))] preference:\(m.preference) default:\(m.default ?? "ask") allowed:\(m.allowed.joined(separator: ",")) labels=\(d.labels.map(\.name).joined(separator: ",")) stack=\(stack) risk=\(risk) confirm=\(ui.bypassUnmet.map { "[\($0.joined(separator: "; "))]" } ?? "none") status=\(ui.status ?? "-")"
        case "comment":
            ui.comment = rest
            return await done(await ui.postComment(app, rest))
        case "reply":
            let p = rest.split(separator: " ", maxSplits: 1).map(String.init)
            guard p.count == 2, let id = Int(p[0]) else { return "error usage: prview reply <thread id> <text>" }
            return await done(await ui.reply(app, thread: id, p[1]))
        case "thread":
            let p = rest.split(separator: " ", maxSplits: 1).map(String.init)
            let loc = p.first?.split(separator: ":").map(String.init) ?? []
            guard p.count == 2, loc.count == 2, let line = Int(loc[1]) else { return "error usage: prview thread <path>:<line> <text>" }
            return await done(await ui.newThread(app, path: loc[0], line: line, p[1]))
        case "tab":
            ui.tab = ["changes", "guide", "timeline"].contains(rest) ? rest : "overview"
            if ui.tab == "changes" { await ui.loadDiff(app) }
            try? await Task.sleep(for: .milliseconds(200))
            return ui.diffStatus.map { "error \($0)" } ?? "ok \(ui.tab) rows=\(ui.diffRows.count) files=\(ui.diffRows.filter { $0.kind == .file }.map(\.path).joined(separator: ","))"
        case "line":
            let loc = rest.split(separator: ":").map(String.init)
            guard loc.count == 2 || loc.count == 3, let line = Int(loc[1]) else { return "error usage: prview line <path>:<line>[:LEFT|RIGHT]" }
            guard let row = ui.startLineComment(path: loc[0], line: line, side: loc.count == 3 ? loc[2] : nil), let a = row.anchor else { return "error no diff line \(rest)" }
            return "ok composer \(row.path):\(a.line) side=\(a.side) text=\(row.text)"
        case "line-type":
            guard ui.lineComment != nil else { return "error no line composer open" }
            ui.lineDraft = rest
            return "ok"
        case "line-submit":
            guard let row = ui.lineComment, let a = row.anchor else { return "error no line composer open" }
            return await done(await ui.newThread(app, path: row.path, line: a.line, side: a.side, ui.lineDraft))
        case "react":
            let p = rest.split(separator: " ").map(String.init)
            guard p.count == 3, let id = Int(p[0]) else { return "error usage: prview react <comment id> comment|review_comment <content>" }
            return await done(await ui.react(app, commentId: id, kind: p[1], content: PRReaction.name(p[2]) ?? p[2]))
        case "diff-rows":
            return "ok " + ui.diffRows.map { "\($0.kind)\($0.commentable ? "+" : ""):\($0.text.prefix(40))" }.joined(separator: " | ")
        case "review-open":
            ui.reviewEvent = rest
            return "ok composer \(rest)"
        case "review":
            let p = rest.split(separator: " ", maxSplits: 1).map(String.init)
            guard let event = p.first else { return "error usage: prview review <event> [text]" }
            ui.reviewEvent = event
            ui.reviewBody = p.count > 1 ? p[1] : ""
            return await done(await ui.submitReview(app, event: event, body: ui.reviewBody))
        case "merge":
            guard let d = ui.detail else { return "error no pull request open" }
            let method = rest.isEmpty ? (d.merge.default ?? ui.pickedMethod) : rest
            return await ui.merge(app, method: method)
        case "bypass":
            guard let d = ui.detail, ui.bypassUnmet != nil else { return "error no bypass confirm showing" }
            return await ui.merge(app, method: d.merge.default ?? ui.pickedMethod ?? d.merge.allowed.first, confirm: true)
        case "labels-open":
            ui.labelsOpen = true
            return "ok"
        case "label":
            return await done(await ui.toggleLabel(app, rest))
        case "stack":
            guard let n = Int(rest.trimmingCharacters(in: CharacterSet(charactersIn: "#"))) else { return "error usage: prview stack <number>" }
            await ui.openStackMember(n, app)
            return ui.detail.map { "ok #\($0.number) \($0.title)" } ?? "error \(ui.status ?? "")"
        case "back":
            await ui.back(app)
            return "ok \(ui.ref?.description ?? "closed")"
        case "close":
            ui.close()
            return "ok"
        case "method":
            guard MergeMethod(rawValue: rest) != nil else { return "error squash|merge|rebase|ask" }
            app.workspace.updateSettings(["merge_method": .string(rest)])
            try? await Task.sleep(for: .milliseconds(600))
            if ui.ref != nil { await ui.reload(app) }
            return "ok merge_method=\(app.workspace.mySettings.mergeMethod)"
        case "scroll" where Double(rest) != nil:
            // Points from the top of the open tab: the largest scroll view of the window.
            func all(_ v: NSView) -> [NSScrollView] { ((v as? NSScrollView).map { [$0] } ?? []) + v.subviews.flatMap(all) }
            guard let root = NSApp.windows.first(where: { $0.isVisible && $0.contentView != nil })?.contentView,
                  let scroll = all(root).filter({ $0.documentView != nil && $0.visibleRect.width > 500 }).max(by: { $0.documentView!.frame.height < $1.documentView!.frame.height }), let y = Double(rest) else { return "error nothing scrolls" }
            scroll.contentView.scroll(to: NSPoint(x: 0, y: y))
            scroll.reflectScrolledClipView(scroll.contentView)
            try? await Task.sleep(for: .milliseconds(300))
            return "ok height=\(Int(scroll.documentView!.frame.height))"
        case "scroll":
            ui.scrollTarget = "pr-\(rest)"
            try? await Task.sleep(for: .milliseconds(300))
            return "ok"
        default:
            return "error unknown prview command '\(sub)'"
        }
    }
}
#endif
