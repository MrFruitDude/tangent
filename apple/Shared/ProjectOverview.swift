import SwiftUI
import TangentKit

// A project's home: one readable column with its name, summary, properties, description,
// milestones, documents and what its agents are told. The details are in ProjectSidebar.swift.

/// The column of a project's or initiative's page.
struct PlaceColumn<Content: View>: View {
    var compact = false
    @ViewBuilder var content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: 0) { content }
            .padding(.horizontal, compact ? 16 : 48).padding(.vertical, compact ? 16 : 32)
            .frame(maxWidth: 800, alignment: .leading)
            .frame(maxWidth: .infinity)
    }
}

/// The name and the line under it, saved on Return and when the field is left.
struct PlaceTitle: View {
    @Environment(AppModel.self) private var app
    let place: ProjectPlace
    let name: String
    /// Nil on a server that has no summaries.
    let summary: String?
    var editable = true
    let rename: (String) -> Void
    @State private var draftName = ""
    @State private var draftSummary = ""
    @FocusState private var field: Field?
    private enum Field { case name, summary }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Group {
                if editable {
                    TextField("Name", text: $draftName, axis: .vertical).textFieldStyle(.plain).focused($field, equals: .name)
                        .onSubmit { field = nil }
                        .accessibilityLabel("Name of the \(place.noun)")
                } else {
                    Text(name).textSelection(.enabled)
                }
            }
            .font(.inter(26, .semibold)).foregroundStyle(Color.cText)
            if let summary {
                if editable {
                    TextField("Add a short summary", text: $draftSummary, axis: .vertical).textFieldStyle(.plain).lineLimit(1...3)
                        .focused($field, equals: .summary).onSubmit { field = nil }
                        .font(.inter(15)).foregroundStyle(Color.cText2)
                        .accessibilityLabel("Summary")
                } else if !summary.isEmpty {
                    Text(summary).font(.inter(15)).foregroundStyle(Color.cText2).textSelection(.enabled)
                }
            } else if !app.workspace.rowsAreCurrent {
                QuietLines(width: 320).padding(.vertical, 5)
            }
        }
        .onChange(of: place, initial: true) { draftName = name; draftSummary = summary ?? "" }
        .onChange(of: name) { if field != .name { draftName = name } }
        .onChange(of: summary) { if field != .summary { draftSummary = summary ?? "" } }
        .onChange(of: field) { old, _ in save(old, place) }
        .onDisappear { save(field, place) }
    }

    private func save(_ field: Field?, _ place: ProjectPlace) {
        switch field {
        case .name:
            // Return in a tall field may leave a line break behind.
            let n = draftName.split(whereSeparator: \.isNewline).joined(separator: " ").trimmingCharacters(in: .whitespaces)
            if n.isEmpty || n == name { draftName = name } else { draftName = n; rename(n) }
        case .summary: app.workspace.setSummary(place, draftSummary)
        case nil: break
        }
    }
}

struct ProjectOverview: View {
    @Environment(AppModel.self) private var app
    let projectId: String
    @State private var description = ""
    @State private var editingDescription = false

    var body: some View {
        let ws = app.workspace
        if let p = ws.projects[projectId] {
            @Bindable var model = app
            let sidebar = ProjectPageUI.shared.sidebar
            ScrollView {
                PlaceColumn {
                    if p.deletedAt != nil { DeletedProjectBanner(project: p).padding(.bottom, 18) }
                    else if p.archivedAt != nil { ArchivedProjectBanner(project: p).padding(.bottom, 18) }
                    ReminderBanner(target: .project(p.id))
                    JiraSyncBanner(kind: "projects", id: p.id, revision: "\(p.updatedAt)")  // JiraViews.swift (INT-37)
                    Button { app.projectIconPickerOpen = true } label: { ProjectIcon(project: p, size: 30) }
                        .disabled(!p.isLive)
                        .buttonStyle(.plain).help("Change icon").accessibilityLabel("Project icon")
                        .panelPopover(isPresented: $model.projectIconPickerOpen) { ProjectIconPicker(project: p).padding(14) }
                    PlaceTitle(place: .project(p.id), name: p.name, summary: p.summary, editable: p.isLive) { ws.updateProject(p.id, ["name": .string($0)]) }
                        .id(p.id)
                        .padding(.top, 14)
                    chips(p, all: !sidebar).padding(.top, 14).disabled(!p.isLive)
                    if !sidebar { progress(p).padding(.top, 14) }
                    Group {
                        if p.isLive {
                            MarkdownEditor(text: $description, placeholder: "Describe the goal, the scope and what done means", size: 14.5,
                                           onBeginEditing: { editingDescription = true },
                                           onEndEditing: { editingDescription = false; saveDescription(p.id) }, name: "project-description")
                        } else {
                            Text(p.description).font(.inter(14.5)).foregroundStyle(Color.cText).textSelection(.enabled)
                        }
                    }
                    .padding(.top, 24)
                    ProjectMilestones(projectId: p.id).disabled(!p.isLive).padding(.top, 30)
                    DocumentsSection(place: .project(p.id)).padding(.top, 26)  // PROJ-12, DocumentViews.swift
                    ProjectResources(projectId: p.id).padding(.top, 22)
                    AgentInstructionsSection(place: .project(p.id), editable: p.isLive).padding(.top, 26)
                }
            }
            .onChange(of: projectId, initial: true) { old, _ in
                if old != projectId { saveDescription(old) }
                description = ws.projects[projectId]?.description ?? ""
            }
            .onChange(of: p.description) { if !editingDescription { description = p.description } }
            .onDisappear { saveDescription(projectId) }
        } else {
            PageEmpty(glyph: "box", title: "This project was deleted", detail: "Someone removed it, or it never synced.")
        }
    }

    /// The properties people look for first. With the sidebar hidden, the rest too.
    private func chips(_ p: Project, all: Bool) -> some View {
        let ws = app.workspace
        return FlowLayout(spacing: 6) {
            ProjectStatusPicker(project: p)
            ProjectPriorityMenu(priority: p.priority) { ws.setProjectPriority([p.id], $0) }
            PersonMenu(userId: p.leadId, pendingEmail: p.pendingLeadEmail, inviteTarget: .projectLead(p.id)) { ws.updateProject(p.id, ["lead_id": .from($0)]) }
            FuzzyDateChip(placeholder: "Target date", day: p.targetDate, resolution: p.targetResolution) { ws.setProjectDate(p.id, target: true, day: $0, resolution: $1) }
            ProjectTeamsMenu(project: p)
            if all {
                let m = ws.members(of: .project(p.id))
                Button { ProjectPageUI.shared.sidebar = true; ProjectPageUI.shared.pickingMembers = true } label: {
                    Chip { Glyph(name: "users", size: 13); Text(m.isEmpty ? "Members" : m.summary) }
                }
                .buttonStyle(.plain)
                ProjectLabelPicker(project: p)
            }
            if ws.reminder(on: .project(p.id)) == nil { Chip { RemindMeMenu(target: .project(p.id)) } }
            if let ident = p.identifier {
                Text(ident).font(.inter(12.5)).foregroundStyle(Color.cText3)
                    .selectableText(readAs: "Project identifier \(ident)")
                    .frame(height: 26).padding(.leading, 4)
            }
        }
    }

    private func progress(_ p: Project) -> some View {
        let ws = app.workspace
        let issues = ws.issues(inProject: p.id)
        let (done, total) = ws.completion(issues)
        return HStack(spacing: 10) {
            ProgressRing(fraction: total == 0 ? 0 : Double(done) / Double(total), size: 16)
            Text(total == 0 ? "No issues yet" : "\(done) of \(total) issues done").font(.inter(13)).foregroundStyle(Color.cText2)
            Button { app.projectTab = .issues } label: { Text("View issues").font(.inter(13, .medium)).foregroundStyle(Color.cAccent) }.buttonStyle(.plain)
        }
    }

    private func saveDescription(_ id: String) {
        guard let current = app.workspace.projects[id], description != current.description else { return }
        app.workspace.updateProject(id, ["description": .string(description)])
    }
}
