import SwiftUI
import TangentKit

// Triage duty (DIR-172): who looks after a team's triage queue, and the on-call schedule that
// hands the duty over as shifts change. Team settings on macOS and iOS (`TeamSettings`).

/// "Triage duty" in a team's settings: the people on duty, and the on-call schedule that sets them.
struct TriageDutySection: View {
    @Environment(AppModel.self) private var app
    let teamId: String

    var body: some View {
        let ws = app.workspace
        let team = ws.teams[teamId]
        SettingsSection(title: "Triage duty", detail: "Who looks after new triage issues. Issues that land in triage with nobody assigned are assigned to the people on duty in turn, or everyone on duty is notified. People who are suspended, away or no longer in the team are skipped.") {
            SettingsRow(label: "On duty", detail: onDutyDetail(ws)) {
                TriageOwnersMenu(teamId: teamId)
            }
            SettingsRow(label: "New triage issues", detail: team?.triageDutyMode == .alert ? "Everyone on duty is notified; nobody is assigned." : "Assigned in turn, whatever anyone's workload.") {
                Picker("", selection: Binding(get: { team?.triageDutyMode ?? .assign }, set: { ws.setTriageDutyMode(team: teamId, $0) })) {
                    ForEach(TriageDutyMode.allCases, id: \.self) { Text($0.title).tag($0) }
                }
                .labelsHidden().fixedSize()
            }
            let shifts = ws.triageShifts(team: teamId).filter { $0.endsAt > Date() }
            SettingsRow(label: "Custom schedule", detail: shifts.isEmpty ? "None. Write `triage_shifts` rows through the API (POST /api/mutate) to hand the duty over at set times; while a shift runs, its person is on duty instead of the list above." : "Set through the API. While a shift runs, its person is on duty instead of the list above.") {
                if shifts.isEmpty { Text("Not set").font(.inter(12.5)).foregroundStyle(Color.cText3) }
            }
            ForEach(shifts.prefix(6)) { sh in
                HStack(spacing: 8) {
                    if let u = ws.users[sh.userId] { Avatar(user: u, size: 16) }
                    Text(ws.users[sh.userId]?.name ?? "Someone").font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                    Text("\(sh.startsAt.formatted(date: .abbreviated, time: .shortened)) – \(sh.endsAt.formatted(date: .omitted, time: .shortened))")
                        .font(.inter(12)).foregroundStyle(Color.cText3)
                    if sh.covers(Date()) { Text("Now").font(.inter(11, .medium)).foregroundStyle(Color.cAccent) }
                    Spacer()
                }
                .padding(.horizontal, 14).padding(.leading, 12).frame(height: 30)
            }
            SettingsRow(label: "I'm away", detail: awayDetail(ws)) {
                Menu {
                    Button("Back now") { ws.setAway(until: nil) }
                    Button("Away for a day") { ws.setAway(until: Date().addingTimeInterval(86_400)) }
                    Button("Away for a week") { ws.setAway(until: Date().addingTimeInterval(7 * 86_400)) }
                } label: { Chip { Text(isAway(ws) ? "Away" : "Available") } }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            }
            SettingsRow(label: "On-call schedule", detail: "The incident.io schedule (its name or ID) that hands over the duty. Send its shift changes to one of this team's inbound addresses (…/incidentio).", last: true) {
                CommitField(placeholder: "Schedule name", value: team?.triageSchedule ?? "") { ws.setTriageSchedule(team: teamId, $0) }
            }
        }
    }

    private func isAway(_ ws: Workspace) -> Bool { ws.me?.awayUntil.map { $0 > Date() } ?? false }

    private func awayDetail(_ ws: Workspace) -> String {
        guard let until = ws.me?.awayUntil, until > Date() else { return "Mark yourself away and the turn passes you by." }
        return "Skipped until \(until.formatted(date: .abbreviated, time: .shortened))."
    }

    private func onDutyDetail(_ ws: Workspace) -> String {
        let people = ws.onTriageDuty(teamId)
        guard let first = people.first else { return "Nobody yet: issues in triage stay unassigned." }
        if ws.teams[teamId]?.triageDutyMode == .alert { return "\(people.map(\.name).joined(separator: ", ")) \(people.count == 1 ? "is" : "are") notified of new triage issues." }
        let next = ws.nextTriageAssignee(teamId) ?? first
        return people.count == 1 ? "\(first.name) is assigned new triage issues." : "In turn: \(people.map(\.name).joined(separator: ", ")). Next up: \(next.name)."
    }
}

/// Pick who is on duty, from the team's active members.
struct TriageOwnersMenu: View {
    @Environment(AppModel.self) private var app
    let teamId: String

    var body: some View {
        let ws = app.workspace
        let owners = ws.triageOwners(teamId)
        let ids = Set(owners.map(\.id))
        Menu {
            ForEach(ws.triageCandidates(teamId)) { u in
                Button { ws.toggleTriageOwner(team: teamId, u.id) } label: {
                    if ids.contains(u.id) { Label(u.name, systemImage: "checkmark") } else { Text(u.name) }
                }
            }
        } label: {
            Chip {
                if owners.isEmpty {
                    Glyph(name: "users", size: 13); Text("Nobody")
                } else {
                    HStack(spacing: -5) { ForEach(owners.prefix(4)) { Avatar(user: $0, size: 16).overlay(Circle().strokeBorder(Color.cPanel, lineWidth: 1.5)) } }
                    Text(owners.count == 1 ? owners[0].name : "\(owners.count) people")
                }
            }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("Who is on triage duty")
    }
}

/// One line above a team's triage list: who new triage issues go to.
struct TriageDutyLine: View {
    @Environment(AppModel.self) private var app
    let teamId: String

    var body: some View {
        let owners = app.workspace.onTriageDuty(teamId)
        if let first = app.workspace.nextTriageAssignee(teamId) ?? owners.first {
            HStack(spacing: 6) {
                Avatar(user: first, size: 16)
                Text(owners.count == 1 ? "On triage duty: \(first.name)" : "On triage duty: \(first.name) +\(owners.count - 1)")
                    .font(.inter(12, .medium)).foregroundStyle(Color.cText2)
            }
            .accessibilityElement(children: .combine)
        }
    }
}
