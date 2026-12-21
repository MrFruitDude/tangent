import SwiftUI
import TangentKit

/// Connections never enter a sync model, tab history or the shared integration directory.
private typealias Feed = LinearReader.Connection

struct LinearFeedPage: View {
    let account: String
    @State private var connections: [Feed] = []
    @State private var team: String?
    @State private var rows: [LinearReader.Issue] = []
    @State private var query = ""
    @State private var next: String?
    @State private var selected: LinearReader.Issue?
    @State private var adding = false
    @State private var editing: Feed?
    @State private var removing = false
    @State private var loading = false
    @State private var failure: String?
    @State private var request = UUID()
    @State private var loaded = false
    @State private var revision = 0
    @Environment(\.scenePhase) private var phase

    static var vault: TokenVault {
        AppModel.automated ? Self.fixtureVault : KeychainVault(service: "org.tangent.linear.read")
    }
    private static let fixtureVault = MemoryVault()

    var body: some View {
        VStack(spacing: 0) {
            if let connection = connections.first {
                controls(connection)
                if let failure {
                    HStack {
                        Text(failure).foregroundStyle(Color.cText2)
                        Spacer()
                        Button("Retry") { restart() }.buttonStyle(.plain).foregroundStyle(Color.cAccent)
                    }.padding(16)
                }
                list
            } else if loaded {
                Spacer()
                LinearSetup(existing: nil, save: add, isFirst: true)
                    .frame(maxWidth: 430)
                Spacer()
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .foregroundStyle(Color.cText)
        .task {
            guard !loaded else { return }
            if let saved = Self.vault.token(for: account), let data = saved.data(using: .utf8) {
                connections = (try? JSONDecoder().decode([Feed].self, from: data)) ?? []
            }
            loaded = true
            revision += 1
        }
        .task(id: revision) {
            guard let first = connections.first else { return }
            await fetch(first)
            while !Task.isCancelled {
                do { try await Task.sleep(for: .seconds(120)) } catch { break }
                if phase == .active && !loading && selected == nil && editing == nil && !adding && rows.count <= 50 {
                    await fetch(first)
                }
            }
        }
        .sheet(isPresented: $adding) {
            LinearSetup(existing: nil, save: add).padding(28).frame(width: 476)
        }
        .sheet(item: $editing) { feed in
            LinearSetup(existing: feed, save: add).padding(28).frame(width: 476)
        }
        .sheet(item: $selected) { issue in LinearIssueDetail(issue: issue) }
        .confirmationDialog("Disconnect this Linear workspace?", isPresented: $removing) {
            Button("Disconnect", role: .destructive) {
                do { try replace(Array(connections.dropFirst())) }
                catch { failure = error.localizedDescription }
            }
        } message: { Text("This removes the saved key from this Mac.") }
        .onDisappear { request = UUID() }
    }

    private func add(_ feed: Feed) throws {
        try replace([feed] + connections.filter { $0.id != feed.id })
    }

    private func replace(_ feeds: [Feed]) throws {
        if feeds.isEmpty {
            // Confirm write access before deleting so a locked Keychain cannot resurrect the key.
            try Self.vault.setToken("[]", for: account)
            Self.vault.removeToken(for: account)
        } else {
            try Self.vault.setToken(String(decoding: try JSONEncoder().encode(feeds), as: UTF8.self), for: account)
        }
        connections = feeds
        team = nil
        query = ""
        adding = false
        editing = nil
        restart()
    }

    private func restart() {
        request = UUID()
        rows = []
        next = nil
        failure = nil
        revision += 1
    }

    private func fetch(_ feed: Feed, more: Bool = false) async {
        let ticket = UUID()
        request = ticket
        loading = true
        defer { if request == ticket { loading = false } }
        do {
            let ids = Set(feed.teams.map(\.id))
            let scope = team.map { ids.intersection([$0]) } ?? ids
            let page = try await feed.reader.issues(organizationID: feed.id, teams: scope, after: more ? next : nil)
            guard ticket == request, !Task.isCancelled else { return }
            var known = Set(more ? rows.map(\.id) : [])
            let unique = page.rows.filter { known.insert($0.id).inserted }
            rows = more ? rows + unique : unique
            next = page.next
            failure = nil
        } catch {
            guard ticket == request, !Task.isCancelled else { return }
            rows = []
            next = nil
            failure = error.localizedDescription
        }
    }

    private func controls(_ feed: Feed) -> some View {
        HStack(spacing: 12) {
            Menu {
                ForEach(connections) { connection in
                    Button {
                        do { try add(connection) } catch { failure = error.localizedDescription }
                    } label: {
                        if connection.id == feed.id { Label(connection.organization.name, systemImage: "checkmark") }
                        else { Text(connection.organization.name) }
                    }
                }
                Divider()
                Button("Add or update workspace…") { adding = true }
                Button("Disconnect…", role: .destructive) { removing = true }
            } label: { Text(feed.organization.name).lineLimit(1) }
                .frame(maxWidth: 195)
            Picker("Team", selection: $team) {
                Text("All teams (\(feed.teams.count))").tag(String?.none)
                ForEach(feed.teams) { t in Text("\(t.key) · \(t.name)").tag(Optional(t.id)) }
            }
            .labelsHidden().frame(maxWidth: 190)
            .onChange(of: team) { restart() }
            Spacer(minLength: 0)
            TextField("Filter loaded issues", text: $query).textFieldStyle(.roundedBorder).frame(maxWidth: 188)
            Button("Teams") { editing = feed }.fixedSize()
            Button { restart() } label: {
                if loading { ProgressView().controlSize(.small) } else { Image(systemName: "arrow.clockwise") }
            }.buttonStyle(.plain).help("Refresh issues").disabled(loading).frame(width: 20)
        }
        .padding(.horizontal, 16).frame(height: 46)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
    }

    private var list: some View {
        let results = rows.filter { row in
            query.isEmpty || [row.title, row.identifier, row.assignee?.name ?? "", row.project?.name ?? "", row.state.name]
                .contains { $0.localizedCaseInsensitiveContains(query) }
        }
        return ScrollView {
            LazyVStack(spacing: 0) {
                if results.isEmpty && !loading && failure == nil {
                    Text(query.isEmpty ? "No issues in these teams" : "No matches in loaded issues")
                        .foregroundStyle(Color.cText2).padding(32)
                }
                ForEach(results) { row in
                    LinearIssueRow(issue: row) { selected = row }
                }
                if next != nil, let feed = connections.first {
                    Button("Load more") { Task { await fetch(feed, more: true) } }
                        .disabled(loading).padding(18)
                }
            }
        }.id(revision)
    }
}

private struct LinearIssueRow: View {
    let issue: LinearReader.Issue
    let open: () -> Void
    @State private var hover = false

    var body: some View {
        Button(action: open) {
            HStack(spacing: 10) {
                Text(issue.identifier).foregroundStyle(Color.cText2).frame(width: 86, alignment: .leading).help(issue.identifier)
                Circle().stroke(Color(hexString: issue.state.color), lineWidth: 2).frame(width: 10, height: 10)
                Text(issue.title).font(.inter(13.5, .medium)).frame(maxWidth: .infinity, alignment: .leading)
                Text(issue.state.name).help(issue.state.name).foregroundStyle(Color.cText2).frame(width: 118, alignment: .leading)
                Text(issue.assignee?.name ?? "Unassigned").help(issue.assignee?.name ?? "Unassigned").foregroundStyle(Color.cText2).frame(width: 118, alignment: .leading)
                Image(systemName: "chevron.right").font(.system(size: 10)).foregroundStyle(Color.cText3)
            }
            .font(.inter(12.5)).lineLimit(1).padding(.horizontal, 20).frame(height: Tokens.rowHeight)
            .background(hover ? Color.cHover : Color.clear).contentShape(Rectangle())
        }
        .buttonStyle(.plain).onHover { hover = $0 }.help("\(issue.identifier)  \(issue.title)")
    }
}

private struct LinearIssueDetail: View {
    let issue: LinearReader.Issue
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            HStack {
                Text(issue.identifier).lineLimit(1).help(issue.identifier).foregroundStyle(Color.cText2)
                Spacer()
                if let url = issue.link {
                    Link(destination: url) { Label("Open in Linear", systemImage: "arrow.up.right") }
                        .foregroundStyle(Color.cAccent)
                }
                Button("Done") { dismiss() }.keyboardShortcut(.cancelAction)
            }
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    Text(issue.title).font(.inter(22, .semibold))
                    Text([issue.team.name, issue.state.name, issue.assignee?.name, issue.project?.name]
                        .compactMap { $0 }.joined(separator: "  ·  ")).foregroundStyle(Color.cText2)
                    if let description = issue.description {
                        Text(description).font(.inter(14)).lineSpacing(4).padding(.top, 8)
                    }
                }.textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
            }
        }.padding(26).frame(width: 620, height: 460).foregroundStyle(Color.cText).background(Color.cPanel)
    }
}

private struct LinearSetup: View {
    let existing: Feed?
    let save: (Feed) throws -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var key = ""
    @State private var directory: Feed?
    @State private var chosen = Set<String>()
    @State private var search = ""
    @State private var loading = false
    @State private var failure: String?
    @State private var lookup: Task<Void, Never>?

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            if let feed = directory {
                Text("Choose teams").font(.inter(21, .semibold))
                Text(feed.organization.name).foregroundStyle(Color.cText2).lineLimit(2)
                teams(feed)
            } else {
                HStack(spacing: 10) {
                    TangentMark().frame(width: 32, height: 32)
                    Text("Connect Linear").font(.inter(21, .semibold))
                }
                Text("Follow issues on this Mac. Edits stay in Linear.")
                    .foregroundStyle(Color.cText2)
                if existing == nil {
                    SecureField("Personal API key", text: $key)
                        .textFieldStyle(.roundedBorder).controlSize(.large).disabled(loading)
                    Link(destination: URL(string: "https://linear.app/settings/account/security")!) {
                        Label("Create a read-only key", systemImage: "arrow.up.right")
                    }.foregroundStyle(Color.cAccent)
                }
            }
            if let failure { Text(failure).foregroundStyle(Color.cText).fixedSize(horizontal: false, vertical: true) }
            HStack(spacing: 10) {
                if directory != nil && existing == nil {
                    Button("Back") { directory = nil; search = ""; failure = nil }
                }
                Spacer()
                if existing != nil || !isFirst { Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction) }
                if loading { ProgressView().controlSize(.small) }
                if let feed = directory {
                    BarButton(title: existing == nil ? "Connect" : "Save", prominent: true) {
                        do { try save(feed.selecting(feed.teams.filter { chosen.contains($0.id) })) }
                        catch { failure = error.localizedDescription }
                    }.disabled(chosen.isEmpty).keyboardShortcut(.defaultAction)
                } else {
                    BarButton(title: existing == nil ? "Load teams" : "Retry", prominent: true) { load() }
                        .disabled(loading || (existing == nil && key.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty))
                        .keyboardShortcut(.defaultAction)
                }
            }
        }
        .font(.inter(13)).foregroundStyle(Color.cText)
        .onAppear { if existing != nil { load() } }
        .onDisappear { lookup?.cancel() }
    }

    var isFirst = false

    private func teams(_ feed: Feed) -> some View {
        let matches = feed.teams.filter { search.isEmpty || "\($0.key) \($0.name)".localizedCaseInsensitiveContains(search) }
        return VStack(spacing: 10) {
            HStack {
                TextField("Search teams", text: $search).textFieldStyle(.roundedBorder)
                Text("\(chosen.count) selected").foregroundStyle(Color.cText2).fixedSize()
                Button("All") { chosen.formUnion(matches.map(\.id)) }.disabled(matches.isEmpty)
                Button("None") { chosen.subtract(matches.map(\.id)) }.disabled(matches.isEmpty)
            }
            ScrollView {
                LazyVStack(spacing: 2) {
                    if matches.isEmpty { Text("No matching teams").padding(.top, 20) }
                    ForEach(matches) { team in
                        Toggle(isOn: Binding(get: { chosen.contains(team.id) }, set: { on in
                            if on { chosen.insert(team.id) } else { chosen.remove(team.id) }
                        })) {
                            HStack {
                                Text(team.name).lineLimit(1).help(team.name)
                                Spacer()
                                Text(team.key).foregroundStyle(Color.cText2).lineLimit(1)
                            }.contentShape(Rectangle())
                        }.toggleStyle(.checkbox).tint(Color.cAccent).frame(height: 30)
                    }
                }
            }.frame(height: min(235, CGFloat(max(2, matches.count)) * 32))
        }
    }

    private func load() {
        let clean = key.trimmingCharacters(in: .whitespacesAndNewlines)
        let reader = existing?.reader ?? LinearReader(key: clean)
        loading = true
        failure = nil
        lookup = Task {
            defer { loading = false }
            do {
                let result = try await reader.directory()
                try Task.checkCancellation()
                guard !result.teams.isEmpty else { failure = "No teams are available to this key."; return }
                if let existing, existing.id != result.organization.id { throw LinearReader.Failure.teamAccess }
                chosen = Set(existing?.teams.map(\.id) ?? []).intersection(result.teams.map(\.id))
                directory = existing?.selecting(result.teams) ?? Feed(organization: result.organization, teams: result.teams, key: clean)
            } catch { if !Task.isCancelled { failure = error.localizedDescription } }
        }
    }
}
