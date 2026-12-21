#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Wave 32 `ai-writing` verbs (Shared/AIWritingViews.swift), through the same calls the buttons,
/// menus, fields and panels make. One verb, `aiw <sub> <args>`; `|` separates arguments.
///
///     aiw draft <project>                         the Updates tab, then the composer's "Write with agent" (PROJ-59)
///     aiw revise <project>|<instruction>          the draft bar's "Ask for changes" field and Return
///     aiw draft-state <project>                   the composer's editor text, health and the draft's source line
///     aiw post <project>                          "Post update" with what the composer holds
///     aiw ask <page title>[|<text to select>]     the page menu's "Edit with agent…" (selecting <text> in the body first) (DOC-10)
///     aiw edit <page title>|<instruction>         type the instruction into the bar and press Return
///     aiw edits <page title>                      the pending edits: instruction, +/− and the marked lines
///     aiw accept <page title>|<n>  aiw reject <page title>|<n>   the n-th edit's Accept / Reject (from 1)
///     aiw import-open                             the Documents page's "Import" (DOC-16)
///     aiw import <notion|confluence|google_docs>|<absolute path>|<personal|workspace|team:KEY|project:name>
///                                                 the panel's source, file and Put in, then Import; prints the report
///     aiw notes <release>                         the release page's "Generate notes" (RLS-13)
///     aiw range <pipeline>|<from release>|<to release>[|go]   the changelog's "Generate notes › For a range…" (go: Generate)
///     aiw template <pipeline>|<markdown, \n for new lines>|none   Settings › Releases › Template, then Save template
///     aiw ai-notes <pipeline>|on|off              Settings › Releases › "Write notes when a release completes"
///     aiw note <release>                          the release's notes: title, Auto/Written by agent, content
extension Automation {
    func aiWritingVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "aiw" else { return nil }
        let ws = app.workspace
        let ui = AIWritingUI.shared
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: aiw <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""
        let f = rest.components(separatedBy: "|")
        func fv(_ i: Int) -> String { i < f.count ? f[i] : "" }
        func project(_ n: String) -> Project? { ws.projects.values.first { $0.name.lowercased() == n.lowercased() } }
        func page(_ t: String) -> TangentKit.Document? { ws.documents.values.filter { $0.title.lowercased() == t.lowercased() }.sorted { $0.createdAt > $1.createdAt }.first }
        func pipeline(_ n: String) -> ReleasePipeline? { ws.releasePipelines.values.first { $0.name.lowercased() == n.lowercased() } }
        func release(_ n: String) -> Release? { ws.releases.values.first { $0.name.lowercased() == n.lowercased() || $0.version?.lowercased() == n.lowercased() } }
        func settle(_ ms: Int = 600) async { try? await Task.sleep(for: .milliseconds(ms)) }
        func flat(_ s: String) -> String { s.replacingOccurrences(of: "\n", with: "⏎") }
        func editsLine(_ d: TangentKit.Document) -> String {
            let edits = (ui.edits[d.id] ?? []).filter { $0.status == .pending }
            let body = ws.documents[d.id]?.body ?? ""
            return edits.enumerated().map { i, e in
                let lines = AgentEditMarks.lines(body, e.nsRanges).map { (body as NSString).substring(with: $0) }
                return "\(i + 1). \"\(e.instruction)\" +\(e.added) -\(e.removed) marked=[\(lines.joined(separator: " / "))]"
            }.joined(separator: " | ")
        }

        switch sub {
        case "draft", "revise":
            guard let p = project(fv(0)) else { return "error unknown project" }
            app.openUpdate(p.id, nil)
            await settle(300)
            let current = MarkdownEditorController.named("project-update")?.text
            let d = sub == "draft" ? await ui.draftUpdate(app, p.id) : await ui.draftUpdate(app, p.id, instruction: fv(1), current: current)
            await settle(400)
            guard let d else { return "error \(ui.draftError[p.id] ?? "no draft")" }
            return "ok health=\(d.health?.rawValue ?? "-") source=\(d.sourceLine) editor=\(flat(MarkdownEditorController.named("project-update")?.text ?? ""))"
        case "draft-state":
            guard let p = project(fv(0)) else { return "error unknown project" }
            let d = ui.drafts[p.id]
            return "editor=\(flat(MarkdownEditorController.named("project-update")?.text ?? "")) health=\(d?.health?.rawValue ?? "-") source=\(d?.sourceLine ?? "-") error=\(ui.draftError[p.id] ?? "-")"
        case "post":
            guard let p = project(fv(0)) else { return "error unknown project" }
            guard let text = MarkdownEditorController.named("project-update")?.text.trimmingCharacters(in: .whitespacesAndNewlines), !text.isEmpty else { return "error the composer is empty" }
            let h = ui.drafts[p.id]?.health ?? p.health ?? .onTrack
            ws.postUpdate(projectId: p.id, health: h, body: text)
            ui.discardDraft(p.id)
            await settle()
            return "posted health=\(h.rawValue) updates=\(ws.updates(for: p.id).count)"
        case "ask":
            guard let d = page(fv(0)) else { return "error no page \(fv(0))" }
            app.go(.document(d.id))
            await settle(400)
            if !fv(1).isEmpty, let tv = MarkdownEditorController.named(DocumentPage.bodyEditor)?.view as? MarkdownNSTextView {
                let r = (tv.string as NSString).range(of: fv(1))
                guard r.location != NSNotFound else { return "error \(fv(1)) is not on the page" }
                tv.setSelectedRange(r)
                await settle(150)
            }
            ui.openAsk(d.id)
            return "ok asking=\(d.title) selection=\(ui.selection.map { "\($0.location),\($0.length)" } ?? "none")"
        case "edit":
            guard let d = page(fv(0)) else { return "error no page \(fv(0))" }
            if ui.asking != d.id { app.go(.document(d.id)); await settle(300); ui.openAsk(d.id) }
            ui.instruction = fv(1)
            await settle(150)
            guard let e = await ui.runEdit(app, d.id, instruction: ui.instruction, selection: ui.selection) else { return "error \(ui.editError[d.id] ?? "no edit")" }
            await settle(900)
            await ui.refreshEdits(app, d.id)
            return "ok revision=\(e.revision) +\(e.added) -\(e.removed) body=\(flat(ws.documents[d.id]?.body ?? "")) edits=\(editsLine(d))"
        case "edits":
            guard let d = page(fv(0)) else { return "error no page \(fv(0))" }
            await ui.refreshEdits(app, d.id)
            return "ok \(editsLine(d).isEmpty ? "none" : editsLine(d))"
        case "accept", "reject":
            guard let d = page(fv(0)), let n = Int(fv(1)) else { return "error usage: aiw \(sub) <page>|<n>" }
            await ui.refreshEdits(app, d.id)
            let pending = (ui.edits[d.id] ?? []).filter { $0.status == .pending }
            guard pending.indices.contains(n - 1) else { return "error no edit \(n)" }
            guard let e = await ui.decide(app, d.id, pending[n - 1].id, accept: sub == "accept") else { return "error \(ui.editError[d.id] ?? "failed")" }
            await settle(900)
            return "ok \(e.status.rawValue) body=\(flat(ws.documents[d.id]?.body ?? "")) pending=\((ui.edits[d.id] ?? []).count)"
        case "import-open":
            app.go(.documents)
            await settle(200)
            ui.importReport = nil
            ui.importError = nil
            ui.importOpen = true
            return "ok"
        case "import":
            guard let source = DocumentImportSource(rawValue: fv(0)) else { return "error source is notion, confluence or google_docs" }
            let dest: DocumentImportDestination
            let d = fv(2)
            if d.isEmpty || d == "personal" { dest = .personal } else if d == "workspace" { dest = .workspace }
            else if d.hasPrefix("team:"), let t = ws.teams.values.first(where: { $0.key.lowercased() == d.dropFirst(5).lowercased() }) { dest = .team(t.id) }
            else if d.hasPrefix("project:"), let p = project(String(d.dropFirst(8))) { dest = .project(p.id) }
            else if d.hasPrefix("page:"), let pg = page(String(d.dropFirst(5))) { dest = .page(pg.id) }
            else { return "error unknown destination \(d)" }
            app.go(.documents)
            ui.importReport = nil
            ui.importOpen = true
            ui.importSource = source
            ui.importFile = URL(fileURLWithPath: fv(1))
            ui.importDestination = dest
            await settle(200)
            guard let r = await ui.runImport(app) else { return "error \(ui.importError ?? "failed")" }
            await settle(900)
            return "ok \(r.summary); pages=\(r.pages.map(\.title).joined(separator: ", ")); gaps=\(r.gaps.map(\.line).joined(separator: " | "))"
        case "notes":
            guard let r = release(fv(0)) else { return "error unknown release" }
            app.go(.release(r.id))
            await settle(300)
            guard let n = await ui.generate(app, release: r.id) else { return "error \(ui.notesError ?? "failed")" }
            await settle(700)
            return "ok note=\(n.id) title=\(ws.noteTitle(n)) ai=\(n.ai?.model ?? "-") content=\(flat(n.content))"
        case "range":
            guard let p = pipeline(fv(0)), let a = release(fv(1)), let z = release(fv(2)) else { return "error usage: aiw range <pipeline>|<from>|<to>[|go]" }
            ReleasesUI.shared.tab = .changelog
            app.go(.pipeline(p.id))
            ui.rangeFor = p.id
            ui.rangeFrom = a.id
            ui.rangeTo = z.id
            await settle(300)
            if fv(3) != "go" { return "ok range=\(ws.releaseRange(p.id, from: a.id, to: z.id).map(\.name).joined(separator: ","))" }
            guard let n = await ui.generate(app, pipeline: p.id, from: a.id, to: z.id) else { return "error \(ui.notesError ?? "failed")" }
            await settle(700)
            return "ok note=\(n.id) title=\(ws.noteTitle(n)) releases=\(n.releaseIds.compactMap { ws.releases[$0]?.name }.joined(separator: ",")) content=\(flat(n.content))"
        case "template":
            guard let p = pipeline(fv(0)) else { return "error unknown pipeline" }
            ReleasesUI.shared.editingPipeline = p.id
            app.go(.settings(.releases))
            ws.setPipelineNotesTemplate(p.id, fv(1) == "none" ? "" : fv(1).replacingOccurrences(of: "\\n", with: "\n"))
            await settle()
            return "ok template=\(flat(ws.releasePipelines[p.id]?.notesTemplate ?? "default")) error=\(ws.lastError ?? "-")"
        case "ai-notes":
            guard let p = pipeline(fv(0)) else { return "error unknown pipeline" }
            ws.setPipelineAINotes(p.id, fv(1) == "on")
            await settle()
            return "ok ai_notes=\(ws.releasePipelines[p.id]?.aiNotes ?? false)"
        case "note":
            guard let r = release(fv(0)) else { return "error unknown release" }
            return "ok " + ws.notes(ofRelease: r.id).map { "\(ws.noteTitle($0))\($0.generated ? " [auto]" : "")\($0.ai != nil ? " [agent]" : ""): \(flat($0.content))" }.joined(separator: " | ")
        default:
            return "error unknown aiw sub \(sub)"
        }
    }
}
#endif
