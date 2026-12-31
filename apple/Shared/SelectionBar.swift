import SwiftUI
import TangentKit

/// Floating bar at the bottom of a list while issues are selected: how many, and the
/// actions that apply to all of them.
struct SelectionBar: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        // The whole bar when it fits; otherwise the less used actions drop their names (still
        // in their tooltips) rather than wrapping or cutting labels short.
        ViewThatFits(in: .horizontal) {
            bar(compact: false)
            bar(compact: true)
        }
        .padding(4)
        .frame(height: 44)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Color.cBorder, lineWidth: 1))
        .shadow(color: .black.opacity(0.12), radius: 14, y: 6)
    }

    private func bar(compact: Bool) -> some View {
        let ids = app.selection
        return HStack(spacing: 2) {
            HStack(spacing: 6) {
                Text("\(ids.count) selected").font(.inter(13, .medium)).foregroundStyle(Color.cText).monospacedDigit()
                    .lineLimit(1).fixedSize()
                Button { app.clearSelection() } label: {
                    Glyph(name: "x", size: 13).foregroundStyle(Color.cText3).frame(width: 20, height: 20).contentShape(Rectangle())
                }
                .buttonStyle(.plain).help("Clear selection (Esc)")
            }
            .padding(.leading, 12).padding(.trailing, 6)
            divider
            action("circle-dot-dashed", "Status", key: "S") { app.palette = .status(ids) }
            action("chart-no-axes-column", "Priority", key: "P") { app.palette = .priority(ids) }
            action("user-round", "Assignee", key: "A") { app.palette = .assignee(ids) }
            if !app.workspace.assignableAgents(issues: ids).isEmpty || !app.workspace.ownAgentChoices(team: nil, most: 1).isEmpty { DelegateSelectionButton(ids: ids) }
            action("tag", "Labels", key: "L", iconOnly: compact) { app.palette = .labels(ids) }
            action("box", "Project", key: "⇧P", iconOnly: compact) { app.palette = .project(ids) }
            action("diamond", "Milestone", key: "⇧M", iconOnly: compact) { app.palette = .milestone(ids) }
            if Set(ids.compactMap { app.workspace.issues[$0]?.teamId }).count == 1 {
                action("rotate-ccw", "Cycle", key: "⇧C", iconOnly: compact) { app.palette = .cycle(ids) }
            }
            FollowSelectionButton(ids: ids, iconOnly: compact)
            divider
            action("archive", "Archive", key: nil, iconOnly: compact) { app.archive(ids); app.clearSelection() }
            action("trash-2", "Delete", key: nil, iconOnly: compact) { app.trash(ids) }
            action("ellipsis", "More", key: "⌘K", iconOnly: true) { app.palette = .commands }
        }
        .fixedSize()
    }

    private var divider: some View { Rectangle().fill(Color.cBorder).frame(width: 1, height: 20).padding(.horizontal, 4) }

    private func action(_ glyph: String, _ title: String, key: String?, iconOnly: Bool = false, run: @escaping () -> Void) -> some View {
        Button(action: run) {
            HStack(spacing: 6) {
                Glyph(name: glyph, size: 14)
                if !iconOnly { Text(title).font(.inter(13)).lineLimit(1).fixedSize() }
            }
            .foregroundStyle(Color.cText2)
            .padding(.horizontal, 9).frame(height: 32)
            .contentShape(Rectangle())
        }
        .buttonStyle(HoverRowStyle())
        .help(key.map { "\(title) (\($0))" } ?? title)
    }
}

/// The selection bar's bell: follow or stop following every selected issue, or edit who else
/// follows them (CommentsViews.swift).
struct FollowSelectionButton: View {
    @Environment(AppModel.self) private var app
    let ids: [String]
    /// Just the bell, when the selection bar is short of room.
    var iconOnly = false
    @State private var editing = false

    var body: some View {
        let ws = app.workspace
        let state = ws.followState(ids)
        Menu {
            Button(state == .all ? "Unsubscribe" : "Subscribe") { ws.setFollowing(ids, state != .all) }
            if state == .some { Button("Unsubscribe from all") { ws.setFollowing(ids, false) } }
            Divider()
            Button("Edit subscribers…") { editing = true }
        } label: {
            HStack(spacing: 6) {
                Glyph(name: "bell", size: 14)
                if !iconOnly { Text(state == .all ? "Subscribed" : "Subscribe").font(.inter(13)).lineLimit(1).fixedSize() }
            }
            .foregroundStyle(Color.cText2)
            .padding(.horizontal, 9).frame(height: 32)
            .contentShape(Rectangle())
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("Subscribe to the selected issues, or edit who follows them")
        .panelPopover(isPresented: $editing, edge: .top) { FollowersEditor(issueIds: ids) }
    }
}

/// The selection bar's bulk delegate: every selected issue to one agent (their assignees stay),
/// or no delegate. Only agents that can work in all of the issues' teams are offered.
struct DelegateSelectionButton: View {
    @Environment(AppModel.self) private var app
    let ids: [String]

    var body: some View {
        let ws = app.workspace
        let delegates = Set(ids.map { ws.issues[$0]?.delegate ?? "" })
        Menu {
            ForEach(ws.assignableAgents(issues: ids)) { a in
                Button { ws.setDelegate(ids, to: a.id) } label: {
                    if delegates == [a.id] { Label(a.name, systemImage: "checkmark") } else { Text(a.name) }
                }
            }
            OwnAgentButtons(ids: ids)
            if delegates != [""] {
                Divider()
                Button("Remove delegate") { ws.setDelegate(ids, to: nil) }
            }
        } label: {
            // Icon only, like More: the bar is already full at common window widths.
            Image(systemName: "sparkle").font(.system(size: 12, weight: .medium)).frame(width: 14, height: 14)
            .foregroundStyle(Color.cText2)
            .padding(.horizontal, 9).frame(height: 32)
            .contentShape(Rectangle())
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("Delegate the selected issues to an agent")
        .accessibilityIdentifier("selection-delegate")
    }
}
