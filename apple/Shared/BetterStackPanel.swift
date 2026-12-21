import SwiftUI
import TangentKit

/// An investigation is private until a person chooses a single finding and
/// submits the ordinary issue composer. Keep the token in this panel only.
struct BetterStackPanel: View {
    @Environment(AppModel.self) private var app
    @State private var token = ""
    @State private var page: BetterStack.Page?
    @State private var number = 1
    @State private var chat: BetterStack.Chat?
    @State private var findings: [BetterStack.Finding] = []
    @State private var selected = 0
    @State private var linking = false
    @State private var query = ""
    @State private var related: String?
    @State private var request: Load?
    @State private var error: String?

    private enum Load: Equatable {
        case page(Int)
        case detail(BetterStack.Chat)
    }

    private var client: BetterStack? {
        #if DEBUG && os(macOS)
        if let port = app.integrationDirectory.adapter.sreFixturePort {
            return BetterStack(fixturePort: port)
        }
        #endif
        return token.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? nil : BetterStack(token: token)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if let chat {
                detail(chat)
            } else if let page {
                list(page)
            } else {
                Text("Choose a completed investigation and review a report or answer before creating an issue.")
                HStack(spacing: 8) {
                    SecureField("Better Stack API token", text: $token)
                        .textFieldStyle(.plain).padding(.horizontal, 9).frame(height: 28)
                        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                        .onSubmit { if client != nil { request = .page(1) } }
                    BarButton(title: "Load investigations", prominent: true) { request = .page(1) }
                        .fixedSize().disabled(client == nil)
                        .pointTarget("automation|sre|load")
                }
                Text("Use a team token with View chats access. The token stays on this device until you leave this panel.")
                    .font(.inter(11.5)).foregroundStyle(Color.cText3)
            }
            if let error { Text(error).foregroundStyle(Color.red) }
            if request != nil { ProgressView().controlSize(.small) }
        }
        .font(.inter(12.5)).foregroundStyle(Color.cText2)
        .disabled(request != nil)
        .task(id: request) {
            guard let load = request, let client else { return }
            error = nil
            defer { if !Task.isCancelled { request = nil } }
            do {
                switch load {
                case .page(let n):
                    let result = try await client.list(page: n)
                    guard !Task.isCancelled else { return }
                    page = result
                    number = n
                case .detail(let choice):
                    let result = try await client.findings(for: choice)
                    guard !Task.isCancelled else { return }
                    chat = choice
                    findings = result
                    selected = 0
                    clearLink()
                }
            } catch {
                guard !Task.isCancelled else { return }
                self.error = ((error as? BetterStack.Failure) ?? .unavailable).localizedDescription
            }
        }
        .onDisappear { reset() }
    }

    private func reset() {
        clearLink()
        token = ""
        request = nil
        page = nil
        chat = nil
        error = nil
        findings = []
        number = 1
    }

    @ViewBuilder private func list(_ page: BetterStack.Page) -> some View {
        HStack {
            Text("Investigations").font(.inter(13, .semibold)).foregroundStyle(Color.cText)
            Spacer()
            Button("Refresh") { request = .page(number) }.pointTarget("automation|sre|refresh")
            Button("Disconnect") { reset() }.pointTarget("automation|sre|disconnect")
        }.buttonStyle(.plain)
        if page.chats.isEmpty {
            Text("No investigations found. Start a chat in Better Stack AI SRE, then refresh.")
                .foregroundStyle(Color.cText3).padding(.vertical, 8)
        }
        ForEach(page.chats) { item in
            Button {
                request = .detail(item)
            } label: {
                HStack {
                    Text(item.name).foregroundStyle(Color.cText).lineLimit(1)
                    Spacer()
                    Text(item.team).foregroundStyle(Color.cText3).lineLimit(1)
                    if item.status != "idle" {
                        Text(item.status == "processing" ? "In progress" : "Awaiting approval")
                            .font(.inter(11.5)).foregroundStyle(Color.cText3)
                    } else {
                        Image(systemName: "chevron.right").font(.system(size: 10)).foregroundStyle(Color.cText3)
                    }
                }.padding(.vertical, 4).contentShape(Rectangle())
            }
            .buttonStyle(.plain).disabled(item.status != "idle")
            .pointTarget("automation|sre|chat-" + item.id)
        }
        if number > 1 || page.hasMore {
            HStack {
                Button("Newer") { request = .page(number - 1) }.disabled(number == 1).pointTarget("automation|sre|newer")
                Spacer()
                Text("Page \(number)").foregroundStyle(Color.cText3)
                Spacer()
                Button("Older") { request = .page(number + 1) }.disabled(!page.hasMore).pointTarget("automation|sre|older")
            }.buttonStyle(.plain)
        }
    }

    @ViewBuilder private func detail(_ chat: BetterStack.Chat) -> some View {
        HStack {
            Button { self.chat = nil; findings = [] } label: {
                Label("Investigations", systemImage: "chevron.left")
            }.buttonStyle(.plain).pointTarget("automation|sre|back")
            Spacer()
            Text(chat.team).foregroundStyle(Color.cText3)
        }
        Text(chat.name).font(.inter(13, .semibold)).foregroundStyle(Color.cText)
        if findings.indices.contains(selected) {
            let finding = findings[selected]
            HStack {
                Text(finding.isReport ? "Report" : "Answer").font(.inter(12, .medium))
                if findings.count > 1 {
                    Text("\(selected + 1) of \(findings.count)").foregroundStyle(Color.cText3)
                    Spacer()
                    Button("Previous") { selected -= 1 }.disabled(selected == 0).pointTarget("automation|sre|previous")
                    Button("Next") { selected += 1 }.disabled(selected + 1 == findings.count).pointTarget("automation|sre|next")
                }
            }.buttonStyle(.plain)
            VStack(alignment: .leading, spacing: 5) {
                Text(verbatim: finding.title).font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(2)
                Text(verbatim: Workspace.plainText(String(finding.text.prefix(1800)))).lineLimit(5).fixedSize(horizontal: false, vertical: true)
            }
            .frame(maxWidth: .infinity, alignment: .leading).padding(10)
            .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
            destination(finding)
        } else {
            Text("This investigation has no answers or reports yet.").foregroundStyle(Color.cText3)
        }
    }

    private func clearLink() {
        linking = false
        related = nil
        query = ""
    }

    @ViewBuilder private func destination(_ finding: BetterStack.Finding) -> some View {
        let ws = app.workspace
        let team = app.integrationDirectory.adapter.team
        let existing = ws.issues.values.first {
            $0.teamId == team && $0.trashedAt == nil && $0.description.hasSuffix("\n\n" + finding.source)
        }
        HStack {
            Menu {
                ForEach(ws.sortedTeams) { t in
                    Button(t.name) {
                        app.integrationDirectory.adapter.team = t.id
                        clearLink()
                    }
                }
            } label: { Chip { Text(team.flatMap { ws.teams[$0]?.name } ?? "Team") } }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            if existing == nil {
                if let issue = related.flatMap({ ws.issues[$0] }), issue.teamId == team, issue.trashedAt == nil {
                    Button { clearLink() } label: {
                        Label(ws.identifier(issue), systemImage: "xmark.circle")
                    }.buttonStyle(.plain).help("Remove relation")
                } else {
                    Button(linking ? "Cancel" : "Link incident or error") { linking.toggle() }
                        .buttonStyle(.plain).pointTarget("automation|sre|link")
                }
            }
            Spacer()
            if let existing {
                BarButton(title: "Open " + ws.identifier(existing), prominent: true) { app.open(existing.id) }
                    .pointTarget("automation|sre|open")
            } else {
                BarButton(title: "Review issue", prominent: true) {
                    guard let team, ws.composerTeam(preferring: [team]) == team else { return }
                    var draft = NewIssueDraft(teamId: team)
                    // Newlines in a generated title must not invoke batch creation.
                    draft.title = String(finding.title.split(whereSeparator: { $0.isNewline }).joined(separator: " ").prefix(255))
                    draft.description = finding.description
                    draft.stateId = ws.newIssueStartState(team: team, inTriageView: false)?.id
                    if let related, let issue = ws.issues[related], issue.teamId == team, issue.trashedAt == nil {
                        draft.relatedTo = related
                    }
                    app.newIssue = draft
                }
                .disabled(team == nil).pointTarget("automation|sre|review")
            }
        }
        if linking && existing == nil { linkPicker(team) }
    }

    @ViewBuilder private func linkPicker(_ team: String?) -> some View {
        let ws = app.workspace
        let matches = ws.issues.values.filter { issue in
            guard issue.teamId == team, issue.source == "inbound", issue.trashedAt == nil,
                  issue.description.hasSuffix("Filed from a Better Stack incident.") ||
                  issue.description.hasSuffix("Filed from Better Stack error tracking.") else { return false }
            return query.isEmpty || issue.title.localizedCaseInsensitiveContains(query) ||
                ws.identifier(issue).localizedCaseInsensitiveContains(query)
        }.sorted { $0.updatedAt > $1.updatedAt }
        TextField("Search Better Stack issues", text: $query).textFieldStyle(.plain)
            .padding(.horizontal, 9).frame(height: 28)
            .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
        if matches.isEmpty {
            Text(query.isEmpty ? "No Better Stack incidents or errors in this team." : "No matching issues.")
                .foregroundStyle(Color.cText3)
        }
        ForEach(matches.prefix(4)) { issue in
            Button {
                related = issue.id
                linking = false
                query = ""
            } label: {
                HStack {
                    Text(ws.identifier(issue)).foregroundStyle(Color.cText3)
                    Text(issue.title).lineLimit(1)
                    Spacer()
                }.contentShape(Rectangle())
            }
            .buttonStyle(.plain).pointTarget("automation|sre|link-" + ws.identifier(issue))
        }
    }
}
