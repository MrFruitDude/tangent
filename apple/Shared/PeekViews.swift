import SwiftUI
import TangentKit

/// Peek (Space): a read-only preview of the hovered issue or project beside the list, so you
/// can look without leaving the view. Space again, Esc, or letting go of a held Space closes it.
struct PeekPane: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        VStack(alignment: .leading, spacing: 0) {
            if let id = app.boardUI.peekIssueId, let issue = ws.issues[id] {
                IssuePeek(issue: issue)
            } else if let id = app.boardUI.peekProjectId, let project = ws.projects[id] {
                ProjectPeek(project: project)
            }
        }
        .frame(width: 400)
        .frame(maxHeight: .infinity, alignment: .top)
        .background(Color.cPanelRaised)
        .overlay(alignment: .leading) { Rectangle().fill(Color.cSeparator).frame(width: Tokens.hairline) }
        .transition(.move(edge: .trailing).combined(with: .opacity))
    }
}

/// The header both peeks share: where it is, and how to close.
private struct PeekHeader: View {
    @Environment(AppModel.self) private var app
    let kind: String
    let ident: String?
    let openAction: () -> Void

    var body: some View {
        HStack(spacing: 8) {
            Glyph(name: "panel-right", size: 14).foregroundStyle(Color.cText3)
            Text(kind).font(.inter(12.5)).foregroundStyle(Color.cText3)
            if let ident { Text(ident).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2).monospacedDigit() }
            Spacer()
            Button("Open", action: openAction).buttonStyle(.plain).font(.inter(12.5)).foregroundStyle(Color.cText2).help("Open in full (Return)")
            Button { app.boardUI.closePeek() } label: { Glyph(name: "x", size: 13).foregroundStyle(Color.cText3) }
                .buttonStyle(.plain).help("Close peek (Space)")
        }
        .padding(.horizontal, 16).frame(height: 40)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
    }
}

private struct PeekProperty<Value: View>: View {
    let name: String
    @ViewBuilder let value: Value
    var body: some View {
        HStack(spacing: 8) {
            Text(name).font(.inter(12.5)).foregroundStyle(Color.cText3).frame(width: 74, alignment: .leading)
            HStack(spacing: 6) { value }.font(.inter(12.5)).foregroundStyle(Color.cText)
            Spacer(minLength: 0)
        }
        .frame(minHeight: 26)
    }
}

private struct IssuePeek: View {
    @Environment(AppModel.self) private var app
    let issue: Issue

    var body: some View {
        let ws = app.workspace
        let state = ws.states[issue.stateId]
        PeekHeader(kind: ws.teams[issue.teamId]?.name ?? "Issue", ident: ws.identifier(issue)) { app.boardUI.closePeek(); app.open(issue.id) }
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                Text(issue.title).font(.inter(17, .semibold)).foregroundStyle(Color.cText).fixedSize(horizontal: false, vertical: true)
                VStack(alignment: .leading, spacing: 2) {
                    PeekProperty(name: "Status") { StatusIcon(state: state); Text(state?.name ?? "—") }
                    PeekProperty(name: "Priority") { PriorityIcon(priority: issue.priority, size: 14); Text(issue.priority.title) }
                    PeekProperty(name: "Assignee") {
                        let u = issue.assigneeId.flatMap { ws.users[$0] }
                        Avatar(user: u, size: 16); Text(u?.name ?? "Unassigned").foregroundStyle(u == nil ? Color.cText3 : Color.cText)
                    }
                    let labels = issue.labelIds.compactMap { ws.labels[$0] }
                    if !labels.isEmpty {
                        PeekProperty(name: "Labels") {
                            ForEach(labels.prefix(4)) { l in HStack(spacing: 4) { LabelDot(color: l.color); Text(l.name) } }
                        }
                    }
                    if let p = issue.projectId.flatMap({ ws.projects[$0] }) {
                        PeekProperty(name: "Project") { LabelDot(color: p.color); Text(p.name) }
                    }
                    if let c = issue.cycleId.flatMap({ ws.cycles[$0] }) {
                        PeekProperty(name: "Cycle") { Glyph(name: "rotate-ccw", size: 12); Text(c.displayName) }
                    }
                    if let due = issue.dueDate { PeekProperty(name: "Due") { Glyph(name: "calendar-clock", size: 12); Text(due) } }
                    if let e = issue.estimate { PeekProperty(name: "Estimate") { Text("\(e)") } }
                }
                Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline)
                if issue.archivedAt != nil { ArchiveReadStatus(request: .issues([issue.id])) }
                if issue.isTextMissing, issue.archivedAt == nil {
                    DetailPlaceholder(ref: .issue(issue.id))
                } else if issue.description.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    if !issue.isArchiveReference { Text("No description").font(.inter(13)).foregroundStyle(Color.cText3) }
                } else {
                    MarkdownEditor(text: .constant(issue.description), placeholder: "", size: 13.5, editable: false)
                        .frame(minHeight: 60, alignment: .topLeading)
                }
                let subs = ws.issues.values.filter { $0.parentId == issue.id }.count
                let comments = ws.topLevelComments(issue.id).count
                if subs > 0 || comments > 0 {
                    HStack(spacing: 14) {
                        if subs > 0 { HStack(spacing: 5) { Glyph(name: "layers", size: 12); Text(subs == 1 ? "1 sub-issue" : "\(subs) sub-issues") } }
                        if comments > 0 { HStack(spacing: 5) { Glyph(name: "message-square", size: 12); Text(comments == 1 ? "1 comment" : "\(comments) comments") } }
                    }
                    .font(.inter(12.5)).foregroundStyle(Color.cText3)
                }
            }
            .padding(16)
        }
        .holdsDetail(.issue(issue.id))
    }
}

private struct ProjectPeek: View {
    @Environment(AppModel.self) private var app
    let project: Project

    var body: some View {
        let ws = app.workspace
        PeekHeader(kind: "Project", ident: project.identifier) { app.boardUI.closePeek(); app.go(.project(project.id)) }
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                HStack(spacing: 8) {
                    LabelDot(color: project.color)
                    Text(project.name).font(.inter(17, .semibold)).foregroundStyle(Color.cText)
                }
                VStack(alignment: .leading, spacing: 2) {
                    PeekProperty(name: "Status") { Text(project.status.title) }
                    PeekProperty(name: "Progress") { Text("\(Int((ws.progress(of: project.id) * 100).rounded()))%") }
                    PeekProperty(name: "Lead") {
                        let u = project.leadId.flatMap { ws.users[$0] }
                        Avatar(user: u, size: 16); Text(u?.name ?? "No lead").foregroundStyle(u == nil ? Color.cText3 : Color.cText)
                    }
                    if let t = project.targetDate { PeekProperty(name: "Target") { Glyph(name: "calendar", size: 12); Text(t) } }
                    let teams = project.teamIds.compactMap { ws.teams[$0]?.name }
                    if !teams.isEmpty { PeekProperty(name: "Teams") { Text(teams.joined(separator: ", ")) } }
                }
                Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline)
                if project.description.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    Text("No description").font(.inter(13)).foregroundStyle(Color.cText3)
                } else {
                    MarkdownEditor(text: .constant(project.description), placeholder: "", size: 13.5, editable: false)
                        .frame(minHeight: 60, alignment: .topLeading)
                }
            }
            .padding(16)
        }
    }
}

/// Find in view (⌘F): a small field beside the view controls that narrows the current list,
/// board or inbox to issues whose title has every word, or whose identifier is exact. Esc clears it.
struct FindInViewField: View {
    @Environment(AppModel.self) private var app
    @FocusState private var focused: Bool

    var body: some View {
        HStack(spacing: 6) {
            Glyph(name: "search", size: 13).foregroundStyle(Color.cText3)
            TextField("Find in view", text: Binding(get: { app.boardUI.find ?? "" }, set: { app.boardUI.find = $0 }))
                .textFieldStyle(.plain).font(.inter(13)).focused($focused)
                .frame(width: 170)
            Button { app.boardUI.find = nil } label: { Glyph(name: "x", size: 12).foregroundStyle(Color.cText3) }
                .buttonStyle(.plain).help("Clear (Esc)")
        }
        .padding(.horizontal, 9).frame(height: 28)
        .background(Color.cPanelRaised, in: Capsule())
        .overlay(Capsule().strokeBorder(focused ? Color.cBorderStrong : Color.cBorder, lineWidth: 1))
        .onAppear { if !AppModel.automated { focused = true } }
    }
}
