import SwiftUI
import TangentKit

/// The task another page wants to see, such as a notification in the inbox.
@MainActor @Observable
final class AgentWorkUI {
    static let shared = AgentWorkUI()
    var opening: String?
}

/// One outcome per issue task. Agent details stay behind disclosure controls.
struct AgentWorkPage: View {
    @Environment(AppModel.self) private var app
    @State private var items: [AgentWorkItem] = []
    @State private var tab = "Work board"
    @State private var composing = false
    @State private var related = RelatedWorkState()
    @State private var suggestions = false
    @State private var selected: AgentWorkItem?
    @State private var error: String?
    @State private var loading = false
    @State private var generation = 0

    private var pending: [AgentWorkItem] { items.filter { !$0.needs.isEmpty } }
    private var visible: [AgentWorkItem] {
        if tab == "Needs you" { return pending }
        return items.filter { ($0.status == .accepted || $0.status == .cancelled) == (tab == "Closed") }
    }

    var body: some View {
        VStack(spacing: 0) {
            PageBar(tabs: true) {
                ForEach(["Work board", "Needs you", "Closed"], id: \.self) { label in
                    Pill(label: label == "Needs you" ? "\(label)  \(pending.count)" : label, on: tab == label) { tab = label }
                }
            } trailing: {
                Button { Task { await refresh() } } label: { Image(systemName: "arrow.clockwise") }
                    .buttonStyle(.plain).disabled(loading).help("Refresh agent work")
                Button(related.matches.isEmpty ? "Related issues" : "Related issues  \(related.matches.count)") { suggestions = true }
                Button("New task") { composing = true }
            }
            if let error {
                Text(error).foregroundStyle(Color.cText2).padding()
            } else if visible.isEmpty {
                Spacer()
                if loading { ProgressView().controlSize(.small) }
                else {
                    Image(systemName: "point.3.connected.trianglepath.dotted").font(.system(size: 34)).foregroundStyle(Color.cText3)
                    Text(tab == "Work board" ? "No active tasks" : tab == "Needs you" ? "All caught up" : "No closed tasks")
                        .font(.inter(16, .semibold)).padding(.top, 14)
                    Text(tab == "Work board" ? "Share an issue brief with an installed agent." : tab == "Needs you" ? "Questions and results will appear here." : "Accepted and cancelled tasks will appear here.")
                        .font(.inter(13)).foregroundStyle(Color.cText2).padding(.top, 6)
                    if tab == "Work board" {
                        Button("Manage agents") { app.go(.settings(.agents)) }.padding(.top, 16)
                    }
                }
                Spacer()
            } else {
                ScrollView([.horizontal, .vertical]) {
                    HStack(alignment: .top, spacing: 18) {
                        if tab == "Needs you" {
                            lane("In progress", .orange, visible.filter { $0.status != .question && $0.status != .review })
                        }
                        if tab == "Work board" {
                            lane("Queued", .queued, .gray)
                            lane("Working", .working, .orange)
                        }
                        if tab == "Closed" {
                            lane("Accepted", .accepted, .green)
                            lane("Cancelled", .cancelled, .gray)
                        } else {
                            lane("Questions", .question, .purple)
                            lane("Review", .review, .blue)
                        }
                    }.padding(20)
                }.frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .foregroundStyle(Color.cText)
        .task(id: "\(related.enabled)-\(related.revision)") { await related.watch(app.workspace) }
        .sheet(isPresented: $suggestions) { RelatedWorkSheet(state: related) }
        .sheet(isPresented: $composing) {
            WorkEditor(item: nil) { tab = "Work board"; saved($0) }
        }
        .sheet(item: $selected) { item in WorkEditor(item: items.first { $0.id == item.id } ?? item, saved: saved) }
        .task {
            while !Task.isCancelled {
                await refresh()
                do { try await Task.sleep(for: .seconds(15)) } catch { return }
            }
        }
    }

    private func lane(_ title: String, _ status: AgentWorkItem.Status, _ color: Color) -> some View {
        lane(title, color, visible.filter { $0.status == status })
    }

    private func lane(_ title: String, _ color: Color, _ rows: [AgentWorkItem]) -> some View {
        LazyVStack(alignment: .leading, spacing: 9) {
            HStack(spacing: 7) {
                Circle().fill(color).frame(width: 9, height: 9)
                Text(title).font(.inter(13, .medium))
                Text("\(rows.count)").foregroundStyle(Color.cText3)
            }.padding(.bottom, 5)
            ForEach(rows) { item in
                Button { selected = item } label: {
                    VStack(alignment: .leading, spacing: 9) {
                        HStack {
                            Text(app.workspace.issues[item.issueId].map { app.workspace.identifier($0) } ?? "Issue")
                            Spacer()
                            Text(item.shared?.together == true ? "\(item.teammates.count + 1) agents" : app.workspace.users[item.worker]?.name ?? "Agent").lineLimit(1)
                        }.font(.inter(12)).foregroundStyle(Color.cText2)
                        Text(item.shared?.together == true ? app.workspace.issues[item.issueId]?.title ?? item.brief : item.brief)
                            .font(.inter(13.5, .medium)).lineLimit(3)
                        if item.shared?.together == true && item.status == .working && item.stuck.isEmpty {
                            Text(item.shared?.alone != nil ? "The lead works alone" :
                                    item.shared?.assignment == nil ? "Planning the split" :
                                    item.progress.finished > 0 ? "\(item.progress.finished) of \(item.progress.total) finished" :
                                    item.teammates.contains { $0.state == "queued" } ? "Waiting for teammates" : "Working together")
                                .font(.inter(12)).foregroundStyle(Color.cText2)
                        }
                        if item.shared?.pullRequest != nil || item.media?.isEmpty == false {
                            HStack {
                                if item.shared?.pullRequest != nil { Label("PR", systemImage: "arrow.triangle.pull") }
                                if let media = item.media, !media.isEmpty { Label(String(media.count), systemImage: "photo.on.rectangle") }
                            }.font(.inter(12)).foregroundStyle(Color.cText2)
                        }
                        // A question or a result is quoted below. This is what else waits.
                        if let need = item.needs.first(where: { $0.reason != "review" && !($0.reason == "question" && $0.replyTo == nil) }) {
                            Text(need.text).font(.inter(12.5, .medium)).lineLimit(3)
                        }
                        if let detail = item.status == .question ? item.question : item.status == .working ? nil : item.summary {
                            Text(detail).font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(3)
                        }
                    }.padding(13).frame(maxWidth: .infinity, alignment: .leading)
                     .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 8))
                     .overlay(RoundedRectangle(cornerRadius: 8).stroke(Color.cBorder))
                     .contentShape(Rectangle())
                }.buttonStyle(.plain)
                .pointTarget("review|work|\(app.workspace.issues[item.issueId].map { app.workspace.identifier($0) } ?? item.id)")
            }
        }.frame(width: 254)
    }

    private func saved(_ item: AgentWorkItem) {
        generation += 1
        loading = false
        error = nil
        items.removeAll { $0.id == item.id }
        items.insert(item, at: 0)
    }

    private func refresh() async {
        guard let config = app.sync.config else { error = "Connect to a server to see agent work."; return }
        generation += 1
        let request = generation
        loading = true
        defer { if request == generation { loading = false } }
        do {
            let rows = try await AgentAppsAPI.work(config)
            guard !Task.isCancelled, request == generation else { return }
            items = rows
            error = nil
            if let task = AgentWorkUI.shared.opening {
                AgentWorkUI.shared.opening = nil
                selected = rows.first { $0.id == task }
            }
            if let selected, !rows.contains(where: { $0.id == selected.id }) { self.selected = nil }
        } catch {
            guard !Task.isCancelled, request == generation else { return }
            items = []
            selected = nil
            self.error = (error as? Membership.Failure)?.message ?? error.localizedDescription
        }
    }
}

private struct WorkEditor: View {
    @Environment(AppModel.self) private var app
    @Environment(\.dismiss) private var dismiss
    let item: AgentWorkItem?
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
                if !issue.description.isEmpty {
                    Button("Use issue requirements") { text = issue.description }.disabled(!blank)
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

/// Opt-in lives only for the lifetime of this account's board. No model output writes a relation.
@MainActor @Observable
private final class RelatedWorkState {
    var team = ""
    var enabled = false
    var provider = RelatedWork.Provider.codex
    var matches: [RelatedWork] = []
    var message = ""
    var scanning = false
    var dismissed = Set<String>()
    var revision = 0

    func watch(_ ws: Workspace) async {
        matches = []
        message = ""
        scanning = false
        guard enabled, !team.isEmpty else { return }
        var last: [RelatedWork.Candidate] = []
        while !Task.isCancelled {
            let current = RelatedWork.candidates(ws, team: team)
            if current.count < 2 {
                message = "Choose a team with at least two open issues."
                matches = []
                last = []
            } else if last != current {
                last = current
                matches = []
                scanning = true
                message = "Checking related issues…"
                do {
                    let suggestions = try await RelatedWork.suggest(current, using: provider)
                    guard !Task.isCancelled else { return }
                    if current == RelatedWork.candidates(ws, team: team) {
                        matches = suggestions.filter { !dismissed.contains($0.id) && $0.available(ws, team: team) }
                    }
                    message = "No other suggestions."
                } catch {
                    guard !Task.isCancelled else { return }
                    message = "Couldn’t check titles. Check the local CLI and its sign-in, then retry."
                }
                scanning = false
            }
            matches.removeAll { !$0.available(ws, team: team) }
            do { try await Task.sleep(for: .seconds(60)) } catch { return }
        }
    }
}

private struct RelatedWorkSheet: View {
    @Environment(AppModel.self) private var app
    @Environment(\.dismiss) private var dismiss
    @Bindable var state: RelatedWorkState

    var body: some View {
        let ws = app.workspace
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text("Related issues").font(.inter(16, .semibold))
                Spacer()
                Button("Done") { dismiss() }.keyboardShortcut(.cancelAction)
            }
            Picker("Team", selection: $state.team) {
                Text("Choose team").tag("")
                ForEach(ws.allTeamsSorted.filter(\.isActive)) { Text($0.name).tag($0.id) }
            }.disabled(state.enabled)
            Picker("Use my subscription", selection: $state.provider) {
                Text("Codex").tag(RelatedWork.Provider.codex)
                Text("Claude Code").tag(RelatedWork.Provider.claude)
            }.disabled(state.enabled)
            Text("While this board is open, the selected CLI checks up to 40 recent open titles when they change. You approve each link.")
                .font(.inter(12)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
            Toggle("Suggest links automatically", isOn: $state.enabled).disabled(state.team.isEmpty)
            if state.enabled {
                HStack {
                    if state.scanning { ProgressView().controlSize(.small) }
                    if state.matches.isEmpty { Text(state.message).foregroundStyle(Color.cText2) }
                    Spacer()
                    Button("Refresh") { state.revision += 1 }.disabled(state.scanning)
                }
                if !state.matches.isEmpty {
                    ScrollView {
                        ForEach(state.matches) { pair in
                            if pair.available(ws, team: state.team), let left = ws.issues[pair.first], let right = ws.issues[pair.second] {
                                VStack(alignment: .leading, spacing: 7) {
                                    Divider()
                                    ForEach([left, right]) { issue in
                                        Text(ws.identifier(issue) + "   " + issue.title).lineLimit(2)
                                    }
                                    Text(pair.reason).font(.inter(12)).foregroundStyle(Color.cText2)
                                    HStack {
                                        Spacer()
                                        Button("Dismiss") {
                                            state.dismissed.insert(pair.id)
                                            state.matches.removeAll { $0.id == pair.id }
                                        }
                                        Button("Link issues") {
                                            if pair.available(ws, team: state.team) {
                                                ws.addRelation(.related, from: pair.first, to: pair.second)
                                            }
                                            state.matches.removeAll { $0.id == pair.id }
                                        }.buttonStyle(.borderedProminent)
                                    }
                                }.padding(.vertical, 6)
                            }
                        }
                    }.frame(maxHeight: 310)
                }
            }
        }.padding(22).frame(width: 550)
    }
}
