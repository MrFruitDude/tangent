import SwiftUI
import TangentKit

// Pull request extras on an issue's attachment rows (reviewers, deploy previews, checks,
// suggested matches) and the code-host settings: per-target-branch status rules on a team,
// and the workspace's linking options (`server/src/codehost.rs`).

// MARK: - Attachment row extras

/// Reviewer faces, overlapping, each with a small mark for where their review stands. Team
/// requests show a generic people badge.
struct PRReviewerStack: View {
    let reviewers: [PRReviewer]
    var size: CGFloat = 20

    var body: some View {
        HStack(spacing: -3) {
            ForEach(reviewers.prefix(5)) { r in
                face(r)
                    .overlay(alignment: .bottomTrailing) { mark(r.state).offset(x: 3, y: 3) }
                    .help("\(r.isTeam ? "Team " : "")\(r.login): \(r.stateTitle)")
                    .accessibilityLabel("\(r.login), \(r.stateTitle)")
            }
            if reviewers.count > 5 {
                Text("+\(reviewers.count - 5)").font(.inter(10.5, .medium)).foregroundStyle(Color.cText3).padding(.leading, 8)
            }
        }
        .padding(.trailing, 3)
    }

    @ViewBuilder private func face(_ r: PRReviewer) -> some View {
        Group {
            if r.isTeam {
                Circle().fill(Color.cHover)
                    .overlay(Glyph(name: "users", size: size * 0.55).foregroundStyle(Color.cText2))
            } else {
                AsyncImage(url: r.avatarURL) { phase in
                    if let image = phase.image {
                        image.resizable().scaledToFill()
                    } else {
                        Circle().fill(Self.color(for: r.login))
                            .overlay(Text(r.login.prefix(1).uppercased()).font(.inter(size * 0.45, .semibold)).foregroundStyle(.white))
                    }
                }
            }
        }
        .frame(width: size, height: size)
        .clipShape(Circle())
        .overlay(Circle().strokeBorder(Color.cPanel, lineWidth: 1.5))
    }

    @ViewBuilder private func mark(_ state: PRReviewer.State) -> some View {
        let (symbol, color): (String?, Color) = switch state {
        case .approved: ("checkmark", Color(hexString: "#2F9E6E"))
        case .changesRequested: ("exclamationmark", Color(hexString: "#E5484D"))
        case .commented: ("ellipsis", Color(hexString: "#8A8F98"))
        case .requested, .dismissed: (nil, .clear)
        }
        if let symbol {
            Circle().fill(color).frame(width: 11, height: 11)
                .overlay(Image(systemName: symbol).font(.system(size: 6.5, weight: .bold)).foregroundStyle(.white))
                .overlay(Circle().strokeBorder(Color.cPanel, lineWidth: 1))
        }
    }

    /// A steady colour per login, for faces whose avatar has not loaded.
    static func color(for login: String) -> Color {
        let palette = ["#6E79D6", "#4CB782", "#F0BF00", "#E2793B", "#8E6CEF", "#D6577B", "#2F9E6E"]
        let n = login.unicodeScalars.reduce(0) { ($0 &* 31 &+ Int($1.value)) & 0xFFFF }
        return Color(hexString: palette[n % palette.count])
    }
}

/// A deploy preview shortcut: one preview opens directly; several sit in a menu with each
/// host's mark.
struct PRPreviewButton: View {
    let previews: [PRPreview]
    let open: (URL) -> Void

    var body: some View {
        if previews.count == 1, let p = previews.first {
            Button { open(p.url) } label: { face(p.label) }
                .buttonStyle(.plain).help("\(p.label) on \(p.providerName): \(p.url.absoluteString)")
        } else if previews.count > 1 {
            Menu {
                ForEach(previews) { p in
                    Button { open(p.url) } label: { Label("\(p.label) · \(p.providerName)", systemImage: Self.symbol(p.provider)) }
                }
            } label: { face("\(previews.count) previews") }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        }
    }

    private func face(_ title: String) -> some View {
        HStack(spacing: 4) {
            Image(systemName: Self.symbol(previews.first?.provider ?? "custom")).font(.system(size: 10, weight: .semibold))
            Text(title).font(.inter(11.5, .medium)).lineLimit(1)
        }
        .foregroundStyle(Color.cText2)
        .padding(.horizontal, 7).frame(height: 20)
        .background(Color.cHover, in: Capsule())
    }

    static func symbol(_ provider: String) -> String {
        switch provider {
        case "vercel": "triangle.fill"
        case "netlify": "diamond.fill"
        case "cloudflare": "cloud.fill"
        case "amplify": "a.circle.fill"
        default: "eye"
        }
    }
}

/// Checks as the host reported them: a small mark beside the state pill.
struct PRChecksMark: View {
    let checks: String?
    var body: some View {
        switch checks {
        case "success": Image(systemName: "checkmark.circle.fill").foregroundStyle(Color(hexString: "#2F9E6E")).help("Checks passed")
        case "failure": Image(systemName: "xmark.circle.fill").foregroundStyle(Color(hexString: "#E5484D")).help("Checks failed")
        case "pending": Image(systemName: "clock").foregroundStyle(Color.cText3).help("Checks running")
        default: EmptyView()
        }
    }
}

/// Accept or dismiss a pull request the server matched by its wording.
struct PRSuggestionActions: View {
    @Environment(AppModel.self) private var app
    let attachmentId: String

    var body: some View {
        HStack(spacing: 4) {
            Button("Link") { app.workspace.acceptSuggestion(attachmentId) }
            Button("Dismiss") { app.workspace.dismissSuggestion(attachmentId) }
        }
        .font(.inter(11.5, .medium)).controlSize(.small)
    }
}

// MARK: - Team: target-branch rules

/// Status-rule overrides for pull requests into matching target branches (a regular
/// expression, matched against the whole name). Stages left out follow the team's rules.
struct PRBranchRulesSection: View {
    @Environment(AppModel.self) private var app
    let teamId: String
    @State private var newPattern = ""

    var body: some View {
        let ws = app.workspace
        let rules = ws.teams[teamId]?.prBranchRules ?? []
        let states = ws.workflowStates(teamId)
        SettingsSection(title: "Target branch rules", detail: "Override the rules above for pull requests into matching branches, such as staging to a QA status. Patterns are regular expressions matched against the whole branch name.") {
            ForEach(rules, id: \.pattern) { rule in
                HStack(spacing: 8) {
                    Glyph(name: "git-branch", size: 13).foregroundStyle(Color.cText3)
                    Text(rule.pattern).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                    Spacer()
                    Button { ws.removePRBranchRule(team: teamId, pattern: rule.pattern) } label: {
                        Image(systemName: "trash").font(.system(size: 11)).foregroundStyle(Color.cText3)
                    }
                    .buttonStyle(.plain).help("Remove this branch rule")
                }
                .padding(.horizontal, 14).frame(height: 36)
                ForEach(Team.prStages, id: \.self) { stage in
                    SettingsRow(label: TeamSettings.stageTitle(stage)) {
                        stageMenu(rule: rule, stage: stage, states: states)
                    }
                    .padding(.leading, 20)
                }
            }
            SettingsRow(label: "Add a branch", detail: rules.isEmpty ? "For example staging, or release/.* for every release branch." : nil, last: true) {
                HStack(spacing: 6) {
                    TextField("Branch pattern", text: $newPattern)
                        .textFieldStyle(.plain).font(.inter(13)).padding(.horizontal, 9).frame(width: 180, height: 28)
                        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(PRBranchRule(pattern: newPattern).isValid || newPattern.isEmpty ? Color.cBorder : Color(hexString: "#E5484D"), lineWidth: 1))
                        .onSubmit(add)
                        .help(newPattern.isEmpty ? "" : PRBranchRule(pattern: newPattern).problem ?? "")
                    Button("Add", action: add).controlSize(.small).disabled(!PRBranchRule(pattern: newPattern).isValid || rules.contains { $0.pattern == newPattern })
                }
            }
        }
        .id("pr-branch-rules")
    }

    private func add() {
        let p = newPattern.trimmingCharacters(in: .whitespaces)
        guard PRBranchRule(pattern: p).isValid, let team = app.workspace.teams[teamId], !team.prBranchRules.contains(where: { $0.pattern == p }) else { return }
        app.workspace.setPRBranchRules(team: teamId, team.prBranchRules + [PRBranchRule(pattern: p)])
        newPattern = ""
    }

    @ViewBuilder private func stageMenu(rule: PRBranchRule, stage: String, states: [WorkflowState]) -> some View {
        let ws = app.workspace
        let current: String = switch rule.states[stage] {
        case .none: "Team rule"
        case .some(.none): "No action"
        case .some(.some(let id)): ws.states[id]?.name ?? "Missing status"
        }
        Menu {
            Button("Team rule") { ws.setPRBranchRule(team: teamId, pattern: rule.pattern, stage: stage, stateId: nil, useTeamRule: true) }
            Button("No action") { ws.setPRBranchRule(team: teamId, pattern: rule.pattern, stage: stage, stateId: nil) }
            Divider()
            ForEach(states) { st in Button(st.name) { ws.setPRBranchRule(team: teamId, pattern: rule.pattern, stage: stage, stateId: st.id) } }
        } label: {
            Chip {
                if case .some(.some(let id)) = rule.states[stage], let st = ws.states[id] { StatusIcon(state: st, size: 12) }
                Text(current).foregroundStyle(rule.states[stage] == nil ? Color.cText3 : Color.cText2)
            }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
    }
}

// MARK: - Workspace: linking options

/// The workspace's code-host settings as last loaded or saved.
@MainActor @Observable
final class CodeHostUI {
    static let shared = CodeHostUI()
    var settings: CodeHostSettings?
    var status: String?

    func load(_ app: AppModel) async {
        guard let config = app.sync.config else { return }
        // Guests don't get the linking settings (or the repositories automations use).
        guard GitHubSettingsAccess.showsRepositories(app.workspace.me) else { settings = nil; return }
        settings = try? await CodeHostSettings.fetch(config)
    }

    @discardableResult
    func save(_ app: AppModel, _ s: CodeHostSettings) async -> Bool {
        guard let config = app.sync.config else { return false }
        do {
            settings = try await CodeHostSettings.save(config, s)
            status = "Saved"
            return true
        } catch {
            status = (error as? Membership.Failure)?.message ?? "Couldn't save."
            return false
        }
    }
}

/// Linking options for every connected code host: suggested matches, issues for unlinked
/// merged pull requests, the merge-queue label and which repositories feed automations.
struct CodeHostSettingsSection: View {
    @Environment(AppModel.self) private var app
    @State private var draft = CodeHostSettings()
    @State private var repos = ""

    var body: some View {
        if GitHubSettingsAccess.showsRepositories(app.workspace.me) { section }
    }

    @ViewBuilder private var section: some View {
        let ui = CodeHostUI.shared
        let editable = ui.settings?.editable ?? false
        SettingsSection(title: "Pull request linking", detail: editable ? "How pull requests and commits find their issues, for every connected code host." : "Set by workspace admins.") {
            SettingsRow(label: "Suggest issues for unlinked pull requests", detail: "Compare unlinked pull requests with open issues in public teams. Strong matches link automatically. If AI is configured, the model receives the pull request title, branch, description and candidate issue titles.") {
                Toggle("Suggest issues for unlinked pull requests", isOn: $draft.autoLink).labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
            }
            SettingsRow(label: "File an issue for merged pull requests without one", detail: "A completed issue in this team, linked to the pull request.") {
                Picker("", selection: Binding(get: { draft.autoCreateTeamId ?? "" }, set: { draft.autoCreateTeamId = $0.isEmpty ? nil : $0 })) {
                    Text("Off").tag("")
                    ForEach(app.workspace.sortedTeams.filter(\.isActive)) { Text($0.name).tag($0.id) }
                }
                .labelsHidden().fixedSize()
            }
            SettingsRow(label: "Merge queue label", detail: "A pull request closed with this label counts as merged, for queues that merge outside the host.") {
                TextField("tangent-merged", text: $draft.mergeLabel).textFieldStyle(.plain).font(.inter(13))
                    .padding(.horizontal, 9).frame(width: 180, height: 28)
                    .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
            }
            SettingsRow(label: "Repositories for automations", detail: "Pull request activity in these repositories (owner/name, comma separated, or *) is recorded as automation triggers.", last: !editable) {
                TextField("owner/name", text: $repos).textFieldStyle(.plain).font(.inter(13))
                    .padding(.horizontal, 9).frame(width: 180, height: 28)
                    .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
            }
            if editable {
                HStack {
                    if let status = ui.status { Text(status).font(.inter(12)).foregroundStyle(Color.cText3) }
                    Spacer()
                    Button("Save") {
                        var s = draft
                        s.automationRepos = CodeHostSettings.repos(from: repos)
                        Task { await ui.save(app, s) }
                    }
                    .controlSize(.small)
                }
                .padding(.horizontal, 14).padding(.vertical, 10)
            }
        }
        .disabled(!editable)
        .id("integrations-codehost")
        .task(id: app.workspace.meId) { await ui.load(app) }
        .onChange(of: ui.settings) { _, s in sync(s) }
        .onAppear { sync(ui.settings) }
    }

    private func sync(_ s: CodeHostSettings?) {
        guard let s else { return }
        draft = s
        repos = s.automationRepos.joined(separator: ", ")
    }
}
