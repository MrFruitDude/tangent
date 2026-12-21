import SwiftUI
import TangentKit

// Releases (RLS-01..RLS-03, RLS-06..RLS-09, RLS-12, RLS-14): the sidebar's Releases page (every
// pipeline), a pipeline's page with its Releases and Changelog tabs, the release page (its
// summary above the issue list), the issue sidebar's Release property, the release filters,
// and Settings › Releases (pipelines, stages, Recently deleted, the pipeline limit).

@MainActor
@Observable
final class ReleasesUI {
    static let shared = ReleasesUI()
    enum Tab: String, CaseIterable { case releases, changelog
        var title: String { self == .releases ? "Releases" : "Changelog" }
    }
    var tab: Tab = .releases
    var creatingPipeline = false
    var creatingRelease: String?
    /// A note being written: (pipeline, release it starts with, the note being edited).
    var noteDraft: NoteDraft?
    var settings = ReleaseSettings()
    var settingsLoaded = false
    var lastError: String?
    /// The pipeline Settings › Releases shows the stages of.
    var editingPipeline: String?
    /// The pipeline whose "Delete pipeline" confirmation is open.
    var confirmingDelete: String?

    /// Whether I may create, edit and delete pipelines (RLS-04): the workspace permission
    /// `manage_release_pipelines` (admins by default; owners can let members).
    func canManage(_ app: AppModel) -> Bool { app.workspace.canManagePipelines(app.memberAdmin.permissions) }
    /// Whether I may make a pipeline: those who manage pipelines, and team owners for their teams.
    func canCreate(_ app: AppModel) -> Bool { app.workspace.canCreatePipeline(permissions: app.memberAdmin.permissions) }

    struct NoteDraft: Identifiable, Equatable {
        var id = UUID()
        var pipelineId: String
        var noteId: String?
        var title = ""
        var content = ""
        var releaseIds: [String] = []
    }

    func load(_ app: AppModel) async {
        guard app.workspace.meId != nil else { return }
        if let s = try? await app.sync.releaseSettings() { settings = s; settingsLoaded = true }
    }

    func setLimit(_ limit: Int?, _ app: AppModel) async {
        do { settings = try await app.sync.setPipelineLimit(limit); lastError = nil } catch { lastError = "\(error)" }
    }
}

// MARK: Releases page (sidebar)

struct ReleasesPage: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let ui = ReleasesUI.shared
        @Bindable var bui = ui
        let list = ws.activePipelines
        VStack(spacing: 0) {
            PageBar {
                Text("\(list.count) pipeline\(list.count == 1 ? "" : "s")").font(.inter(13)).foregroundStyle(Color.cText3)
            } trailing: {
                if ui.canCreate(app) {
                    BarButton(title: "Settings", glyph: "settings") { app.go(.settings(.releases)) }
                    BarButton(title: "New pipeline", glyph: "plus") { ui.creatingPipeline = true }
                }
            }
            if list.isEmpty {
                PageEmpty(glyph: "git-branch", title: "No release pipelines",
                          detail: ui.canCreate(app) ? "A pipeline follows one product and environment from build to production, and groups the issues that ship into releases."
                              : "A pipeline follows one product from build to production. Admins and team owners set pipelines up.",
                          art: .glyph("git-branch"), actionTitle: ui.canCreate(app) ? "New pipeline" : nil) { ui.creatingPipeline = true }
            } else {
                ScrollView {
                    LazyVStack(spacing: 0) {
                        header
                        ForEach(list) { p in PipelineRow(pipeline: p) }
                    }
                }
            }
        }
        .task { await ui.load(app) }
        .sheet(isPresented: $bui.creatingPipeline) { NewPipelineSheet { ui.creatingPipeline = false }.environment(app) }
        .modifier(PipelineDeleteConfirmation())
    }

    private var header: some View {
        HStack(spacing: 12) {
            Text("Name").frame(maxWidth: .infinity, alignment: .leading)
            Text("Type").frame(width: 100, alignment: .leading)
            Text("Latest release").frame(width: 160, alignment: .leading)
            Text("Releases").frame(width: 70, alignment: .trailing)
        }
        .font(.inter(12, .medium)).foregroundStyle(Color.cText3)
        .padding(.horizontal, PageRow<EmptyView>.contentLeading).frame(height: 32)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
    }
}

struct PipelineRow: View {
    @Environment(AppModel.self) private var app
    let pipeline: ReleasePipeline

    var body: some View {
        let ws = app.workspace
        let rels = ws.releases(in: pipeline.id)
        let latest = rels.max { $0.date < $1.date }
        PageRow(height: Tokens.rowHeight, action: { ReleasesUI.shared.tab = .releases; app.go(.pipeline(pipeline.id)) }) {
            HStack(spacing: 8) {
                Glyph(name: "git-branch", size: 14).foregroundStyle(Color.cText3)
                Text(pipeline.name).font(.inter(13.5, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                if pipeline.isProduction { Tag(text: "Production") }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            Text(pipeline.type.title).font(.inter(12.5)).foregroundStyle(Color.cText2).frame(width: 100, alignment: .leading)
            Text(latest.map { "\($0.name) · \(DateText.short($0.date))" } ?? "None yet").font(.inter(12.5)).foregroundStyle(Color.cText2)
                .lineLimit(1).frame(width: 160, alignment: .leading)
            Text("\(rels.count)").font(.inter(12.5)).foregroundStyle(Color.cText3).frame(width: 70, alignment: .trailing)
        }
        .contextMenu {
            Button("Open") { app.go(.pipeline(pipeline.id)) }
            if ReleasesUI.shared.canManage(app) {
                Button("Pipeline settings") { ReleasesUI.shared.editingPipeline = pipeline.id; app.go(.settings(.releases)) }
                Divider()
                Button("Delete pipeline…") { ReleasesUI.shared.confirmingDelete = pipeline.id }
            }
        }
    }
}

/// A small outlined word, such as "Production" or "Frozen".
struct Tag: View {
    let text: String
    var color: Color = .cText3
    var body: some View {
        Text(text).font(.inter(11, .medium)).foregroundStyle(color)
            .padding(.horizontal, 6).frame(height: 18)
            .overlay(Capsule().strokeBorder(Color.cBorder, lineWidth: 1))
    }
}

// MARK: Pipeline page

struct PipelinePage: View {
    @Environment(AppModel.self) private var app
    let pipelineId: String

    var body: some View {
        let ws = app.workspace
        let ui = ReleasesUI.shared
        @Bindable var bui = ui
        if let p = ws.releasePipelines[pipelineId] {
            VStack(spacing: 0) {
                PageBar(tabs: true) {
                    ForEach(ReleasesUI.Tab.allCases, id: \.self) { t in
                        InitiativePill(label: t.title, on: ui.tab == t) { ui.tab = t }
                    }
                    Text("\(p.type.title)\(p.isProduction ? " · Production" : "")").font(.inter(12.5)).foregroundStyle(Color.cText3).padding(.leading, 6)
                } trailing: {
                    if ui.canManage(app) { BarButton(title: "Settings", glyph: "settings") { ui.editingPipeline = p.id; app.go(.settings(.releases)) } }
                    if ui.tab == .releases {
                        BarButton(title: "New release", glyph: "plus") { ui.creatingRelease = p.id }
                    } else {
                        GenerateNotesBarButton(pipeline: p)  // RLS-13
                        BarButton(title: "New release note", glyph: "plus") { ui.noteDraft = .init(pipelineId: p.id) }
                    }
                }
                if p.deletedAt != nil {
                    PageEmpty(glyph: "trash-2", title: "\(p.name) is in Recently deleted",
                              detail: "Restore it to see and change its releases. It is removed for good \(p.purgesAt.map { "on " + DateText.short($0) } ?? "after 30 days").",
                              actionTitle: ui.canManage(app) ? "Restore pipeline" : nil) { ws.restorePipeline(p.id) }
                } else if ui.tab == .releases {
                    ReleaseList(pipeline: p)
                } else {
                    GenerateNotesRangeBar(pipeline: p)  // RLS-13
                    ChangelogList(pipeline: p)
                }
            }
            .sheet(item: Binding(get: { ui.creatingRelease.map { IdBox(id: $0) } }, set: { ui.creatingRelease = $0?.id })) { box in
                NewReleaseSheet(pipelineId: box.id) { ui.creatingRelease = nil }.environment(app)
            }
            .sheet(item: $bui.noteDraft) { d in NoteSheet(draft: d) { ui.noteDraft = nil }.environment(app) }
            .task { await ui.load(app) }
        } else {
            PageEmpty(glyph: "git-branch", title: "This pipeline is gone", detail: "It was removed, or you can no longer see it.")
        }
    }
}

struct IdBox: Identifiable { let id: String }

/// A pipeline's releases: open ones first, then shipped ones.
struct ReleaseList: View {
    @Environment(AppModel.self) private var app
    let pipeline: ReleasePipeline

    var body: some View {
        let ws = app.workspace
        let rels = ws.releases(in: pipeline.id)
        if rels.isEmpty {
            PageEmpty(glyph: "git-branch", title: "No releases yet",
                      detail: pipeline.type == .continuous
                          ? "Each deploy that reaches this pipeline becomes a release with the issues it shipped."
                          : "Plan a release, give it dates, and let issues collect in it until it ships.",
                      art: .glyph("git-branch"), actionTitle: "New release") { ReleasesUI.shared.creatingRelease = pipeline.id }
        } else {
            ScrollView {
                LazyVStack(spacing: 0) {
                    let open = rels.filter { ws.releaseStatus($0).isOpen }
                    let done = rels.filter { !ws.releaseStatus($0).isOpen }
                    if !open.isEmpty {
                        PageSectionHeader(title: "Upcoming", count: open.count, band: true)
                        ForEach(open) { ReleaseRow(release: $0) }
                    }
                    if !done.isEmpty {
                        PageSectionHeader(title: "Shipped", count: done.count, band: true)
                        ForEach(done) { ReleaseRow(release: $0) }
                    }
                }
            }
        }
    }
}

struct ReleaseRow: View {
    @Environment(AppModel.self) private var app
    let release: Release

    var body: some View {
        let ws = app.workspace
        let stage = release.stageId.flatMap { ws.releaseStages[$0] }
        PageRow(height: Tokens.rowHeight, action: { app.go(.release(release.id)) }) {
            StageDot(stage: stage)
            Text(release.name).font(.inter(13.5, .medium)).foregroundStyle(Color.cText).lineLimit(1)
            if let v = release.version, v != release.name { Text(v).font(.inter(12.5)).foregroundStyle(Color.cText3) }
            if let sha = release.commitSha { Text(String(sha.prefix(7))).font(.system(size: 11.5, design: .monospaced)).foregroundStyle(Color.cText3) }
            Spacer()
            if stage?.frozen == true { Tag(text: "Frozen") }
            Text(stage?.name ?? "No stage").font(.inter(12.5)).foregroundStyle(Color.cText2).frame(width: 110, alignment: .leading)
            Text(dateText(release, ws)).font(.inter(12.5)).foregroundStyle(Color.cText3).lineLimit(1).frame(width: 150, alignment: .leading)
            let n = ws.issues(inRelease: release.id).count
            Text(n == 1 ? "1 issue" : "\(n) issues").font(.inter(12.5)).foregroundStyle(Color.cText3).frame(width: 70, alignment: .trailing)
        }
        .contextMenu {
            Menu("Move to stage") {
                ForEach(ws.stages(of: release.pipelineId)) { s in Button(s.name) { ws.setReleaseStage(release.id, s.id) } }
            }
            Button("Write release note") { ReleasesUI.shared.noteDraft = .init(pipelineId: release.pipelineId, releaseIds: [release.id]) }
            Divider()
            Button("Delete release") { ws.deleteRelease(release.id) }
        }
    }

    private func dateText(_ r: Release, _ ws: Workspace) -> String {
        if let c = r.completedAt { return "Shipped " + DateText.short(c) }
        if let t = r.targetDate { return "Target " + t }
        return DateText.short(r.createdAt)
    }
}

struct StageDot: View {
    let stage: ReleaseStage?
    var body: some View {
        let color = Color(hexString: stage?.color ?? "#8A8F98")
        ZStack {
            switch stage?.type ?? .planned {
            case .planned: Circle().strokeBorder(color, style: StrokeStyle(lineWidth: 1.5, dash: [2, 1.6]))
            case .started: Circle().strokeBorder(color, lineWidth: 1.5); Circle().trim(from: 0, to: 0.5).fill(color).rotationEffect(.degrees(-90)).padding(3)
            case .completed: Circle().fill(color); Image(systemName: "checkmark").font(.system(size: 7, weight: .bold)).foregroundStyle(.white)
            case .canceled: Circle().fill(color.opacity(0.6)); Image(systemName: "xmark").font(.system(size: 6.5, weight: .bold)).foregroundStyle(.white)
            }
        }
        .frame(width: 14, height: 14)
    }
}

/// A pipeline's release notes, newest first (RLS-14).
struct ChangelogList: View {
    @Environment(AppModel.self) private var app
    let pipeline: ReleasePipeline

    var body: some View {
        let ws = app.workspace
        let notes = ws.changelog(of: pipeline.id)
        if notes.isEmpty {
            PageEmpty(glyph: "file-text", title: "No release notes yet",
                      detail: pipeline.autoChangelog && pipeline.isProduction
                          ? "A note is added here each time a release reaches production. You can also write one."
                          : "Write notes about what each release changed; they collect here, newest first.",
                      art: .documents, actionTitle: "New release note") { ReleasesUI.shared.noteDraft = .init(pipelineId: pipeline.id) }
        } else {
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 0) {
                    ForEach(notes) { n in ChangelogEntry(note: n) }
                }
                .padding(.vertical, 18)
                .frame(maxWidth: 720, alignment: .leading)
                .frame(maxWidth: .infinity)
            }
        }
    }
}

struct ChangelogEntry: View {
    @Environment(AppModel.self) private var app
    let note: ReleaseNote

    var body: some View {
        let ws = app.workspace
        HStack(alignment: .top, spacing: 22) {
            Text(DateText.short(ws.noteDate(note))).font(.inter(12.5, .medium)).foregroundStyle(Color.cText3).frame(width: 70, alignment: .leading)
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 8) {
                    Text(ws.noteTitle(note)).font(.inter(16, .semibold)).foregroundStyle(Color.cText)
                    if note.generated { Tag(text: "Auto") }
                    if note.ai != nil { AgentMark(text: "Written by agent") }
                    Spacer()
                    Menu {
                        Button("Edit") {
                            ReleasesUI.shared.noteDraft = .init(pipelineId: note.pipelineId, noteId: note.id, title: note.title ?? "", content: note.content, releaseIds: note.releaseIds)
                        }
                        Button("Delete") { ws.deleteNote(note.id) }
                    } label: { Glyph(name: "ellipsis", size: 14).foregroundStyle(Color.cText3) }
                    .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                }
                HStack(spacing: 6) {
                    ForEach(note.releaseIds.compactMap { ws.releases[$0] }) { r in
                        Button { app.go(.release(r.id)) } label: { Tag(text: r.name, color: .cText2) }.buttonStyle(.plain)
                    }
                }
                // Rendered as the server sent it to me (generated notes leave out what I can't see).
                MarkdownEditor(text: .constant(note.content), placeholder: "", size: 13.5, editable: false)
                ReleaseNoteIssues(issues: ws.noteIssues(note))
            }
        }
        .padding(.horizontal, Tokens.pageEdge).padding(.vertical, 16)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline).padding(.leading, Tokens.pageEdge) }
    }
}

// MARK: Release page (summary above its issues)

struct ReleaseSummary: View {
    @Environment(AppModel.self) private var app
    let releaseId: String

    var body: some View {
        let ws = app.workspace
        let ui = ReleasesUI.shared
        @Bindable var bui = ui
        if let r = ws.releases[releaseId] {
            // The stage, version, commit and dates are in the view bar (`ReleaseBarDetails`); the
            // description and release notes stay here, under it.
            VStack(alignment: .leading, spacing: 10) {
                ReleaseDescriptionField(release: r)
                ForEach(ws.notes(ofRelease: r.id)) { n in
                    VStack(alignment: .leading, spacing: 4) {
                        HStack(spacing: 6) {
                            Glyph(name: "file-text", size: 12).foregroundStyle(Color.cText3)
                            Text(ws.noteTitle(n)).font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                            if n.generated { Tag(text: "Auto") }
                            if n.ai != nil { AgentMark(text: "Written by agent") }
                        }
                        MarkdownEditor(text: .constant(n.content), placeholder: "", size: 12.5, editable: false).frame(maxHeight: 140)
                        ReleaseNoteIssues(issues: Array(ws.noteIssues(n).prefix(8)))
                    }
                    .padding(10).frame(maxWidth: .infinity, alignment: .leading)
                    .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
                }
            }
            .padding(.horizontal, PageRow<EmptyView>.contentLeading).padding(.vertical, 10)
            .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
            .sheet(item: $bui.noteDraft) { d in NoteSheet(draft: d) { ui.noteDraft = nil }.environment(app) }
        }
    }
}

/// A release's stage, version, commit and dates, at the start of its view bar
/// (macOS/Chrome.swift `ViewBar`).
struct ReleaseBarDetails: View {
    @Environment(AppModel.self) private var app
    let releaseId: String

    var body: some View {
        let ws = app.workspace
        if let r = ws.releases[releaseId] {
            let stage = r.stageId.flatMap { ws.releaseStages[$0] }
            HStack(spacing: 8) {
                Menu {
                    ForEach(ws.stages(of: r.pipelineId)) { s in
                        Button { ws.setReleaseStage(r.id, s.id) } label: { s.id == r.stageId ? Label(s.name, systemImage: "checkmark") : Label(s.name, systemImage: "circle") }
                    }
                } label: { Chip { StageDot(stage: stage); Text(stage?.name ?? "Stage") } }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                if stage?.frozen == true { Tag(text: "Frozen") }
                // Emptying either and pressing Return clears it: a release may have no version or commit.
                ReleaseChipField(title: "Version", value: r.version ?? "", width: 70, clears: true) { ws.updateRelease(r.id, ["version": $0.isEmpty ? .null : .string($0)]) }
                ReleaseChipField(title: "Commit", value: r.commitSha ?? "", width: 90, clears: true) { ws.updateRelease(r.id, ["commit_sha": $0.isEmpty ? .null : .string($0)]) }
                if let t = r.targetDate { Chip { Glyph(name: "calendar", size: 12); Text("Target \(t)") } }
                if let c = r.completedAt { Chip { Glyph(name: "check", size: 12); Text("Shipped \(DateText.short(c))") } }
            }
        }
    }
}

/// A release's note actions, before the list controls in its view bar.
struct ReleaseBarActions: View {
    @Environment(AppModel.self) private var app
    let releaseId: String

    var body: some View {
        if let r = app.workspace.releases[releaseId] {
            HStack(spacing: 6) {
                GenerateNotesButton(releaseId: r.id)  // RLS-13
                BarButton(title: "Write release note", glyph: "file-text") { ReleasesUI.shared.noteDraft = .init(pipelineId: r.pipelineId, releaseIds: [r.id]) }
            }
            .padding(.trailing, 4)
        }
    }
}

/// "Version 1.4.0" as one chip whose value edits in place (a release's version and commit, a
/// customer's revenue and size). Before, a bordered 28 pt text field sat inside the 26 pt chip:
/// two borders, the field's cut off at the chip's edge. The chip is as wide as its value; an
/// empty value shows its placeholder in ink 3, so "None" never reads as a commit named None.
struct ReleaseChipField: View {
    let title: String
    let value: String
    /// The widest the value draws; longer values (a full commit SHA) are cut at this width.
    var width: CGFloat = 220
    var placeholder = "None"
    /// Shown after the value, in ink 3 ("ARR").
    var suffix: String? = nil
    /// What the chip shows while not editing ("$240K" for 240000); editing shows `value`.
    var display: (String) -> String = { $0 }
    /// Emptying the field clears the value (else the old value comes back, as in CommitField).
    var clears = false
    let commit: (String) -> Void
    @State private var draft = ""
    @FocusState private var focused: Bool

    var body: some View {
        HStack(spacing: 6) {
            Text(title).foregroundStyle(Color.cText3)
            // The hidden text sizes the field to what it holds, plus room for the caret.
            Text(draft.isEmpty ? placeholder : draft).lineLimit(1).hidden()
                .padding(.trailing, 2)
                .frame(minWidth: 12, maxWidth: width, alignment: .leading)
                .overlay(alignment: .leading) {
                    TextField("", text: $draft, prompt: Text(placeholder).foregroundStyle(Color.cText3))
                        .textFieldStyle(.plain).foregroundStyle(Color.cText)
                        .focused($focused)
                        .onSubmit(save)
                }
            if let suffix { Text(suffix).foregroundStyle(Color.cText3) }
        }
        .font(.inter(12.5, .medium))
        .padding(.horizontal, 9).frame(height: 26)
        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(focused ? Color.cAccent : Color.cBorder, lineWidth: 1))
        .fixedSize()
        .onAppear { draft = display(value) }
        .onChange(of: value) { _, v in if !focused { draft = display(v) } }
        .onChange(of: focused) { _, f in if f { draft = value } else { save() } }
    }

    private func save() {
        if let c = ChipFieldSave.commit(draft: draft, value: value, shown: display(value), clears: clears) { commit(c) }
        if !focused { draft = display(value) }
    }
}

// MARK: Issue sidebar (RLS-09)

/// The issue's releases as a chip; the menu adds it to an open release or removes it.
struct ReleaseMenu: View {
    @Environment(AppModel.self) private var app
    let issueId: String

    var body: some View {
        let ws = app.workspace
        let mine = ws.releases(ofIssue: issueId)
        // RLS-04: pipelines linked to the issue's team come first, as suggestions.
        let groups = ws.pipelinesForAdding(issue: issueId)
        Menu {
            if groups.suggested.contains(where: { !ws.releases(in: $0.id).isEmpty }) {
                Section("Suggested for this team") { pipelineMenus(groups.suggested, mine) }
                Section { pipelineMenus(groups.others, mine) }
            } else {
                pipelineMenus(groups.others, mine)
            }
            if !mine.isEmpty {
                Divider()
                ForEach(mine) { r in Button("Open \(r.name)") { app.go(.release(r.id)) } }
            }
        } label: {
            Chip {
                Glyph(name: "git-branch", size: 12)
                Text(mine.first.map { mine.count > 1 ? "\($0.name) +\(mine.count - 1)" : $0.name } ?? "Add to release").lineLimit(1)
            }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help(mine.map { r in "\(ws.releasePipelines[r.pipelineId]?.name ?? "") · \(r.name)" }.joined(separator: "\n"))
    }

    @ViewBuilder
    private func pipelineMenus(_ pipelines: [ReleasePipeline], _ mine: [Release]) -> some View {
        let ws = app.workspace
        ForEach(pipelines) { p in
            let rels = ws.releases(in: p.id)
            if !rels.isEmpty {
                Menu(p.name) {
                    ForEach(rels) { r in
                        let has = mine.contains { $0.id == r.id }
                        Button { has ? ws.removeIssue(issueId, fromRelease: r.id) : ws.addIssues([issueId], toRelease: r.id) } label: {
                            has ? Label(r.name, systemImage: "checkmark") : Label(r.name, systemImage: "circle")
                        }
                    }
                }
            }
        }
    }
}

// MARK: Filters (RLS-09)

extension AppModel {
    func releaseFilterOptions(_ field: FilterCondition.Field) -> [FilterOption] {
        let ws = workspace
        switch field {
        case .release:
            return [FilterOption(value: nil, title: "No release", icon: .glyph("git-branch"))]
                + ws.activePipelines.flatMap { p in ws.releases(in: p.id).map { FilterOption(value: $0.id, title: "\(p.name) · \($0.name)", icon: .glyph("git-branch")) } }
        case .releasePipeline:
            return [FilterOption(value: nil, title: "No release", icon: .glyph("git-branch"))]
                + ws.activePipelines.map { FilterOption(value: $0.id, title: $0.name, icon: .glyph("git-branch")) }
        default:
            return ws.activePipelines.flatMap { p in ws.stages(of: p.id).map { FilterOption(value: $0.id, title: "\(p.name) · \($0.name)", icon: .label($0.color)) } }
        }
    }
}

// MARK: Sheets

struct NewPipelineSheet: View {
    @Environment(AppModel.self) private var app
    let done: () -> Void
    @State private var name = ""
    @State private var type: ReleasePipelineType = .continuous
    @State private var production = true
    /// Linked teams; nil until the sheet appears (then the defaults: a team owner's own teams).
    @State private var teamIds: [String]?

    var body: some View {
        let ui = ReleasesUI.shared
        let ws = app.workspace
        let perms = app.memberAdmin.permissions
        let chosen = teamIds ?? ws.defaultPipelineTeams(permissions: perms)
        VStack(alignment: .leading, spacing: 14) {
            Text("New release pipeline").font(.inter(15, .semibold)).foregroundStyle(Color.cText)
            TextField("Pipeline name, such as iOS or Web app", text: $name).textFieldStyle(.roundedBorder)
            Picker("Type", selection: $type) { ForEach(ReleasePipelineType.allCases, id: \.self) { Text($0.title).tag($0) } }.pickerStyle(.segmented)
            Text(type.blurb).font(.inter(12.5)).foregroundStyle(Color.cText3)
            Toggle("Production environment", isOn: $production).toggleStyle(.tangentSwitch).controlSize(.small)
            HStack(spacing: 8) {
                Text("Teams").font(.inter(12.5)).foregroundStyle(Color.cText2)
                Menu {
                    ForEach(ws.pipelineCreationTeams(permissions: perms)) { t in
                        Toggle(t.name, isOn: Binding(get: { chosen.contains(t.id) }, set: { on in
                            teamIds = on ? chosen + [t.id] : chosen.filter { $0 != t.id }
                        }))
                    }
                } label: {
                    Chip { Glyph(name: "users", size: 12); Text(chosen.isEmpty ? "No teams" : chosen.compactMap { ws.teams[$0]?.name }.joined(separator: ", ")).lineLimit(1) }
                }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                .accessibilityIdentifier("new-pipeline-teams")
            }
            Text(ui.canManage(app) ? "Linked teams' owners can change the pipeline too, and its releases are suggested first for their issues."
                 : "You can make pipelines for the teams you own. Their releases are suggested first for those teams' issues.")
                .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
            if ui.settings.atLimit {
                Text("This workspace has reached its limit of \(ui.settings.pipelineLimit ?? 0) pipelines.").font(.inter(12.5)).foregroundStyle(Color.red)
            }
            HStack {
                Spacer()
                BarButton(title: "Cancel", action: done)
                BarButton(title: "Create pipeline", prominent: true) { create() }
                    .disabled(name.trimmingCharacters(in: .whitespaces).isEmpty || !ws.mayCreatePipeline(teamIds: chosen, permissions: perms))
            }
        }
        .padding(20).frame(width: 440)
    }

    private func create() {
        let n = name.trimmingCharacters(in: .whitespaces)
        let perms = app.memberAdmin.permissions
        let chosen = teamIds ?? app.workspace.defaultPipelineTeams(permissions: perms)
        guard !n.isEmpty, app.workspace.mayCreatePipeline(teamIds: chosen, permissions: perms) else { return }
        let id = app.workspace.createPipeline(name: n, type: type, isProduction: production, teamIds: chosen)
        done()
        app.go(.pipeline(id))
    }
}

struct NewReleaseSheet: View {
    @Environment(AppModel.self) private var app
    let pipelineId: String
    let done: () -> Void
    @State private var name = ""
    @State private var version = ""
    @State private var sha = ""
    @State private var target = ""
    @State private var stageId: String?

    var body: some View {
        let ws = app.workspace
        VStack(alignment: .leading, spacing: 12) {
            Text("New release in \(ws.releasePipelines[pipelineId]?.name ?? "")").font(.inter(15, .semibold)).foregroundStyle(Color.cText)
            TextField("Name, such as 4.2", text: $name).textFieldStyle(.roundedBorder)
            HStack {
                TextField("Version (optional)", text: $version).textFieldStyle(.roundedBorder)
                TextField("Commit SHA (optional)", text: $sha).textFieldStyle(.roundedBorder)
            }
            if ws.releasePipelines[pipelineId]?.type == .scheduled {
                TextField("Target date (YYYY-MM-DD)", text: $target).textFieldStyle(.roundedBorder)
            }
            Picker("Stage", selection: $stageId) {
                Text("Default").tag(String?.none)
                ForEach(ws.stages(of: pipelineId)) { Text($0.name).tag(String?.some($0.id)) }
            }
            HStack {
                Spacer()
                BarButton(title: "Cancel", action: done)
                BarButton(title: "Create release", prominent: true) {
                    let n = name.trimmingCharacters(in: .whitespaces)
                    guard !n.isEmpty else { return }
                    let id = ws.createRelease(pipeline: pipelineId, name: n, version: version, commitSha: sha, stageId: stageId, targetDate: target.isEmpty ? nil : target)
                    done()
                    app.go(.release(id))
                }
            }
        }
        .padding(20).frame(width: 460)
    }
}

struct NoteSheet: View {
    @Environment(AppModel.self) private var app
    @State var draft: ReleasesUI.NoteDraft
    let done: () -> Void

    var body: some View {
        let ws = app.workspace
        VStack(alignment: .leading, spacing: 12) {
            Text(draft.noteId == nil ? "New release note" : "Edit release note").font(.inter(15, .semibold)).foregroundStyle(Color.cText)
            TextField("Title (optional; named after its releases)", text: $draft.title).textFieldStyle(.roundedBorder)
            MarkdownEditor(text: $draft.content, placeholder: "What changed in this release?", size: 13.5, name: "release-note")
                .frame(minHeight: 120, maxHeight: 260, alignment: .top)
                .padding(8).background(Color.cPanel, in: RoundedRectangle(cornerRadius: 7))
                .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
            Text("Covers").font(.inter(12, .medium)).foregroundStyle(Color.cText3)
            ScrollView {
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(ws.releases(in: draft.pipelineId)) { r in
                        Toggle(r.name, isOn: Binding(get: { draft.releaseIds.contains(r.id) }, set: { on in
                            if on { draft.releaseIds.append(r.id) } else { draft.releaseIds.removeAll { $0 == r.id } }
                        }))
                        .releaseCheckbox().font(.inter(12.5))
                    }
                }
            }
            .frame(maxHeight: 110)
            HStack {
                Spacer()
                BarButton(title: "Cancel", action: done)
                BarButton(title: draft.noteId == nil ? "Add to changelog" : "Save", prominent: true) {
                    if let id = draft.noteId {
                        ws.editNote(id, title: draft.title, content: draft.content, releaseIds: draft.releaseIds)
                    } else {
                        ws.createNote(pipeline: draft.pipelineId, title: draft.title, content: draft.content, releaseIds: draft.releaseIds)
                    }
                    done()
                }
                .disabled(draft.releaseIds.isEmpty || draft.content.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(20).frame(width: 520)
    }
}

/// Every "Delete pipeline" asks first (TangentKit `pipelineDeletePrompt`).
struct PipelineDeleteConfirmation: ViewModifier {
    @Environment(AppModel.self) private var app

    func body(content: Content) -> some View {
        let ws = app.workspace
        let ui = ReleasesUI.shared
        let prompt = ui.confirmingDelete.flatMap { ws.pipelineDeletePrompt($0) }
        content.alert(prompt?.title ?? "Delete pipeline?", isPresented: Binding(get: { ui.confirmingDelete != nil }, set: { if !$0 { ui.confirmingDelete = nil } })) {
            Button(prompt?.confirm ?? "Delete pipeline", role: .destructive) {
                if let id = ui.confirmingDelete { ws.deletePipeline(id) }
                ui.confirmingDelete = nil
            }
            Button("Cancel", role: .cancel) { ui.confirmingDelete = nil }
        } message: {
            Text(prompt?.message ?? "")
        }
    }
}

/// The release page's description: Markdown, saved when you leave the field or press Return.
struct ReleaseDescriptionField: View {
    @Environment(AppModel.self) private var app
    let release: Release
    @State private var text = ""
    @FocusState private var focused: Bool

    var body: some View {
        let ws = app.workspace
        TextField("", text: $text, prompt: Text("Add a description…").foregroundStyle(Color.cText3), axis: .vertical)
            .textFieldStyle(.plain).font(.inter(13)).foregroundStyle(Color.cText2)
            .lineLimit(1...8)
            .focused($focused)
            .onSubmit { ws.setReleaseDescription(release.id, text) }
            .onChange(of: focused) { _, now in if !now { ws.setReleaseDescription(release.id, text) } }
            .onAppear { text = release.description }
            .onChange(of: release.description) { _, d in if !focused { text = d } }
            .accessibilityLabel("Release description")
    }
}

// MARK: Settings › Releases

struct ReleaseSettingsPage: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let ui = ReleasesUI.shared
        VStack(alignment: .leading, spacing: 0) {
            Text("Releases").font(.inter(22, .semibold)).foregroundStyle(Color.cText).padding(.bottom, 6)
            Text("Pipelines follow a product from build to production and group the issues that ship into releases.")
                .font(.inter(12.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true).padding(.bottom, 22)
            if let e = ws.lastError ?? ui.lastError { Text(e).font(.inter(12.5)).foregroundStyle(Color.red).padding(.bottom, 12) }
            let manage = ui.canManage(app)
            SettingsSection(title: "Pipelines", detail: limitText(ui.settings) + (manage ? "" : " Admins, and owners of every team linked to a pipeline, change it.")) {
                if ws.activePipelines.isEmpty {
                    SettingsRow(label: "No pipelines yet", last: true) {
                        if ui.canCreate(app) { BarButton(title: "New pipeline", glyph: "plus") { ui.creatingPipeline = true } }
                    }
                }
                ForEach(Array(ws.activePipelines.enumerated()), id: \.element.id) { i, p in
                    // RLS-04: a pipeline linked to teams is edited by admins and owners of every linked team.
                    PipelineSettingsRow(pipeline: p, last: i == ws.activePipelines.count - 1, manage: ws.canEditPipeline(p.id, permissions: app.memberAdmin.permissions))
                }
            }
            if let id = ui.editingPipeline ?? ws.activePipelines.first?.id, let p = ws.releasePipelines[id], p.deletedAt == nil,
               ws.canEditPipeline(p.id, permissions: app.memberAdmin.permissions) {
                PipelineDetailSettings(pipeline: p)  // ReleaseAutomationViews.swift (RLS-04, 05, 15, 16)
                PipelineReleaseNotesSettings(pipeline: p)  // RLS-13 (AIWritingViews.swift)
                StagesEditor(pipeline: p).id("release-stages")
            }
            if manage, !ws.deletedPipelines.isEmpty {
                SettingsSection(title: "Recently deleted pipelines", detail: "Restore a pipeline within 30 days; after that it is removed with its releases.") {
                    ForEach(Array(ws.deletedPipelines.enumerated()), id: \.element.id) { i, p in
                        SettingsRow(label: p.name, detail: p.purgesAt.map { "Removed for good on \(DateText.short($0))" }, last: i == ws.deletedPipelines.count - 1) {
                            BarButton(title: "Restore") { ws.restorePipeline(p.id) }
                            BarButton(title: "Delete now") { ws.purgePipeline(p.id) }
                        }
                    }
                }
                .id("release-deleted")
            }
            if ws.me?.isAdmin == true { LimitEditor().id("release-limit") }
        }
        .task { await ui.load(app) }
        .modifier(PipelineDeleteConfirmation())
        .sheet(isPresented: Binding(get: { ui.creatingPipeline }, set: { ui.creatingPipeline = $0 })) { NewPipelineSheet { ui.creatingPipeline = false }.environment(app) }
    }

    private func limitText(_ s: ReleaseSettings) -> String {
        s.pipelineLimit.map { "\(s.activePipelines) of \($0) pipelines in use." } ?? "\(s.activePipelines) in use. No limit is set."
    }
}

struct PipelineSettingsRow: View {
    @Environment(AppModel.self) private var app
    let pipeline: ReleasePipeline
    let last: Bool
    var manage = true

    var body: some View {
        let ws = app.workspace
        let ui = ReleasesUI.shared
        let n = ws.releases(in: pipeline.id).count
        SettingsRow(label: pipeline.name, detail: "\(pipeline.type.title) · \(n == 1 ? "1 release" : "\(n) releases")", last: last) {
            if manage { controls(ws, ui) } else { BarButton(title: "Open") { app.go(.pipeline(pipeline.id)) } }
        }
    }

    @ViewBuilder private func controls(_ ws: Workspace, _ ui: ReleasesUI) -> some View {
        VStack(alignment: .trailing, spacing: 8) {
            HStack(spacing: 10) {
                CommitField(placeholder: "Name", value: pipeline.name, width: 140) { ws.updatePipeline(pipeline.id, ["name": .string($0)]) }
                Toggle("Production", isOn: Binding(get: { pipeline.isProduction }, set: { ws.updatePipeline(pipeline.id, ["is_production": .bool($0)]) }))
                    .releaseCheckbox().font(.inter(12)).fixedSize()
                Toggle("Auto changelog", isOn: Binding(get: { pipeline.autoChangelog }, set: { ws.updatePipeline(pipeline.id, ["auto_changelog": .bool($0)]) }))
                    .releaseCheckbox().font(.inter(12)).fixedSize().help("Add a release note each time a release reaches production")
                Menu {
                    Button("Edit settings and stages") { ui.editingPipeline = pipeline.id }
                    Button("Open") { app.go(.pipeline(pipeline.id)) }
                    Divider()
                    Button("Delete…") { ui.confirmingDelete = pipeline.id }
                } label: { Glyph(name: "ellipsis", size: 14).foregroundStyle(Color.cText3) }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            }
            // The branch the pipeline follows and, optionally, the one repository it counts
            // (`owner/name`); empty clears it.
            HStack(spacing: 8) {
                Text("Branch").font(.inter(12)).foregroundStyle(Color.cText3).fixedSize()
                CommitField(placeholder: "main", value: pipeline.branch ?? "", width: 110, allowEmpty: true) {
                    if let e = ws.setPipelineSource(pipeline.id, branch: $0) { ui.lastError = e.message } else { ui.lastError = nil }
                }
                .help("The branch this pipeline follows, such as main")
                .accessibilityIdentifier("pipeline-branch-\(pipeline.id)")
                Text("Repository").font(.inter(12)).foregroundStyle(Color.cText3).fixedSize().padding(.leading, 4)
                CommitField(placeholder: "owner/name", value: pipeline.repository ?? "", width: 150, allowEmpty: true) {
                    if let e = ws.setPipelineSource(pipeline.id, repository: $0) { ui.lastError = e.message } else { ui.lastError = nil }
                }
                .help("Only this repository's branch counts (owner/name); empty: any repository")
                .accessibilityIdentifier("pipeline-repository-\(pipeline.id)")
            }
        }
    }
}

/// A pipeline's stages in order. Scheduled pipelines add, rename, recolor, freeze and remove
/// started stages; the others are fixed.
struct StagesEditor: View {
    @Environment(AppModel.self) private var app
    let pipeline: ReleasePipeline

    var body: some View {
        let ws = app.workspace
        let stages = ws.stages(of: pipeline.id)
        SettingsSection(title: "Stages of \(pipeline.name)",
                        detail: pipeline.type == .scheduled
                            ? "Started stages can be frozen: their releases take no automatic adds, though you can still add issues by hand."
                            : "Continuous pipelines use the standard stages.") {
            ForEach(Array(stages.enumerated()), id: \.element.id) { i, s in
                SettingsRow(label: s.name, detail: s.type.title + (s.frozen ? " · Frozen" : ""), last: i == stages.count - 1 && !ws.canAddStage(to: pipeline.id)) {
                    StageDot(stage: s)
                    if s.type == .started && pipeline.type == .scheduled {
                        CommitField(placeholder: "Name", value: s.name, width: 130) { ws.updateStage(s.id, ["name": .string($0)]) }
                        Toggle("Frozen", isOn: Binding(get: { s.frozen }, set: { ws.setFrozen(s.id, $0) }))
                            .releaseCheckbox().font(.inter(12))
                            .disabled(!(s.frozen ? ws.canUnfreeze(s.id) : ws.canFreeze(s.id)))
                        // Enabled in ink 2, disabled in the disabled ink (ink 3), never an opacity.
                        Button { ws.removeStage(s.id) } label: { Glyph(name: "trash-2", size: 13) }
                            .buttonStyle(GlyphButtonStyle()).disabled(!ws.canRemoveStage(s.id))
                    }
                }
            }
            if ws.canAddStage(to: pipeline.id) {
                SettingsRow(label: "", last: true) {
                    BarButton(title: "Add started stage", glyph: "plus") { ws.createStage(pipeline: pipeline.id, name: "New stage") }
                }
            }
        }
    }
}

/// Admins: the most pipelines that may be active at once (the self-hosted plan cap).
struct LimitEditor: View {
    @Environment(AppModel.self) private var app
    @State private var text = ""

    var body: some View {
        let ui = ReleasesUI.shared
        SettingsSection(title: "Pipeline limit", detail: "Cap how many release pipelines can be active at once. Deleted pipelines don't count.") {
            SettingsRow(label: "Most active pipelines", detail: ui.settings.pipelineLimit == nil ? "No limit" : nil, last: true) {
                CommitField(placeholder: "No limit", value: ui.settings.pipelineLimit.map(String.init) ?? "", width: 90) { v in
                    Task { await ui.setLimit(Int(v.trimmingCharacters(in: .whitespaces)), app) }
                }
            }
        }
    }
}

private extension View {
    /// A checkbox on the Mac; a small switch on iOS, which has no checkbox style.
    @ViewBuilder func releaseCheckbox() -> some View {
        #if os(macOS)
        toggleStyle(.checkbox)
        #else
        toggleStyle(.tangentSwitch).controlSize(.mini)
        #endif
    }
}

/// The issues a generated release note lists: identifier and title, each opening its issue.
struct ReleaseNoteIssues: View {
    @Environment(AppModel.self) private var app
    let issues: [Issue]

    var body: some View {
        if !issues.isEmpty {
            let ws = app.workspace
            VStack(alignment: .leading, spacing: 3) {
                ForEach(issues) { issue in
                    Button { app.open(issue.id) } label: {
                        HStack(spacing: 6) {
                            StatusIcon(state: ws.states[issue.stateId], size: 12)
                            Text(ws.identifier(issue)).font(.inter(12, .medium)).foregroundStyle(Color.cText3)
                            Text(issue.title).font(.inter(12.5)).foregroundStyle(Color.cText).lineLimit(1)
                        }
                    }
                    .buttonStyle(.plain)
                }
            }
        }
    }
}
