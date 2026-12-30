import SwiftUI
import TangentKit

// Triage suggestions (AI-43 to AI-50; server/src/triage_ai/, kit TriageSuggestions.swift):
// the suggestions pane under an issue's title, the composer's quick suggestions, the
// "Find suggestions" command, and the workspace and team settings. Shared by macOS and iOS.

/// Suggestions per issue, chip state and the composer's hints, shared by the pane, the command
/// menu and the automation verbs.
@MainActor @Observable
final class TriageSuggestionsModel {
    static let shared = TriageSuggestionsModel()

    var byIssue: [String: TriageSuggestions] = [:]
    var chips = TriageChipState()
    /// A pane-level error per issue ("Find suggestions" refused, a fetch failed).
    var errors: [String: String] = [:]
    /// Issues whose run reasoning is open (also while the run is processing).
    var reasoningOpen: Set<String> = []
    /// The composer's quick hints and what they were asked for.
    var hints = QuickHints()
    var hintsKey = ""
    /// Quick hints for an open issue's property menus (AI-50), by issue.
    var byIssueHints: [String: QuickHints] = [:]
    var workspace: TriageAIWorkspace?
    var similarity: TriageSimilarity?
    var teams: [String: TriageAITeam] = [:]
    var settingsError: String?

    /// How many times each issue's suggestions were fetched (the automation readout shows it,
    /// so a pane that stops polling can be seen to stop).
    var fetches: [String: Int] = [:]

    func refresh(_ app: AppModel, issue: String) async {
        fetches[issue, default: 0] += 1
        do {
            byIssue[issue] = try await app.sync.triageSuggestions(issue: issue)
            errors[issue] = nil
        } catch {
            errors[issue] = error.localizedDescription
        }
    }

    /// "Find suggestions" (AI-49).
    func find(_ app: AppModel, issue: String) async {
        do {
            byIssue[issue] = try await app.sync.findSuggestions(issue: issue)
            errors[issue] = nil
        } catch {
            errors[issue] = error.localizedDescription
        }
    }

    func decide(_ app: AppModel, issue: String, suggestion: String, accept: Bool) async {
        chips.begin(suggestion, accept: accept)
        do {
            byIssue[issue] = try await app.sync.decideSuggestion(suggestion, accept: accept)
            chips.finished(suggestion, error: nil)
        } catch {
            chips.finished(suggestion, error: error.localizedDescription)
        }
    }

    func pane(_ app: AppModel, issue: String) -> TriageSuggestionPane {
        let ws = app.workspace
        let inTriage = ws.issues[issue].map(ws.isInTriage) ?? false
        return byIssue[issue].map { TriageSuggestionRules.pane($0, inTriage: inTriage) } ?? .hidden
    }

    /// What an issue's assignee or labels menu lists first under "Suggestions".
    func issueHints(_ issue: String, _ property: String) -> [String] {
        byIssueHints[issue].map { QuickHintRules.suggested($0, property: property) } ?? []
    }

    func loadIssueHints(_ app: AppModel, issue: String) async {
        guard let i = app.workspace.issues[issue] else { return }
        let text = "\(i.title)\n\(i.description.prefix(2000))"
        guard QuickHintRules.worthAsking(text) else { byIssueHints[issue] = QuickHints(); return }
        if let h = try? await app.sync.quickHints(team: i.teamId, text: text, issue: issue) { byIssueHints[issue] = h }
    }

    func loadHints(_ app: AppModel, team: String, text: String) async {
        let key = "\(team)|\(text)"
        guard key != hintsKey else { return }
        hintsKey = key
        guard QuickHintRules.worthAsking(text) else { hints = QuickHints(); return }
        if let h = try? await app.sync.quickHints(team: team, text: text), hintsKey == key { hints = h }
    }

    // Settings.

    func loadWorkspace(_ app: AppModel) async {
        do { workspace = try await app.sync.triageAIWorkspace(); settingsError = nil } catch { settingsError = error.localizedDescription }
        similarity = try? await app.sync.triageSimilarity()
    }

    /// How similar issues are found (AI-47): an embeddings model on a connection, or wording.
    func setSimilarity(_ app: AppModel, providerId: String?, model: String) async {
        do { similarity = try await app.sync.setTriageSimilarity(providerId: providerId, model: model); settingsError = nil } catch { settingsError = error.localizedDescription }
    }

    func setWorkspace(_ app: AppModel, enabled: Bool? = nil, guidance: String? = nil) async {
        do { workspace = try await app.sync.setTriageAIWorkspace(enabled: enabled, guidance: guidance); settingsError = nil } catch { settingsError = error.localizedDescription }
    }

    func loadTeam(_ app: AppModel, _ team: String) async {
        do { teams[team] = try await app.sync.triageAITeam(team); settingsError = nil } catch { settingsError = error.localizedDescription }
    }

    func updateTeam(_ app: AppModel, _ team: String, _ body: [String: Any]) async {
        do { teams[team] = try await app.sync.updateTriageAITeam(team, body: body); settingsError = nil } catch { settingsError = error.localizedDescription }
    }
}

// MARK: The pane under the issue title

struct TriageSuggestionsPane: View {
    @Environment(AppModel.self) private var app
    let issueId: String

    var body: some View {
        let model = TriageSuggestionsModel.shared
        let pane = model.pane(app, issue: issueId)
        Group {
            if pane != .hidden || model.errors[issueId] != nil {
                VStack(alignment: .leading, spacing: 10) {
                    header(pane)
                    content(pane)
                    if let e = model.errors[issueId] { Text(e).font(.inter(12)).foregroundStyle(Color.red).fixedSize(horizontal: false, vertical: true) }
                }
                .padding(.horizontal, 12).padding(.vertical, 10)
                .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
                .padding(.top, 12)
            } else {
                Color.clear.frame(height: 0)
            }
        }
        // Load on open; keep asking while a run is on its way.
        .task(id: issueId) {
            await model.refresh(app, issue: issueId)
            await model.loadIssueHints(app, issue: issueId)
            while !Task.isCancelled, TriageSuggestionRules.shouldPoll(model.pane(app, issue: issueId)) {
                try? await Task.sleep(for: .seconds(1))
                if Task.isCancelled { return }
                await model.refresh(app, issue: issueId)
            }
        }
        // "Find suggestions" from the command menu starts the polling again.
        .task(id: TriageSuggestionRules.shouldPoll(pane)) {
            guard TriageSuggestionRules.shouldPoll(pane) else { return }
            while !Task.isCancelled, TriageSuggestionRules.shouldPoll(model.pane(app, issue: issueId)) {
                try? await Task.sleep(for: .seconds(1))
                if Task.isCancelled { return }
                await model.refresh(app, issue: issueId)
            }
        }
    }

    private func header(_ pane: TriageSuggestionPane) -> some View {
        let model = TriageSuggestionsModel.shared
        let open = model.reasoningOpen.contains(issueId)
        return HStack(spacing: 6) {
            Image(systemName: "sparkles").font(.system(size: 11, weight: .semibold)).foregroundStyle(Color.cAccent)
            Text("Suggestions").font(.inter(12.5, .semibold)).foregroundStyle(Color.cText)
            switch pane {
            case .processing, .waiting:
                ProgressView().controlSize(.mini).padding(.leading, 2)
                Text(pane == .waiting ? "Waiting to look at this issue…" : "Finding suggestions…").font(.inter(12)).foregroundStyle(Color.cText3)
            default:
                EmptyView()
            }
            Spacer(minLength: 8)
            if hasReasoning(pane) {
                Button { if open { model.reasoningOpen.remove(issueId) } else { model.reasoningOpen.insert(issueId) } } label: {
                    HStack(spacing: 3) {
                        Text(open ? "Hide reasoning" : "Show reasoning").font(.inter(12, .medium))
                        Image(systemName: open ? "chevron.up" : "chevron.down").font(.system(size: 8, weight: .semibold))
                    }
                    .foregroundStyle(Color.cText2).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
            if !TriageSuggestionRules.shouldPoll(pane), pane != .notLooked {
                Menu {
                    Button("Find suggestions again") { Task { await model.find(app, issue: issueId) } }
                } label: {
                    Image(systemName: "ellipsis").font(.system(size: 11, weight: .semibold)).foregroundStyle(Color.cText3).frame(width: 18, height: 18)
                }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            }
        }
    }

    private func hasReasoning(_ pane: TriageSuggestionPane) -> Bool {
        guard let run = TriageSuggestionsModel.shared.byIssue[issueId]?.run else { return false }
        return !run.log.isEmpty || run.reasoning != nil
    }

    @ViewBuilder private func content(_ pane: TriageSuggestionPane) -> some View {
        let model = TriageSuggestionsModel.shared
        let run = model.byIssue[issueId]?.run
        if model.reasoningOpen.contains(issueId), let run {
            VStack(alignment: .leading, spacing: 4) {
                ForEach(Array(run.log.enumerated()), id: \.offset) { _, line in
                    HStack(alignment: .firstTextBaseline, spacing: 6) {
                        Circle().fill(Color.cText3).frame(width: 3, height: 3).offset(y: -2)
                        Text(line).font(.inter(12)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
                    }
                }
                if let m = run.model { Text("Model: \(m)").font(.inter(11)).foregroundStyle(Color.cText3).padding(.top, 2) }
            }
            .padding(8)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Color.cHover, in: RoundedRectangle(cornerRadius: 6))
        }
        switch pane {
        case .ready(let list):
            FlowLayout(spacing: 6) {
                ForEach(list) { s in chip(s) }
            }
            let open = list.filter { model.chips.expanded.contains($0.id) }
            ForEach(open) { s in
                HStack(alignment: .firstTextBaseline, spacing: 6) {
                    Text("\(TriageSuggestionRules.propertyName(s.kind)) · \(TriageSuggestionRules.title(s))").font(.inter(12, .semibold)).foregroundStyle(Color.cText2)
                    Text(TriageSuggestionRules.reason(s)).font(.inter(12)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
                }
            }
            ForEach(list.filter { model.chips.errors[$0.id] != nil }) { s in
                Text(model.chips.errors[s.id] ?? "").font(.inter(12)).foregroundStyle(Color.red)
            }
        case .notLooked:
            HStack(spacing: 8) {
                Text("Suggestions haven't looked at this issue yet.").font(.inter(12)).foregroundStyle(Color.cText3)
                Button("Find suggestions") { Task { await model.find(app, issue: issueId) } }
                    .buttonStyle(.plain).font(.inter(12, .medium)).foregroundStyle(Color.cAccent)
            }
        case .empty:
            Text("Nothing to suggest for this issue.").font(.inter(12)).foregroundStyle(Color.cText3)
        case .failed(let m):
            HStack(spacing: 8) {
                Text(m).font(.inter(12)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
                Button("Try again") { Task { await model.find(app, issue: issueId) } }.buttonStyle(.plain).font(.inter(12, .medium)).foregroundStyle(Color.cAccent)
            }
        default:
            EmptyView()
        }
    }

    @ViewBuilder private func icon(_ s: TriageSuggestions.Suggestion) -> some View {
        let ws = app.workspace
        switch s.kind {
        case .assignee: Avatar(user: ws.users[s.valueId], size: 14)
        case .label: LabelDot(color: s.color ?? "#8A8F98")
        case .team: Image(systemName: "square.stack.3d.up").font(.system(size: 10.5)).foregroundStyle(Color.cText2)
        case .project: Image(systemName: "shippingbox").font(.system(size: 10.5)).foregroundStyle(Color.cText2)
        case .duplicate: Image(systemName: "square.on.square").font(.system(size: 10.5)).foregroundStyle(Color.cText2)
        case .related: Image(systemName: "arrow.left.arrow.right").font(.system(size: 10.5)).foregroundStyle(Color.cText2)
        }
    }

    private func chip(_ s: TriageSuggestions.Suggestion) -> some View {
        let model = TriageSuggestionsModel.shared
        let busy = model.chips.busy(s.id)
        let expanded = model.chips.expanded.contains(s.id)
        return HStack(spacing: 6) {
            icon(s)
            Button {
                if s.kind == .duplicate || s.kind == .related { app.open(s.valueId) } else { model.chips.toggleReason(s.id) }
            } label: {
                HStack(spacing: 4) {
                    Text(TriageSuggestionRules.title(s)).font(.inter(12, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                    if s.kind == .duplicate || s.kind == .related {
                        Text(s.valueName).font(.inter(12)).foregroundStyle(Color.cText2).lineLimit(1).frame(maxWidth: 220, alignment: .leading)
                    }
                    if let b = TriageSuggestionRules.badge(s) { Text(b).font(.inter(11)).foregroundStyle(Color.cText3) }
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .help(TriageSuggestionRules.reason(s))
            if s.actionable {
                if busy {
                    ProgressView().controlSize(.mini)
                } else {
                    Button { Task { await model.decide(app, issue: issueId, suggestion: s.id, accept: true) } } label: {
                        Image(systemName: "checkmark").font(.system(size: 10, weight: .bold)).foregroundStyle(Color.cText2).frame(width: 16, height: 16).contentShape(Rectangle())
                    }
                    .buttonStyle(.plain).help(s.kind == .duplicate ? "Mark as duplicate" : "Accept")
                    Button { Task { await model.decide(app, issue: issueId, suggestion: s.id, accept: false) } } label: {
                        Image(systemName: "xmark").font(.system(size: 10, weight: .bold)).foregroundStyle(Color.cText3).frame(width: 16, height: 16).contentShape(Rectangle())
                    }
                    .buttonStyle(.plain).help("Dismiss")
                }
            }
            Button { model.chips.toggleReason(s.id) } label: {
                Image(systemName: expanded ? "chevron.up" : "chevron.down").font(.system(size: 8, weight: .semibold)).foregroundStyle(Color.cText3).frame(width: 12, height: 16).contentShape(Rectangle())
            }
            .buttonStyle(.plain).help(expanded ? "Hide why" : "Why this suggestion")
        }
        .padding(.leading, 8).padding(.trailing, 4).frame(height: 26)
        .background(s.actionable ? Color.cPanelRaised : Color.cHover, in: RoundedRectangle(cornerRadius: 6))
        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, style: StrokeStyle(lineWidth: 1, dash: s.actionable ? [3, 2] : [])))
        .opacity(s.actionable ? 1 : 0.8)
    }
}

// MARK: Composer quick suggestions (AI-50)

struct ComposerQuickSuggestions: View {
    @Environment(AppModel.self) private var app
    let draft: NewIssueDraft

    var body: some View {
        let model = TriageSuggestionsModel.shared
        let chips = QuickHintRules.chips(model.hints, assigneeId: draft.assigneeId, labelIds: draft.labelIds, projectId: draft.projectId)
        Group {
            if !chips.isEmpty {
                HStack(spacing: 6) {
                    Image(systemName: "sparkles").font(.system(size: 10)).foregroundStyle(Color.cText3)
                    Text("Suggestions").font(.inter(12)).foregroundStyle(Color.cText3)
                    ForEach(chips) { h in
                        Button { Self.apply(h, app) } label: {
                            HStack(spacing: 5) {
                                switch h.property {
                                case "assignee": Avatar(user: app.workspace.users[h.valueId], size: 13)
                                case "label": LabelDot(color: h.color ?? "#8A8F98")
                                default: Image(systemName: "shippingbox").font(.system(size: 10)).foregroundStyle(Color.cText2)
                                }
                                Text(h.valueName).font(.inter(12, .medium)).foregroundStyle(Color.cText2).lineLimit(1)
                            }
                            .padding(.horizontal, 8).frame(height: 22)
                            .overlay(Capsule().strokeBorder(Color.cBorder, style: StrokeStyle(lineWidth: 1, dash: [3, 2])))
                            .contentShape(Capsule())
                        }
                        .buttonStyle(.plain)
                        .help(h.count > 0 ? "\(h.count) of \(h.of) similar issues have \(h.valueName)" : "Named in the issue")
                    }
                }
                .padding(.horizontal, 18).padding(.top, 10)
            }
        }
        .task(id: "\(draft.teamId)|\(draft.title)|\(draft.description.prefix(400))") {
            try? await Task.sleep(for: .milliseconds(350))
            if Task.isCancelled { return }
            await model.loadHints(app, team: draft.teamId, text: "\(draft.title)\n\(draft.description.prefix(2000))")
        }
    }

    /// A chip's click (and the automation verb): put the value on the draft.
    @MainActor static func apply(_ h: QuickHints.Hint, _ app: AppModel) {
        switch h.property {
        case "assignee": app.newIssue?.assigneeId = h.valueId
        case "project": app.newIssue?.projectId = h.valueId
        case "label":
            if let current = app.newIssue?.labelIds { app.newIssue?.labelIds = app.workspace.labelsAfterToggle(current, h.valueId) }
        default: break
        }
    }
}

// MARK: Command menu (AI-49)

extension CommandPalette {
    static func triageSuggestionCommands(_ app: AppModel, _ targets: [String]) -> [Item] {
        guard targets.count == 1, let id = targets.first, TriageSuggestionsUI.available(app.workspace, issue: id) else { return [] }
        let icon = AnyView(Image(systemName: "sparkles").font(.system(size: 13)).foregroundStyle(Color.cText2).frame(width: 16))
        return [Item(id: "find-suggestions", title: "Find suggestions", icon: icon) { TriageSuggestionsUI.findSuggestions(app, issue: id); return true }]
    }
}

enum TriageSuggestionsUI {
    /// A single-issue share doesn't grant access to team triage or quick hints.
    @MainActor static func available(_ ws: Workspace, issue: String) -> Bool {
        ws.me?.isGuest == false && !ws.isSharedWithMe(issue)
    }

    /// What the command menu's "Find suggestions" does: start a run, open the reasoning.
    @MainActor static func findSuggestions(_ app: AppModel, issue: String) {
        guard available(app.workspace, issue: issue) else { return }
        let model = TriageSuggestionsModel.shared
        model.reasoningOpen.insert(issue)
        Task { await model.find(app, issue: issue) }
    }
}

// MARK: Settings › AI (workspace)

struct TriageSuggestionsWorkspaceSection: View {
    @Environment(AppModel.self) private var app
    @State private var guidance = ""
    @State private var embeddingModel = ""

    var body: some View {
        let model = TriageSuggestionsModel.shared
        let w = model.workspace ?? TriageAIWorkspace()
        SettingsSection(title: "Triage suggestions", detail: "The model reads new triage issues and suggests a team, project, assignee and labels from how similar issues were handled, and flags likely duplicates. Teams can opt out or narrow what is suggested in their own settings.") {
            SettingsRow(label: "Suggest for triage issues", detail: w.enabled ? "On for every team that hasn't opted out." : "Off. Quick suggestions in the composer work either way.") {
                Toggle("Suggest for triage issues", isOn: Binding(get: { w.enabled }, set: { on in Task { await model.setWorkspace(app, enabled: on) } }))
                    .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
            }
            similarityRow(model)
            VStack(alignment: .leading, spacing: 6) {
                Text("Workspace guidance").font(.inter(13, .medium)).foregroundStyle(Color.cText)
                Text("Extra instructions for every team, read after team and sub-team guidance. Best used to correct suggestions that keep going wrong.").font(.inter(12)).foregroundStyle(Color.cText3)
                TextEditor(text: $guidance).font(.inter(12.5)).frame(height: 64).scrollContentBackground(.hidden)
                    .padding(6).background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                HStack {
                    Text("\(guidance.count)/\(TriageAIRules.guidanceLimit)").font(.inter(11)).foregroundStyle(TriageAIRules.guidanceFits(guidance) ? Color.cText3 : Color.red)
                    Spacer()
                    BarButton(title: "Save guidance") { Task { await model.setWorkspace(app, guidance: guidance) } }.fixedSize()
                        .disabled(guidance == w.guidance || !TriageAIRules.guidanceFits(guidance))
                }
            }
            .padding(.vertical, 12).padding(.horizontal, 14)
            if let e = model.settingsError { Text(e).font(.inter(12)).foregroundStyle(Color.red).padding(.horizontal, 14).padding(.bottom, 8) }
        }
        .id("triage-suggestions")
        .task { await model.loadWorkspace(app); guidance = model.workspace?.guidance ?? ""; embeddingModel = model.similarity?.model ?? "" }
        .onChange(of: model.workspace?.guidance) { _, g in guidance = g ?? "" }
        .onChange(of: model.similarity?.model) { _, m in embeddingModel = m ?? "" }
    }

    /// "Find similar issues": by shared wording (built in), or by meaning with an embeddings
    /// model on an OpenAI or OpenAI-compatible connection.
    @ViewBuilder private func similarityRow(_ model: TriageSuggestionsModel) -> some View {
        let s = model.similarity ?? TriageSimilarity()
        let connections = AIGatewayModel.shared.settings.providers.filter { TriageSimilarity.servesEmbeddings($0.kind) }
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 10) {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Find similar issues").font(.inter(13, .medium)).foregroundStyle(Color.cText)
                    Text(s.line + ". Similar issues become likely duplicates and relations to accept or dismiss.").font(.inter(12)).foregroundStyle(Color.cText3)
                }
                Spacer(minLength: 8)
                Menu {
                    Button("By shared wording (built in)") { Task { await model.setSimilarity(app, providerId: nil, model: "") } }
                    if !connections.isEmpty {
                        Section("By meaning, with an embeddings model on") {
                            ForEach(connections) { c in
                                Button(c.name) { Task { await model.setSimilarity(app, providerId: c.id, model: embeddingModel.isEmpty ? "text-embedding-3-small" : embeddingModel) } }
                            }
                        }
                    }
                } label: {
                    HStack(spacing: 5) {
                        Text(s.semantic ? (s.provider ?? "Embeddings model") : "Wording")
                        Image(systemName: "chevron.down").font(.system(size: 9, weight: .semibold))
                    }
                    .font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            }
            if s.semantic {
                HStack(spacing: 8) {
                    Text("Model").font(.inter(12.5)).foregroundStyle(Color.cText3)
                    TextField("text-embedding-3-small", text: $embeddingModel).textFieldStyle(.plain).font(.inter(12.5))
                        .padding(.horizontal, 8).frame(width: 220, height: 26)
                        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 6)).overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                    BarButton(title: "Save model") { Task { await model.setSimilarity(app, providerId: s.providerId, model: embeddingModel) } }.fixedSize()
                        .disabled(embeddingModel.trimmingCharacters(in: .whitespaces).isEmpty || embeddingModel == s.model)
                }
            }
        }
        .padding(.vertical, 12).padding(.horizontal, 14)
    }
}

// MARK: Team settings

struct TriageSuggestionsTeamSection: View {
    @Environment(AppModel.self) private var app
    let teamId: String
    @State private var guidance = ""

    var body: some View {
        let model = TriageSuggestionsModel.shared
        Group {
            if let t = model.teams[teamId] {
                section(t)
            } else {
                SettingsSection(title: "Triage suggestions") { EmptyView() }
            }
        }
        .task(id: teamId) { await model.loadTeam(app, teamId); guidance = model.teams[teamId]?.own.guidance ?? "" }
        .onChange(of: model.teams[teamId]?.own.guidance) { _, g in guidance = g ?? "" }
    }

    private func section(_ t: TriageAITeam) -> some View {
        let model = TriageSuggestionsModel.shared
        let hasParent = t.parentTeamId != nil
        let detail = t.effective.workspaceEnabled
            ? "Suggested team, project, assignee and labels for issues in triage, and likely duplicates. Sub-teams use these settings unless they set their own."
            : "Off for the whole workspace. An admin can turn them on in Settings › Advanced › Models and limits."
        return SettingsSection(title: "Triage suggestions", detail: detail) {
            SettingsRow(label: "Suggestions for this team", detail: TriageAIRules.optOutLine(t) ?? (t.own.enabled == nil && hasParent ? "Same as the parent team" : nil)) {
                Menu {
                    if hasParent { Button("Same as parent team") { Task { await model.updateTeam(app, teamId, ["enabled": NSNull()]) } } }
                    Button("On") { Task { await model.updateTeam(app, teamId, ["enabled": true]) } }
                    Button("Off") { Task { await model.updateTeam(app, teamId, ["enabled": false]) } }
                } label: { menuLabel(t.effective.enabled || !t.effective.workspaceEnabled && t.own.enabled != false ? "On" : "Off") }
                    .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            }
            SettingsRow(label: "Include suggestions from", detail: t.own.scope == nil && t.effective.scopeFromName != nil ? "Inherited from \(t.effective.scopeFromName!)" : "Which teams' issues are compared, and can be suggested as duplicates.") {
                Menu {
                    if hasParent { Button("Same as parent team") { Task { await model.updateTeam(app, teamId, ["scope": NSNull()]) } } }
                    Button(TriageAIRules.scopeTitle("workspace")) { Task { await model.updateTeam(app, teamId, ["scope": "workspace"]) } }
                    Button(TriageAIRules.scopeTitle("team")) { Task { await model.updateTeam(app, teamId, ["scope": "team"]) } }
                } label: { menuLabel(TriageAIRules.scopeTitle(t.effective.scope)) }
                    .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            }
            ForEach(TriageAIRules.properties, id: \.self) { p in
                propertyRow(t, p)
            }
            VStack(alignment: .leading, spacing: 6) {
                Text("Guidance").font(.inter(13, .medium)).foregroundStyle(Color.cText)
                Text(hasParent ? "Read before the parent team's and the workspace's guidance, and weighs most." : "Read before the workspace's guidance, and weighs more.")
                    .font(.inter(12)).foregroundStyle(Color.cText3)
                TextEditor(text: $guidance).font(.inter(12.5)).frame(height: 56).scrollContentBackground(.hidden)
                    .padding(6).background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                HStack {
                    let others = t.effective.guidance.filter { $0.level != "team" }
                    if !others.isEmpty { Text("Also applies: \(others.map(\.level).joined(separator: ", "))").font(.inter(11)).foregroundStyle(Color.cText3) }
                    Spacer()
                    BarButton(title: "Save guidance") { Task { await model.updateTeam(app, teamId, ["guidance": guidance]) } }.fixedSize()
                        .disabled(guidance == t.own.guidance || !TriageAIRules.guidanceFits(guidance))
                }
            }
            .padding(.vertical, 12).padding(.horizontal, 14)
            if let e = model.settingsError { Text(e).font(.inter(12)).foregroundStyle(Color.red).padding(.horizontal, 14).padding(.bottom, 8) }
        }
        .disabled(!t.mayEdit)
    }

    private func menuLabel(_ s: String) -> some View {
        HStack(spacing: 4) {
            Text(s).font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
            Image(systemName: "chevron.up.chevron.down").font(.system(size: 8, weight: .semibold)).foregroundStyle(Color.cText3)
        }
        .padding(.horizontal, 8).frame(height: 24)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 5))
        .overlay(RoundedRectangle(cornerRadius: 5).strokeBorder(Color.cBorder, lineWidth: 1))
    }

    /// Values a property's rule can be narrowed to: (id, name).
    private func values(_ p: String) -> [(String, String)] {
        let ws = app.workspace
        switch p {
        case "team": return ws.sortedTeams.map { ($0.id, $0.name) }
        case "project": return ws.projects.values.sorted { $0.name < $1.name }.map { ($0.id, $0.name) }
        case "assignee": return ws.assignablePeople(teams: [teamId]).map { ($0.id, $0.name) }
        default: return ws.labels.values.filter { $0.teamId == nil || $0.teamId == teamId }.sorted { $0.name < $1.name }.map { ($0.id, $0.name) }
        }
    }

    private func propertyRow(_ t: TriageAITeam, _ p: String) -> some View {
        let model = TriageSuggestionsModel.shared
        let b = t.effective.behaviours[p] ?? TriageAIBehaviour()
        let names = Dictionary(values(p), uniquingKeysWith: { a, _ in a })
        let overrides = b.values.sorted { (names[$0.key] ?? $0.key) < (names[$1.key] ?? $1.key) }
        let set = { (mode: TriageAIMode?, vals: [String: TriageAIMode]) in Task { await model.updateTeam(app, teamId, TriageAIRules.behaviourBody(property: p, mode: mode, values: vals)) } }
        return VStack(alignment: .leading, spacing: 4) {
            SettingsRow(label: TriageAIRules.propertyTitle(p), detail: TriageAIRules.inheritedLine(t, property: p)) {
                HStack(spacing: 6) {
                    Menu {
                        ForEach(values(p).filter { b.values[$0.0] == nil }, id: \.0) { v in
                            Button(v.1) { var vals = b.values; vals[v.0] = b.mode == .show ? .autoApply : .show; set(b.mode, vals) }
                        }
                    } label: {
                        Text("Set for a value…").font(.inter(12)).foregroundStyle(Color.cText3)
                    }
                    .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                    Menu {
                        if t.parentTeamId != nil { Button("Same as parent team") { set(nil, [:]) } }
                        ForEach(TriageAIMode.allCases, id: \.self) { m in Button(TriageAIRules.modeTitle(m)) { set(m, b.values) } }
                    } label: { menuLabel(TriageAIRules.modeTitle(b.mode)) }
                        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                }
            }
            ForEach(overrides, id: \.key) { id, mode in
                HStack(spacing: 6) {
                    Image(systemName: "arrow.turn.down.right").font(.system(size: 9)).foregroundStyle(Color.cText3)
                    Text(names[id] ?? "Unknown").font(.inter(12.5)).foregroundStyle(Color.cText2)
                    Spacer()
                    Menu {
                        ForEach(TriageAIMode.allCases, id: \.self) { m in Button(TriageAIRules.modeTitle(m)) { var vals = b.values; vals[id] = m; set(b.mode, vals) } }
                        Divider()
                        Button("Use the rule for all \(TriageAIRules.propertyTitle(p).lowercased())") { var vals = b.values; vals[id] = nil; set(b.mode, vals) }
                    } label: { menuLabel(TriageAIRules.modeTitle(mode)) }
                        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                }
                .padding(.leading, 30).padding(.trailing, 14).padding(.bottom, 8)
            }
        }
    }
}
