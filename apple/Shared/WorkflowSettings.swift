import SwiftUI
import TangentKit

// Team settings for the workflow (default status, status descriptions, the reserved
// Duplicate status) and estimates. Used by `TeamSettings` in SettingsViews.swift.

/// "Default status for new issues": a backlog or unstarted status of the team.
struct DefaultStatusRow: View {
    @Environment(AppModel.self) private var app
    let teamId: String

    var body: some View {
        let ws = app.workspace
        let current = ws.defaultState(team: teamId)
        SettingsRow(label: "Default status", detail: "New issues of this team start here unless they're filed with a status.") {
            Menu {
                ForEach(ws.defaultStateCandidates(team: teamId)) { st in
                    Button { ws.setDefaultState(team: teamId, st.id) } label: {
                        Label(st.name, systemImage: st.id == current?.id ? "checkmark" : "circle")
                    }
                }
            } label: {
                Chip {
                    if let current { StatusIcon(state: current, size: 12) }
                    Text(current?.name ?? "None")
                }
            }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        }
    }
}

/// A status's one-line description; empty clears it.
struct StateDescriptionField: View {
    @Environment(AppModel.self) private var app
    let state: WorkflowState
    @State private var draft = ""
    @FocusState private var focused: Bool

    var body: some View {
        TextField("Add a description", text: $draft)
            .textFieldStyle(.plain).font(.inter(12)).foregroundStyle(Color.cText2)
            .focused($focused)
            .onAppear { draft = state.description ?? "" }
            .onChange(of: state.description) { _, v in if !focused { draft = v ?? "" } }
            .onChange(of: focused) { _, f in if !f { save() } }
            .onSubmit(save)
    }

    private func save() {
        let t = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        if t != (state.description ?? "") { app.workspace.setStateDescription(state.id, t) }
    }
}

/// The reserved Duplicate status's name: fixed, with a lock that says why.
struct LockedStateName: View {
    let state: WorkflowState
    var body: some View {
        HStack(spacing: 6) {
            Text(state.name).font(.inter(13)).foregroundStyle(Color.cText)
            Image(systemName: "lock.fill").font(.system(size: 9.5)).foregroundStyle(Color.cText3)
        }
        .padding(.horizontal, 9).frame(width: 200, height: 28, alignment: .leading)
        .help("Reserved: issues marked as duplicates move here. It can't be renamed or deleted.")
    }
}

/// Team estimates: on/off, the scale, extended range, zero, and how blanks count.
struct EstimateSettingsSection: View {
    @Environment(AppModel.self) private var app
    let teamId: String

    var body: some View {
        let ws = app.workspace
        let s = ws.estimateSettings(team: teamId)
        func set(_ change: (inout EstimateSettings) -> Void) {
            var next = s
            change(&next)
            ws.setEstimateSettings(team: teamId, next)
        }
        return SettingsSection(title: "Estimates", detail: "Points for how much work an issue is. Group headers, cycles and projects add them up.") {
            SettingsRow(label: "Use estimates", detail: "Set with E, or from an issue's details.", last: !s.enabled) {
                Toggle("Use estimates", isOn: Binding(get: { s.enabled }, set: { v in set { $0.enabled = v } }))
                    .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
            }
            if s.enabled {
                SettingsRow(label: "Scale", detail: s.scale.preview(extended: s.extendedRange, zero: s.allowZero)) {
                    Picker("", selection: Binding(get: { s.scale }, set: { v in set { $0.scale = v } })) {
                        ForEach(EstimateScale.allCases, id: \.self) { Text($0.title).tag($0) }
                    }
                    .labelsHidden().fixedSize()
                }
                SettingsRow(label: "Extended range", detail: "Adds \(s.scale.extended.map(s.scale.label).joined(separator: " and ")).") {
                    Toggle("Extended range", isOn: Binding(get: { s.extendedRange }, set: { v in set { $0.extendedRange = v } }))
                        .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
                }
                SettingsRow(label: "Allow zero", detail: "Offer 0 for issues that take no real effort.") {
                    Toggle("Allow zero", isOn: Binding(get: { s.allowZero }, set: { v in set { $0.allowZero = v } }))
                        .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
                }
                SettingsRow(label: "Count unestimated issues", detail: "Issues without an estimate add one point to totals.", last: true) {
                    Toggle("Count unestimated issues", isOn: Binding(get: { s.blankAsOne }, set: { v in set { $0.blankAsOne = v } }))
                        .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
                }
            }
        }
    }
}
