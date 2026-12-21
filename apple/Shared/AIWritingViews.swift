import SwiftUI
import Observation
import TangentKit
#if os(macOS)
import AppKit
#endif

// The agent as a writer (wave 32 `ai-writing`): "Write with agent" in the update composer
// (PROJ-59), "Edit with agent" on pages with the agent's edits marked in the margin (DOC-10),
// "Import" on the Documents page (DOC-16) and "Generate notes" on releases and changelogs (RLS-13).
// The server makes every model call (server/src/ai_writing/); these views ask and show.

@MainActor
@Observable
final class AIWritingUI {
    static let shared = AIWritingUI()

    // MARK: PROJ-59

    struct Draft: Equatable {
        var body: String
        var health: ProjectHealth?
        var sourceLine: String
        /// Bumped with every answer: the composer takes the new text in.
        var token: Int
    }
    var drafts: [String: Draft] = [:]
    var drafting: Set<String> = []
    var draftError: [String: String] = [:]
    var followUp: [String: String] = [:]

    /// Asks the agent for a draft of the project's next update, or to revise `current`.
    @discardableResult
    func draftUpdate(_ app: AppModel, _ projectId: String, instruction: String? = nil, current: String? = nil) async -> Draft? {
        drafting.insert(projectId)
        draftError[projectId] = nil
        defer { drafting.remove(projectId) }
        do {
            let d = try await app.sync.draftProjectUpdate(projectId, instruction: instruction, draft: current)
            let next = Draft(body: d.body, health: d.health, sourceLine: d.sourceLine, token: (drafts[projectId]?.token ?? 0) + 1)
            drafts[projectId] = next
            followUp[projectId] = ""
            return next
        } catch {
            draftError[projectId] = error.localizedDescription
            return nil
        }
    }

    func discardDraft(_ projectId: String) {
        drafts[projectId] = nil
        draftError[projectId] = nil
    }

    // MARK: DOC-10

    var asking: String?
    var instruction = ""
    var editing: Set<String> = []
    var editError: [String: String] = [:]
    var edits: [String: [AgentEdit]] = [:]
    /// The passage picked when the bar opened (UTF-16, in the page body).
    var selection: NSRange?

    func openAsk(_ documentId: String) {
        asking = documentId
        instruction = ""
        editError[documentId] = nil
        let sel = MarkdownEditorController.named(DocumentPage.bodyEditor)?.selection
        selection = (sel?.length ?? 0) > 0 ? sel : nil
    }

    @discardableResult
    func runEdit(_ app: AppModel, _ documentId: String, instruction text: String, selection sel: NSRange? = nil) async -> AgentEdit? {
        let text = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return nil }
        editing.insert(documentId)
        editError[documentId] = nil
        defer { editing.remove(documentId) }
        do {
            let e = try await app.sync.agentEditDocument(documentId, instruction: text, selection: sel, baseRevision: app.workspace.documents[documentId]?.revision)
            asking = nil
            instruction = ""
            selection = nil
            await refreshEdits(app, documentId)
            return e
        } catch {
            editError[documentId] = error.localizedDescription
            return nil
        }
    }

    func refreshEdits(_ app: AppModel, _ documentId: String) async {
        if let e = try? await app.sync.agentEdits(documentId) { edits[documentId] = e }
    }

    @discardableResult
    func decide(_ app: AppModel, _ documentId: String, _ editId: String, accept: Bool) async -> AgentEdit? {
        do {
            let e = try await app.sync.decideAgentEdit(documentId, editId, accept: accept)
            edits[documentId]?.removeAll { $0.id == editId }
            await refreshEdits(app, documentId)
            return e
        } catch {
            editError[documentId] = error.localizedDescription
            return nil
        }
    }

    // MARK: DOC-16

    var importOpen = false
    var importSource: DocumentImportSource = .notion
    var importDestination: DocumentImportDestination = .personal
    var importFile: URL?
    var importing = false
    var importReport: DocumentImportReport?
    var importError: String?

    @discardableResult
    func runImport(_ app: AppModel) async -> DocumentImportReport? {
        guard let url = importFile else { importError = "Pick the export file first."; return nil }
        importing = true
        importError = nil
        defer { importing = false }
        do {
            let data = try Data(contentsOf: url)
            let r = try await app.sync.importDocuments(data, filename: url.lastPathComponent, source: importSource, destination: importDestination)
            importReport = r
            return r
        } catch {
            importError = error.localizedDescription
            return nil
        }
    }

    // MARK: RLS-13

    var generating: Set<String> = []
    var notesError: String?
    var rangeFor: String?
    var rangeFrom: String?
    var rangeTo: String?

    @discardableResult
    func generate(_ app: AppModel, release: String) async -> ReleaseNote? {
        generating.insert(release)
        notesError = nil
        defer { generating.remove(release) }
        do { return try await app.sync.generateReleaseNotes(release: release) } catch { notesError = error.localizedDescription; return nil }
    }

    @discardableResult
    func generate(_ app: AppModel, pipeline: String, from: String, to: String) async -> ReleaseNote? {
        generating.insert(pipeline)
        notesError = nil
        defer { generating.remove(pipeline) }
        do {
            let n = try await app.sync.generateReleaseNotes(pipeline: pipeline, from: from, to: to)
            rangeFor = nil
            return n
        } catch { notesError = error.localizedDescription; return nil }
    }
}

/// The agent's mark: a small sparkle and a word.
struct AgentMark: View {
    var text = "Agent"
    var body: some View {
        HStack(spacing: 4) {
            Image(systemName: "sparkles").font(.system(size: 10, weight: .medium))
            Text(text).font(.inter(11, .medium))
        }
        .foregroundStyle(Color.cAccent)
        .padding(.horizontal, 6).frame(height: 18)
        .background(Color.cAccent.opacity(0.1), in: Capsule())
    }
}

/// A small "sparkles + title" button.
struct AgentButton: View {
    let title: String
    var working = false
    let action: () -> Void
    var body: some View {
        Button(action: action) {
            HStack(spacing: 5) {
                if working { ProgressView().controlSize(.mini) } else { Glyph(name: "sparkles", size: 13) }
                Text(title).font(.inter(12.5, .medium))
            }
            .foregroundStyle(Color.cText2)
            .padding(.horizontal, 9).frame(height: 26)
            .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(working)
    }
}

// MARK: - PROJ-59: Write with agent

/// The composer's "Write with agent" button.
struct WriteWithAgentButton: View {
    @Environment(AppModel.self) private var app
    let projectId: String
    var body: some View {
        let ui = AIWritingUI.shared
        AgentButton(title: ui.drafting.contains(projectId) ? "Writing…" : "Write with agent", working: ui.drafting.contains(projectId)) {
            Task { await ui.draftUpdate(app, projectId) }
        }
        .help("Draft this update from what changed since the last one and the project's channel")
    }
}

/// Under the composer while a draft is in it: what it was drawn from, and a follow-up box.
struct AgentDraftBar: View {
    @Environment(AppModel.self) private var app
    let projectId: String
    let current: String

    var body: some View {
        let ui = AIWritingUI.shared
        @Bindable var b = ui
        if let err = ui.draftError[projectId] {
            Text(err).font(.inter(12)).foregroundStyle(Color.red).fixedSize(horizontal: false, vertical: true)
        }
        if let d = ui.drafts[projectId] {
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 8) {
                    AgentMark(text: "Draft")
                    Text(d.sourceLine).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
                    Spacer()
                    Button("Discard") { ui.discardDraft(projectId) }.buttonStyle(.plain).font(.inter(12)).foregroundStyle(Color.cText3)
                }
                HStack(spacing: 8) {
                    TextField("Ask for changes, such as “shorter” or “mention the beta numbers”", text: Binding(get: { b.followUp[projectId] ?? "" }, set: { b.followUp[projectId] = $0 }))
                        .textFieldStyle(.plain).font(.inter(12.5))
                        .onSubmit { revise() }
                    if ui.drafting.contains(projectId) { ProgressView().controlSize(.mini) }
                }
                .padding(.horizontal, 10).frame(height: 30)
                .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 7))
                .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cAccent.opacity(0.45), lineWidth: 1))
            }
        }
    }

    private func revise() {
        let ui = AIWritingUI.shared
        let text = (ui.followUp[projectId] ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return }
        Task { await ui.draftUpdate(app, projectId, instruction: text, current: current) }
    }
}

// MARK: - DOC-10: Edit with agent

/// The page menu's "Edit with agent…".
struct AgentEditMenuItems: View {
    @Environment(AppModel.self) private var app
    let documentId: String
    var body: some View {
        if app.workspace.canEditDocument(documentId) {
            Divider()
            Button("Edit with agent…") { AIWritingUI.shared.openAsk(documentId) }
        }
    }
}

/// Above the page body: the instruction box while asking, and the agent's pending edits.
struct AgentEditBar: View {
    @Environment(AppModel.self) private var app
    let documentId: String

    var body: some View {
        let ui = AIWritingUI.shared
        @Bindable var b = ui
        let edits = (ui.edits[documentId] ?? []).filter { $0.status == .pending }
        VStack(alignment: .leading, spacing: 8) {
            if ui.asking == documentId {
                VStack(alignment: .leading, spacing: 6) {
                    HStack(spacing: 8) {
                        Image(systemName: "sparkles").font(.system(size: 12, weight: .medium)).foregroundStyle(Color.cAccent)
                        TextField(ui.selection == nil ? "Ask the agent to change this page…" : "Ask the agent to change the selected text…", text: $b.instruction)
                            .textFieldStyle(.plain).font(.inter(13.5))
                            .onSubmit { Task { await ui.runEdit(app, documentId, instruction: ui.instruction, selection: ui.selection) } }
                        if ui.editing.contains(documentId) { ProgressView().controlSize(.small) }
                        Button { ui.asking = nil } label: { Glyph(name: "x", size: 13).foregroundStyle(Color.cText3) }.buttonStyle(.plain)
                    }
                    if let s = ui.selection, let body = app.workspace.documents[documentId]?.body, NSMaxRange(s) <= (body as NSString).length {
                        Text("Selected: “\(String((body as NSString).substring(with: s).prefix(90)))”").font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
                    }
                }
                .padding(.horizontal, 12).padding(.vertical, 9)
                .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
                .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cAccent.opacity(0.5), lineWidth: 1))
            }
            if let err = ui.editError[documentId] { Text(err).font(.inter(12)).foregroundStyle(Color.red) }
            ForEach(edits) { e in
                HStack(spacing: 8) {
                    RoundedRectangle(cornerRadius: 1.5).fill(Self.markColor).frame(width: 3, height: 16)
                    AgentMark()
                    Text("“\(e.instruction)”").font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(1)
                    Text(Self.counts(e)).font(.inter(12)).foregroundStyle(Color.cText3)
                    Spacer()
                    Button("Reject") { Task { await ui.decide(app, documentId, e.id, accept: false) } }
                        .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                    Button("Accept") { Task { await ui.decide(app, documentId, e.id, accept: true) } }
                        .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.cAccent)
                }
                .padding(.horizontal, 10).frame(height: 32)
                .background(Self.markColor.opacity(0.07), in: RoundedRectangle(cornerRadius: 7))
            }
        }
        .task(id: "\(documentId)|\(app.workspace.documents[documentId]?.revision ?? -1)") { await ui.refreshEdits(app, documentId) }
    }

    static let markColor = Color(red: 0.30, green: 0.55, blue: 0.96)

    static func counts(_ e: AgentEdit) -> String {
        [e.added > 0 ? "+\(e.added)" : nil, e.removed > 0 ? "−\(e.removed)" : nil].compactMap { $0 }.joined(separator: " ")
    }
}

/// Blue bars in the page's left margin beside the lines the agent's pending edits wrote.
struct AgentEditGutter: View {
    @Environment(AppModel.self) private var app
    let documentId: String

    var body: some View {
        #if os(macOS)
        let ui = AIWritingUI.shared
        let edits = ui.edits[documentId] ?? []
        if !edits.isEmpty, let tv = MarkdownEditorController.named(DocumentPage.bodyEditor)?.view as? MarkdownNSTextView,
           tv.string == app.workspace.documents[documentId]?.body {
            let marks = AgentEditMarks.marks(tv.string, edits).flatMap(\.lines)
            ZStack(alignment: .topLeading) {
                ForEach(Array(marks.enumerated()), id: \.offset) { _, line in
                    if let first = tv.lineRect(line), let last = tv.lineRect(NSRange(location: max(line.location, NSMaxRange(line) - 1), length: 0)) {
                        RoundedRectangle(cornerRadius: 1.5).fill(AgentEditBar.markColor)
                            .frame(width: 3, height: max(first.height, last.maxY - first.minY) - 4)
                            .offset(x: -14, y: first.minY + 2)
                    }
                }
            }
            .allowsHitTesting(false)
        }
        #endif
    }
}

// MARK: - DOC-16: Import

/// Import from the Documents header menu.
struct DocumentImportButton: View {
    var body: some View {
        Button("Import documents…") {
            let ui = AIWritingUI.shared
            ui.importReport = nil
            ui.importError = nil
            ui.importOpen = true
        }
        .help("Import pages from Notion, Confluence or Google Docs")
    }
}

/// The import panel, over the Documents page.
struct DocumentImportOverlay: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ui = AIWritingUI.shared
        if ui.importOpen {
            ZStack {
                Color.cScrim.onTapGesture { if !ui.importing { ui.importOpen = false } }
                DocumentImportPanel().frame(width: 560).fixedSize(horizontal: false, vertical: true)
            }
        }
    }
}

struct DocumentImportPanel: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let ui = AIWritingUI.shared
        @Bindable var b = ui
        VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 8) {
                Image(systemName: "sparkles").font(.system(size: 13, weight: .medium)).foregroundStyle(Color.cAccent)
                Text("Import with agent").font(.inter(15, .semibold)).foregroundStyle(Color.cText)
                Spacer()
                Button { ui.importOpen = false } label: { Glyph(name: "x", size: 14).foregroundStyle(Color.cText3) }.buttonStyle(.plain)
            }
            if let r = ui.importReport {
                report(r)
            } else {
                Picker("From", selection: $b.importSource) {
                    ForEach(DocumentImportSource.allCases) { s in Text(s.title).tag(s) }
                }
                .pickerStyle(.segmented).labelsHidden()
                if ws.me?.isGuest == false {
                    HStack {
                        BarButton(title: "Import in chat") {
                            ui.importOpen = false
                            AgentChatModel.shared.startImport(app, source: ui.importSource)
                        }
                        Spacer()
                        ImportConnectorButton()
                    }
                    Divider()
                    Text("Or upload an export").font(.inter(13, .medium)).foregroundStyle(Color.cText)
                }
                Text(ui.importSource.hint).font(.inter(12.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                HStack(spacing: 8) {
                    Text("Export").font(.inter(12.5, .medium)).foregroundStyle(Color.cText2).frame(width: 64, alignment: .leading)
                    Text(ui.importFile?.lastPathComponent ?? "No file chosen").font(.inter(12.5)).foregroundStyle(ui.importFile == nil ? Color.cText3 : Color.cText).lineLimit(1)
                    Spacer()
                    #if os(macOS)
                    BarButton(title: "Choose…") { choose() }
                    #endif
                }
                HStack(spacing: 8) {
                    Text("Put in").font(.inter(12.5, .medium)).foregroundStyle(Color.cText2).frame(width: 64, alignment: .leading)
                    Menu {
                        ForEach(destinations(ws), id: \.0) { d in Button(d.0) { ui.importDestination = d.1 } }
                    } label: {
                        Text(title(ws, ui.importDestination)).font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                    }
                    .menuStyle(.button).fixedSize()
                    Spacer()
                }
                Text("Pages come in as copies; the originals stay as they are. My documents keeps them private until you move them.")
                    .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                if let e = ui.importError { Text(e).font(.inter(12.5)).foregroundStyle(Color.red) }
                HStack {
                    Spacer()
                    if ui.importing { ProgressView().controlSize(.small) }
                    BarButton(title: ui.importing ? "Importing…" : "Import", prominent: true) { Task { await ui.runImport(app) } }
                        .disabled(ui.importFile == nil || ui.importing)
                }
            }
        }
        .padding(18)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Color.cBorder, lineWidth: 1))
        .shadow(color: .black.opacity(0.18), radius: 20, y: 8)
    }

    @ViewBuilder private func report(_ r: DocumentImportReport) -> some View {
        let ui = AIWritingUI.shared
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 6) {
                Glyph(name: "check", size: 14).foregroundStyle(Color.green)
                Text(r.summary).font(.inter(13.5, .semibold)).foregroundStyle(Color.cText)
            }
            VStack(alignment: .leading, spacing: 4) {
                ForEach(r.pages.prefix(12), id: \.id) { p in
                    Button { ui.importOpen = false; app.go(.document(p.id)) } label: {
                        HStack(spacing: 6) {
                            Glyph(name: "file-text", size: 12).foregroundStyle(Color.cText3)
                            Text(p.title).font(.inter(12.5)).foregroundStyle(Color.cText)
                        }
                        .padding(.leading, CGFloat(depth(p, in: r)) * 14)
                    }
                    .buttonStyle(.plain)
                }
                if r.pages.count > 12 { Text("and \(r.pages.count - 12) more").font(.inter(12)).foregroundStyle(Color.cText3) }
            }
            if !r.gaps.isEmpty {
                Text("What didn't transfer").font(.inter(12.5, .semibold)).foregroundStyle(Color.cText2).padding(.top, 4)
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(r.gaps, id: \.self) { g in
                        HStack(alignment: .top, spacing: 6) {
                            Text("•").foregroundStyle(Color.cText3)
                            Text(g.line).font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
                        }
                    }
                }
            }
            HStack {
                Spacer()
                BarButton(title: "Import more") { ui.importReport = nil; ui.importFile = nil }
                BarButton(title: "Done", prominent: true) { ui.importOpen = false }
            }
        }
    }

    private func depth(_ p: DocumentImportReport.Page, in r: DocumentImportReport) -> Int {
        var d = 0
        var cur = p.parentId
        while let c = cur, let parent = r.pages.first(where: { $0.id == c }), d < 6 { d += 1; cur = parent.parentId }
        return d
    }

    private func destinations(_ ws: Workspace) -> [(String, DocumentImportDestination)] {
        ws.placeChoices().compactMap { p -> (String, DocumentImportDestination)? in
            switch p {
            case .personal: ("My documents", .personal)
            case .workspace: (ws.placeTitle(p), .workspace)
            case .team(let id): (ws.placeTitle(p), .team(id))
            case .project(let id): (ws.placeTitle(p), .project(id))
            default: nil
            }
        }
    }

    private func title(_ ws: Workspace, _ d: DocumentImportDestination) -> String {
        switch d {
        case .personal: "My documents"
        case .workspace: ws.placeTitle(DocumentPlace.workspace)
        case .team(let id): ws.placeTitle(DocumentPlace.team(id))
        case .project(let id): ws.placeTitle(DocumentPlace.project(id))
        case .page(let id): ws.documents[id]?.title ?? "A page"
        }
    }

    #if os(macOS)
    private func choose() {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = false
        panel.allowedContentTypes = [.zip, .html, .plainText, .init(filenameExtension: "md") ?? .plainText]
        if panel.runModal() == .OK { AIWritingUI.shared.importFile = panel.url }
    }
    #endif
}

// MARK: - RLS-13: Generate notes

/// On a release: have the agent write its note.
struct GenerateNotesButton: View {
    @Environment(AppModel.self) private var app
    let releaseId: String
    var body: some View {
        let ui = AIWritingUI.shared
        let working = ui.generating.contains(releaseId)
        // Beside "Write release note" in the release's view bar: the same bar button (28 pt,
        // 13 pt label, 14 pt glyph) instead of the smaller 26 pt agent chip.
        Button { Task { await ui.generate(app, release: releaseId) } } label: {
            HStack(spacing: 6) {
                if working { ProgressView().controlSize(.mini).frame(width: 14, height: 14) }
                else { Glyph(name: "sparkles", size: 14) }
                Text(working ? "Writing notes…" : "Generate notes").font(.inter(13, .medium))
            }
        }
        .buttonStyle(BarButtonStyle())
        .disabled(working)
        .help("The agent writes the release note from this release's issues, following the pipeline's template")
    }
}

/// On a pipeline's changelog: notes for one release, or a range of a continuous pipeline's.
struct GenerateNotesBarButton: View {
    @Environment(AppModel.self) private var app
    let pipeline: ReleasePipeline
    var body: some View {
        let ws = app.workspace
        let ui = AIWritingUI.shared
        let list = ws.releases(in: pipeline.id)
        Menu {
            if pipeline.type == .continuous {
                Button("For a range of releases…") {
                    ui.rangeFor = pipeline.id
                    ui.rangeFrom = list.last?.id
                    ui.rangeTo = list.first?.id
                }
                Divider()
            }
            ForEach(list.prefix(15)) { r in Button(r.name) { Task { await ui.generate(app, release: r.id) } } }
        } label: {
            HStack(spacing: 5) {
                if ui.generating.contains(pipeline.id) || list.contains(where: { ui.generating.contains($0.id) }) { ProgressView().controlSize(.mini) } else { Glyph(name: "sparkles", size: 13) }
                Text("Generate notes").font(.inter(13, .medium))
            }
            .foregroundStyle(Color.cText2)
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("The agent writes release notes from the issues, following the pipeline's template")
    }
}

/// The range picker for a continuous pipeline, above its changelog.
struct GenerateNotesRangeBar: View {
    @Environment(AppModel.self) private var app
    let pipeline: ReleasePipeline
    var body: some View {
        let ws = app.workspace
        let ui = AIWritingUI.shared
        VStack(alignment: .leading, spacing: 6) {
            if ui.rangeFor == pipeline.id {
                let list = ws.releases(in: pipeline.id)
                HStack(spacing: 8) {
                    Image(systemName: "sparkles").font(.system(size: 12, weight: .medium)).foregroundStyle(Color.cAccent)
                    Text("Notes for releases from").font(.inter(12.5)).foregroundStyle(Color.cText2)
                    picker(list, ui.rangeFrom) { ui.rangeFrom = $0 }
                    Text("to").font(.inter(12.5)).foregroundStyle(Color.cText2)
                    picker(list, ui.rangeTo) { ui.rangeTo = $0 }
                    if let from = ui.rangeFrom, let to = ui.rangeTo {
                        Text("\(ws.releaseRange(pipeline.id, from: from, to: to).count) releases").font(.inter(12)).foregroundStyle(Color.cText3)
                    }
                    Spacer()
                    Button("Cancel") { ui.rangeFor = nil }.buttonStyle(.plain).font(.inter(12.5)).foregroundStyle(Color.cText3)
                    BarButton(title: ui.generating.contains(pipeline.id) ? "Writing…" : "Generate", prominent: true) {
                        if let f = ui.rangeFrom, let t = ui.rangeTo { Task { await ui.generate(app, pipeline: pipeline.id, from: f, to: t) } }
                    }
                }
                .padding(.horizontal, Tokens.pageEdge).frame(height: 44)
                .background(Color.cPanelRaised)
                .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
            }
            if let e = ui.notesError { Text(e).font(.inter(12.5)).foregroundStyle(Color.red).padding(.horizontal, Tokens.pageEdge).padding(.top, 6) }
        }
    }

    private func picker(_ list: [Release], _ value: String?, _ set: @escaping (String) -> Void) -> some View {
        Menu {
            ForEach(list) { r in Button(r.name) { set(r.id) } }
        } label: {
            Text(value.flatMap { app.workspace.releases[$0]?.name } ?? "Pick").font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
        }
        .menuStyle(.button).fixedSize()
    }
}

/// Pipeline settings: the template AI notes follow, and writing one when a release completes.
struct PipelineReleaseNotesSettings: View {
    @Environment(AppModel.self) private var app
    let pipeline: ReleasePipeline
    @State private var template = ""
    @State private var loadedFor = ""

    var body: some View {
        let ws = app.workspace
        SettingsSection(title: "Release notes with agent", detail: "The agent writes notes from a release's issues, following this template. Leave it empty for New, Improved and Fixed sections.") {
            SettingsRow(label: "Write notes when a release completes", detail: "Adds the agent's note to the changelog as each release ships.") {
                Toggle("Write notes when a release completes", isOn: Binding(get: { pipeline.aiNotes }, set: { ws.setPipelineAINotes(pipeline.id, $0) }))
                    .toggleStyle(.tangentSwitch).controlSize(.small).labelsHidden()
            }
            VStack(alignment: .leading, spacing: 8) {
                Text("Template").font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                TextEditor(text: $template)
                    .font(.system(size: 12.5, design: .monospaced)).scrollContentBackground(.hidden)
                    .padding(6).frame(minHeight: 110, maxHeight: 200)
                    .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 7))
                    .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
                HStack {
                    Text("\(template.count) of \(ReleaseNotesTemplate.maxLength) characters").font(.inter(11.5)).foregroundStyle(template.count > ReleaseNotesTemplate.maxLength ? Color.red : Color.cText3)
                    Spacer()
                    Button("Use default") { template = ReleaseNotesTemplate.fallback }.buttonStyle(.plain).font(.inter(12)).foregroundStyle(Color.cText3)
                    BarButton(title: "Save template") { ws.setPipelineNotesTemplate(pipeline.id, template) }
                        .disabled(template.trimmingCharacters(in: .whitespacesAndNewlines) == (pipeline.notesTemplate ?? "") || template.count > ReleaseNotesTemplate.maxLength)
                }
            }
            .padding(.horizontal, 14).padding(.vertical, 12)
        }
        .id("release-ai-notes")
        .onAppear { load() }
        .onChange(of: pipeline.id) { load() }
        .onChange(of: pipeline.notesTemplate) { load() }
    }

    private func load() {
        template = pipeline.notesTemplate ?? ""
        loadedFor = pipeline.id
    }
}
