import SwiftUI
import TangentKit

// Release permissions and automations (RLS-04, RLS-05, RLS-10, RLS-15, RLS-16): the selected
// pipeline's settings in Settings › Releases (linked teams, carrying open issues forward, path
// filters, access keys for CI), and a team's Release automation section in its settings.

@MainActor
@Observable
final class ReleaseKeysUI {
    static let shared = ReleaseKeysUI()
    var keys: [String: [PipelineKey]] = [:]
    /// The key just generated (pipeline id, secret): shown once, until dismissed or another is made.
    var fresh: (pipeline: String, secret: String)?
    var error: String?

    func load(_ pipeline: String, _ app: AppModel) async {
        do { keys[pipeline] = try await app.sync.pipelineKeys(pipeline); error = nil } catch { self.error = "Couldn't load access keys: \(error.localizedDescription)" }
    }

    @discardableResult
    func generate(_ pipeline: String, name: String, _ app: AppModel) async -> NewPipelineKey? {
        do {
            let made = try await app.sync.createPipelineKey(pipeline, name: name)
            fresh = (pipeline, made.key)
            error = nil
            await load(pipeline, app)
            return made
        } catch {
            self.error = "Couldn't generate a key: \(error.localizedDescription)"
            return nil
        }
    }

    func revoke(_ pipeline: String, key: String, _ app: AppModel) async {
        do {
            try await app.sync.revokePipelineKey(pipeline, key: key)
            await load(pipeline, app)
        } catch { self.error = "Couldn't revoke the key: \(error.localizedDescription)" }
    }
}

/// The selected pipeline's settings beyond its row: teams, carry-over, path filters, access keys.
struct PipelineDetailSettings: View {
    @Environment(AppModel.self) private var app
    let pipeline: ReleasePipeline

    var body: some View {
        let ws = app.workspace
        SettingsSection(title: "\(pipeline.name) settings",
                        detail: "Linked teams own the pipeline: only admins and people who own every linked team change it. Issues from any team can still ship in its releases.") {
            SettingsRow(label: "Teams", detail: ws.pipelineTeamNames(pipeline.id)) {
                Menu {
                    ForEach(ws.linkableTeams(for: pipeline.id)) { t in
                        Toggle(t.name, isOn: Binding(get: { pipeline.teamIds.contains(t.id) }, set: { on in
                            ws.setPipelineTeams(pipeline.id, on ? pipeline.teamIds + [t.id] : pipeline.teamIds.filter { $0 != t.id })
                        }))
                    }
                } label: { Chip { Glyph(name: "users", size: 12); Text(pipeline.teamIds.isEmpty ? "Link teams" : "\(pipeline.teamIds.count) linked") } }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                .accessibilityIdentifier("pipeline-teams")
            }
            if pipeline.type == .scheduled {
                SettingsRow(label: "Carry unfinished work forward",
                            detail: "When a release completes, its issues that aren't done or canceled join this pipeline's next release; Tangent makes one if none is planned.") {
                    Toggle("Carry unfinished work forward", isOn: Binding(get: { pipeline.carryOver }, set: { ws.setCarryOver(pipeline.id, $0) }))
                        .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
                        .accessibilityIdentifier("pipeline-carry-over")
                }
            }
            SettingsRow(label: "Path filters",
                        detail: "Only commits that change matching files count toward this pipeline, for monorepos. * matches within a folder, ** across folders, ! leaves paths out.",
                        last: true) {
                CommitField(placeholder: "Every commit counts", value: pipeline.pathFilterText, width: 260, allowEmpty: true) {
                    ws.setPathFilters(pipeline.id, $0)
                }
                .accessibilityIdentifier("pipeline-path-filters")
            }
        }
        .id("release-pipeline-detail")
        PipelineKeysSection(pipeline: pipeline).id("release-keys")
    }
}

/// RLS-15: secrets CI uses to report this pipeline's releases. Personal API keys don't work there.
struct PipelineKeysSection: View {
    @Environment(AppModel.self) private var app
    let pipeline: ReleasePipeline

    var body: some View {
        let ui = ReleaseKeysUI.shared
        let keys = ui.keys[pipeline.id] ?? []
        SettingsSection(title: "Access keys",
                        detail: "CI reports releases for \(pipeline.name) with one of these keys (tangent-release, or the GitHub Action). Each key works for this pipeline only; personal API keys are refused.") {
            if let e = ui.error {
                SettingsRow(label: e) { EmptyView() }
            }
            if let fresh = ui.fresh, fresh.pipeline == pipeline.id {
                SettingsRow(label: "New key", detail: "Copy it now: it won't be shown again. Store it as a CI secret, such as TANGENT_RELEASE_KEY.") {
                    Text(fresh.secret).font(.system(size: 12, design: .monospaced)).foregroundStyle(Color.cText)
                        .textSelection(.enabled).lineLimit(1).truncationMode(.middle).frame(maxWidth: 300)
                        .padding(.horizontal, 8).frame(height: 26)
                        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                        .accessibilityIdentifier("pipeline-key-secret")
                    BarButton(title: "Done") { ui.fresh = nil }
                }
            }
            ForEach(keys) { k in
                SettingsRow(label: k.name, detail: keyDetail(k)) {
                    BarButton(title: "Revoke") { Task { await ui.revoke(pipeline.id, key: k.id, app) } }
                }
            }
            SettingsRow(label: keys.isEmpty ? "No access keys yet" : "", last: true) {
                BarButton(title: "Generate key", glyph: "plus") { Task { await ui.generate(pipeline.id, name: "CI", app) } }
            }
        }
        .task(id: pipeline.id) { await ui.load(pipeline.id, app) }
    }

    private func keyDetail(_ k: PipelineKey) -> String {
        let made = Dates.parse(k.createdAt).map { "Created \(DateText.short($0))" } ?? ""
        let used = k.lastUsedAt.flatMap(Dates.parse).map { "last used \(DateText.short($0))" } ?? "never used"
        return "\(k.prefix) · \(made) · \(used)"
    }
}

/// RLS-10: Team settings › Release automation.
struct ReleaseAutomationSection: View {
    @Environment(AppModel.self) private var app
    let teamId: String

    var body: some View {
        let ws = app.workspace
        let rules = ws.releaseStatusRules(team: teamId)
        let may = ws.mayEditReleaseRules(team: teamId)
        SettingsSection(title: "Release automation",
                        detail: "When a release completes, move this team's issues in it to a status. Issues with no pull request move; issues whose closing pull request merged move once none of their pull requests is still open; issues linked only by contributing pull requests stay where they are.") {
            ForEach(rules) { r in
                SettingsRow(label: ws.releaseRuleSummary(r), detail: r.enabled ? nil : "Paused") {
                    pipelinesMenu(r)
                    statusMenu(r)
                    Toggle(ws.releaseRuleSummary(r), isOn: Binding(get: { r.enabled }, set: { ws.updateReleaseRule(r.id, enabled: $0) }))
                        .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
                    Button { ws.deleteReleaseRule(r.id) } label: { Glyph(name: "trash-2", size: 13).foregroundStyle(Color.cText3) }.buttonStyle(.plain)
                }
                .disabled(!may)
            }
            SettingsRow(label: rules.isEmpty ? "No release automations" : "", last: true) {
                BarButton(title: "Add automation", glyph: "plus") {
                    if let done = ws.workflowStates(teamId).first(where: { $0.type == .completed }) {
                        ws.createReleaseRule(team: teamId, stateId: done.id, pipelineIds: [])
                    }
                }
                .disabled(!may)
            }
        }
    }

    private func pipelinesMenu(_ r: ReleaseStatusRule) -> some View {
        let ws = app.workspace
        return Menu {
            Toggle("Any pipeline", isOn: Binding(get: { r.pipelineIds.isEmpty }, set: { if $0 { ws.updateReleaseRule(r.id, pipelineIds: []) } }))
            Divider()
            ForEach(ws.activePipelines) { p in
                Toggle(p.name, isOn: Binding(get: { r.pipelineIds.contains(p.id) }, set: { on in
                    ws.updateReleaseRule(r.id, pipelineIds: on ? r.pipelineIds + [p.id] : r.pipelineIds.filter { $0 != p.id })
                }))
            }
        } label: {
            Chip { Glyph(name: "box", size: 12); Text(r.pipelineIds.isEmpty ? "Any pipeline" : r.pipelineIds.compactMap { ws.releasePipelines[$0]?.name }.joined(separator: ", ")) }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
    }

    private func statusMenu(_ r: ReleaseStatusRule) -> some View {
        let ws = app.workspace
        return Menu {
            ForEach(ws.workflowStates(teamId)) { st in Button(st.name) { ws.updateReleaseRule(r.id, stateId: st.id) } }
        } label: {
            Chip {
                if let st = ws.states[r.stateId] { StatusIcon(state: st, size: 12) }
                Text(ws.states[r.stateId]?.name ?? "Status")
            }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
    }
}
