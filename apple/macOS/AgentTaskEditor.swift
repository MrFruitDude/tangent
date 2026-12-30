import SwiftUI
import TangentKit

/// Gives an issue to one or more installed agents, or shows a task: its questions, results and
/// decisions. Opened from the board of agents and from an issue.
struct AgentTaskEditor: View {
    @Environment(AppModel.self) private var app
    @Environment(\.dismiss) private var dismiss
    let item: AgentWorkItem?
    /// The issue to start with.
    var about: String?
    let saved: (AgentWorkItem) -> Void
    @State private var search = ""
    @State private var issue: Issue?
    @State private var worker = ""
    @State private var peers: [String] = []
    @State private var reviewer = ""
    @State private var replies: [Int: String] = [:]
    @State private var text = ""
    @State private var saving = false
    @State private var error: String?
    @State private var confirmCancel = false
    @State private var together = true
    @State private var requirePR = false
    @State private var profiles: [String: AgentAppsAPI.Profile] = [:]
    @State private var preview: ReviewEvidence?

    private var blank: Bool { text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
    private var matches: [Issue] {
        let ws = app.workspace
        return Array(ws.issues.values.filter { i in
            !i.isArchiveReference && i.archivedAt == nil && i.trashedAt == nil &&
            (search.isEmpty || ws.identifier(i).localizedCaseInsensitiveContains(search) || i.title.localizedCaseInsensitiveContains(search))
        }.sorted { $0.updatedAt > $1.updatedAt }.prefix(6))
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack {
                Text(item == nil ? "New agent task" : "Agent task").font(.inter(16, .semibold))
                Spacer()
                Button("Close") { dismiss() }.keyboardShortcut(.cancelAction)
            }
            if let item { detail(item) } else { compose }
            if let error { Text(error).foregroundStyle(.red) }
        }.padding(22).frame(width: 550)
        .sheet(item: $preview) { ReviewMediaPreview(file: $0) }
        .onAppear { if item == nil, issue == nil { issue = about.flatMap { app.workspace.issues[$0] } } }
        .task(id: issue?.teamId) {
            profiles = [:]
            guard let team = issue?.teamId, let config = app.sync.config else { return }
            let result = try? await AgentAppsAPI.profiles(config, team: team)
            if !Task.isCancelled { profiles = result ?? [:] }
        }
        .disabled(saving).interactiveDismissDisabled(saving)
    }

    @ViewBuilder private var compose: some View {
        if let issue {
            let agents = AgentSessionRules.agents(app.workspace.agentUsers, team: issue.teamId, me: app.workspace.meId)
            Button("\(app.workspace.identifier(issue))   \(issue.title)") { self.issue = nil; worker = ""; peers = []; reviewer = "" }
                .buttonStyle(.plain).lineLimit(2).help("Change issue")
            if agents.isEmpty {
                Text("No assignable agents for this team. Check Settings › Agents.").foregroundStyle(Color.cText2)
            } else {
                Picker("Lead", selection: $worker) {
                    Text("Choose agent").tag("")
                    ForEach(agents) { Text(profileLabel($0)).tag($0.id) }
                }.onChange(of: worker) { peers.removeAll { $0 == worker }; if reviewer == worker { reviewer = "" } }
                let others = agents.filter { $0.id != worker }
                if !worker.isEmpty && !others.isEmpty {
                    Text("Teammates").foregroundStyle(Color.cText2)
                    ScrollView {
                        VStack(alignment: .leading, spacing: 6) {
                            ForEach(others) { agent in
                                Toggle(profileLabel(agent), isOn: Binding(
                                    get: { peers.contains(agent.id) },
                                    set: { on in peers.removeAll { $0 == agent.id }; if on { peers.append(agent.id) } }))
                                    .disabled(reviewer == agent.id)
                            }
                        }.frame(maxWidth: .infinity, alignment: .leading)
                    }.frame(height: min(CGFloat(others.count) * 24, 144))
                    Picker("Reviewer", selection: $reviewer) {
                        Text("None").tag("")
                        ForEach(others.filter { !peers.contains($0.id) }) { Text(profileLabel($0)).tag($0.id) }
                    }.help("Checks the finished result without seeing what the others wrote to each other")
                }
                if !peers.isEmpty {
                    Picker("Mode", selection: $together) {
                        Text("Work together").tag(true)
                        Text("Allow handoff").tag(false)
                    }.pickerStyle(.segmented)
                }
                ForEach([worker].filter { !$0.isEmpty }, id: \.self) { id in
                    if let profile = profiles[id] {
                        Text([profile.role, profile.specialties, profile.preferences].filter { !$0.isEmpty }.joined(separator: " · "))
                            .font(.inter(12)).foregroundStyle(Color.cText2).lineLimit(2)
                    }
                }
                // The issue's text may still be on the server (DetailLoading.swift).
                let live = app.workspace.issues[issue.id] ?? issue
                if live.isTextMissing || !live.description.isEmpty {
                    Button("Use issue requirements") { text = live.description }.disabled(!blank || live.isTextMissing)
                        .holdsDetail(.issue(issue.id))
                }
                TextField("Describe the task and what to verify", text: $text, axis: .vertical).lineLimit(3...7)
                Toggle("Require a GitHub pull request for review", isOn: $requirePR)
                Text(!peers.isEmpty && together ? "All \(peers.count + 1) agents share this brief and a document. Review starts when all of them finish." : "Shares the brief and issue ID with the assigned agent.").foregroundStyle(Color.cText2)
                HStack {
                    Spacer()
                    Button("Publish task") {
                        save { try await AgentAppsAPI.publish($0, issue: issue.id, worker: worker, peers: peers, reviewer: reviewer.isEmpty ? nil : reviewer, brief: text, together: together && !peers.isEmpty, requirePR: requirePR) }
                    }.disabled(blank || worker.isEmpty || text.utf8.count > 4096).buttonStyle(.borderedProminent)
                }
            }
        } else {
            TextField("Find an issue by ID or title", text: $search)
            if matches.isEmpty { Text("No matching issues").foregroundStyle(Color.cText2) }
            ForEach(matches) { i in
                Button { issue = i } label: {
                    HStack {
                        Text(app.workspace.identifier(i)).foregroundStyle(Color.cText3)
                        Text(i.title).lineLimit(1)
                    }.frame(maxWidth: .infinity, alignment: .leading).contentShape(Rectangle())
                }.buttonStyle(.plain)
            }
        }
    }

    private func profileLabel(_ user: User) -> String {
        if let p = profiles[user.id] { return "\(user.name) · \(p.role)" }
        return user.name
    }

    @ViewBuilder private func detail(_ item: AgentWorkItem) -> some View {
        if let issue = app.workspace.issues[item.issueId] {
            Button("\(app.workspace.identifier(issue))   \(issue.title)") { dismiss(); app.open(issue.id) }
                .lineLimit(2).buttonStyle(.link)
        }
        ScrollView {
            VStack(alignment: .leading, spacing: 10) {
                Text(item.brief).font(.inter(14, .medium))
                waiting(item)
                if let team = item.team, team.count > 1 {
                    Label(team.compactMap { member in
                        let name = member.name ?? app.workspace.users[member.id]?.name
                        return member.role == "reviewer" ? name.map { "\($0) (reviewer)" } : name
                    }.joined(separator: ", "),
                          systemImage: "person.2").font(.inter(12)).foregroundStyle(Color.cText2).lineLimit(2)
                }
                if let why = item.shared?.alone { Text("Why the lead works alone").foregroundStyle(Color.cText3); Text(why) }
                if let question = item.question { Text("Question").foregroundStyle(Color.cText3); Text(question) }
                if let feedback = item.feedback { Text("Your feedback").foregroundStyle(Color.cText3); Text(feedback) }
                if let summary = item.summary { Text("Result").foregroundStyle(Color.cText3); Text(summary) }
                ForEach(item.teammates.filter { $0.summary != nil }) { mate in
                    Text("\(mate.name ?? "Agent"): \(mate.summary ?? "")")
                }
                if let link = item.shared?.pullRequest, let ref = PRRef(link), ReviewEvidence.matches(link, ref: ref),
                   let url = URL(string: link), url.host == "github.com" {
                    Link("Review \(ref.repo) #\(ref.number) ↗", destination: url)
                    if let state = item.pullRequestState {
                        Label(state.text, systemImage: state.symbol)
                            .foregroundStyle(state.checks.state == "failed" ? Color.red : Color.cText2)
                        if let note = state.note { Text(note).font(.inter(12)).foregroundStyle(Color.cText3) }
                    }
                }
                if let url = app.sync.serverURL {
                    ForEach(item.media ?? []) { media in
                        if let file = media.preview(server: url) {
                            Button { preview = file } label: {
                                Label("\(file.label) · \(app.workspace.users[media.actor]?.name ?? "Agent") · v\(media.version)",
                                      systemImage: file.label.hasPrefix("Recording") ? "play.circle" : "photo")
                            }.buttonStyle(.link)
                            .pointTarget("review|proof|\(media.version)")
                        }
                    }
                }
                if item.evidence != nil || item.teammates.contains(where: { $0.evidence != nil }) {
                    DisclosureGroup("Agent-reported evidence") {
                        if let evidence = item.evidence { Text(evidence) }
                        ForEach(item.teammates.filter { $0.evidence != nil }) { mate in
                            Text("\(mate.name ?? "Agent"): \(mate.evidence ?? "")")
                        }
                    }
                }
                if let document = item.shared?.document {
                    DisclosureGroup("Shared document") { Text(document).frame(maxWidth: .infinity, alignment: .leading) }
                }
                if let events = item.activity, !events.isEmpty {
                    DisclosureGroup("Agent activity · \(events.count)") {
                        VStack(alignment: .leading, spacing: 8) {
                            ForEach(item.teammates.filter { $0.assignment != nil }) { mate in
                                Text("\(mate.name ?? "Agent"): \(mate.assignment ?? "")").font(.inter(13, .medium))
                            }
                            ForEach(events) { event in
                                HStack(alignment: .firstTextBaseline) {
                                    Text(app.workspace.users[event.actor]?.name ?? "Agent").lineLimit(1)
                                    Text(event.action)
                                    Spacer()
                                    Text(Date(timeIntervalSince1970: Double(event.atMs) / 1000), style: .time)
                                }.foregroundStyle(Color.cText2).font(.inter(12))
                            }
                        }.padding(.vertical, 6)
                    }
                }
            }.frame(maxWidth: .infinity, alignment: .leading).textSelection(.enabled)
        }.frame(maxHeight: 370)
        if item.status == .question || item.status == .review {
            TextField(item.status == .question ? "Your answer" : "Changes to request", text: $text, axis: .vertical).lineLimit(2...5)
        }
        if item.status != .accepted && item.status != .cancelled {
            HStack {
                Button("Cancel task", role: .destructive) { confirmCancel = true }
                    .confirmationDialog("Cancel this task?", isPresented: $confirmCancel) {
                        Button("Cancel task", role: .destructive) { decide(item, .cancel) }
                    } message: { Text("Stops board updates. External processes may still be running.") }
                Spacer()
                if item.status == .question { Button("Send answer") { decide(item, .answer) }.disabled(blank) }
                if item.status == .review {
                    Button("Request changes") { decide(item, .changes) }.disabled(blank)
                    Button("Accept result") { decide(item, .accept) }.disabled(!blank).buttonStyle(.borderedProminent)
                }
            }
        }
    }

    /// Agents that stopped or never started, and questions that came as a message.
    @ViewBuilder private func waiting(_ item: AgentWorkItem) -> some View {
        ForEach(item.stuck) { member in
            HStack {
                Text("\(member.name ?? "An agent") \(member.available == false ? "is paused or no longer available." : member.state == "stalled" ? "has stopped." : "has not started. Its computer may be off.")")
                Spacer()
                if member.state == "stalled", member.available != false {
                    Button("Offer again") { save { try await AgentAppsAPI.step($0, item: item, .release, agent: member.id) } }
                        .help("Locks out the process that had this part. Check what it already did.")
                }
                if member.role != "lead" {
                    Button("Go on without it") { save { try await AgentAppsAPI.step($0, item: item, .remove, agent: member.id) } }
                }
            }
        }
        ForEach(item.needs.filter { $0.replyTo != nil }, id: \.replyTo) { need in
            let seq = need.replyTo ?? 0
            let reply = replies[seq, default: ""].trimmingCharacters(in: .whitespacesAndNewlines)
            Text(need.text)
            HStack {
                TextField("Your answer", text: Binding(get: { replies[seq, default: ""] }, set: { replies[seq] = $0 }), axis: .vertical).lineLimit(1...4)
                Button("Send answer") { save { try await AgentAppsAPI.reply($0, item: item, to: seq, reply) } }.disabled(reply.isEmpty)
            }
        }
    }

    private func decide(_ item: AgentWorkItem, _ action: AgentAppsAPI.Decision) {
        save { try await AgentAppsAPI.decide($0, item: item, action: action, feedback: blank ? nil : text) }
    }

    private func save(_ operation: @escaping @MainActor (ServerConfig) async throws -> AgentWorkItem) {
        guard let config = app.sync.config else { error = "Server disconnected"; return }
        saving = true
        Task {
            defer { saving = false }
            do {
                let result = try await operation(config)
                guard app.sync.config == config else { return }
                saved(result)
                dismiss()
            } catch {
                self.error = (error as? Membership.Failure)?.message ?? error.localizedDescription
            }
        }
    }
}
