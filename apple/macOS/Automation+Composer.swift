#if DEBUG
import Foundation
import TangentKit

/// Automation verbs for the composer, new-issue links, templates and drafts (ISS-07 to ISS-10,
/// ISS-38, ISS-44 to ISS-50). They call the same AppModel and Workspace functions the buttons,
/// menus and links do. Link verbs return the address instead of copying it: automation never
/// touches the clipboard. Open a link with Admin's `open-url tangent://new?…`; set the title
/// and submit with the core `title` and `submit` verbs.
///
///     composer                                  what the open composer holds
///     composer-new                              start a new issue (reopens this device's auto-draft)
///     composer-close                            close the composer (unsent work stays on this device)
///     composer-template <name|none>             pick a template in the composer
///     composer-describe <text>                  set the description (\n for line breaks)
///     composer-answer <input id>|<a,b>          answer a form input
///     composer-more <on|off> [keep|fresh]       "Create more", keeping values or not
///     composer-save-draft                       save the composer as a synced draft
///     composer-link                             the link that reopens this composer
///     template-link <name>                      a template's new-issue link
///     new-issue-link-like <ID>                  a new-issue link like an existing issue
///     copy-link-like <ID>                       open the issue and run the command menu's "Copy link to a new issue like this"
///     template-copy-link <name>                 Settings › Templates › ⋯ › "Copy new-issue link"
///     composer-copy-link                        the composer template menu's "Copy link to this new issue"
///       (the three copy verbs run the real actions: AppModel.copy writes to the recording
///        pasteboard in automated runs, never the system clipboard; they reply with what it holds)
///     templates                                 every template, its scope and use
///     templates-page                            Settings › Templates, editor closed
///     template-edit <name|new>                  open the template editor in Settings › Templates
///     template-default <KEY>|<members|nonmembers>|<name|none>
///     template-agent <name|none>                the open editor's Agent chip (its menu offers `template-agents`)
///     template-agents                           the agents the open editor's Agent chip offers
///     template-team <KEY|workspace>             the open editor's team picker
///     template-save                             the editor's Save / Create button
///     template-presets <name>                   a saved template's presets, by name
///     drafts-page                               open the Drafts page
///     drafts                                    my drafts, newest first
///     draft-open <n>                            open my nth draft (1 is the newest)
extension Automation {
    func composerVerb(_ command: String, _ arg: String) async -> String? {
        let ws = app.workspace
        switch command {
        case "composer":
            guard let d = app.newIssue else { return "closed" }
            return describe(d)
        case "composer-new":
            app.startNewIssue()
            return app.newIssue.map(describe) ?? "error no composer"
        case "composer-close":
            app.newIssue = nil
            return "ok stashed=\(ws.stashedComposer()?.title ?? "-")"
        case "composer-template":
            guard app.newIssue != nil else { return "error no new-issue dialog" }
            if arg.lowercased() == "none" { app.applyComposerTemplate(nil) }
            else {
                guard let t = ws.template(named: arg, team: app.newIssue?.teamId) else { return "error no template '\(arg)' usable here" }
                app.applyComposerTemplate(t.id)
            }
            return app.newIssue.map(describe) ?? "closed"
        case "composer-describe":
            guard app.newIssue != nil else { return "error no new-issue dialog" }
            app.newIssue?.description = arg.replacingOccurrences(of: "\\n", with: "\n")
            return "ok"
        case "composer-answer":
            guard app.newIssue != nil else { return "error no new-issue dialog" }
            let f = arg.split(separator: "|", maxSplits: 1).map(String.init)
            guard f.count == 2 else { return "error usage: composer-answer <input id>|<value[,value]>" }
            app.newIssue?.extras.formValues[f[0]] = f[1].split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces) }
            app.newIssue?.extras.missing.removeAll()
            return "ok missing=\(app.composerMissing.joined(separator: ","))"
        case "composer-more":
            guard app.newIssue != nil else { return "error no new-issue dialog" }
            let f = arg.split(separator: " ").map { $0.lowercased() }
            app.newIssue?.createMore = f.first != "off"
            if f.count > 1 { app.newIssue?.reuseValues = f[1] == "keep" }
            return "ok createMore=\(app.newIssue?.createMore == true) keepValues=\(app.newIssue?.reuseValues == true)"
        case "composer-save-draft":
            guard let id = app.saveComposerDraft() else { return "error nothing to save" }
            try? await Task.sleep(for: .milliseconds(400))
            return "ok draft=\(id)"
        case "composer-link":
            guard let d = app.newIssue else { return "error no new-issue dialog" }
            return app.shareable(ws.newIssueLink(for: d.fields))
        case "template-link":
            guard let t = ws.sortedTemplates.first(where: { $0.name.lowercased() == arg.lowercased() }), let link = ws.newIssueLink(template: t.id) else { return "error no template '\(arg)'" }
            return app.shareable(link)
        case "new-issue-link-like":
            guard let issue = ws.issues.values.first(where: { ws.identifier($0).lowercased() == arg.lowercased() }),
                  let link = ws.newIssueLink(like: issue.id) else { return "error no issue '\(arg)'" }
            return app.shareable(link)
        case "copy-link-like", "template-copy-link", "composer-copy-link":
            let before = (app.pasteboard as? RecordingPasteboard)?.strings.count ?? -1
            switch command {
            case "copy-link-like":
                guard let issue = ws.issues.values.first(where: { ws.identifier($0).lowercased() == arg.lowercased() }) else { return "error no issue '\(arg)'" }
                app.open(issue.id)
                guard let item = CommandPalette.composerCommands(app).first(where: { $0.id == "copy-new-issue-link" }) else { return "error the command menu has no copy-link item" }
                _ = item.run()
            case "template-copy-link":
                guard let t = ws.sortedTemplates.first(where: { $0.name.lowercased() == arg.lowercased() }) else { return "error no template '\(arg)'" }
                app.copyNewIssueLink(template: t.id)
            default:
                guard app.newIssue != nil else { return "error no new-issue dialog" }
                app.copyComposerLink()
            }
            guard let rec = app.pasteboard as? RecordingPasteboard else { return "error not a recording pasteboard" }
            return "copied pasteboard=recording writes=\(rec.strings.count - before) text=\(rec.strings.last ?? "-")"
        case "templates":
            let usage = ws.templateUsage
            return ws.sortedTemplates.map { t in
                "\(t.name) [\(t.teamId.flatMap { ws.teams[$0]?.key } ?? "workspace")\(t.isForm ? ", form" : "")] used=\(usage[t.id] ?? 0)"
            }.joined(separator: " | ")
        case "templates-page":
            TemplateUI.shared.editing = nil
            app.go(.settings(.templates))
            return "ok"
        case "template-edit":
            app.go(.settings(.templates))
            if arg.lowercased() == "new" { TemplateUI.shared.editing = TemplateForm(teamId: app.workspace.composerTeam()) }
            else {
                guard let t = ws.sortedTemplates.first(where: { $0.name.lowercased() == arg.lowercased() }) else { return "error no template '\(arg)'" }
                TemplateUI.shared.editing = TemplateForm(t)
            }
            return "ok"
        case "template-default":
            let f = arg.split(separator: "|").map { $0.trimmingCharacters(in: .whitespaces) }
            guard f.count == 3, let team = ws.team(forKey: f[0]), ["members", "nonmembers"].contains(f[1]) else {
                return "error usage: template-default <KEY>|<members|nonmembers>|<name|none>"
            }
            var id: String?
            if f[2].lowercased() != "none" {
                guard let t = ws.template(named: f[2], team: team.id) else { return "error no template '\(f[2])' usable in \(team.key)" }
                id = t.id
            }
            ws.setDefaultTemplate(team: team.id, id, nonmembers: f[1] == "nonmembers")
            try? await Task.sleep(for: .milliseconds(400))
            let t = ws.teams[team.id]
            return "ok members=\(t?.defaultTemplateId.flatMap { ws.templates[$0]?.name } ?? "-") nonmembers=\(t?.nonmemberTemplateId.flatMap { ws.templates[$0]?.name } ?? "-") error=\(ws.lastError ?? "-")"
        case "template-agent", "template-team":
            guard var form = TemplateUI.shared.editing else { return "error no template editor open (template-edit <name|new>)" }
            if command == "template-team" {
                let team = arg.lowercased() == "workspace" ? nil : ws.team(forKey: arg)?.id
                guard team != nil || arg.lowercased() == "workspace" else { return "error no team '\(arg)'" }
                form.setTeam(team, in: ws)
            } else if arg.lowercased() == "none" {
                form.fields.delegateId = nil
            } else {
                guard let a = form.agentOptions(in: ws).first(where: { $0.name.lowercased() == arg.lowercased() }) else {
                    return "error the Agent menu offers \(form.agentOptions(in: ws).map(\.name).joined(separator: ", "))"
                }
                form.fields.delegateId = a.id
            }
            // The editor keeps its own copy: reopen it on the changed form, as a fresh pick would.
            TemplateUI.shared.editing = nil
            try? await Task.sleep(for: .milliseconds(150))
            TemplateUI.shared.editing = form
            return "ok team=\(form.teamId.flatMap { ws.teams[$0]?.key } ?? "workspace") agent=\(form.fields.delegateId.flatMap { ws.users[$0]?.name } ?? "-")"
        case "template-agents":
            guard let form = TemplateUI.shared.editing else { return "error no template editor open" }
            return form.agentOptions(in: ws).map(\.name).joined(separator: ", ")
        case "template-save":
            guard let form = TemplateUI.shared.editing else { return "error no template editor open" }
            let id = ws.saveTemplate(form)
            TemplateUI.shared.editing = nil
            try? await Task.sleep(for: .milliseconds(500))
            return "ok \(ws.templates[id]?.name ?? id) error=\(ws.lastError ?? "-")"
        case "template-presets":
            guard let t = ws.sortedTemplates.first(where: { $0.name.lowercased() == arg.lowercased() }) else { return "error no template '\(arg)'" }
            let p = t.fields
            return ["team=\(t.teamId.flatMap { ws.teams[$0]?.key } ?? "workspace")",
                    "assignee=\(p.assigneeId.flatMap { ws.users[$0]?.name } ?? "-")",
                    "agent=\(p.delegateId.flatMap { ws.users[$0]?.name } ?? "-")",
                    "status=\(p.stateId.flatMap { ws.states[$0]?.name } ?? "-")",
                    "labels=\((p.labelIds ?? []).compactMap { ws.labels[$0]?.name }.joined(separator: ","))",
                    "children=\(t.children.map { "\($0.title)\($0.fields.delegateId.flatMap { ws.users[$0] }.map { " (agent " + $0.name + ")" } ?? "")" }.joined(separator: ","))"].joined(separator: " ; ")
        case "drafts-page":
            app.go(.drafts)
            return "ok"
        case "drafts":
            let list = ws.myDrafts
            guard !list.isEmpty else { return "none" }
            return list.enumerated().map { i, d in
                let what = d.kind == .issue ? (d.title.isEmpty ? "(untitled)" : d.title) : "comment on \(d.issueId.flatMap { ws.issues[$0] }.map(ws.identifier) ?? "?"): \(d.body)"
                return "\(i + 1). \(d.kind.rawValue) \(what)"
            }.joined(separator: " | ")
        case "draft-open":
            let list = ws.myDrafts
            guard let n = Int(arg), n >= 1, n <= list.count else { return "error usage: draft-open <1…\(list.count)>" }
            app.openDraft(list[n - 1])
            return app.newIssue.map(describe) ?? "ok opened \(app.openIssueId.flatMap { ws.issues[$0] }.map(ws.identifier) ?? "-")"
        default:
            return nil
        }
    }

    private func describe(_ d: NewIssueDraft) -> String {
        let ws = app.workspace
        var parts = ["team=\(ws.teams[d.teamId]?.key ?? "?")", "title=\(d.title)"]
        let desc = d.description.replacingOccurrences(of: "\n", with: "\\n")
        parts.append("description=\(desc.count > 120 ? String(desc.prefix(120)) + "…" : desc)")
        parts.append("status=\(d.stateId.flatMap { ws.states[$0]?.name } ?? "-")")
        parts.append("priority=\(d.priority.title)")
        parts.append("assignee=\(d.assigneeId.flatMap { ws.users[$0]?.name } ?? "-")")
        parts.append("delegate=\(d.delegateId.flatMap { ws.users[$0]?.name } ?? "-")")
        parts.append("labels=\(d.labelIds.compactMap { ws.labels[$0].map(ws.labelPath) }.joined(separator: ","))")
        parts.append("project=\(d.projectId.flatMap { ws.projects[$0]?.name } ?? "-")")
        parts.append("milestone=\(d.milestoneId.flatMap { ws.milestones[$0]?.name } ?? "-")")
        parts.append("cycle=\(d.cycleId.flatMap { ws.cycles[$0]?.displayName } ?? "-")")
        parts.append("estimate=\(d.extras.estimate.map(String.init) ?? "-")")
        parts.append("template=\(app.composerTemplate?.name ?? "-")")
        parts.append("source=\(d.extras.source ?? "-")")
        parts.append("links=\(d.extras.links.joined(separator: ","))")
        if !d.extras.unresolved.isEmpty { parts.append("unresolved=\(d.extras.unresolved.joined(separator: ","))") }
        if app.composerIsForm { parts.append("missing=\(app.composerMissing.joined(separator: ","))") }
        if d.createMore { parts.append("createMore keep=\(d.reuseValues) created=\(d.created)") }
        if let id = d.extras.draftId { parts.append("draft=\(id)") }
        return parts.joined(separator: " ; ")
    }
}
#endif
