import SwiftUI
import TangentKit

/// GitHub Issues sync (GIT-35 to GIT-38): Settings › Integrations › GitHub Issues and the banner
/// on a synced issue. Shared so the automation verbs and the views drive the same calls.
@MainActor @Observable
final class GitHubIssueSyncUI {
    static let shared = GitHubIssueSyncUI()
    var state: GitHubIssueSync?
    var error: String?
    /// Banner states by issue id.
    var items: [String: GitHubIssueSyncStatus] = [:]
    /// The mapping whose "Edit link" picker is open.
    var editing: String?

    func load(_ app: AppModel) async { await run { try await app.sync.gitHubIssueSync() } }
    func add(_ app: AppModel, repo: GitHubSyncRepo, team: String, direction: String) async {
        await run { try await app.sync.gitHubIssueSyncAdd(host: repo.host, repo: repo.repo, team: team, direction: direction) }
    }
    func setDirection(_ app: AppModel, _ id: String, _ direction: String) async { await run { try await app.sync.gitHubIssueSyncChange(id, direction: direction) } }
    func moveRepo(_ app: AppModel, _ id: String, to repo: String) async {
        await run { try await app.sync.gitHubIssueSyncChange(id, repo: repo) }
        if error == nil { editing = nil }
    }
    func remove(_ app: AppModel, _ id: String) async { await run { try await app.sync.gitHubIssueSyncRemove(id) } }

    func item(_ app: AppModel, _ id: String) async {
        if let s = try? await app.sync.gitHubIssueSyncStatus(issue: id) { items[id] = s }
    }

    private func run(_ f: () async throws -> GitHubIssueSync) async {
        do {
            state = try await f()
            error = nil
        } catch {
            self.error = error.localizedDescription
        }
    }
}

/// Settings › Integrations › GitHub Issues: which repositories sync with which team, one way or
/// two ways (one two-way repository per team), and adding, editing and removing links.
struct GitHubIssuesSection: View {
    @Environment(AppModel.self) private var app
    @State private var repo: GitHubSyncRepo?
    @State private var team: String?
    @State private var direction = "one_way"

    var body: some View {
        let ui = GitHubIssueSyncUI.shared
        let s = ui.state ?? GitHubIssueSync()
        let teams = app.workspace.sortedTeams
        SettingsSection(title: "GitHub Issues", detail: "Keep GitHub issues and Tangent issues in step. Title, description, status, assignee, labels, priority and sub-issues sync; each synced issue gets one thread whose replies cross over, and other comments stay in Tangent. Only issues opened after a repository is linked sync; bring older ones in with the GitHub importer.") {
            if s.mappings.isEmpty {
                SettingsRow(label: "No repositories linked", detail: s.mayManage ? "Link a repository to a team below." : "An admin links repositories.", last: !s.mayManage) { EmptyView() }
            }
            ForEach(s.mappings) { m in
                MappingRow(mapping: m, state: s, last: !s.mayManage && m.id == s.mappings.last?.id)
            }
            if s.mayManage {
                let free = s.unmappedRepos
                let chosenTeam = team ?? teams.first?.id ?? ""
                SettingsRow(label: "Link a repository", detail: ui.error ?? GitHubIssueSync.directionHelp(direction), last: true) {
                    HStack(spacing: 6) {
                        Picker("", selection: Binding(get: { repo ?? free.first }, set: { repo = $0 })) {
                            if free.isEmpty { Text("No repositories").tag(GitHubSyncRepo?.none) }
                            ForEach(free, id: \.self) { r in Text(r.repo).tag(GitHubSyncRepo?.some(r)) }
                        }
                        .labelsHidden().frame(width: 190)
                        Picker("", selection: Binding(get: { chosenTeam }, set: { team = $0 })) {
                            ForEach(teams) { t in Text(t.name).tag(t.id) }
                        }
                        .labelsHidden().frame(width: 130)
                        Picker("", selection: $direction) {
                            Text("One-way").tag("one_way")
                            Text("Two-way").tag("two_way").disabled(!s.allows("two_way", team: chosenTeam))
                        }
                        .labelsHidden().frame(width: 100)
                        BarButton(title: "Link") {
                            guard let r = repo ?? free.first else { return }
                            Task { await ui.add(app, repo: r, team: chosenTeam, direction: direction); repo = nil }
                        }
                        .fixedSize().disabled(free.isEmpty || !s.allows(direction, team: chosenTeam))
                    }
                }
            }
        }
        .id("integrations-github-issues")
        .task(id: app.workspace.meId) { await ui.load(app) }
    }
}

private struct MappingRow: View {
    @Environment(AppModel.self) private var app
    let mapping: GitHubIssueMapping
    let state: GitHubIssueSync
    let last: Bool
    @State private var target: String?

    var body: some View {
        let ui = GitHubIssueSyncUI.shared
        SettingsRow(label: mapping.repo, detail: mapping.detail, last: last) {
            HStack(spacing: 8) {
                if ui.editing == mapping.id {
                    let options = state.unmappedRepos.filter { $0.host.caseInsensitiveCompare(mapping.host) == .orderedSame }
                    Picker("", selection: Binding(get: { target ?? options.first?.repo ?? "" }, set: { target = $0 })) {
                        ForEach(options, id: \.self) { r in Text(r.repo).tag(r.repo) }
                    }
                    .labelsHidden().frame(width: 190)
                    BarButton(title: "Save") { if let t = target ?? options.first?.repo { Task { await ui.moveRepo(app, mapping.id, to: t) } } }.fixedSize().disabled(options.isEmpty)
                    Button("Cancel") { ui.editing = nil }.buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                } else if state.mayManage {
                    Menu {
                        Button("One-way") { Task { await ui.setDirection(app, mapping.id, "one_way") } }.disabled(!mapping.isTwoWay)
                        Button("Two-way") { Task { await ui.setDirection(app, mapping.id, "two_way") } }.disabled(mapping.isTwoWay || !state.allows("two_way", team: mapping.teamId, except: mapping.id))
                        Divider()
                        Button("Edit link…") { target = nil; ui.editing = mapping.id }
                        Button("Remove link", role: .destructive) { Task { await ui.remove(app, mapping.id) } }
                    } label: {
                        Text(GitHubIssueSync.directionTitle(mapping.direction)).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                    }
                    .menuStyle(.borderlessButton).fixedSize()
                } else {
                    Text(GitHubIssueSync.directionTitle(mapping.direction)).font(.inter(12)).foregroundStyle(Color.cText3)
                }
            }
        }
    }
}

/// The banner on a synced issue (GIT-38): the GitHub issue it syncs with, or why syncing stopped.
struct GitHubIssueSyncBanner: View {
    @Environment(AppModel.self) private var app
    let issueId: String
    /// Changes when the issue changes, so the banner reads the sync state again.
    var revision: String = ""
    private var ui: GitHubIssueSyncUI { GitHubIssueSyncUI.shared }

    var body: some View {
        Group {
            if let s = ui.items[issueId], s.linked {
                HStack(alignment: .top, spacing: 9) {
                    Image(systemName: s.isError ? "exclamationmark.triangle.fill" : "arrow.triangle.2.circlepath")
                        .font(.system(size: 12, weight: .semibold))
                        .foregroundStyle(s.isError ? Color.red : Color.cText2)
                        .padding(.top, 1)
                    VStack(alignment: .leading, spacing: 3) {
                        Text(s.title).font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                        if let d = s.detail {
                            Text(d).font(.inter(12)).foregroundStyle(s.isError ? Color.red.opacity(0.9) : Color.cText3)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                    }
                    Spacer(minLength: 8)
                    if let d = s.direction { Text(GitHubIssueSync.directionTitle(d)).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1) }
                    if let url = s.url.flatMap(URL.init(string:)) {
                        Link("Open in GitHub", destination: url).font(.inter(12.5, .medium)).foregroundStyle(Color.cAccent)
                    }
                }
                .padding(.horizontal, 12).padding(.vertical, 9)
                .background(s.isError ? Color.red.opacity(0.08) : Color.cHover, in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(s.isError ? Color.red.opacity(0.35) : Color.cBorder, lineWidth: 1))
                .accessibilityElement(children: .combine)
                .padding(.bottom, 14)
            }
        }
        .task(id: "\(issueId):\(revision):\(app.workspace.attachments.values.filter { $0.issueId == issueId }.count)") { await ui.item(app, issueId) }
    }
}
