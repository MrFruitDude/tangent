import SwiftUI
import TangentKit

// Settings › Automations: the repositories automations may access (admins, AUTO-39; the same
// list pull request triggers use) and the trusted trigger sources (owners, AUTO-41).

struct AutomationAccessSettings: View {
    @Environment(AppModel.self) private var app
    @State private var repoText = ""

    var body: some View {
        let ui = AutomationsUI.shared
        let s = ui.settings
        let repos = s.codeRepos ?? s.prRepos
        SettingsSection(title: "Code access",
                        detail: "Only these repositories are available to automations and pull request triggers. With Read & write, an automation can delegate to an installed agent or use Tangent Code for one prepared repository. Tangent Code opens draft pull requests as the automation owner.") {
            ForEach(repos, id: \.self) { r in
                SettingsRow(label: r == "*" ? "Every repository" : r) {
                    if s.canManageSettings {
                        Button("Remove") { Task { await ui.setAccessSettings(app, codeRepos: repos.filter { $0 != r }) } }
                            .buttonStyle(.plain).font(.inter(12.5)).foregroundStyle(Color.cText2)
                    }
                }
            }
            SettingsRow(label: repos.isEmpty ? "No repositories yet" : "Add a repository", detail: s.canManageSettings ? "owner/name" : "Only admins change this.", last: true) {
                if s.canManageSettings {
                    HStack(spacing: 6) {
                        TextField("owner/name", text: $repoText).textFieldStyle(.roundedBorder).font(.inter(12.5)).frame(width: 180)
                            .onSubmit { add(repos) }
                        Button("Add") { add(repos) }.disabled(repoText.trimmingCharacters(in: .whitespaces).isEmpty)
                    }
                }
            }
        }
        .id("code-access")
        let trusted = s.trustedSources ?? []
        let sources = s.externalSources ?? []
        let owner = s.canManageSources ?? false
        SettingsSection(title: "Trusted trigger sources",
                        detail: "Issues filed from these places by people outside the workspace may start automations. Each automation still has to accept a source in its own access settings. \(owner ? "" : "Only workspace owners change this.")") {
            ForEach(Array(sources.enumerated()), id: \.element.id) { i, src in
                SettingsRow(label: src.name, last: i == sources.count - 1) {
                    Toggle(src.name, isOn: Binding(get: { trusted.contains(src.id) }, set: { on in
                        let next = on ? trusted + [src.id] : trusted.filter { $0 != src.id }
                        Task { await ui.setAccessSettings(app, trustedSources: next) }
                    }))
                    .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small).disabled(!owner)
                }
            }
        }
        .id("trusted-sources")
    }

    private func add(_ repos: [String]) {
        let r = repoText.trimmingCharacters(in: .whitespaces)
        guard !r.isEmpty, !repos.contains(r) else { return }
        repoText = ""
        Task { await AutomationsUI.shared.setAccessSettings(app, codeRepos: repos + [r]) }
    }
}
