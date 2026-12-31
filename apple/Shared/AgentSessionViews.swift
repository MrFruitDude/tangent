import SwiftUI
import TangentKit

// Agent apps in the issue (API-27…31, AI-40): the Delegate property and the agent session
// panel. A session card shows the agent, its status and title, its plan as a checklist, links
// to the agent's own pages, and the timeline of what it did (thoughts, actions, questions,
// answers, failures, and people's replies). An open option picker and account-linking request
// get buttons; Stop asks the agent to stop; the reply box answers in the session's thread.

@MainActor @Observable
final class AgentSessionsUI {
    static let shared = AgentSessionsUI()

    var replies: [String: String] = [:]
    var busy: Set<String> = []
    var error: String?
    /// Sessions whose finished timeline is folded away (ended sessions start folded).
    var expanded: Set<String> = []
    /// The session ID to bring into view once its card has synced.
    var scrollTarget: String?

    /// Open the session's issue with its card in view and its timeline unfolded.
    func show(_ app: AppModel, _ s: AgentSession) {
        expanded.insert(s.id)
        if let i = s.issueId, app.openIssueId != i { app.open(i) }
        scrollTarget = s.id
    }

    private func call(_ app: AppModel, _ sid: String, _ what: String, _ body: (ServerConfig) async throws -> Void) async -> Bool {
        guard let c = app.sync.config else { error = "\(what): not connected"; return false }
        busy.insert(sid)
        defer { busy.remove(sid) }
        do {
            try await body(c)
            error = nil
            return true
        } catch {
            self.error = "\(what): \((error as? Membership.Failure)?.message ?? error.localizedDescription)"
            return false
        }
    }

    @discardableResult
    func reply(_ app: AppModel, session: String, text: String? = nil) async -> Bool {
        let body = (text ?? replies[session] ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        guard !body.isEmpty else { return false }
        let ok = await call(app, session, "Couldn't send your reply") { c in try await AgentAppsAPI.prompt(c, session: session, body: body) }
        if ok { replies[session] = "" }
        return ok
    }

    @discardableResult
    func choose(_ app: AppModel, session: String, value: String) async -> Bool {
        await call(app, session, "Couldn't send your choice") { c in try await AgentAppsAPI.select(c, session: session, value: value) }
    }

    func restart(_ app: AppModel, session: AgentSession) async {
        guard !busy.contains(session.id) else { return }
        _ = await call(app, session.id, "Couldn’t restart coding") { c in
            let next = try await CodingAccess.restart(c, session: session.id)
            guard app.sync.config == c else { return }
            expanded.insert(next)
            if app.openIssueId == session.issueId { scrollTarget = next }
        }
    }

    @discardableResult
    func stop(_ app: AppModel, session: String) async -> Bool {
        await call(app, session, "Couldn't stop the agent") { c in try await AgentAppsAPI.stop(c, session: session) }
    }

    @discardableResult
    func dismiss(_ app: AppModel, session: String) async -> Bool {
        await call(app, session, "Couldn't dismiss the session") { c in try await AgentAppsAPI.dismiss(c, session: session) }
    }
}

// MARK: Delegate property

/// The Delegate chip: the agent working on the issue while a person stays assignee.
struct DelegateMenu: View {
    @Environment(AppModel.self) private var app
    let issue: Issue

    /// Shown when the issue has a delegate or some agent can work in its team.
    static func shows(_ ws: Workspace, _ issue: Issue) -> Bool {
        ws.delegate(of: issue) != nil || !AgentSessionRules.agents(Array(ws.users.values), team: issue.teamId, me: ws.meId).isEmpty
            || !ws.ownAgentChoices(team: issue.teamId, most: 1).isEmpty
    }

    var body: some View {
        let ws = app.workspace
        let agent = ws.delegate(of: issue)
        Menu {
            Button("No delegate") { ws.setDelegate([issue.id], to: nil) }
            Divider()
            ForEach(AgentSessionRules.agents(Array(ws.users.values), team: issue.teamId, me: ws.meId)) { a in
                Button(a.name) { ws.setDelegate([issue.id], to: a.id) }
            }
            OwnAgentButtons(ids: [issue.id])
        } label: {
            Chip {
                if let agent {
                    AgentFace(agent: agent, size: 16)
                    Text(agent.name).lineLimit(1)
                } else {
                    Glyph(name: "ribbon.handoff", size: 16).foregroundStyle(Color.cText3)
                    Text("Delegate").foregroundStyle(Color.cText3)
                }
            }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("Delegate the issue to an agent. The assignee stays responsible for it.")
    }
}

/// My own agents in a menu, for issues that are delegated to one of them. They aren't told or
/// started by it (AgentDelegates.swift).
struct OwnAgentButtons: View {
    @Environment(AppModel.self) private var app
    let ids: [String]

    var body: some View {
        let ws = app.workspace
        let now = Set(ids.map { ws.issues[$0]?.delegate ?? "" })
        let current = now.count == 1 ? now.first : nil
        let teams = Set(ids.compactMap { ws.issues[$0]?.teamId })
        let own = ws.ownAgentChoices(team: teams.count == 1 ? teams.first : nil, current: current)
        if !own.isEmpty {
            Section("Your agents") {
                ForEach(own, id: \.agentId) { a in
                    Button { ws.setDelegate(ids, to: a.agentId) } label: {
                        if a.agentId == current { Label(a.name, systemImage: "checkmark") } else { Text(a.name) }
                    }
                }
            }
        }
    }
}

/// The face of an agent of either kind: the character it designed, or a plain one in its colour.
struct AgentFace: View {
    let agent: Author
    var size: CGFloat = 18

    var body: some View {
        AgentBlob(color: agent.color, look: agent.avatar, size: size).accessibilityLabel(agent.signature)
    }
}

/// An installed agent's avatar: a plain character in its colour, so agents read apart from people.
struct AgentAvatar: View {
    var user: User?
    var size: CGFloat = 18

    var body: some View {
        if let user {
            AgentBlob(color: user.color, look: nil, size: size)
                .accessibilityLabel(user.name)
        } else {
            RoundedRectangle(cornerRadius: size * 0.28)
                .strokeBorder(Color.cText3, style: StrokeStyle(lineWidth: 1, dash: [2, 2]))
                .overlay(Glyph(name: "ribbon.agents", size: size * 0.65).foregroundStyle(Color.cText3))
                .frame(width: size, height: size)
        }
    }
}

// MARK: Session panel

/// The issue's agent sessions, oldest first. Nothing when there are none.
struct AgentSessionsSection: View {
    @Environment(AppModel.self) private var app
    let issueId: String

    var body: some View {
        let sessions = app.workspace.agentSessions(issue: issueId)
        if !sessions.isEmpty {
            VStack(alignment: .leading, spacing: 10) {
                Text(sessions.count == 1 ? "Agent session" : "Agent sessions").font(.inter(14, .semibold)).foregroundStyle(Color.cText)
                if let e = AgentSessionsUI.shared.error { Text(e).font(.inter(12)).foregroundStyle(Color.red) }
                ForEach(sessions) { s in AgentSessionCard(session: s).id(s.id) }
            }
        }
    }
}

struct AgentSessionCard: View {
    @Environment(AppModel.self) private var app
    @Environment(\.openURL) private var openURL
    let session: AgentSession
    @State private var confirmingRestart = false
    #if os(macOS)
    @State private var selectedEvidence: ReviewEvidence?
    #endif

    var body: some View {
        let ws = app.workspace
        let ui = AgentSessionsUI.shared
        let agent = ws.users[session.appUserId]
        let all = ws.agentActivities(session: session.id)
        let open = ui.expanded.contains(session.id)
        VStack(alignment: .leading, spacing: 0) {
            header(agent: agent, activities: all)
            if open {
                VStack(alignment: .leading, spacing: 12) {
                    if !session.plan.isEmpty { AgentPlanView(plan: session.plan) }
                    if !session.externalLinks.isEmpty { links }
                    AgentLiveDiffBlock(session: session)  // REV-36 (AgentReviewViews.swift)
                    let visible = AgentSessionRules.visible(all)
                    if !visible.isEmpty {
                        VStack(alignment: .leading, spacing: 10) {
                            ForEach(visible) { a in AgentActivityRow(activity: a, agent: agent, latest: a.id == all.last?.id && session.status.isWorking) }
                        }
                    } else if session.status.isWorking {
                        HStack(spacing: 6) {
                            ProgressView().controlSize(.mini)
                            Text("\(agent?.name ?? "The agent") is starting…").font(.inter(12.5)).foregroundStyle(Color.cText3)
                        }
                    }
                    if AgentSessionRules.canRestartOnDefault(session, me: ws.meId, activities: all) {
                        restartControls
                    }
                    if let choice = AgentSessionRules.pendingChoice(session, all) { picker(choice) }
                    if let auth = AgentSessionRules.pendingAuth(session, all, me: ws.meId) { linkAccount(auth) }
                    // Not for a session ended for good: the server no longer prompts it.
                    if AgentSessionRules.canPrompt(session, me: ws.meId, activities: all) {
                        composer(agent: agent, readOnly: all.contains { $0.signal == "read_only" })
                    }
                }
                .padding(.horizontal, 14).padding(.bottom, 14).padding(.top, 2)
            }
        }
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
        .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(session.status == .awaitingInput ? Color.cAccent.opacity(0.55) : Color.cBorder, lineWidth: 1))
        #if os(macOS)
        .sheet(item: $selectedEvidence) { file in ReviewMediaPreview(file: file) }
        #endif
    }

    @ViewBuilder private var restartControls: some View {
        let ui = AgentSessionsUI.shared
        if ui.busy.contains(session.id) {
            HStack(spacing: 6) {
                ProgressView().controlSize(.mini)
                Text("Checking access…").font(.inter(12.5)).foregroundStyle(Color.cText2)
            }
        } else if confirmingRestart {
            VStack(alignment: .leading, spacing: 8) {
                Text("Run the original request again on the current default model? This uses additional credits and can open a new draft pull request. Any existing draft stays open.")
                    .font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
                HStack {
                    BarButton(title: "Cancel") { confirmingRestart = false }
                        .pointTarget("environment|coding|cancel-restart")
                    BarButton(title: "Restart", prominent: true) {
                        confirmingRestart = false
                        Task { await ui.restart(app, session: session) }
                    }
                    .pointTarget("environment|coding|confirm-restart")
                }
            }
        } else {
            Button { confirmingRestart = true } label: {
                Label("Restart on default model", systemImage: "arrow.clockwise")
                    .font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
            }
            .buttonStyle(.plain)
            .pointTarget("environment|coding|restart")
        }
    }

    private func header(agent: User?, activities: [AgentActivity]) -> some View {
        let count = activities.count
        let ui = AgentSessionsUI.shared
        return HStack(spacing: 8) {
            AgentAvatar(user: agent, size: 20)
            VStack(alignment: .leading, spacing: 1) {
                Text(AgentSessionRules.title(session, agent: agent?.name ?? "Agent")).font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                Text("\(agent?.name ?? "Agent") · \(DateText.relative(session.createdAt))").font(.inter(11.5)).foregroundStyle(Color.cText3)
            }
            Spacer(minLength: 8)
            AgentStatusPill(status: session.status, text: AgentSessionRules.statusText(session, app.workspace.agentActivities(session: session.id)))
            Button { if ui.expanded.contains(session.id) { ui.expanded.remove(session.id) } else { ui.expanded.insert(session.id) } } label: {
                Glyph(name: ui.expanded.contains(session.id) ? "chevron-down" : "chevron-right", size: 13).foregroundStyle(Color.cText3).frame(width: 22, height: 22).contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(ui.expanded.contains(session.id) ? "Hide agent activity" : "Show agent activity")
            .help(ui.expanded.contains(session.id) ? "Hide the timeline" : "Show the timeline (\(count))")
            Menu {
                if AgentSessionRules.canStop(session) && AgentSessionRules.canPrompt(session, me: app.workspace.meId, activities: activities) { Button("Stop \(agent?.name ?? "agent")") { Task { await ui.stop(app, session: session.id) } } }
                Button("Dismiss session") { Task { await ui.dismiss(app, session: session.id) } }
            } label: {
                Glyph(name: "ellipsis", size: 14).foregroundStyle(Color.cText3).frame(width: 22, height: 22).contentShape(Rectangle())
            }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        }
        .padding(.horizontal, 14).padding(.vertical, 11)
    }

    private var links: some View {
        HStack(spacing: 8) {
            ForEach(session.externalLinks, id: \.url) { l in
                Button {
                    #if os(macOS)
                    if let server = app.sync.serverURL,
                       let file = ReviewEvidence.collect(links: [l], markdown: [], server: server).first,
                       ReviewEvidence.uploadPath(file.url, server: server) != nil {
                        selectedEvidence = file
                        return
                    }
                    if let ref = PRRef(l.url), ReviewEvidence.matches(l.url, ref: ref) {
                        Task {
                            await GitHubUI.shared.load(app)
                            if GitHubUI.shared.state?.codeAccess(ref.repo, host: ref.host ?? "github.com") == true {
                                await PRDetailUI.shared.open(ref, app)
                            } else if let u = URL(string: l.url) { openURL(u) }
                        }
                        return
                    }
                    #endif
                    if let u = URL(string: l.url), u.scheme != nil { openURL(u) }
                } label: {
                    HStack(spacing: 5) {
                        if l.url.hasPrefix("/api/files/") {
                            Image(systemName: "photo").font(.system(size: 11))
                        } else {
                            Glyph(name: "link", size: 11)
                        }
                        Text(l.label).font(.inter(12, .medium)).lineLimit(1)
                    }
                    .foregroundStyle(Color.cText2).padding(.horizontal, 8).frame(height: 22)
                    .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                }
                .buttonStyle(.plain).help(l.url)
                #if os(macOS)
                .pointTarget("review|session|" + l.label)
                #else
                .disabled(l.url.hasPrefix("/"))
                #endif
            }
        }
    }

    private func picker(_ a: AgentActivity) -> some View {
        let busy = AgentSessionsUI.shared.busy.contains(session.id)
        return HStack(spacing: 6) {
            ForEach(a.options, id: \.value) { o in
                Button { Task { await AgentSessionsUI.shared.choose(app, session: session.id, value: o.value) } } label: {
                    Text(o.label).font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                        .padding(.horizontal, 10).frame(height: 26)
                        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cAccent.opacity(0.6), lineWidth: 1))
                }
                .buttonStyle(.plain).disabled(busy)
            }
        }
    }

    private func linkAccount(_ a: AgentActivity) -> some View {
        Button { if let u = a.authURL.flatMap(URL.init(string:)) { openURL(u) } } label: {
            HStack(spacing: 6) {
                Glyph(name: "link", size: 12)
                Text(a.providerName.map { "Link your \($0) account" } ?? "Link your account").font(.inter(12.5, .medium))
            }
            .foregroundStyle(.white).padding(.horizontal, 12).frame(height: 26)
            .background(Color.cAccentFill, in: RoundedRectangle(cornerRadius: 6))
        }
        .buttonStyle(.plain)
    }

    private func composer(agent: User?, readOnly: Bool) -> some View {
        let ui = AgentSessionsUI.shared
        let busy = ui.busy.contains(session.id)
        return HStack(spacing: 8) {
            if session.source == "coding" && !readOnly {
                Menu {
                    ForEach([CodingAccess.TaskMode.plan, .investigate], id: \.self) { mode in
                        Button(mode == .plan ? "Switch to planning" : "Investigate instead") {
                            let body = ui.replies[session.id] ?? ""
                            let text = body.split(maxSplits: 1, whereSeparator: \.isWhitespace)
                            let existing = ["/plan", "/investigate"].contains(text.first?.lowercased() ?? "")
                            ui.replies[session.id] = "/\(mode.rawValue) " + (existing ? String(text.dropFirst().first ?? "") : body)
                        }
                    }
                } label: {
                    Image(systemName: "arrow.triangle.branch").foregroundStyle(Color.cText2)
                }
                .fixedSize().disabled(busy).accessibilityLabel("Switch to read-only work")
                .help("Choose a read-only task, then send to stop implementation.")
            }
            TextField(session.status == .awaitingInput ? "Answer \(agent?.name ?? "the agent")…" : "Reply to \(agent?.name ?? "the agent")…",
                      text: Binding(get: { ui.replies[session.id] ?? "" }, set: { ui.replies[session.id] = $0 }))
                .textFieldStyle(.plain).font(.inter(12.5)).foregroundStyle(Color.cText)
                .padding(.horizontal, 9).frame(height: 28)
                .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                .disabled(busy)
                .onSubmit { Task { await ui.reply(app, session: session.id) } }
            if session.source == "coding" {
                Button { Task { await ui.reply(app, session: session.id) } } label: {
                    Image(systemName: "arrow.up.circle.fill").font(.system(size: 19)).foregroundStyle(Color.cAccent)
                }
                .buttonStyle(.plain).accessibilityLabel("Send instructions")
                .disabled(busy || (ui.replies[session.id] ?? "").trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                .pointTarget("environment|coding|send")
            }
            if AgentSessionRules.canStop(session) {
                Button { Task { await ui.stop(app, session: session.id) } } label: {
                    HStack(spacing: 5) {
                        RoundedRectangle(cornerRadius: 1.5).fill(Color.cText2).frame(width: 8, height: 8)
                        Text("Stop").font(.inter(12.5, .medium))
                    }
                    .foregroundStyle(Color.cText2).padding(.horizontal, 10).frame(height: 28)
                    .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                }
                .buttonStyle(.plain).disabled(busy).help("Ask the agent to stop")
            }
            if busy { ProgressView().controlSize(.mini) }
        }
    }
}

/// The session's status as a small pill; a spinner while the agent works.
struct AgentStatusPill: View {
    let status: AgentSessionStatus

    static func short(_ t: String, max: Int = 44) -> String { t.count > max ? String(t.prefix(max - 1)) + "…" : t }
    /// What it says: an ended session's error, "Not responding", or the status's own label.
    var text: String? = nil

    var body: some View {
        HStack(spacing: 5) {
            if status.isWorking { ProgressView().controlSize(.mini).frame(width: 10, height: 10) }
            else { Circle().fill(color).frame(width: 6, height: 6) }
            // As wide as its words (a max-width frame would stretch short ones); long error
            // text is cut to fit the header, the whole of it in the tooltip.
            Text(Self.short(text ?? status.label)).font(.inter(11.5, .medium)).foregroundStyle(status == .error ? Color.red : Color.cText2)
                .lineLimit(1).fixedSize()
                .help(text ?? status.label)
        }
        .padding(.horizontal, 8).frame(height: 20)
        .background(Color.cPanel, in: Capsule())
        .overlay(Capsule().strokeBorder(Color.cBorder, lineWidth: 1))
    }

    private var color: Color {
        switch status {
        case .awaitingInput: Color.cAccent
        case .complete: Color(hexString: "#4CB782")
        case .error: Color.red
        case .unresponsive: Color(hexString: "#F2994A")
        default: Color.cText3
        }
    }
}

/// The plan: each step with its state, and how many are done.
struct AgentPlanView: View {
    let plan: [AgentPlanStep]

    var body: some View {
        let p = AgentSessionRules.progress(plan)
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text("Plan").font(.inter(12, .semibold)).foregroundStyle(Color.cText2)
                Spacer()
                Text("\(p.done) of \(p.total) done").font(.inter(11.5)).foregroundStyle(Color.cText3)
            }
            ForEach(Array(plan.enumerated()), id: \.offset) { _, step in
                HStack(alignment: .top, spacing: 8) {
                    mark(step.status).frame(width: 14, height: 14).padding(.top, 1)
                    Text(step.content).font(.inter(12.5))
                        .foregroundStyle(step.status == .completed || step.status == .canceled ? Color.cText3 : Color.cText)
                        .strikethrough(step.status == .canceled)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
        }
        .padding(10)
        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 7))
    }

    @ViewBuilder private func mark(_ s: AgentPlanStep.Status) -> some View {
        switch s {
        case .completed: Circle().fill(Color.cAccent).overlay(Glyph(name: "check", size: 9).foregroundStyle(.white))
        case .inProgress: Circle().strokeBorder(Color.cAccent, lineWidth: 1.5).overlay(Circle().trim(from: 0, to: 0.5).fill(Color.cAccent).rotationEffect(.degrees(90)).padding(3))
        case .canceled: Circle().strokeBorder(Color.cText3, lineWidth: 1).overlay(Glyph(name: "x", size: 8).foregroundStyle(Color.cText3))
        case .pending: Circle().strokeBorder(Color.cText3, style: StrokeStyle(lineWidth: 1, dash: [2, 2]))
        }
    }
}

/// One timeline entry.
struct AgentActivityRow: View {
    @Environment(AppModel.self) private var app
    let activity: AgentActivity
    let agent: User?
    /// The newest entry of a working session: progress shows as live.
    var latest = false

    var body: some View {
        let ws = app.workspace
        switch activity.kind {
        case .thought:
            HStack(alignment: .top, spacing: 8) {
                icon { if latest { ProgressView().controlSize(.mini) } else { Glyph(name: "circle-dot-dashed", size: 12) } }
                Text(activity.body).font(.inter(12.5)).foregroundStyle(Color.cText3).italic().fixedSize(horizontal: false, vertical: true)
            }
        case .action:
            HStack(alignment: .top, spacing: 8) {
                let changes = AgentSessionRules.proposedChanges(activity)
                icon {
                    if latest { ProgressView().controlSize(.mini) }
                    else if changes != nil { Image(systemName: "plusminus").font(.system(size: 11)) }
                    else { Glyph(name: "zap", size: 12) }
                }
                VStack(alignment: .leading, spacing: 3) {
                    if let changes {
                        Text("Proposed changes").font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                        Text(changes).font(.inter(12)).monospacedDigit().foregroundStyle(Color.cText2)
                            .fixedSize(horizontal: false, vertical: true)
                    } else {
                        Text(AgentSessionRules.actionLine(activity)).font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(2)
                    }
                    if let r = activity.result, !r.isEmpty {
                        Text(r).font(.system(size: 11.5, design: .monospaced)).foregroundStyle(Color.cText3).lineLimit(4)
                            .padding(.horizontal, 7).padding(.vertical, 4)
                            .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 5))
                    }
                }
            }
        case .elicitation, .response:
            HStack(alignment: .top, spacing: 8) {
                AgentAvatar(user: agent, size: 16).frame(width: 16)
                VStack(alignment: .leading, spacing: 2) {
                    if activity.kind == .elicitation {
                        Text(activity.signal == "auth" ? "Needs an account" : "Asks").font(.inter(11, .medium)).foregroundStyle(Color.cAccent)
                    }
                    MarkdownEditor(text: .constant(activity.body), placeholder: "", size: 13, editable: false)
                }
            }
        case .error:
            HStack(alignment: .top, spacing: 8) {
                icon { Glyph(name: "octagon-x", size: 12).foregroundStyle(Color.red) }
                Text(activity.body).font(.inter(12.5)).foregroundStyle(Color.red.opacity(0.9)).fixedSize(horizontal: false, vertical: true)
            }
        case .prompt:
            HStack(alignment: .top, spacing: 8) {
                Avatar(user: activity.userId.flatMap { ws.users[$0] }, size: 16).frame(width: 16)
                if activity.signal == "stop" {
                    Text("\(activity.userId.flatMap { ws.users[$0]?.name } ?? "Someone") asked the agent to stop").font(.inter(12.5)).foregroundStyle(Color.cText3)
                } else {
                    Text(activity.body).font(.inter(12.5)).foregroundStyle(Color.cText).fixedSize(horizontal: false, vertical: true)
                        .padding(.horizontal, 9).padding(.vertical, 5)
                        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 7))
                }
            }
        }
    }

    private func icon<V: View>(@ViewBuilder _ v: () -> V) -> some View {
        v().foregroundStyle(Color.cText3).frame(width: 16, height: 16)
    }
}
