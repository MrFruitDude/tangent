import SwiftUI
import TangentKit

// An agent's page: who it is, what it is working on now, and what it did. The live part comes
// from the server's memory (server/src/agent_live.rs) while the page is open and is never saved.

/// Who the agent is and what it is doing, above its activity.
struct AgentPage<Activity: View>: View {
    @Environment(AppModel.self) private var app
    @Environment(\.scenePhase) private var phase
    @Environment(\.accessibilityReduceMotion) private var still
    let agent: String
    @ViewBuilder let activity: Activity
    @State private var now: AgentNow?
    @State private var wide = false

    private struct Watching: Hashable { var agent: String; var account: String?; var on: Bool }

    var body: some View {
        let author = app.workspace.agent(agent)
        let profile = app.workspace.agentIdentities[agent]
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                AgentPageHeader(author: author, profile: profile)
                if let about = profile?.about, !about.isEmpty {
                    Text(about).font(.inter(13.5)).foregroundStyle(Color.cText2).lineSpacing(3)
                        .frame(maxWidth: 520, alignment: .leading).fixedSize(horizontal: false, vertical: true)
                        .textSelection(.enabled)
                        .padding(.top, 14)
                }
                if let now, !now.isBlank { AgentNowPanel(now: now, author: author).padding(.top, 22) }
                if wide {
                    HStack(alignment: .top, spacing: 36) {
                        activity.frame(maxWidth: .infinity, alignment: .leading)
                        AgentPageSide(agent: agent).frame(width: 210, alignment: .leading).padding(.top, 20)
                    }
                    .padding(.top, 8)
                } else {
                    AgentPageSide(agent: agent).padding(.top, 24)
                    activity.padding(.top, 8)
                }
            }
            .frame(maxWidth: 820, alignment: .leading)
            .padding(.horizontal, wide ? 28 : 18).padding(.top, 28).padding(.bottom, 28)
            .frame(maxWidth: .infinity)
        }
        .onGeometryChange(for: Bool.self) { $0.size.width >= 660 } action: { wide = $0 }
        .task(id: Watching(agent: agent, account: app.accounts.activeId, on: phase != .background)) {
            guard phase != .background else { return }
            await watch()
        }
    }

    /// Asks again right after each answer; the server answers when there is something new. The
    /// computer the agent runs on sends its thoughts only while somebody asks.
    private func watch() async {
        now = nil
        var failures = 0
        while !Task.isCancelled {
            do {
                let next = try await app.sync.agentNow(agent, after: now?.version)
                guard !Task.isCancelled else { return }
                failures = 0
                if next != now { withAnimation(still || now == nil ? nil : .easeOut(duration: 0.28)) { now = next } }
                // Quick thoughts arrive as one change.
                try? await Task.sleep(for: .milliseconds(250))
            } catch is AgentNowUnavailable {
                return
            } catch {
                guard !Task.isCancelled else { return }
                failures += 1
                // What it was doing before the connection broke may no longer be so.
                if failures == 3 { now = nil }
                try? await Task.sleep(for: .seconds(min(30, 1 << min(failures, 5))))
            }
        }
    }
}

private struct AgentPageHeader: View {
    let author: Author?
    let profile: AgentIdentity?

    var body: some View {
        HStack(spacing: 18) {
            if let author { AgentBlob(color: author.color, look: author.avatar, size: 68).accessibilityHidden(true) }
            VStack(alignment: .leading, spacing: 6) {
                Text(author?.name ?? "An agent").font(.inter(21, .semibold)).foregroundStyle(Color.cText)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityAddTraits(.isHeader)
                FlowLayout(spacing: 6) {
                    Text(author?.kindTitle ?? "Agent").padding(.trailing, 8)
                    if let profile, let model = profile.modelTitle {
                        HStack(spacing: 6) {
                            if let provider = profile.runsOn { AgentProviderLogo(provider: provider, size: 14) }
                            Text(model).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                            if let effort = profile.effortTitle { Text(effort) }
                        }
                        .padding(.trailing, 8)
                        .accessibilityElement(children: .ignore)
                        .accessibilityLabel([profile.runsOn?.title, model, profile.effortTitle.map { "\($0) reasoning" }].compactMap { $0 }.joined(separator: ", "))
                    }
                    if let machine = profile?.machine {
                        HStack(spacing: 6) {
                            Glyph(name: "monitor", size: 13).foregroundStyle(Color.cText3)
                            Text(machine)
                        }
                        .help("Machine: \(machine)")
                        .accessibilityElement(children: .ignore)
                        .accessibilityLabel("Machine: \(machine)")
                    }
                }
                .font(.inter(13)).foregroundStyle(Color.cText2).lineLimit(1)
            }
        }
    }
}

/// What it is working on, and its latest thoughts and steps while it works.
private struct AgentNowPanel: View {
    @Environment(AppModel.self) private var app
    let now: AgentNow
    let author: Author?

    var body: some View {
        let mine = author?.userId != nil && author?.userId == app.workspace.meId
        VStack(alignment: .leading, spacing: 0) {
            TimelineView(.periodic(from: .now, by: 20)) { t in
                HStack(spacing: 8) {
                    dot.frame(width: 8, height: 8)
                    Text(now.title(owner: author?.owner, mine: mine)).font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                    Spacer(minLength: 8)
                    if let time = now.time(t.date) { Text(time).font(.inter(12.5)).foregroundStyle(Color.cText2).monospacedDigit() }
                }
                .accessibilityElement(children: .combine)
            }
            if let line = now.headline {
                Text(line).font(.inter(17, .medium)).foregroundStyle(now.text == nil ? Color.cText2 : Color.cText).lineSpacing(3)
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)
                    .padding(.top, 8)
            }
            let issue = now.issueId.flatMap { app.workspace.issues[$0] }
            if issue != nil || now.branch != nil {
                FlowLayout(spacing: 8) {
                    if let issue {
                        Button { app.open(issue.id) } label: { chip("circle-dot", app.workspace.identifier(issue)) }
                            .buttonStyle(.plain)
                            .help(issue.title)
                            .accessibilityLabel("Open \(app.workspace.identifier(issue)), \(issue.title)")
                    }
                    if let branch = now.branch {
                        chip("git-branch", branch.count > 44 ? "\(branch.prefix(28))…\(branch.suffix(14))" : branch)
                            .help("Branch: \(branch)")
                            .accessibilityLabel("Branch: \(branch)")
                    }
                }
                .padding(.top, 10)
            }
            if !now.steps.isEmpty, now.state != .idle {
                Rectangle().fill(Color.cBorder).frame(height: Tokens.hairline).padding(.top, 14)
                AgentStream(steps: now.latest(4)).padding(.top, 12)
                HStack(spacing: 6) {
                    Glyph(name: "users", size: 13)
                    Text("Everyone in the workspace can see the thinking. It isn't saved.").fixedSize(horizontal: false, vertical: true)
                }
                .font(.inter(12)).foregroundStyle(Color.cText3)
                .padding(.top, 12)
            }
        }
        .padding(.horizontal, 20).padding(.top, 18).padding(.bottom, 16)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color.cText.opacity(0.055), in: RoundedRectangle(cornerRadius: 12))
    }

    @ViewBuilder private var dot: some View {
        switch now.state {
        case .working: Circle().fill(Color(hexString: "#30A46C"))
        case .waiting: Circle().fill(Color(hexString: "#F2994A"))
        case .idle: Circle().strokeBorder(Color.cText3, lineWidth: 1.5)
        }
    }

    private func chip(_ glyph: String, _ text: String) -> some View {
        HStack(spacing: 6) {
            Glyph(name: glyph, size: 13).foregroundStyle(Color.cText2)
            Text(text).font(.inter(12.5)).foregroundStyle(Color.cText).lineLimit(1).monospacedDigit()
        }
        .padding(.horizontal, 9).padding(.vertical, 4)
        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 7))
        .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
        .contentShape(Rectangle())
    }
}

/// The last few thoughts and steps. The newest stands out at the bottom, where the next one arrives.
private struct AgentStream: View {
    let steps: [AgentNow.Step]

    var body: some View {
        TimelineView(.periodic(from: .now, by: 10)) { t in
            VStack(alignment: .leading, spacing: 8) {
                ForEach(steps) { step in
                    let newest = step.id == steps.last?.id
                    HStack(alignment: .firstTextBaseline, spacing: 9) {
                        Glyph(name: glyph(step.kind), size: 14).foregroundStyle(newest ? Color.cText : Color.cText3)
                            .alignmentGuide(.firstTextBaseline) { $0[.bottom] - 2.5 }
                        Text(step.text).font(.inter(newest ? 14 : 13)).foregroundStyle(newest ? Color.cText : Color.cText2)
                            .lineSpacing(3).lineLimit(newest ? 5 : 2)
                            .fixedSize(horizontal: false, vertical: true)
                            .frame(maxWidth: .infinity, alignment: .leading)
                        #if os(macOS)
                        Text(AgentNow.ago(step.date, t.date)).font(.inter(12)).foregroundStyle(Color.cText3).monospacedDigit()
                        #endif
                    }
                    .accessibilityElement(children: .combine)
                    .transition(.asymmetric(insertion: .opacity.combined(with: .offset(y: 5)), removal: .opacity))
                }
            }
            // The panel keeps its height while lines come and go.
            .frame(minHeight: 100, alignment: .bottom)
        }
    }

    private func glyph(_ kind: String) -> String {
        switch kind {
        case "thought": "sparkle"
        case "edit": "square-pen"
        case "run": "play"
        case "read": "file-text"
        case "search": "search"
        case "message": "message-square"
        default: "circle-dot"
        }
    }
}

/// The teams it works in, and the agents that led to it.
private struct AgentPageSide: View {
    @Environment(AppModel.self) private var app
    let agent: String

    var body: some View {
        let teams = app.workspace.teams(ofAgent: agent)
        let chain = app.workspace.lineage(of: agent)
        VStack(alignment: .leading, spacing: 22) {
            if !teams.isEmpty {
                section("Teams") {
                    ForEach(teams) { t in
                        #if os(macOS)
                        Button { app.go(.teamHome(t.team.id)) } label: { row(t) }.buttonStyle(.plain).help("Open \(t.team.name)")
                        #else
                        row(t)
                        #endif
                    }
                }
            }
            if !chain.isEmpty {
                section("Started by") {
                    ForEach(chain) { a in
                        HStack(spacing: 9) {
                            AuthorAvatar(userId: a.ownerId, agentId: a.id, size: 20)
                            Button { app.go(.agentActivity(a.id)) } label: { Text(a.name).font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(1) }
                                .buttonStyle(.plain)
                        }
                    }
                }
            }
        }
    }

    private func section(_ title: String, @ViewBuilder _ rows: () -> some View) -> some View {
        VStack(alignment: .leading, spacing: 11) {
            Text(title).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2).accessibilityAddTraits(.isHeader)
            rows()
        }
    }

    private func row(_ t: TeamOfAgent) -> some View {
        HStack(alignment: .top, spacing: 9) {
            TeamIcon(team: t.team, size: 20)
            VStack(alignment: .leading, spacing: 2) {
                Text(t.team.name).font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                if let role = t.role { Text(role).font(.inter(12)).foregroundStyle(Color.cText2).lineLimit(3).fixedSize(horizontal: false, vertical: true) }
            }
        }
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
    }
}
