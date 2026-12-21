import SwiftUI
import TangentKit

// The triage queue (TRI-01..07, TRI-15): the team setting, the action bar on an issue in triage
// (accept, decline, mark as duplicate, snooze), the accept/decline comment dialog, and the
// palette pickers for the merge target and the snooze time. Shared by macOS and iOS.

/// What the triage dialog is doing, shared by the action bar, the palette and the keyboard.
@MainActor @Observable
final class TriageUI {
    static let shared = TriageUI()

    enum Kind: String { case accept, decline }
    struct Dialog: Identifiable, Equatable {
        var kind: Kind
        var ids: [String]
        var id: String { kind.rawValue + ids.joined(separator: ",") }
    }

    var dialog: Dialog?
    var comment = ""

    func open(_ kind: Kind, _ ids: [String]) {
        guard !ids.isEmpty else { return }
        comment = ""
        dialog = Dialog(kind: kind, ids: ids)
    }
}

extension AppModel {
    /// The target issues that are in triage (the selection, focused or open issue).
    var triageTargets: [String] { targetIssueIds.filter { workspace.issues[$0].map(workspace.isInTriage) == true } }

    /// After an action on the open issue in the Triage page, move on to the next one.
    private func advanceAfterTriage(_ ids: [String]) {
        selection.removeAll { ids.contains($0) }
        guard let open = openIssueId, ids.contains(open) else { return }
        if case .triage = destination, let next = visibleIssueIds.first(where: { !ids.contains($0) }) { self.open(next) } else { closeIssue() }
    }

    /// Accept (1): to the team's default status. Refused while the team wants a priority first.
    @discardableResult
    func acceptTriage(_ ids: [String], comment: String = "") -> String? {
        if let blocker = workspace.acceptBlocker(ids) { return blocker }
        guard workspace.acceptTriage(ids, comment: comment) else { return "Nothing to accept." }
        advanceAfterTriage(ids)
        return nil
    }

    func declineTriage(_ ids: [String], comment: String = "") {
        guard workspace.declineTriage(ids, comment: comment) else { return }
        advanceAfterTriage(ids)
    }

    func mergeTriage(_ id: String, into canonical: String) {
        guard workspace.mergeDuplicate(id, into: canonical) else { return }
        advanceAfterTriage([id])
    }

    func snoozeTriage(_ ids: [String], until: Date) {
        workspace.snooze(ids, until: until)
        advanceAfterTriage(ids)
    }

    /// G then T: the current team's triage, else the first team that has triage on.
    func goToTriage() {
        let ws = workspace
        let here = destination.teamId ?? openIssueId.flatMap { ws.issues[$0]?.teamId }
        let team = [here].compactMap { $0 }.first(where: ws.triageEnabled) ?? ws.sortedTeams.first { ws.triageEnabled($0.id) }?.id
        if let team { go(.triage(team)) }
    }
}

/// Team settings › Triage: turn the queue on or off, and require a priority before accepting.
struct TriageSettingsSection: View {
    @Environment(AppModel.self) private var app
    let teamId: String

    var body: some View {
        let ws = app.workspace
        let on = ws.triageEnabled(teamId)
        SettingsSection(title: "Triage", detail: "A review queue for new issues. Issues from integrations, from people outside the team, and issues created in the triage view start there.") {
            SettingsRow(label: "Enable triage", detail: on ? "Shown under the team in the sidebar (G then T)." : "Turning it off moves issues still in triage to the default status.", last: !on) {
                Toggle("Enable triage", isOn: Binding(get: { on }, set: { ws.setTriageEnabled(team: teamId, $0) }))
                    .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
            }
            if on {
                SettingsRow(label: "Require a priority to accept", detail: "Issues need a priority before they can leave triage. Declining still works.", last: true) {
                    Toggle("Require a priority to accept", isOn: Binding(get: { ws.teams[teamId]?.triageRequirePriority ?? false }, set: { ws.setTriageRequiresPriority(team: teamId, $0) }))
                        .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
                }
            }
        }
    }
}

/// The bar over an issue in triage: where it came from, its snooze, and the four actions.
struct TriageActionBar: View {
    @Environment(AppModel.self) private var app
    let issueId: String

    var body: some View {
        let ws = app.workspace
        if let issue = ws.issues[issueId], ws.isInTriage(issue) {
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 8) {
                    StatusIcon(state: ws.states[issue.stateId], size: 13)
                    Text("In triage").font(.inter(12.5, .semibold)).foregroundStyle(Color.cText)
                    Spacer(minLength: 8)
                    actions(ws, issue).fixedSize()
                }
                if let line = snoozeLine(ws, issue) {
                    Text(line).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
                }
                if let blocker = ws.acceptBlocker([issue.id]) {
                    Text(blocker).font(.inter(12)).foregroundStyle(Color.cText3)
                }
            }
            .padding(.horizontal, 12).padding(.vertical, 8)
            .background(Color.cHover, in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
            .padding(.bottom, 14)
        }
    }

    private func snoozeLine(_ ws: Workspace, _ issue: Issue) -> String? {
        guard ws.isSnoozed(issue), let until = issue.snoozedUntil else { return nil }
        let who = issue.snoozedBy.flatMap { ws.users[$0]?.name }
        return "Snoozed until \(until.formatted(date: .abbreviated, time: .shortened))" + (who.map { " by \($0)" } ?? "") + ". New activity brings it back sooner."
    }

    @ViewBuilder private func actions(_ ws: Workspace, _ issue: Issue) -> some View {
        let ids = [issue.id]
        HStack(spacing: 6) {
            barButton("Accept", "checkmark", key: "1") { TriageUI.shared.open(.accept, ids) }
                .disabled(ws.acceptBlocker(ids) != nil)
            barButton("Decline", "xmark", key: "2") { TriageUI.shared.open(.decline, ids) }
            barButton("Duplicate", "square.on.square", key: "3") { app.palette = .mergeInto(ids) }
            if ws.isSnoozed(issue) {
                barButton("Unsnooze", "bell", key: "H") { ws.unsnooze(ids) }
            } else {
                barButton("Snooze", "moon.zzz", key: "H") { app.palette = .snooze(ids) }
            }
        }
    }

    private func barButton(_ title: String, _ symbol: String, key: String, _ action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 5) {
                Image(systemName: symbol).font(.system(size: 11, weight: .semibold))
                Text(title).font(.inter(12.5, .medium))
            }
            .foregroundStyle(Color.cText)
            .padding(.horizontal, 9).frame(height: 26)
            .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help("\(title) (\(key))")
    }
}

/// Accept or decline with an optional comment.
struct TriageCommentDialog: View {
    @Environment(AppModel.self) private var app
    let dialog: TriageUI.Dialog
    @State private var error: String?
    @FocusState private var focused: Bool

    var body: some View {
        let ws = app.workspace
        let ui = TriageUI.shared
        let accept = dialog.kind == .accept
        let first = dialog.ids.first.flatMap { ws.issues[$0] }
        let target = first.flatMap { accept ? ws.acceptState(team: $0.teamId) : ws.declineState(team: $0.teamId) }
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 8) {
                Image(systemName: accept ? "checkmark.circle" : "xmark.circle").font(.system(size: 15)).foregroundStyle(Color.cText2)
                Text(accept ? "Accept" : "Decline").font(.inter(14, .semibold)).foregroundStyle(Color.cText)
                if let first {
                    Text(dialog.ids.count == 1 ? ws.identifier(first) : "\(dialog.ids.count) issues").font(.inter(13)).foregroundStyle(Color.cText3)
                }
                Spacer()
                if let target {
                    HStack(spacing: 5) {
                        Text("Moves to").foregroundStyle(Color.cText3)
                        StatusIcon(state: target, size: 12)
                        Text(target.name).foregroundStyle(Color.cText2)
                    }
                    .font(.inter(12.5))
                }
            }
            TextField(accept ? "Add a comment (optional)" : "Why is it declined? (optional)", text: Binding(get: { ui.comment }, set: { ui.comment = $0 }), axis: .vertical)
                .textFieldStyle(.plain).font(.inter(13.5)).lineLimit(3...6)
                .padding(10)
                .background(Color.cWindow, in: RoundedRectangle(cornerRadius: 7))
                .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
                .focused($focused)
            if let error {
                Text(error).font(.inter(12.5)).foregroundStyle(Color.red.opacity(0.85))
            }
            HStack {
                Spacer()
                Button("Cancel") { ui.dialog = nil }.buttonStyle(.plain).font(.inter(13)).foregroundStyle(Color.cText2)
                    .keyboardShortcut(.cancelAction)
                Button { confirm() } label: {
                    Text(accept ? "Accept" : "Decline").font(.inter(13, .medium)).foregroundStyle(.white)
                        .padding(.horizontal, 12).frame(height: 28)
                        .background(Color.cAccentFill, in: RoundedRectangle(cornerRadius: 6))
                }
                .buttonStyle(.plain)
                .keyboardShortcut(.defaultAction)
            }
        }
        .padding(16)
        .frame(width: 520)
        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Color.cBorder, lineWidth: 1))
        .shadow(color: .black.opacity(0.18), radius: 24, y: 10)
        .onAppear { error = ws.acceptBlocker(dialog.ids).flatMap { accept ? $0 : nil } }
    }

    func confirm() {
        let ui = TriageUI.shared
        switch dialog.kind {
        case .accept:
            if let e = app.acceptTriage(dialog.ids, comment: ui.comment) { error = e; return }
        case .decline:
            app.declineTriage(dialog.ids, comment: ui.comment)
        }
        ui.dialog = nil
    }
}

extension CommandPalette {
    /// Triage actions for the targets that are in triage (commands mode).
    static func triageCommands(_ app: AppModel, _ targets: [String]) -> [Item] {
        let ws = app.workspace
        let ids = targets.filter { ws.issues[$0].map(ws.isInTriage) == true }
        guard !ids.isEmpty else { return [] }
        func icon(_ s: String) -> AnyView { CommandPalette.icon(s) }
        var items = [
            Item(id: "triage-accept", title: "Accept", shortcut: "1", icon: icon("checkmark")) {
                if let e = app.acceptTriage(ids) { TriageUI.shared.open(.accept, ids); _ = e }
                return true
            },
            Item(id: "triage-accept-comment", title: "Accept with comment…", icon: icon("text.bubble")) { TriageUI.shared.open(.accept, ids); return true },
            Item(id: "triage-decline", title: "Decline…", shortcut: "2", icon: icon("xmark")) { TriageUI.shared.open(.decline, ids); return true },
        ]
        if ids.count == 1 {
            items.append(Item(id: "triage-merge", title: "Mark as duplicate and merge…", shortcut: "3", icon: icon("square.on.square")) { app.palette = .mergeInto(ids); return false })
        }
        if ids.contains(where: { ws.issues[$0].map { ws.isSnoozed($0) } == true }) {
            items.append(Item(id: "triage-unsnooze", title: "Unsnooze", icon: icon("bell")) { ws.unsnooze(ids); return true })
        } else {
            items.append(Item(id: "triage-snooze", title: "Snooze…", shortcut: "H", icon: icon("moon.zzz")) { app.palette = .snooze(ids); return false })
        }
        return items
    }

    /// Pick the issue to merge a triage issue into.
    static func mergeItems(_ app: AppModel, _ ids: [String]) -> [Item] {
        let ws = app.workspace
        guard let id = ids.first else { return [] }
        return ws.mergeCandidates(excluding: ids, limit: 200).map { other in
            Item(id: other.id, title: other.title, subtitle: ws.identifier(other),
                 icon: AnyView(StatusIcon(state: ws.states[other.stateId], size: 13).frame(width: 16))) {
                app.mergeTriage(id, into: other.id); return true
            }
        }
    }

    /// Snooze choices.
    static func snoozeItems(_ app: AppModel, _ ids: [String]) -> [Item] {
        Workspace.snoozeOptions().map { title, until in
            Item(id: "snooze-\(title)", title: title, subtitle: until.formatted(date: .abbreviated, time: .shortened),
                 icon: AnyView(Image(systemName: "moon.zzz").font(.system(size: 13)).foregroundStyle(Color.cText2).frame(width: 16))) {
                app.snoozeTriage(ids, until: until); return true
            }
        }
    }
}
