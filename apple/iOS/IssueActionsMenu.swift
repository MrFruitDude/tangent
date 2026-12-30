import SwiftUI
import TangentKit

/// The issue page's "…" menu on iPhone and iPad: the relation and sub-issue actions the Mac
/// reaches through its command palette. Pickers (relate, parent, add existing sub-issues) open
/// the palette as a sheet (`RootView`); actions that open the composer or another page run
/// from here directly, so one sheet never has to replace another.
struct IssueActionsMenu: View {
    @Environment(AppModel.self) private var app
    let issueId: String
    @Binding var path: [Route]

    var body: some View {
        let ws = app.workspace
        let hasChildren = !ws.subIssues(of: issueId).isEmpty
        // An issue that reached me only through a share: view and comment (TEAM-17).
        if IssueSharingRules.mayRestructure(ws, [issueId]) {
        Menu {
            Section("Relations") {
                ForEach(RelationPick.allCases, id: \.self) { kind in
                    Button { app.palette = .relate(kind, issueId) } label: { Label(kind.command, systemImage: symbol(kind)) }
                }
                Button { app.startRelatedIssue(of: issueId) } label: { Label("New related issue", systemImage: "plus.square.on.square") }
            }
            Section("Sub-issues") {
                Button { app.startSubIssue(of: issueId) } label: { Label("Add sub-issue", systemImage: "plus") }
                Button { app.palette = .attachChildren(issueId) } label: { Label("Add existing issues as sub-issues…", systemImage: "arrow.turn.down.right") }
                Button { app.palette = .parent([issueId]) } label: { Label("Set parent issue…", systemImage: "arrow.turn.left.up") }
                if ws.issues[issueId]?.parentId != nil {
                    Button { ws.setParent([issueId], nil) } label: { Label("Remove parent issue", systemImage: "arrow.uturn.left") }
                }
            }
            Section {
                Button { app.withFullText(issueId) { if let copy = ws.duplicateIssue(issueId, includeChildren: false) { path.append(.issue(copy)) } } } label: {
                    Label("Duplicate issue", systemImage: "plus.square.on.square")
                }
                if hasChildren {
                    Button { app.withFullText(issueId, children: true) { if let copy = ws.duplicateIssue(issueId, includeChildren: true) { path.append(.issue(copy)) } } } label: {
                        Label("Duplicate issue with sub-issues", systemImage: "plus.square.on.square.fill")
                    }
                    Button { app.withFullText(issueId) { if let p = ws.promoteToProject(issueId) { path.append(.list(.project(p))) } } } label: {
                        Label("Convert to project", systemImage: "shippingbox")
                    }
                }
            }
        } label: {
            Image(systemName: "ellipsis.circle")
        }
        .accessibilityLabel("Issue actions")
        }
    }

    private func symbol(_ kind: RelationPick) -> String {
        switch kind {
        case .blockedBy: "xmark.octagon"
        case .blocking: "flag"
        case .related: "arrow.left.arrow.right"
        case .duplicateOf: "doc.on.doc"
        }
    }
}

extension View {
    /// The iOS side of `AppModel.open(_:)` and the palette pickers: an issue opened from inside
    /// a page (the duplicate banner, a relation, a sub-issue, a "Blocked by" link) is pushed
    /// onto the navigation stack, and a picker the page asks for shows as a sheet.
    func opensIssuesAndPickers(path: Binding<[Route]>) -> some View {
        modifier(IssueNavigationBridge(path: path))
    }
}

private struct IssueNavigationBridge: ViewModifier {
    @Environment(AppModel.self) private var app
    @Binding var path: [Route]

    func body(content: Content) -> some View {
        content
            .onChange(of: app.openIssueId) { _, id in
                guard let id else { return }
                if path.last != .issue(id) { path.append(.issue(id)) }
                // The stack is the phone's record of what is open; `open` only asks for a push.
                app.openIssueId = nil
            }
            // A person picked in the command menu's people scope: their profile (VIEW-19).
            .onChange(of: app.destination) { _, d in
                if case .user = d, path.last != .list(d) { path.append(.list(d)) }
                // An agent's name on its card: what it did (AuthorViews.swift).
                if case .agentActivity = d, path.last != .page(d) { path.append(.page(d)) }
            }
            .sheet(isPresented: Binding(get: { app.palette != nil }, set: { if !$0 { app.palette = nil } })) {
                if let mode = app.palette {
                    CommandPalette(mode: mode, compact: true)
                        .presentationDetents([.medium, .large])
                        .presentationBackground(Color.cPanelRaised)
                }
            }
    }
}
