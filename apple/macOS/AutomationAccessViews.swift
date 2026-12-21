import SwiftUI
import TangentKit

// The automation editor's access panel (AUTO-34..42, AUTO-49): who can edit, read/write and team
// access, then the capabilities. The server enforces each of these where a run acts; this panel
// only edits the automation's fields (`AutomationDraft.editors`, `.capabilities`).

/// "Capabilities & access": who can edit, read or write, which teams.
struct AutomationAccessEditor: View {
    @Environment(AppModel.self) private var app
    let automation: AutomationRecord

    var body: some View {
        let ui = AutomationsUI.shared
        @Bindable var bound = ui
        let ws = app.workspace
        EditorRow(label: "Who can edit") {
            Picker("", selection: $bound.draft.editors) {
                ForEach(AutomationEditors.allCases, id: \.self) { Text($0.title).tag($0) }
            }
            .labelsHidden().pickerStyle(.menu).fixedSize()
        }
        EditorRow(label: "Access") {
            Picker("", selection: $bound.draft.write) {
                Text("Read & write").tag(true)
                Text("Read only").tag(false)
            }
            .labelsHidden().pickerStyle(.menu).fixedSize()
        }
        let teams = ui.draft.accessTeams
        EditorRow(label: "Team access", last: teams == nil) {
            VStack(alignment: .leading, spacing: 3) {
                Picker("", selection: Binding(get: { teams == nil ? "default" : "some" },
                                              set: { ui.draft.accessTeams = $0 == "default" ? nil : (teams ?? AutomationAccessRules.defaultTeams(ws, teamId: automation.teamId)) })) {
                    Text(AutomationAccessRules.defaultTitle(ws, teamId: automation.teamId)).tag("default")
                    Text("Selected teams").tag("some")
                }
                .labelsHidden().pickerStyle(.menu).fixedSize()
                Text(teams == nil ? (automation.teamId.flatMap { ws.teams[$0] }?.isPrivate == true
                                     ? "Runs read and write only in this private team and its public sub-teams."
                                     : "Runs read and write in every public team, and in workspace records such as initiatives.")
                     : "Runs read and write only in the teams ticked below (and workspace records such as initiatives).")
                    .font(.inter(11.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
            }
            .padding(.vertical, 6)
        }
        if let chosen = teams {
            let list = AutomationAccessRules.pickable(ws)
            ForEach(Array(list.enumerated()), id: \.element.id) { i, t in
                EditorRow(label: "", last: i == list.count - 1) {
                    Toggle(isOn: Binding(get: { chosen.contains(t.id) }, set: { on in ui.draft.accessTeams = on ? chosen + [t.id] : chosen.filter { $0 != t.id } })) {
                        HStack(spacing: 6) {
                            TeamIcon(team: t, size: 14); Text(t.name).font(.inter(13))
                            if t.isPrivate { Glyph(name: "lock", size: 11).foregroundStyle(Color.cText3) }
                        }
                    }
                    .toggleStyle(.checkbox)
                }
            }
        }
    }
}

/// "Capabilities": reasoning, web, code, synced threads, trusted sources, changes outside the
/// triggering item and workspace administration.
struct AutomationCapabilitiesEditor: View {
    @Environment(AppModel.self) private var app
    let automation: AutomationRecord

    var body: some View {
        let ui = AutomationsUI.shared
        @Bindable var bound = ui
        let ws = app.workspace
        let c = ui.draft.capabilities
        EditorRow(label: "Reasoning") {
            VStack(alignment: .leading, spacing: 3) {
                Picker("", selection: $bound.draft.capabilities.reasoning) {
                    ForEach(AutomationReasoning.allCases, id: \.self) { Text($0.title).tag($0) }
                }
                .labelsHidden().pickerStyle(.segmented).fixedSize()
                Text(c.reasoning.detail).font(.inter(11.5)).foregroundStyle(Color.cText3)
            }
            .padding(.vertical, 6)
        }
        EditorRow(label: "Web access") {
            VStack(alignment: .leading, spacing: 4) {
                Toggle("Let runs read public web pages", isOn: $bound.draft.capabilities.web).toggleStyle(.tangentSwitch).controlSize(.small).font(.inter(13))
                if c.web { AccessWarning(text: AutomationAccessRules.webWarning) }
            }
            .padding(.vertical, 6)
        }
        EditorRow(label: "Code") {
            VStack(alignment: .leading, spacing: 3) {
                Picker("", selection: $bound.draft.capabilities.code) {
                    ForEach(AutomationCodeAccess.allCases, id: \.self) { Text($0.title).tag($0) }
                }
                .labelsHidden().pickerStyle(.menu).fixedSize()
                if let problem = AutomationAccessRules.codeProblem(ui.settings, c.code) {
                    AccessWarning(text: problem)
                } else {
                    let repos = ui.settings.codingRepos ?? []
                    if c.code != .none && (!repos.isEmpty || c.codingRepo != nil) {
                        Picker(c.code == .write ? "Tangent Code" : "Limit reads to", selection: Binding(
                            get: { c.codingRepo ?? "" },
                            set: { ui.draft.capabilities.codingRepo = $0.isEmpty ? nil : $0 }
                        )) {
                            Text(c.code == .write ? "Off · Installed agents only" : "All allowed repositories").tag("")
                            if let old = c.codingRepo, !repos.contains(old) { Text("\(old) · Unavailable").tag(old) }
                            ForEach(repos, id: \.self) { Text($0).tag($0) }
                        }
                        .pickerStyle(.menu).fixedSize()
                    }
                    if let repo = c.codingRepo, !repos.contains(repo) {
                        AccessWarning(text: "Check repository access and refresh the coding environment in Settings → AI.")
                    } else if c.codingRepo != nil && c.code == .write {
                        Text("Read only this repository and start tested draft pull requests using the owner’s linked GitHub account.")
                            .font(.inter(11.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                    } else {
                        let allowed = c.codingRepo.map { [$0] } ?? ui.settings.codeRepos ?? ui.settings.prRepos
                        Text(c.code.detail + (c.code == .none ? "" : " · " + allowed.joined(separator: ", ")))
                            .font(.inter(11.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                    }
                }
            }
            .padding(.vertical, 6)
        }
        EditorRow(label: "Synced threads") {
            VStack(alignment: .leading, spacing: 4) {
                Toggle("Write to issues and comments synced with outside apps", isOn: $bound.draft.capabilities.syncedThreads).toggleStyle(.tangentSwitch).controlSize(.small).font(.inter(13))
                if c.syncedThreads { AccessWarning(text: AutomationAccessRules.syncedWarning) }
            }
            .padding(.vertical, 6)
        }
        EditorRow(label: "Trigger sources") {
            let choices = AutomationAccessRules.sourceChoices(ui.settings)
            VStack(alignment: .leading, spacing: 4) {
                if choices.isEmpty {
                    Text("No trusted sources yet. A workspace owner adds them in Settings › Automations; until then, issues filed from outside the workspace don't start runs.")
                        .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                } else {
                    Text("Accept issues filed from outside the workspace through:").font(.inter(12)).foregroundStyle(Color.cText3)
                    ForEach(choices) { src in
                        Toggle(src.name, isOn: Binding(get: { c.sources.contains(src.id) },
                                                       set: { on in ui.draft.capabilities.sources = on ? c.sources + [src.id] : c.sources.filter { $0 != src.id } }))
                            .toggleStyle(.checkbox).font(.inter(13))
                    }
                }
            }
            .padding(.vertical, 6)
        }
        EditorRow(label: "Outside the trigger") {
            VStack(alignment: .leading, spacing: 3) {
                Toggle("Allow changes outside the item that started the run", isOn: $bound.draft.capabilities.outsideTrigger).toggleStyle(.tangentSwitch).controlSize(.small).font(.inter(13))
                Text(AutomationAccessRules.outsideDetail).font(.inter(11.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
            }
            .padding(.vertical, 6)
        }
        EditorRow(label: "Administration", last: true) {
            VStack(alignment: .leading, spacing: 3) {
                Toggle("Workspace administration", isOn: $bound.draft.capabilities.admin).toggleStyle(.tangentSwitch).controlSize(.small).font(.inter(13))
                    .disabled(!AutomationAccessRules.mayGrantAdmin(ws))
                Text(AutomationAccessRules.adminDetail).font(.inter(11.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
            }
            .padding(.vertical, 6)
        }
    }
}

/// A caution under a capability.
struct AccessWarning: View {
    let text: String
    var body: some View {
        HStack(alignment: .top, spacing: 6) {
            Glyph(name: "triangle-alert", size: 12).foregroundStyle(Color.orange)
            Text(text).font(.inter(11.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
        }
        .padding(8)
        .frame(maxWidth: 440, alignment: .leading)
        .background(Color.orange.opacity(0.08), in: RoundedRectangle(cornerRadius: 6))
    }
}
