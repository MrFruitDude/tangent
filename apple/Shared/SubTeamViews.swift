import SwiftUI
import TangentKit

/// What the nest card is doing: nesting a team under a parent (or changing its parent), with the
/// fix-ups picked so far, or confirming an un-nest. Kept here so automation drives the same card.
struct NestDraft: Equatable {
    var team: String
    var parent: String?
    var inheritWorkflow: Bool
    var plan = NestPlan()
    /// Renames typed for label clashes (applied when "Rename" is picked).
    var renames: [String: String] = [:]
}

@Observable @MainActor final class SubTeamsUI {
    static let shared = SubTeamsUI()
    var draft: NestDraft?
    var lastResult: String?
    /// A request (from automation) to fold these sidebar teams and, optionally, the Workspace section.
    struct SidebarFold: Equatable { var teams: Set<String>; var workspace: Bool }
    var sidebarFold: SidebarFold?

    /// Open the nest card for `team` going under `parent` (nil: the un-nest confirmation).
    func open(_ ws: Workspace, team: String, parent: String?, inheritWorkflow: Bool? = nil) {
        let t = ws.teams[team]
        draft = NestDraft(team: team, parent: parent, inheritWorkflow: inheritWorkflow ?? t?.inheritWorkflow ?? false)
        lastResult = nil
    }

    /// The card's main button: nest with the chosen fix-ups, or remove from the parent.
    func apply(_ ws: Workspace) {
        guard let d = draft else { return }
        var plan = d.plan
        for (id, fix) in plan.labels {
            if case .rename = fix { plan.labels[id] = .rename(d.renames[id] ?? "") }
        }
        if let p = d.parent {
            if ws.teams[d.team]?.parentTeamId == p {
                // Same parent: only the workflow choice changes.
                ws.updateTeam(d.team, ["inherit_workflow": .bool(d.inheritWorkflow), "nest_plan": plan.json])
            } else {
                ws.nestTeam(d.team, under: p, inheritWorkflow: d.inheritWorkflow, plan: plan)
            }
        } else {
            ws.nestTeam(d.team, under: nil)
        }
        draft = nil
    }
}

/// Team settings › Parent team (TEAM-18 to TEAM-23): the parent picker, the nest card with its
/// status and label fix-ups, what the team takes from its parent, who finds it under a private
/// parent, and its sub-teams.
struct SubTeamSection: View {
    @Environment(AppModel.self) private var app
    let team: Team

    var body: some View {
        let ws = app.workspace
        let ui = SubTeamsUI.shared
        let may = SubTeams.mayReparent(ws, team: team)
        let parent = team.parentTeamId.flatMap { ws.teams[$0] }
        let kids = ws.subTeams(of: team.id)
        SettingsSection(title: "Team hierarchy", detail: "Nest this team under a parent team to mirror how your organization is structured. Members of a sub-team are members of its parent, and the parent's issues views include its sub-teams' issues.") {
            SettingsRow(label: "Parent team", detail: parent.map { "\(ws.teamPath(team.id)). Cycles follow \($0.name)'s schedule; its labels and templates are available here." } ?? "This is a top-level team.", last: ui.draft?.team != team.id && parent == nil && kids.isEmpty) {
                Menu {
                    Button("No parent team") { if parent != nil { ui.open(ws, team: team.id, parent: nil) } }
                    Divider()
                    ForEach(SubTeams.parentCandidates(ws, for: team.id)) { t in
                        Button(ws.teamPath(t.id)) { ui.open(ws, team: team.id, parent: t.id) }
                    }
                } label: {
                    Chip {
                        if let parent { TeamBadge(team: parent, size: 14) }
                        Text(parent?.name ?? "None")
                        Glyph(name: "chevron-down", size: 11).foregroundStyle(Color.cText3)
                    }
                }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                .disabled(!may)
            }
            if let d = ui.draft, d.team == team.id {
                NestCard(team: team, draft: d).padding(14)
            }
            if let parent {
                SettingsRow(label: "Use \(parent.name)'s workflow", detail: team.inheritWorkflow ? "Statuses are managed in \(parent.name)." : "This team keeps its own statuses.") {
                    Toggle("Use \(parent.name)'s workflow", isOn: Binding(get: { team.inheritWorkflow }, set: { on in
                        if on { ui.open(ws, team: team.id, parent: parent.id, inheritWorkflow: true) } else { ws.updateTeam(team.id, ["inherit_workflow": .bool(false)]) }
                    }))
                    .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small).disabled(!TeamRules.mayConfigure(ws, team: team))
                }
                SettingsRow(label: "Use \(parent.name)'s estimates", detail: team.inheritEstimates ? "Estimate settings are managed in \(parent.name)." : "This team sets its own estimates.", last: !parent.isPrivate && kids.isEmpty) {
                    Toggle("Use \(parent.name)'s estimates", isOn: Binding(get: { team.inheritEstimates }, set: { ws.updateTeam(team.id, ["inherit_estimates": .bool($0)]) }))
                        .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small).disabled(!TeamRules.mayConfigure(ws, team: team))
                }
                if parent.isPrivate {
                    let detail = team.subteamAccess == "restricted" && team.joinPolicy == "invite"
                        ? "Parent team members can find this team. They need an invitation to join."
                        : (SubTeams.Access(rawValue: team.subteamAccess) ?? .restricted).detail
                    SettingsRow(label: "Visibility", detail: detail, last: kids.isEmpty) {
                        Picker("", selection: Binding(get: { team.subteamAccess }, set: { ws.updateTeam(team.id, ["subteam_access": .string($0)]) })) {
                            ForEach(SubTeams.Access.allCases, id: \.rawValue) { Text($0.title).tag($0.rawValue) }
                        }
                        .labelsHidden().fixedSize().disabled(!may)
                    }
                }
            }
            if !kids.isEmpty {
                SettingsRow(label: "Sub-teams", detail: kids.map(\.name).joined(separator: ", "), last: true) {
                    Text("\(kids.count)").font(.inter(12.5, .medium)).foregroundStyle(Color.cText3)
                }
            }
        }
    }
}

/// The nest card: what moving the team will do and the fix-ups for clashes, or the un-nest
/// confirmation.
struct NestCard: View {
    @Environment(AppModel.self) private var app
    let team: Team
    let draft: NestDraft

    var body: some View {
        let ws = app.workspace
        let ui = SubTeamsUI.shared
        VStack(alignment: .leading, spacing: 10) {
            if let pid = draft.parent, let parent = ws.teams[pid] {
                let preview = ws.nestPreview(team: team.id, parent: pid, inheritWorkflow: draft.inheritWorkflow)
                let moving = team.parentTeamId != pid
                Text(moving ? "Nest \(team.name) under \(parent.name)" : "Use \(parent.name)'s workflow").font(.inter(13, .medium)).foregroundStyle(Color.cText)
                if let r = preview.refusal {
                    Text(r).font(.inter(12.5)).foregroundStyle(Color.red)
                }
                if moving {
                    Toggle("Use \(parent.name)'s workflow", isOn: Binding(get: { draft.inheritWorkflow }, set: { v in ui.draft?.inheritWorkflow = v }))
                        .subTeamCheckbox().font(.inter(12.5))
                }
                if draft.inheritWorkflow && !preview.statuses.isEmpty {
                    Text("Statuses").font(.inter(12, .medium)).foregroundStyle(Color.cText3).padding(.top, 4)
                    ForEach(preview.statuses) { row in statusRow(row, parent: pid) }
                }
                if !preview.labels.isEmpty {
                    Text("Labels with the same name in \(parent.name)").font(.inter(12, .medium)).foregroundStyle(Color.cText3).padding(.top, 4)
                    ForEach(preview.labels) { clash in labelRow(clash) }
                }
                Text(Self.summary(ws, team: team, parent: parent, preview: preview, inheritWorkflow: draft.inheritWorkflow))
                    .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                HStack(spacing: 8) {
                    Spacer()
                    BarButton(title: "Cancel") { ui.draft = nil }
                    BarButton(title: moving ? "Nest team" : "Use workflow", prominent: true) { ui.apply(ws) }
                        .disabled(preview.refusal != nil && moving)
                }
            } else if let old = team.parentTeamId.flatMap({ ws.teams[$0] }) {
                Text("Remove \(team.name) from \(old.name)?").font(.inter(13, .medium)).foregroundStyle(Color.cText)
                Text("\(team.name) becomes a top-level team. It keeps copies of the \(team.inheritWorkflow ? "statuses and " : "")labels its issues use from \(old.name); the rest are removed, and \(old.name)'s templates are no longer available here.")
                    .font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
                HStack(spacing: 8) {
                    Spacer()
                    BarButton(title: "Cancel") { ui.draft = nil }
                    BarButton(title: "Remove from parent", prominent: true) { ui.apply(ws) }
                }
            }
        }
        .padding(12)
        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
    }

    private func statusRow(_ row: NestPreview.StatusRow, parent: String) -> some View {
        let ws = app.workspace
        let chosen = draft.plan.statuses[row.id] ?? row.defaultTarget
        return HStack(spacing: 8) {
            if let st = ws.states[row.id] { StatusIcon(state: st, size: 13) }
            Text(row.name).font(.inter(12.5)).foregroundStyle(Color.cText).frame(width: 150, alignment: .leading)
            Text(row.issues == 1 ? "1 issue" : "\(row.issues) issues").font(.inter(12)).foregroundStyle(Color.cText3).frame(width: 64, alignment: .leading)
            Image(systemName: "arrow.right").font(.system(size: 10, weight: .medium)).foregroundStyle(Color.cText3)
            Menu {
                ForEach(ws.teamStates(parent).filter { !$0.locked }) { st in
                    Button(st.name) { SubTeamsUI.shared.draft?.plan.statuses[row.id] = st.id }
                }
            } label: {
                Chip {
                    if let st = ws.states[chosen] { StatusIcon(state: st, size: 12) }
                    Text(ws.states[chosen]?.name ?? "?")
                }
            }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            .disabled(ws.states[row.id]?.locked ?? false)
            if row.clash && draft.plan.statuses[row.id] == nil {
                Text("Check").font(.inter(11, .medium)).foregroundStyle(Color(hexString: "#F0BF00"))
            }
            Spacer()
        }
    }

    private func labelRow(_ clash: NestPreview.LabelClash) -> some View {
        let ui = SubTeamsUI.shared
        let fix = draft.plan.labels[clash.id] ?? (clash.isGroup ? .rename("") : .merge)
        let renaming: Bool = if case .rename = fix { true } else { false }
        return HStack(spacing: 8) {
            Text(clash.name + (clash.isGroup ? " (group)" : "")).font(.inter(12.5)).foregroundStyle(Color.cText).frame(width: 150, alignment: .leading)
            Picker("", selection: Binding(get: { renaming ? "rename" : "merge" }, set: { v in
                ui.draft?.plan.labels[clash.id] = v == "merge" ? .merge : .rename("")
            })) {
                if !clash.isGroup { Text("Merge into parent's label").tag("merge") }
                Text("Rename").tag("rename")
            }
            .labelsHidden().frame(width: 200)
            if renaming {
                TextField("New name", text: Binding(get: { ui.draft?.renames[clash.id] ?? "" }, set: { ui.draft?.renames[clash.id] = $0 }))
                    .textFieldStyle(.roundedBorder).font(.inter(12.5)).frame(width: 160)
            }
            Spacer()
        }
    }

    static func summary(_ ws: Workspace, team: Team, parent: Team, preview: NestPreview, inheritWorkflow: Bool) -> String {
        var parts: [String] = []
        if !preview.joining.isEmpty {
            let names = preview.joining.compactMap { ws.users[$0]?.name }
            parts.append("\(names.count == 1 ? "1 person joins" : "\(names.count) people join") \(parent.name): \(names.joined(separator: ", ")).")
        }
        parts.append("\(team.name) will follow \(parent.name)'s cycle schedule and can use its labels and templates.")
        if parent.isPrivate { parts.append("\(parent.name) is private, so \(team.name) becomes private too.") }
        if inheritWorkflow { parts.append("Statuses mapped to the same parent status are merged.") }
        return parts.joined(separator: " ")
    }
}


extension View {
    /// A checkbox on the Mac, a switch on iOS (sub-team choices).
    @ViewBuilder func subTeamCheckbox() -> some View {
        #if os(macOS)
        toggleStyle(.checkbox)
        #else
        toggleStyle(.tangentSwitch)
        #endif
    }
}
