#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Project templates and page templates (PROJ-34 to PROJ-37, DOC-11), driven through the same
/// calls the New project dialog, Settings › Templates and a new page's template strip make
/// (ProjectTemplateViews.swift). Templates are named by name (case-insensitive). One verb,
/// `tpl <sub> <args>`:
///
///     tpl list                                 every project and page template: scope, milestones, issues, defaults
///     tpl settings                             Settings › Templates, editors closed
///     tpl edit project|page <name|new>         open a template's editor (Edit in its row)
///     tpl rename project|page <name>|<new>     the row's Rename (the in-place name field)
///     tpl duplicate project|page <name>        the row's Duplicate
///     tpl delete project|page <name>           the row's Delete…: asks first; prints the question
///     tpl delete-confirm | delete-cancel       the question's Delete or Cancel
///     tpl editor-set <field>|<value>           a field of the open editor (name, summary, scope, pname, pdesc, status, lead, initiative, member; title, icon, body)
///     tpl editor-add-milestone <name>          "Add milestone"
///     tpl editor-add-issue <title>|<milestone or ->|<issue template or ->   "Add issue" and its menus
///     tpl editor-add-sub <issue n>|<title>     the issue's "Add sub-issue"
///     tpl editor-save                          the editor's Save / Create template
///     tpl default <KEY>|<name|none>            Default templates › Projects
///     tpl new-project <KEY|workspace>          the Projects page's "New project" (the team's default applies)
///     tpl dialog                               what the New project dialog holds
///     tpl pick <name|none>                     the dialog's template chip
///     tpl name <text>                          the dialog's name field
///     tpl team <KEY>                           the dialog's teams menu (toggles)
///     tpl create                               "Create project"
///     tpl project <name>                       a project: its template, milestones, initiatives and issues (sub-issues indented)
///     tpl page-offers <title>                  the template strip on a page (empty when not offered)
///     tpl page-apply <title>|<template>        click a template in the strip
///     tpl shot <path.png>                      `selfshot`, with an open dialog sheet drawn in place
///     tpl scroll project|page|defaults         scroll Settings › Templates to that section
///     tpl renaming project|page <name>         the row menu's Rename: the name becomes a field
extension Automation {
    func projectTemplatesVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "tpl" else { return nil }
        let ws = app.workspace
        let ui = ProjectTemplateUI.shared
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: tpl <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""
        let f = rest.components(separatedBy: "|").map { $0.trimmingCharacters(in: .whitespaces) }

        func projectTemplate(_ n: String) -> ProjectTemplate? { ws.sortedProjectTemplates.first { $0.name.lowercased() == n.lowercased() || $0.id == n } }
        func pageTemplate(_ n: String) -> DocumentTemplate? { ws.sortedDocumentTemplates.first { $0.name.lowercased() == n.lowercased() || $0.id == n } }
        func scope(_ t: String?) -> String { t.flatMap { ws.teams[$0]?.key } ?? "workspace" }
        func settle() async { try? await Task.sleep(for: .milliseconds(500)) }
        func kindAndName() -> (Bool, String)? {
            let p = rest.split(separator: " ", maxSplits: 1).map(String.init)
            guard p.count == 2, ["project", "page"].contains(p[0]) else { return nil }
            return (p[0] == "project", p[1])
        }

        switch sub {
        case "list":
            let defaults = ws.sortedTeams.compactMap { t in ws.defaultProjectTemplate(team: t.id).map { "\(t.key)=\($0.name)" } }
            let p = ws.sortedProjectTemplates.map { "\($0.name) [\(scope($0.teamId))] milestones=\($0.milestones.map(\.name).joined(separator: ",")) issues=\($0.issueCount)" }
            let d = ws.sortedDocumentTemplates.map { "\($0.name) [\(scope($0.teamId))] title=\($0.title ?? "-")" }
            return "projects: \(p.joined(separator: " | ")) || pages: \(d.joined(separator: " | ")) || defaults: \(defaults.isEmpty ? "-" : defaults.joined(separator: ","))"
        case "settings":
            ui.editingProject = nil; ui.editingDocument = nil; ui.renaming = nil
            app.go(.settings(.templates))
            return "ok"
        case "edit":
            guard let (project, name) = kindAndName() else { return "error usage: tpl edit project|page <name|new>" }
            app.go(.settings(.templates))
            if project {
                if name.lowercased() == "new" { ui.editingProject = ProjectTemplateForm(teamId: nil) }
                else { guard let t = projectTemplate(name) else { return "error no project template '\(name)'" }; ui.editingProject = ProjectTemplateForm(t) }
            } else {
                if name.lowercased() == "new" { ui.editingDocument = DocumentTemplateForm(teamId: nil) }
                else { guard let t = pageTemplate(name) else { return "error no page template '\(name)'" }; ui.editingDocument = DocumentTemplateForm(t) }
            }
            return "ok"
        case "rename", "duplicate", "delete":
            guard let (project, spec) = kindAndName() else { return "error usage: tpl \(sub) project|page <name>[|<new name>]" }
            let parts = spec.components(separatedBy: "|").map { $0.trimmingCharacters(in: .whitespaces) }
            if project {
                guard let t = projectTemplate(parts[0]) else { return "error no project template '\(parts[0])'" }
                switch sub {
                case "rename": guard parts.count == 2 else { return "error usage: tpl rename project <name>|<new name>" }; ws.renameProjectTemplate(t.id, parts[1])
                case "duplicate": ws.duplicateProjectTemplate(t.id)
                default: ui.deleting = "p/\(t.id)"; return "asking: \(ui.deletePrompt(in: ws)?.title ?? "-") \(ui.deletePrompt(in: ws)?.message ?? "")"
                }
            } else {
                guard let t = pageTemplate(parts[0]) else { return "error no page template '\(parts[0])'" }
                switch sub {
                case "rename": guard parts.count == 2 else { return "error usage: tpl rename page <name>|<new name>" }; ws.renameDocumentTemplate(t.id, parts[1])
                case "duplicate": ws.duplicateDocumentTemplate(t.id)
                default: ui.deleting = "d/\(t.id)"; return "asking: \(ui.deletePrompt(in: ws)?.title ?? "-") \(ui.deletePrompt(in: ws)?.message ?? "")"
                }
            }
            await settle()
            let names = project ? ws.sortedProjectTemplates.map(\.name) : ws.sortedDocumentTemplates.map(\.name)
            return "ok \(names.joined(separator: ",")) error=\(ws.lastError ?? "-")"
        case "delete-confirm", "delete-cancel":
            guard let key = ui.deleting else { return "error nothing is waiting to be deleted" }
            if sub == "delete-confirm" { ui.confirmDelete(in: ws) } else { ui.deleting = nil }
            await settle()
            let names = key.hasPrefix("p/") ? ws.sortedProjectTemplates.map(\.name) : ws.sortedDocumentTemplates.map(\.name)
            return "ok \(names.joined(separator: ",")) error=\(ws.lastError ?? "-")"
        case "default":
            guard f.count == 2, let team = ws.team(forKey: f[0]) else { return "error usage: tpl default <KEY>|<name|none>" }
            var id: String?
            if f[1].lowercased() != "none" {
                guard let t = ws.projectTemplates(forTeams: [team.id]).first(where: { $0.name.lowercased() == f[1].lowercased() }) else { return "error no project template '\(f[1])' usable in \(team.key)" }
                id = t.id
            }
            ws.setDefaultProjectTemplate(team: team.id, id)
            await settle()
            return "ok \(team.key)=\(ws.defaultProjectTemplate(team: team.id)?.name ?? "none") error=\(ws.lastError ?? "-")"
        case "new-project":
            let team: String? = rest.lowercased() == "workspace" || rest.isEmpty ? nil : ws.team(forKey: rest)?.id
            if !rest.isEmpty, rest.lowercased() != "workspace", team == nil { return "error no team '\(rest)'" }
            app.go(.projects(team))
            try? await Task.sleep(for: .milliseconds(200))
            ui.open(team: team, in: ws)
            try? await Task.sleep(for: .milliseconds(300))
            return dialog()
        case "dialog":
            return dialog()
        case "pick":
            guard ui.creating else { return "error no New project dialog" }
            if rest.lowercased() == "none" { ui.draft = ws.apply(nil, to: ui.draft) }
            else {
                guard let t = ws.projectTemplates(forTeams: ui.draft.pickedTeamIds).first(where: { $0.name.lowercased() == rest.lowercased() }) else {
                    return "error '\(rest)' is not offered here; offered: \(ws.projectTemplates(forTeams: ui.draft.pickedTeamIds).map(\.name).joined(separator: ","))"
                }
                ui.draft = ws.apply(t, to: ui.draft)
            }
            return dialog()
        case "name":
            guard ui.creating else { return "error no New project dialog" }
            ui.draft.name = rest
            return dialog()
        case "team":
            guard ui.creating, let t = ws.team(forKey: rest) else { return "error usage: tpl team <KEY> (with the dialog open)" }
            ui.draft.toggleTeam(t.id)
            return dialog()
        case "create":
            guard ui.creating else { return "error no New project dialog" }
            guard let id = ui.create(in: app) else { return "error the project needs a name" }
            try? await Task.sleep(for: .milliseconds(900))
            return "ok " + info(id) + " error=\(ws.lastError ?? "-")"
        case "project":
            guard let p = ws.projects.values.first(where: { $0.name.lowercased() == rest.lowercased() }) else { return "error no project '\(rest)'" }
            return info(p.id)
        case "page-offers":
            guard let d = ws.documents.values.filter({ $0.title.lowercased() == rest.lowercased() || $0.id == rest }).sorted(by: { $0.createdAt > $1.createdAt }).first else { return "error no page '\(rest)'" }
            return ws.offersTemplates(d.id) ? ws.documentTemplates(forDocument: d.id).map(\.name).joined(separator: ",") : "none offered"
        case "page-apply":
            guard f.count == 2, let d = ws.documents.values.filter({ $0.title.lowercased() == f[0].lowercased() || $0.id == f[0] }).sorted(by: { $0.createdAt > $1.createdAt }).first
            else { return "error usage: tpl page-apply <title>|<template>" }
            guard ws.offersTemplates(d.id), let t = ws.documentTemplates(forDocument: d.id).first(where: { $0.name.lowercased() == f[1].lowercased() }) else {
                return "error '\(f[1])' is not offered on that page"
            }
            ws.apply(documentTemplate: t.id, to: d.id)
            await settle()
            let n = ws.documents[d.id]
            return "ok title=\(n?.title ?? "-") icon=\(n?.icon ?? "-") body=\((n?.body ?? "").replacingOccurrences(of: "\n", with: "\\n"))"
        case "shot":
            return shot(rest)
        case "editor-set":
            // A field of the open editor: name, summary, scope (KEY or workspace), and for a project
            // template pname, pdesc, status, lead (person); for a page template title, icon, body.
            guard f.count == 2 else { return "error usage: tpl editor-set <field>|<value>" }
            let team: String?? = f[0] == "scope" ? (f[1].lowercased() == "workspace" ? .some(nil) : ws.team(forKey: f[1]).map { .some($0.id) }) : nil
            if var form = ui.editingProject {
                switch f[0] {
                case "name": form.name = f[1]
                case "summary": form.summary = f[1]
                case "scope": guard let team else { return "error no team '\(f[1])'" }; form.teamId = team
                case "pname": form.project.name = f[1]
                case "pdesc": form.project.description = f[1].replacingOccurrences(of: "\\n", with: "\n")
                case "status": form.project.status = ProjectStatus(rawValue: f[1].lowercased())
                case "lead": form.project.leadId = ws.users.values.first { $0.name.lowercased() == f[1].lowercased() }?.id
                case "initiative":  // the Initiatives menu (toggles)
                    guard let i = ws.initiatives.values.first(where: { $0.name.lowercased() == f[1].lowercased() }) else { return "error no initiative '\(f[1])'" }
                    if let at = form.project.initiativeIds.firstIndex(of: i.id) { form.project.initiativeIds.remove(at: at) } else { form.project.initiativeIds.append(i.id) }
                case "member":  // the Members menu (toggles)
                    guard let u = ws.users.values.first(where: { $0.name.lowercased() == f[1].lowercased() }) else { return "error no person '\(f[1])'" }
                    if let at = form.project.memberIds.firstIndex(of: u.id) { form.project.memberIds.remove(at: at) } else { form.project.memberIds.append(u.id) }
                default: return "error unknown field '\(f[0])'"
                }
                ui.editingProject = form
            } else if var form = ui.editingDocument {
                switch f[0] {
                case "name": form.name = f[1]
                case "summary": form.summary = f[1]
                case "scope": guard let team else { return "error no team '\(f[1])'" }; form.teamId = team
                case "title": form.title = f[1]
                case "icon": form.icon = f[1]
                case "body": form.body = f[1].replacingOccurrences(of: "\\n", with: "\n")
                default: return "error unknown field '\(f[0])'"
                }
                ui.editingDocument = form
            } else { return "error no template editor open" }
            ui.editorRevision += 1
            return "ok"
        case "editor-add-milestone":
            guard ui.editingProject != nil, !rest.isEmpty else { return "error usage: tpl editor-add-milestone <name> (project editor open)" }
            ui.editingProject?.milestones.append(TemplateMilestone(name: rest))
            ui.editorRevision += 1
            return "ok milestones=\(ui.editingProject?.milestones.map(\.name).joined(separator: ",") ?? "")"
        case "editor-add-issue":
            // "Add issue": a title, then its milestone and issue template menus (- for none).
            guard ui.editingProject != nil, f.count >= 1 else { return "error usage: tpl editor-add-issue <title>|<milestone or ->|<issue template or ->" }
            var issue = TemplateIssue(title: f[0] == "-" ? "" : f[0])
            if f.count > 1, f[1] != "-" { issue.milestone = f[1] }
            if f.count > 2, f[2] != "-" {
                guard let t = ws.sortedTemplates.first(where: { $0.name.lowercased() == f[2].lowercased() }) else { return "error no issue template '\(f[2])'" }
                issue.templateId = t.id
            }
            ui.editingProject?.issues.append(issue)
            ui.editorRevision += 1
            return "ok issues=\(ui.editingProject?.issues.count ?? 0)"
        case "editor-add-sub":
            guard let n = Int(f[0]), f.count == 2, let count = ui.editingProject?.issues.count, (1...count).contains(n) else { return "error usage: tpl editor-add-sub <issue n>|<title>" }
            ui.editingProject?.issues[n - 1].children.append(TemplateChild(title: f[1]))
            ui.editorRevision += 1
            return "ok"
        case "editor-save":
            if let form = ui.editingProject { ui.saveProject(form, in: ws) }
            else if let form = ui.editingDocument { ui.saveDocument(form, in: ws) }
            else { return "error no template editor open" }
            await settle()
            return "ok error=\(ws.lastError ?? "-")"
        case "scroll":
            let anchors = ["project": "project-templates", "page": "page-templates", "defaults": "default-templates"]
            guard let a = anchors[rest] else { return "error usage: tpl scroll project|page|defaults" }
            app.settingsScrollTarget = a
            try? await Task.sleep(for: .milliseconds(400))
            return "ok"
        case "renaming":
            // The row menu's Rename: the name turns into a field (shown in a capture).
            guard let (project, name) = kindAndName() else { return "error usage: tpl renaming project|page <name>" }
            if project { guard let t = projectTemplate(name) else { return "error no project template '\(name)'" }; ui.renaming = "p/\(t.id)" }
            else { guard let t = pageTemplate(name) else { return "error no page template '\(name)'" }; ui.renaming = "d/\(t.id)" }
            return "ok"
        default:
            return "error unknown tpl command '\(sub)'"
        }
    }

    private func dialog() -> String {
        let ws = app.workspace
        let ui = ProjectTemplateUI.shared
        guard ui.creating else { return "closed" }
        let d = ui.draft
        return [
            "open", "template=\(d.templateId.flatMap { ws.projectTemplates[$0]?.name } ?? "-")", "name=\(d.name)",
            "description=\(d.summary.replacingOccurrences(of: "\n", with: "\\n"))", "status=\(d.status.title)", "priority=\(d.priority.title)",
            "lead=\(d.leadId.flatMap { ws.users[$0]?.name } ?? "-")", "members=\(d.memberIds.compactMap { ws.users[$0]?.name }.joined(separator: ","))",
            "teams=\(d.teamIds.compactMap { ws.teams[$0]?.key }.joined(separator: ","))",
            "initiatives=\(d.initiativeIds.compactMap { ws.initiatives[$0]?.name }.joined(separator: ","))",
            "offered=\(ws.projectTemplates(forTeams: d.pickedTeamIds).map(\.name).joined(separator: ","))",
        ].joined(separator: " ; ")
    }

    private func info(_ id: String) -> String {
        let ws = app.workspace
        guard let p = ws.projects[id] else { return "project \(id) not synced yet" }
        let milestones = ws.milestones.values.filter { $0.projectId == id }.sorted { $0.sortOrder < $1.sortOrder }
        let issues = ws.issues(inProject: id)
        func line(_ i: Issue) -> String {
            let ms = i.milestoneId.flatMap { ws.milestones[$0]?.name } ?? "-"
            return "\(ws.identifier(i)) \(i.title) [ms=\(ms) prio=\(i.priority.title) tpl=\(i.templateId.flatMap { ws.templates[$0]?.name } ?? "-")]"
        }
        let top = issues.filter { $0.parentId == nil || ws.issues[$0.parentId!]?.projectId != id }.sorted { ($0.number ?? 0) < ($1.number ?? 0) }
        let tree = top.map { t in ([line(t)] + issues.filter { $0.parentId == t.id }.sorted { ($0.number ?? 0) < ($1.number ?? 0) }.map { "  └ " + line($0) }).joined(separator: " / ") }
        let inits = ws.initiativeProjects.values.filter { $0.projectId == id }.compactMap { ws.initiatives[$0.initiativeId]?.name }
        return "project=\(p.name) template=\(ws.template(ofProject: id)?.name ?? "-") status=\(p.status.title) lead=\(p.leadId.flatMap { ws.users[$0]?.name } ?? "-") "
            + "teams=\(p.teamIds.compactMap { ws.teams[$0]?.key }.joined(separator: ",")) members=\(p.memberIds.compactMap { ws.users[$0]?.name }.joined(separator: ",")) "
            + "initiatives=\(inits.joined(separator: ",")) milestones=\(milestones.map(\.name).joined(separator: ",")) issues=\(issues.count): \(tree.joined(separator: " | "))"
    }

    /// The main window drawn into a PNG from inside the app, with an attached sheet (the New
    /// project dialog) drawn where it sits. Menus and popovers are not included.
    private func shot(_ path: String) -> String {
        guard !path.isEmpty else { return "error usage: tpl shot <out.png>" }
        let windows = NSApp.windows.filter { $0.isVisible && $0.contentView != nil && $0.level == .normal && $0.sheetParent == nil }
        guard let win = windows.max(by: { $0.frame.width * $0.frame.height < $1.frame.width * $1.frame.height }),
              let view = win.contentView?.superview ?? win.contentView,
              let base = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { return "error no window" }
        view.cacheDisplay(in: view.bounds, to: base)
        let out = NSImage(size: view.bounds.size)
        out.lockFocus()
        base.draw(in: NSRect(origin: .zero, size: view.bounds.size))
        if let sheet = win.attachedSheet, let sv = sheet.contentView?.superview ?? sheet.contentView,
           let rep = sv.bitmapImageRepForCachingDisplay(in: sv.bounds) {
            sv.cacheDisplay(in: sv.bounds, to: rep)
            let origin = NSPoint(x: sheet.frame.minX - win.frame.minX, y: sheet.frame.minY - win.frame.minY)
            NSColor.black.withAlphaComponent(0.12).setFill()
            NSRect(origin: .zero, size: view.bounds.size).fill(using: .sourceAtop)
            rep.draw(in: NSRect(origin: origin, size: sv.bounds.size))
        }
        out.unlockFocus()
        guard let tiff = out.tiffRepresentation, let bmp = NSBitmapImageRep(data: tiff), let png = bmp.representation(using: .png, properties: [:]) else { return "error encode" }
        do { try png.write(to: URL(fileURLWithPath: (path as NSString).expandingTildeInPath)) } catch { return "error \(error.localizedDescription)" }
        return "ok \(bmp.pixelsWide)x\(bmp.pixelsHigh) sheet=\(win.attachedSheet == nil ? "no" : "yes")"
    }
}
#endif
