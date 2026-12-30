import AppKit
import Foundation
import TangentKit

/// Automation verbs for the agent (AgentChat.swift). They call the same model methods and the
/// same ⌘J handler the keyboard, buttons and menus do.
///
///   agent-key                                  press ⌘J (KeyMonitor's handler: toggles the chat, taking any selected text)
///   agent-select <editor>|<start>|<length>     focus a named editor and select part of its text (then agent-key)
///   agent-close / agent-new / agent-history / agent-maximize
///   agent-type <text>                          put text in the chat composer
///   agent-send [text]                          send the composer (or the text): "ok sent" or "ok queued"
///   agent-stop                                 Stop
///   agent-wait [ms]                            wait until the chat is idle (default 20000 ms)
///   agent-wait-step <state>                    wait until a progress line has this state (running, done, failed)
///   agent-open <n>                             open the n-th chat of the history (1-based)
///   agent-state                                chat title|status, then role|state|queued|content per row
///   agent-chats                                title|status per chat in the history
///   agent-settings                             open Settings › Agent and load it
///   agent-personal                             open Settings › Agent personalization
///   agent-switch <enabled|block_guests>|<on|off>
///   agent-guidance <workspace|personal>|<text> save guidance (\n for new lines)
///   agent-settings-state                       the switches, guidance and what the viewer may change
///   agent-inline <editor>                      the "Write it" button under an editor with @Tangent
///   agent-scroll <section id>                  bring a settings section into view (workspace-permissions)
extension Automation {
    func agentVerb(_ command: String, _ arg: String) async -> String? {
        let model = AgentChatModel.shared
        let f = arg.components(separatedBy: "|")
        func settle() async { try? await Task.sleep(for: .milliseconds(250)) }
        func ok(_ done: Bool) -> String { done ? "ok" : "error \(model.error ?? "failed")" }
        switch command {
        // agent-connect <kind>: Settings › Tangent Agent › Connect, for an agent installed on this Mac
        case "agent-connect":
            guard let kind = LocalAgentKind.named(arg) else { return "error kinds: \(LocalAgentKind.all.map(\.id).joined(separator: " "))" }
            return ok(await LocalAgentCenter.shared.connect(kind))
        case "agent-key":
            _ = KeyMonitor.handle(key: "j", keyCode: 38, modifiers: .command, app)
            await settle()
            return "ok \(model.open ? "open" : "closed")\(model.selection.map { " with selection “\($0)”" } ?? "")"
        case "agent-select":
            guard f.count == 3, let c = MarkdownEditorController.named(f[0]), let start = Int(f[1]), let len = Int(f[2]) else {
                return "error usage: agent-select <editor>|<start>|<length>"
            }
            c.focus()
            c.select(NSRange(location: start, length: len))
            await settle()
            return "ok selected “\((c.text as NSString).substring(with: c.selection))”"
        case "agent-close": model.close(); return "ok"
        case "agent-import-home": app.go(.home); return "ok"
        case "agent-import-start": model.startImport(app); await settle(); return "ok"
        case "agent-import-confirm":
            guard let message = model.messages.last(where: { $0.meta?.documentImport?.complete == false }) else { return "error no pending document import" }
            return ok(await model.confirmImport(message, app))
        case "agent-new": model.newChat(); return "ok"
        case "agent-history":
            model.showHistory = true
            await model.loadChats(app)
            return "ok \(model.chats.count) chats"
        case "agent-maximize": model.maximized.toggle(); await settle(); return "ok \(model.maximized ? "maximized" : "docked")"
        case "agent-type":
            model.draft = arg.replacingOccurrences(of: "\\n", with: "\n")
            return "ok"
        case "agent-send":
            let wasWorking = model.working
            let sent = await model.send(app, text: arg.isEmpty ? nil : arg.replacingOccurrences(of: "\\n", with: "\n"))
            await settle()
            return sent ? "ok \(wasWorking ? "queued" : "sent")" : ok(false)
        case "agent-stop": await model.stop(app); return ok(model.error == nil)
        case "agent-wait":
            let limit = Int(arg) ?? 20000
            var waited = 0
            while waited < limit {
                try? await Task.sleep(for: .milliseconds(100))
                waited += 100
                if !model.working, !model.messages.contains(where: \.queued) { break }
            }
            await settle()
            return model.working ? "error still working after \(limit) ms" : "ok idle"
        case "agent-wait-step":
            for _ in 0..<200 {
                if model.messages.contains(where: { $0.role == "progress" && $0.meta?.state == arg }) { return "ok" }
                try? await Task.sleep(for: .milliseconds(50))
            }
            return "error no \(arg) step"
        case "agent-open":
            await model.loadChats(app)
            guard let n = Int(arg), model.chats.indices.contains(n - 1) else { return "error no chat \(arg)" }
            await model.openChat(model.chats[n - 1].id, app)
            return ok(model.error == nil)
        case "agent-state":
            var lines = ["\(model.chat?.title ?? "(new chat)")|\(model.chat?.status ?? "-")|\(model.open ? "open" : "closed")"]
            lines += model.messages.map { m in
                "\(m.role)|\(m.meta?.state ?? "-")|\(m.queued ? "queued" : "-")|\(m.content.replacingOccurrences(of: "\n", with: "\\n"))\(m.meta?.detail.map { " (\($0))" } ?? "")"
            }
            if let note = AgentRules.queueNote(model.messages) { lines.append("note|\(note)") }
            return lines.joined(separator: "\n")
        case "agent-chats":
            await model.loadChats(app)
            return model.chats.map { "\($0.title)|\($0.status)" }.joined(separator: "\n")
        case "agent-settings":
            app.go(.settings(.agent))
            await model.loadSettings(app)
            return ok(model.error == nil)
        case "agent-personal":
            app.go(.settings(.agentPersonal))
            await model.loadSettings(app)
            return ok(model.error == nil)
        case "agent-code":
            guard var value = model.settings.codeIntelligence else { return "error no Code Intelligence settings" }
            if arg == "state" {
                let data = try? value.request(for: model.settings.codeRepositories ?? [])
                return data.map { String(decoding: $0, as: UTF8.self) } ?? "error encoding policy"
            }
            guard f.count == 2 else { return "error usage: agent-code <field>|<value>" }
            let on = f[1] == "on"
            let ids = f[1].split(separator: ",").map(String.init)
            switch f[0] {
            case "enabled": value.enabled = on
            case "repositories": value.allRepositories = f[1] == "all"; value.repositories = value.allRepositories ? [] : ids
            case "extend": value.extend = on
            case "shared": value.extendAll = f[1] == "all"; value.shared = value.extendAll ? [] : ids
            case "slack": value.slack = on
            case "teams": value.teams = on
            default: return "error unknown option"
            }
            return ok(await model.setCode(value, app))
        case "agent-switch":
            guard f.count == 2, ["enabled", "block_guests"].contains(f[0]) else { return "error usage: agent-switch <enabled|block_guests>|<on|off>" }
            return ok(await model.setSwitch(f[0], f[1] == "on", app))
        case "agent-guidance-save":
            guard ["workspace", "personal"].contains(arg), let editor = MarkdownEditorController.named("guidance-" + arg) else {
                return "error no guidance editor on screen"
            }
            let value = editor.text
            editor.blur()
            return ok(await model.saveGuidance(workspace: arg == "workspace", value, app))
        case "agent-guidance":
            guard f.count >= 2, ["workspace", "personal"].contains(f[0]) else { return "error usage: agent-guidance <workspace|personal>|<text>" }
            let text = f.dropFirst().joined(separator: "|").replacingOccurrences(of: "\\n", with: "\n")
            return ok(await model.saveGuidance(workspace: f[0] == "workspace", text, app))
        case "agent-settings-state":
            await model.loadSettings(app)
            let s = model.settings
            return [
                "enabled|\(s.enabled)", "block_guests|\(s.blockGuests)", "can_manage|\(s.canManage)",
                "can_edit_workspace_guidance|\(s.canEditWorkspaceGuidance)", "available|\(s.available)\(s.unavailableReason.map { "|\($0)" } ?? "")",
                "workspace_guidance|\(s.workspaceGuidance.replacingOccurrences(of: "\n", with: "\\n"))",
                "personal_guidance|\(s.personalGuidance.replacingOccurrences(of: "\n", with: "\\n"))",
            ].joined(separator: "\n")
        case "agent-scroll":
            app.settingsScrollTarget = arg
            await settle()
            return "ok"
        case "agent-inline":
            guard let c = MarkdownEditorController.named(arg) else { return "error no editor '\(arg)'" }
            let done = await model.answerMention(in: c, app)
            return done ? "ok \(c.text.replacingOccurrences(of: "\n", with: "\\n"))" : "error \(model.inlineError ?? "no @Tangent mention")"
        default:
            return nil
        }
    }
}
