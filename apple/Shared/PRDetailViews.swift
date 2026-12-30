import SwiftUI
import TangentKit

/// The pull request view (REV-08 … REV-34): opened from a pull request attachment (or by its
/// address), it reads the pull request from GitHub through the server (`pr_detail.rs`) and acts
/// on it there: comments, inline threads, reactions, review verdicts, merging (with the bypass
/// confirm), GitHub labels and stack navigation. It covers the content panel until closed (Esc
/// or the back button). Nothing is stored locally.
@Observable @MainActor
final class PRDetailUI {
    static let shared = PRDetailUI()

    var ref: PRRef?
    var detail: PullRequestDetail?
    var loading = false
    /// It didn't open because GitHub isn't connected, or no longer accepts my sign-in.
    var needsGitHub = false
    var merging: Set<PRRef> = []
    /// The last action's result or error, shown under the header.
    var status: String?
    var comment = ""
    /// Reply drafts per thread.
    var replies: [Int: String] = [:]
    /// The review composer: the verdict chosen and its text.
    var reviewEvent: String?
    var reviewBody = ""
    /// The bypass confirm: the unmet requirements to show before merging anyway.
    var bypassUnmet: [String]?
    var labelsOpen = false
    /// The method picked for this merge when my preference is "ask".
    var pickedMethod: String?
    /// Where the page scrolls to next (`pr-top`, `pr-activity`, `pr-bottom`).
    var scrollTarget: String?
    /// `overview` or `changes` (the diff, where a click on a line opens a thread).
    var tab = "overview"
    var evidenceOpen = false
    var diffRows: [PRDiffRow] = []
    var diffStatus: String?
    /// The diff line a new thread is being written on, and its text.
    var lineComment: PRDiffRow?
    var lineDraft = ""
    /// The pull requests opened before this one in the stack (back returns to them).
    private var trail: [PRRef] = []
    /// Reactions I added or removed in this window, by `kind:commentId`, for when the server
    /// doesn't say which are mine.
    var rememberedReactions: [String: Set<String>] = [:]
    /// The GitHub ids of reactions I added in this window, by `kind:commentId` then content,
    /// so taking one back removes exactly that reaction.
    var reactionIds: [String: [String: Int]] = [:]
    /// Why the server refused a new line comment (422 with a reason), shown in its composer.
    var lineError: String?

    /// The reactions on a comment that are mine.
    func myReactions(kind: String, commentId: Int, server: Set<String>?) -> Set<String> {
        PRReactionToggle.mine(server: server, remembered: rememberedReactions["\(kind):\(commentId)"] ?? [])
    }

    func open(_ ref: PRRef, _ app: AppModel, keepTrail: Bool = false) async {
        if !keepTrail { trail = [] }
        if self.ref != ref {
            detail = nil; comment = ""; replies = [:]; reviewEvent = nil; reviewBody = ""; bypassUnmet = nil; pickedMethod = nil; labelsOpen = false
            evidenceOpen = false
            tab = "overview"; diffRows = []; diffStatus = nil; lineComment = nil; lineDraft = ""; rememberedReactions = [:]; reactionIds = [:]; lineError = nil
        }
        self.ref = ref
        status = nil
        await reload(app)
    }

    /// Another member of the stack; back comes here again.
    func openStackMember(_ number: Int, _ app: AppModel) async {
        guard let cur = ref else { return }
        trail.append(cur)
        await open(PRRef(repo: cur.repo, number: number, host: cur.host), app, keepTrail: true)
    }

    func back(_ app: AppModel) async {
        if let prev = trail.popLast() { await open(prev, app, keepTrail: true) } else { close() }
    }

    func close() {
        ref = nil; detail = nil; status = nil; trail = []; labelsOpen = false; bypassUnmet = nil
    }

    func reload(_ app: AppModel) async {
        guard let ref, let c = app.sync.config else { return }
        loading = true
        needsGitHub = false
        if detail == nil { status = nil }
        defer { loading = false }
        do {
            let loaded = try await PRActions.fetch(c, ref)
            guard self.ref == ref, app.sync.config == c else { return }
            detail = loaded
        } catch {
            guard self.ref == ref, app.sync.config == c else { return }
            let f = error as? Membership.Failure
            needsGitHub = ["github_not_connected", "github_sign_in"].contains(f?.code ?? "")
            status = f?.message ?? "Your Tangent server didn’t answer. Check your connection, then try again."
        }
    }

    /// Run a write, then read the pull request again. Returns the error message, if any.
    @discardableResult
    func act(_ app: AppModel, done: String, _ work: (ServerConfig, PRRef) async throws -> Void) async -> String? {
        guard let ref, let c = app.sync.config else { return "not open" }
        do {
            try await work(c, ref)
            status = done
            await reload(app)
            return nil
        } catch {
            let m = (error as? Membership.Failure)?.message ?? "That didn't work."
            status = m
            return m
        }
    }

    @discardableResult
    func postComment(_ app: AppModel, _ text: String) async -> String? {
        let t = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !t.isEmpty else { return "empty" }
        let r = await act(app, done: "Comment posted") { try await PRActions.comment($0, $1, body: t) }
        if r == nil { comment = "" }
        return r
    }

    @discardableResult
    func reply(_ app: AppModel, thread: Int, _ text: String) async -> String? {
        let t = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !t.isEmpty else { return "empty" }
        let r = await act(app, done: "Reply posted") { try await PRActions.reviewComment($0, $1, PRActions.reviewCommentBody(body: t, replyTo: thread)) }
        if r == nil { replies[thread] = nil }
        return r
    }

    @discardableResult
    func newThread(_ app: AppModel, path: String, line: Int, side: String = "RIGHT", _ text: String) async -> String? {
        let t = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !t.isEmpty else { return "empty" }
        let r = await act(app, done: "Comment added on \(path):\(line)") { try await PRActions.reviewComment($0, $1, PRActions.reviewCommentBody(body: t, path: path, line: line, side: side)) }
        // A 422 carries the server's reason (the line isn't in the diff on that side, a binary
        // or renamed-only file): keep the box open and say it there.
        if r == nil { lineComment = nil; lineDraft = ""; lineError = nil } else { lineError = r }
        return r
    }

    /// The Changes tab: the pull request's diff (through code access).
    func loadDiff(_ app: AppModel) async {
        guard let ref, let c = app.sync.config else { return }
        do {
            // The server's rows say which lines take a comment; older servers send only the diff.
            diffRows = try await GitHubAppState.diffRows(c, repo: ref.repo, number: ref.number)
            diffStatus = nil
        } catch {
            diffStatus = (error as? Membership.Failure)?.message ?? "Couldn't load the changes."
        }
    }

    /// A click on a diff line: the composer for a new thread there.
    func startLineComment(path: String, line: Int, side: String? = nil) -> PRDiffRow? {
        guard let row = side.flatMap({ side in diffRows.first(where: { $0.path == path && $0.anchor?.line == line && $0.anchor?.side == side }) })
            ?? diffRows.first(where: { $0.path == path && $0.anchor?.line == line && $0.kind != .removed }) ?? diffRows.first(where: { $0.path == path && $0.anchor?.line == line }) else { return nil }
        lineComment = row
        lineDraft = ""
        lineError = nil
        return row
    }

    /// A tap on a reaction chip or the picker: adds it, or removes it when it's mine.
    @discardableResult
    func react(_ app: AppModel, commentId: Int, kind: String, content: String, mine: Set<String>? = nil) async -> String? {
        let key = "\(kind):\(commentId)"
        let current = mine ?? myReactions(kind: kind, commentId: commentId, server: serverReactions(kind: kind, commentId: commentId))
        let action = PRReactionToggle.action(content, mine: current)
        let done = action == .add ? "Reacted \(PRReaction.emoji(content))" : "Removed \(PRReaction.emoji(content))"
        let ids = reactionIds[key] ?? [:]
        var outcome: PRReactionToggle.Outcome?
        let r = await act(app, done: done) { c, ref in
            outcome = try await PRActions.toggleReaction(c, ref, commentId: commentId, kind: kind, content: content, mine: current, reactionIds: ids)
        }
        if r == nil {
            rememberedReactions[key] = PRReactionToggle.remember(action, content, in: current)
            if action == .add, let id = outcome?.reactionId { reactionIds[key, default: [:]][content] = id } else if action == .remove { reactionIds[key]?[content] = nil }
            if action == .remove, outcome?.removed == false { status = "That reaction wasn't yours to remove." }
        }
        return r
    }

    /// What the server said is mine on a comment, if it said.
    func serverReactions(kind: String, commentId: Int) -> Set<String>? {
        guard let d = detail else { return nil }
        if kind == "comment" { return d.activity.first { $0.kind == "comment" && $0.id == commentId }?.myReactions }
        return d.threads.lazy.flatMap(\.comments).first { $0.id == commentId }?.myReactions
    }

    @discardableResult
    func submitReview(_ app: AppModel, event: String, body: String) async -> String? {
        let done = event == "approve" ? "Approved" : event == "request_changes" ? "Requested changes" : "Review submitted"
        let r = await act(app, done: done) { try await PRActions.review($0, $1, event: event, body: body) }
        if r == nil { reviewEvent = nil; reviewBody = "" }
        return r
    }

    /// The merge button. A blocked pull request I may bypass shows its unmet requirements
    /// first (`bypassUnmet`); `confirm` merges anyway.
    @discardableResult
    func merge(_ app: AppModel, method: String?, confirm: Bool = false) async -> String {
        guard let ref, let c = app.sync.config else { return "error not open" }
        guard merging.insert(ref).inserted else { return "pending" }
        defer { merging.remove(ref) }
        do {
            let numbers = detail?.stack?.mergeNumbers
            var result = try await PRActions.merge(c, ref, method: method, bypass: confirm, mergeNumbers: numbers)
            for _ in 0..<30 {
                guard self.ref == ref, app.sync.config == c else { return "closed" }
                guard case .pending(let id) = result else { break }
                bypassUnmet = nil
                status = "Waiting for GitHub to merge…"
                try await Task.sleep(for: .seconds(1))
                guard self.ref == ref, app.sync.config == c else { return "closed" }
                result = try await PRActions.mergeProgress(c, ref, id: id, method: method ?? "merge", bypassed: confirm)
            }
            guard self.ref == ref, app.sync.config == c else { return "closed" }
            switch result {
            case .pending:
                status = "Merge still pending. Refresh to check the result."
                return "pending"
            case .enqueued:
                bypassUnmet = nil
                status = "Added to the merge queue."
                return "enqueued"
            case .failed(let message):
                bypassUnmet = nil
                status = message
                return "error " + message
            case .merged(let m, let bypassed):
                bypassUnmet = nil
                status = bypassed ? "Merged (\(m)), bypassing branch protection" : "Merged (\(m))"
                await reload(app)
                return "ok merged method=\(m) bypassed=\(bypassed)"
            case .blocked(let unmet, let canBypass, let message):
                bypassUnmet = canBypass ? unmet : nil
                status = message
                return "blocked can_bypass=\(canBypass) unmet=[\(unmet.joined(separator: " | "))]"
            }
        } catch {
            guard self.ref == ref, app.sync.config == c else { return "closed" }
            status = (error as? Membership.Failure)?.message ?? "Couldn’t confirm the merge. Refresh to check the result."
            return "error \(status ?? "")"
        }
    }

    @discardableResult
    func toggleLabel(_ app: AppModel, _ name: String) async -> String? {
        let on = detail?.labels.contains { $0.name == name } ?? false
        return await act(app, done: on ? "Removed \(name)" : "Added \(name)") { try await PRActions.labels($0, $1, add: on ? [] : [name], remove: on ? [name] : []) }
    }
}

// MARK: - Page

struct PRDetailPage: View {
    @Environment(AppModel.self) private var app
    @Environment(\.openURL) private var openURL
    let ref: PRRef

    var body: some View {
        let ui = PRDetailUI.shared
        VStack(spacing: 0) {
            PRHeader(ref: ref)
            HStack(spacing: 0) {
                content(ui).frame(maxWidth: .infinity, maxHeight: .infinity)
                #if os(macOS)
                if ui.evidenceOpen, let d = ui.detail {
                    Divider()
                    ReviewEvidencePanel(detail: d, sessions: ReviewEvidence.sessions(app.workspace.agentSessions, for: d.ref))
                        .id(d.ref).frame(width: 320)
                }
                #endif
            }
        }
        .background(Color.cPanel)
    }

    @ViewBuilder private func content(_ ui: PRDetailUI) -> some View {
        if let d = ui.detail, AgentReviewUI.shared.visibleTab(ui.tab) == "guide" {
            // The Guide tab (AgentReviewViews.swift, REV-15 / REV-16).
            PRGuideView(d: d)
        } else if let d = ui.detail, ui.tab == "changes" {
            // The diff tab (DiffViewerViews.swift, wave 24 `diff-viewer`).
            DiffViewer(d: d)
        } else if let d = ui.detail {
            HStack(spacing: 0) {
                ScrollViewReader { proxy in ScrollView {
                    VStack(alignment: .leading, spacing: 0) {
                        Color.clear.frame(height: 0).id("pr-top")
                        if let s = d.stack { PRStackBar(stack: s).padding(.bottom, 18) }
                        Text(d.title).font(.inter(24, .semibold)).foregroundStyle(Color.cText).textSelection(.enabled)
                        PRMetaLine(d: d).padding(.top, 8)
                        if let status = ui.status { Text(status).font(.inter(12)).foregroundStyle(Color.cText2).padding(.top, 10).accessibilityIdentifier("pr-status") }
                        PRBody(markdown: d.body ?? "", author: d.author).padding(.top, 18)
                        PRMergeBox(d: d).padding(.top, 22)
                        Text("Activity").font(.inter(14, .semibold)).foregroundStyle(Color.cText).padding(.top, 28).id("pr-activity")
                        PRFeed(d: d).padding(.top, 12)
                        PRCommentComposer().padding(.top, 16).id("pr-bottom")
                    }
                    .padding(.horizontal, 48).padding(.vertical, 28)
                    .frame(maxWidth: 820, alignment: .leading)
                    .frame(maxWidth: .infinity)
                }
                .onChange(of: ui.scrollTarget) { _, t in
                    guard let t else { return }
                    withAnimation(nil) { proxy.scrollTo(t, anchor: .top) }
                    ui.scrollTarget = nil
                }
                }
                Rectangle().fill(Color.cBorder).frame(width: 1)
                ScrollView { PRSidebar(d: d).padding(16) }.frame(width: 284).background(Color.cPanel)
            }
        } else {
            VStack(spacing: 14) {
                Text(ui.status ?? "Opening \(ref.description)…").font(.inter(13)).foregroundStyle(Color.cText2)
                    .multilineTextAlignment(.center).frame(maxWidth: 420).accessibilityIdentifier("pr-status")
                if ui.needsGitHub {
                    GitHubConnectionCard(stacked: true).frame(width: 340)
                } else if ui.status != nil, !ui.loading {
                    HStack(spacing: 8) {
                        BarButton(title: "Try again") { Task { await ui.reload(app) } }
                        if let u = URL(string: "https://\(ref.host ?? "github.com")/\(ref.repo)/pull/\(ref.number)") {
                            BarButton(title: "Open on GitHub") { openURL(u) }
                        }
                    }
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }
}

/// Back, where this is, and the actions: review, merge, the ••• menu.
private struct PRHeader: View {
    @State private var showingTask = false
    @Environment(AppModel.self) private var app
    @Environment(\.openURL) private var openURL
    let ref: PRRef

    var body: some View {
        let ui = PRDetailUI.shared
        HStack(spacing: 10) {
            Button { Task { await ui.back(app) } } label: {
                Image(systemName: "chevron.left").font(.system(size: 12, weight: .semibold)).frame(width: 24, height: 24)
            }
            .buttonStyle(.plain).foregroundStyle(Color.cText2).help("Back")
            Image(systemName: "arrow.triangle.pull").font(.system(size: 12)).foregroundStyle(Color.cText3)
            Text(ref.repo).font(.inter(13)).foregroundStyle(Color.cText2)
            Image(systemName: "chevron.right").font(.system(size: 9, weight: .semibold)).foregroundStyle(Color.cText3)
            Text("#\(ref.number)").font(.inter(13, .medium)).foregroundStyle(Color.cText)
            if ui.loading { ProgressView().controlSize(.mini) }
            HStack(spacing: 2) {
                tabButton("Overview", "overview")
                if AgentReviewUI.shared.settings?.guidesEnabled ?? true { tabButton("Guide", "guide") }
                tabButton("Changes", "changes")
            }
            .padding(.leading, 10)
            Spacer()
            #if os(macOS)
            if let d = ui.detail {
                if d.state == "open", d.ref.host == nil {
                    Button { showingTask = true } label: {
                        Label("Delegate", systemImage: "chevron.left.forwardslash.chevron.right")
                            .font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                    }
                    .buttonStyle(.plain).fixedSize().pointTarget("review|task|open")
                    .disabled(d.head.sha?.count != 40 || d.head.ref == nil || ui.loading)
                    .help("Ask Tangent Code to update this pull request")
                    .sheet(isPresented: $showingTask) { PullRequestTaskSheet(detail: d) }
                }
                let sessions = ReviewEvidence.sessions(app.workspace.agentSessions, for: d.ref)
                if ui.evidenceOpen || !sessions.isEmpty || !ui.reviewFiles(d, sessions, app).isEmpty {
                    Button { ui.evidenceOpen.toggle() } label: {
                        Label("Verification", systemImage: "photo.on.rectangle")
                            .font(.inter(12.5, .medium)).foregroundStyle(ui.evidenceOpen ? Color.cText : Color.cText2)
                            .padding(.horizontal, 8).frame(height: 24)
                            .background(RoundedRectangle(cornerRadius: 6).fill(ui.evidenceOpen ? Color.cSelected : Color.clear))
                    }.buttonStyle(.plain).accessibilityIdentifier("pr-verification").pointTarget("review|panel|toggle")
                }
            }
            #endif
            if let d = ui.detail { ResolveConflictsButton(d: d) }  // REV-38 (AgentReviewViews.swift)
            if let d = ui.detail, d.state == "open" {
                Menu {
                    Button("Approve") { ui.reviewEvent = "approve" }
                    Button("Request changes") { ui.reviewEvent = "request_changes" }
                    Button("Comment") { ui.reviewEvent = "comment" }
                } label: {
                    Text("Review").font(.inter(12.5, .medium))
                }
                .menuStyle(.borderlessButton).fixedSize().disabled(!d.can.review)
                .help(d.can.review ? "Approve, request changes or comment" : "Connect your GitHub account to review")
            }
            Menu {
                if let d = ui.detail {
                    Menu("Labels") {
                        ForEach(d.repoLabels) { l in
                            Button { Task { await ui.toggleLabel(app, l.name) } } label: {
                                Label(l.name, systemImage: d.labels.contains { $0.name == l.name } ? "checkmark" : "circle.fill")
                            }
                        }
                    }
                    .disabled(!d.can.labels)
                    if let u = d.url.flatMap(URL.init(string:)) {
                        Button("Open on GitHub") { openURL(u) }
                        Button("Copy link") { app.copy(u.absoluteString) }
                    }
                }
                Button("Refresh") { Task { await ui.reload(app) } }
            } label: {
                Image(systemName: "ellipsis").font(.system(size: 13, weight: .semibold))
            }
            .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
        }
        .padding(.horizontal, 16).frame(height: Tokens.headerHeight)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
        .task(id: app.workspace.meId) { if AgentReviewUI.shared.settings == nil { await AgentReviewUI.shared.loadSettings(app) } }
    }

    private func tabButton(_ title: String, _ value: String) -> some View {
        let ui = PRDetailUI.shared
        return Button {
            ui.tab = value
            if value == "changes", ui.diffRows.isEmpty { Task { await ui.loadDiff(app) } }
        } label: {
            let on = AgentReviewUI.shared.visibleTab(ui.tab) == value
            Text(title).font(.inter(12.5, .medium)).foregroundStyle(on ? Color.cText : Color.cText3)
                .padding(.horizontal, 9).frame(height: 24)
                .background(RoundedRectangle(cornerRadius: 6).fill(on ? Color.cSelected : Color.clear))
        }
        .buttonStyle(.plain)
    }
}

/// The state pill, who wants to merge what into where, and the size.
private struct PRMetaLine: View {
    let d: PullRequestDetail

    var body: some View {
        HStack(spacing: 8) {
            let state = d.draft && d.state == "open" ? "draft" : d.state
            Label(d.stateTitle, systemImage: PRState.symbol(state)).font(.inter(12, .medium)).foregroundStyle(PRState.color(state))
                .padding(.horizontal, 8).frame(height: 22).background(PRState.color(state).opacity(0.12), in: Capsule())
            Text("\(d.author.login) wants to merge \(d.head.ref ?? "?") into \(d.base.ref ?? "?")").font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(1)
            if let a = d.additions, let r = d.deletions {
                Text("+\(a)").font(.inter(12, .medium)).foregroundStyle(Color(hexString: "#2F9E6E"))
                Text("−\(r)").font(.inter(12, .medium)).foregroundStyle(Color(hexString: "#E5484D"))
            }
            if let f = d.changedFiles { Text("· \(f) file\(f == 1 ? "" : "s")").font(.inter(12)).foregroundStyle(Color.cText3) }
        }
    }
}

/// A Markdown body with its metadata blocks removed and the agent that wrote it, if any.
private struct PRBody: View {
    let markdown: String
    let author: PRPerson

    var body: some View {
        let p = PRExtension.parse(markdown)
        VStack(alignment: .leading, spacing: 8) {
            if let a = p.onBehalfOf { PRAgentChip(agent: a, person: author.login) }
            if p.text.isEmpty {
                Text("No description.").font(.inter(13.5)).foregroundStyle(Color.cText3)
            } else {
                PRMarkdown(text: p.text, size: 14)
            }
        }
    }
}

struct PRMarkdown: View {
    let text: String
    var size: CGFloat = 13.5

    var body: some View {
        Text((try? AttributedString(markdown: text, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace))) ?? AttributedString(text))
            .font(.inter(size)).foregroundStyle(Color.cText).textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
    }
}

/// "Written by Claude (model) for lee": the agent's monogram, name and model (REV-32).
struct PRAgentChip: View {
    let agent: PRExtension.Agent
    let person: String

    var body: some View {
        HStack(spacing: 6) {
            RoundedRectangle(cornerRadius: 4.5).fill(Color(hexString: agent.color)).frame(width: 16, height: 16)
                .overlay(Image(systemName: "sparkle").font(.system(size: 8, weight: .bold)).foregroundStyle(.white))
            Text(agent.name).font(.inter(12, .semibold)).foregroundStyle(Color.cText)
            if let m = agent.model { Text(m).font(.inter(11.5)).foregroundStyle(Color.cText2).lineLimit(1) }
            Text("for \(person)").font(.inter(11.5)).foregroundStyle(Color.cText3)
        }
        .padding(.horizontal, 7).frame(height: 22)
        .background(Color(hexString: agent.color).opacity(0.10), in: Capsule())
        .accessibilityLabel("Written by \(agent.name)\(agent.model.map { " (\($0))" } ?? "") for \(person)")
    }
}

/// A GitHub person: a monogram on a colour from their login (no remote images).
struct PRAvatar: View {
    let login: String
    var size: CGFloat = 20

    var body: some View {
        // Tangent's palette, never a vendor's colour.
        Circle().fill(Color(hexString: TangentPalette.person(login))).frame(width: size, height: size)
            .overlay(Text(login.prefix(1).uppercased()).font(.inter(size * 0.48, .semibold)).foregroundStyle(.white))
    }
}

// MARK: - Merge

/// Checks, what stands in the way, and the merge button with the bypass confirm (REV-12) and
/// my merge method (REV-13).
private struct PRMergeBox: View {
    @Environment(AppModel.self) private var app
    let d: PullRequestDetail

    var body: some View {
        let ui = PRDetailUI.shared
        let m = d.merge
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                PRCheckGlyph(state: d.checks.state)
                Text(d.checks.summary).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                Spacer()
                if let rd = m.reviewDecision { Text(PRReviewText.decision(rd)).font(.inter(12)).foregroundStyle(Color.cText2) }
            }
            if d.state != "open" {
                Text(d.state == "merged" ? "This pull request was merged." : "This pull request is closed.").font(.inter(12.5)).foregroundStyle(Color.cText2)
            } else {
                if let summary = d.stack?.mergeSummary {
                    Text(summary).font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                }
                if !m.unmet.isEmpty && ui.bypassUnmet == nil {
                    VStack(alignment: .leading, spacing: 4) {
                        ForEach(m.unmet, id: \.self) { u in
                            Label(u, systemImage: "xmark.circle.fill").font(.inter(12.5)).foregroundStyle(Color(hexString: "#E5484D"))
                        }
                    }
                }
                if let unmet = ui.bypassUnmet {
                    VStack(alignment: .leading, spacing: 6) {
                        Text("Merging bypasses branch protection. These requirements are not met:").font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                        ForEach(unmet, id: \.self) { u in Text("• \(u)").font(.inter(12.5)).foregroundStyle(Color.cText2) }
                        HStack {
                            Button("Cancel") { ui.bypassUnmet = nil }.buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                            Spacer()
                            Button { Task { await ui.merge(app, method: method, confirm: true) } } label: {
                                Text("Confirm bypass and merge").font(.inter(12.5, .semibold)).foregroundStyle(.white)
                                    .padding(.horizontal, 12).frame(height: 28).background(Color(hexString: "#E5484D"), in: RoundedRectangle(cornerRadius: 6))
                            }
                            .buttonStyle(.plain).accessibilityIdentifier("pr-bypass-confirm")
                        }
                    }
                    .padding(10).background(Color(hexString: "#E5484D").opacity(0.07), in: RoundedRectangle(cornerRadius: 8))
                }
                HStack(spacing: 8) {
                    if m.default == nil && !m.allowed.isEmpty {
                        Picker("", selection: Binding(get: { ui.pickedMethod ?? m.allowed[0] }, set: { ui.pickedMethod = $0 })) {
                            ForEach(m.allowed, id: \.self) { Text(MergeMethod(rawValue: $0)?.title ?? $0).tag($0) }
                        }
                        .labelsHidden().fixedSize()
                    } else if let def = m.default {
                        Text(MergeMethod(rawValue: def)?.title ?? def).font(.inter(12)).foregroundStyle(Color.cText3)
                    }
                    Spacer()
                    if let ref = ui.ref, ui.merging.contains(ref) {
                        ProgressView().controlSize(.small)
                    } else if ui.bypassUnmet == nil {
                        if m.ready {
                            mergeButton(title: d.stack?.mergeSummary == nil ? "Merge" : "Merge stack", color: Color(hexString: "#2F9E6E"), confirm: false)
                        } else if m.canBypass {
                            mergeButton(title: "Bypass and merge", color: Color(hexString: "#E5484D"), confirm: false)
                        } else {
                            mergeButton(title: "Merge", color: Color.cText3, confirm: false).disabled(true)
                        }
                    }
                }
                if !d.can.merge {
                    Text(GitHubLinkCopy.reviewAsYourself).font(.inter(11.5)).foregroundStyle(Color.cText3)
                }
            }
        }
        .padding(14)
        .background(RoundedRectangle(cornerRadius: 10).fill(Color.cPanelRaised))
        .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Color.cBorder, lineWidth: 1))
        .accessibilityIdentifier("pr-merge-box")
    }

    private var method: String? { d.merge.default ?? PRDetailUI.shared.pickedMethod ?? d.merge.allowed.first }

    private func mergeButton(title: String, color: Color, confirm: Bool) -> some View {
        Button { Task { await PRDetailUI.shared.merge(app, method: method, confirm: confirm) } } label: {
            Text(title).font(.inter(12.5, .semibold)).foregroundStyle(.white)
                .padding(.horizontal, 14).frame(height: 28).background(color, in: RoundedRectangle(cornerRadius: 6))
        }
        .buttonStyle(.plain)
    }
}

enum PRReviewText {
    static func decision(_ d: String) -> String {
        switch d {
        case "APPROVED": "Approved"
        case "CHANGES_REQUESTED": "Changes requested"
        case "REVIEW_REQUIRED": "Review required"
        default: d.capitalized
        }
    }
}

struct PRCheckGlyph: View {
    let state: String
    var body: some View {
        switch state {
        case "success", "skipped": Image(systemName: "checkmark.circle.fill").foregroundStyle(Color(hexString: "#2F9E6E"))
        case "failure": Image(systemName: "xmark.circle.fill").foregroundStyle(Color(hexString: "#E5484D"))
        case "pending": Image(systemName: "clock.fill").foregroundStyle(Color(hexString: "#D9A21B"))
        default: Image(systemName: "circle.dashed").foregroundStyle(Color.cText3)
        }
    }
}

// MARK: - Activity

private struct PRFeed: View {
    let d: PullRequestDetail

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            ForEach(d.visibleActivity) { e in
                PRFeedEntry(entry: e, d: d)
            }
            // Threads whose review is not in the feed.
            let shown = Set(d.visibleActivity.flatMap(\.threads))
            ForEach(d.threads.filter { !shown.contains($0.id) }) { t in PRThreadCard(thread: t, canReact: d.can.react) }
        }
    }
}

private struct PRFeedEntry: View {
    let entry: PRActivity
    let d: PullRequestDetail

    var body: some View {
        let p = entry.parsed
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                if entry.kind == "review" {
                    reviewGlyph.frame(width: 20)
                } else {
                    PRAvatar(login: entry.author.login)
                }
                Text(entry.author.login).font(.inter(12.5, .semibold)).foregroundStyle(Color.cText)
                Text(entry.kind == "review" ? entry.verb : "commented").font(.inter(12.5)).foregroundStyle(Color.cText2)
                if let t = entry.createdAt { Text(PRTime.short(t)).font(.inter(12)).foregroundStyle(Color.cText3) }
                if let a = p.onBehalfOf { PRAgentChip(agent: a, person: entry.author.login) }
            }
            if !p.text.isEmpty { PRMarkdown(text: p.text).padding(.leading, 28) }
            if entry.kind == "comment" {
                PRReactions(reactions: entry.reactions, server: entry.myReactions, commentId: entry.id, kind: "comment", canReact: d.can.react).padding(.leading, 28)
            }
            ForEach(entry.threads, id: \.self) { id in
                if let t = d.thread(id) { PRThreadCard(thread: t, canReact: d.can.react).padding(.leading, 28) }
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("pr-entry-\(entry.id)")
    }

    @ViewBuilder private var reviewGlyph: some View {
        switch entry.state {
        case "APPROVED": Image(systemName: "checkmark.circle.fill").foregroundStyle(Color(hexString: "#2F9E6E"))
        case "CHANGES_REQUESTED": Image(systemName: "exclamationmark.circle.fill").foregroundStyle(Color(hexString: "#E5484D"))
        default: Image(systemName: "eye.circle.fill").foregroundStyle(Color.cText3)
        }
    }
}

/// A thread on a line of code: the file and line, the last lines of the hunk, the comments with
/// their reactions, and a reply field (REV-10).
struct PRThreadCard: View {
    @Environment(AppModel.self) private var app
    let thread: PRThread
    let canReact: Bool

    var body: some View {
        let ui = PRDetailUI.shared
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 6) {
                Image(systemName: "doc.text").font(.system(size: 11)).foregroundStyle(Color.cText3)
                Text("\(thread.path)\(thread.line.map { ":\($0)" } ?? "")").font(.system(size: 11.5, design: .monospaced)).foregroundStyle(Color.cText2)
                if thread.outdated { Text("Outdated").font(.inter(11, .medium)).foregroundStyle(Color.cText3) }
                Spacer()
            }
            .padding(.horizontal, 10).frame(height: 28).background(Color.cHover)
            let lines = thread.hunkTail()
            if !lines.isEmpty {
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(lines) { l in
                        Text(l.text).font(.system(size: 11.5, design: .monospaced)).foregroundStyle(Color.cText)
                            .frame(maxWidth: .infinity, alignment: .leading).padding(.horizontal, 10).padding(.vertical, 1)
                            .background(l.kind == .added ? Color(hexString: "#2F9E6E").opacity(0.12) : l.kind == .removed ? Color(hexString: "#E5484D").opacity(0.12) : Color.clear)
                    }
                }
                .padding(.vertical, 4)
            }
            Divider().overlay(Color.cBorder)
            VStack(alignment: .leading, spacing: 10) {
                ForEach(thread.comments) { c in
                    let p = c.parsed
                    VStack(alignment: .leading, spacing: 5) {
                        HStack(spacing: 6) {
                            PRAvatar(login: c.author.login, size: 18)
                            Text(c.author.login).font(.inter(12.5, .semibold)).foregroundStyle(Color.cText)
                            if let t = c.createdAt { Text(PRTime.short(t)).font(.inter(11.5)).foregroundStyle(Color.cText3) }
                            if let a = p.onBehalfOf { PRAgentChip(agent: a, person: c.author.login) }
                        }
                        if !p.text.isEmpty { PRMarkdown(text: p.text, size: 13).padding(.leading, 24) }
                        PRReactions(reactions: c.reactions, server: c.myReactions, commentId: c.id, kind: "review_comment", canReact: canReact).padding(.leading, 24)
                    }
                }
                HStack(spacing: 8) {
                    TextField("Reply…", text: Binding(get: { ui.replies[thread.id] ?? "" }, set: { ui.replies[thread.id] = $0 }))
                        .textFieldStyle(.plain).font(.inter(12.5))
                        .onSubmit { Task { await ui.reply(app, thread: thread.id, ui.replies[thread.id] ?? "") } }
                    if !(ui.replies[thread.id] ?? "").isEmpty {
                        Button("Reply") { Task { await ui.reply(app, thread: thread.id, ui.replies[thread.id] ?? "") } }
                            .buttonStyle(.plain).font(.inter(12, .semibold)).foregroundStyle(Color.cAccent)
                    }
                }
                .padding(.horizontal, 8).frame(height: 28)
                .background(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
            }
            .padding(10)
        }
        .background(RoundedRectangle(cornerRadius: 8).fill(Color.cPanelRaised))
        .clipShape(RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
        .accessibilityIdentifier("pr-thread-\(thread.id)")
    }
}

/// Reaction chips (tap one to add it, or to remove it when it's mine) and the emoji picker.
private struct PRReactions: View {
    @Environment(AppModel.self) private var app
    let reactions: [String: Int]
    /// What the server says is mine (nil: it doesn't say).
    let server: Set<String>?
    let commentId: Int
    let kind: String
    let canReact: Bool

    var body: some View {
        let ui = PRDetailUI.shared
        let mine = ui.myReactions(kind: kind, commentId: commentId, server: server)
        HStack(spacing: 5) {
            ForEach(PRReaction.all.filter { (reactions[$0.0] ?? 0) > 0 }, id: \.0) { r in
                let isMine = mine.contains(r.0)
                Button { Task { await ui.react(app, commentId: commentId, kind: kind, content: r.0, mine: mine) } } label: {
                    HStack(spacing: 3) { Text(r.1).font(.system(size: 11)); Text("\(reactions[r.0] ?? 0)").font(.inter(11, .medium)).foregroundStyle(isMine ? Color.cAccent : Color.cText2) }
                        .padding(.horizontal, 6).frame(height: 20).background(isMine ? Color.cAccent.opacity(0.12) : Color.cHover, in: Capsule())
                        .overlay(Capsule().strokeBorder(isMine ? Color.cAccent.opacity(0.6) : Color.cBorder, lineWidth: 1))
                }
                .buttonStyle(.plain).disabled(!canReact)
                .help(isMine ? "Remove your reaction" : "React with \(r.1)")
                .accessibilityIdentifier("pr-reaction-\(commentId)-\(r.0)\(isMine ? "-mine" : "")")
            }
            if canReact {
                Menu {
                    ForEach(PRReaction.all, id: \.0) { r in
                        Button { Task { await ui.react(app, commentId: commentId, kind: kind, content: r.0, mine: mine) } } label: {
                            if mine.contains(r.0) { Label(r.1, systemImage: "checkmark") } else { Text(r.1) }
                        }
                    }
                } label: {
                    Image(systemName: "face.smiling").font(.system(size: 11)).foregroundStyle(Color.cText3)
                }
                .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
            }
        }
    }
}

/// The comment field at the end of the feed, and the review composer when a verdict is chosen.
private struct PRCommentComposer: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        @Bindable var ui = PRDetailUI.shared
        VStack(alignment: .leading, spacing: 10) {
            if let event = ui.reviewEvent {
                VStack(alignment: .leading, spacing: 8) {
                    Text(event == "approve" ? "Approve" : event == "request_changes" ? "Request changes" : "Comment").font(.inter(12.5, .semibold)).foregroundStyle(Color.cText)
                    TextField(event == "approve" ? "Add a note (optional)" : "What should change?", text: $ui.reviewBody, axis: .vertical)
                        .textFieldStyle(.plain).font(.inter(13)).lineLimit(2...6)
                    HStack {
                        Button("Cancel") { ui.reviewEvent = nil }.buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                        Spacer()
                        Button { Task { await ui.submitReview(app, event: event, body: ui.reviewBody) } } label: {
                            Text("Submit review").font(.inter(12.5, .semibold)).foregroundStyle(.white)
                                .padding(.horizontal, 12).frame(height: 28).background(Color.cAccentFill, in: RoundedRectangle(cornerRadius: 6))
                        }
                        .buttonStyle(.plain)
                    }
                }
                .padding(12)
                .background(RoundedRectangle(cornerRadius: 10).fill(Color.cPanelRaised))
                .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Color.cAccent.opacity(0.6), lineWidth: 1))
                .accessibilityIdentifier("pr-review-composer")
            }
            HStack(alignment: .bottom, spacing: 8) {
                TextField("Leave a comment…", text: $ui.comment, axis: .vertical).textFieldStyle(.plain).font(.inter(13)).lineLimit(1...6)
                Button { Task { await ui.postComment(app, ui.comment) } } label: {
                    Image(systemName: "arrow.up.circle.fill").font(.system(size: 18)).foregroundStyle(ui.comment.isEmpty ? Color.cText3 : Color.cAccent)
                }
                .buttonStyle(.plain).disabled(ui.comment.trimmingCharacters(in: .whitespaces).isEmpty)
            }
            .padding(12)
            .background(RoundedRectangle(cornerRadius: 10).fill(Color.cPanelRaised))
            .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Color.cBorder, lineWidth: 1))
        }
    }
}

// MARK: - Stack

/// The stack this pull request sits in: order, my position, each one's state (REV-18).
private struct PRStackBar: View {
    @Environment(AppModel.self) private var app
    let stack: PRStack

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("Stack · \(stack.position + 1) of \(stack.items.count)").font(.inter(11.5, .medium)).foregroundStyle(Color.cText3)
            HStack(spacing: 6) {
                ForEach(Array(stack.items.enumerated()), id: \.element.number) { i, item in
                    if i > 0 { Image(systemName: "chevron.right").font(.system(size: 9, weight: .semibold)).foregroundStyle(Color.cText3) }
                    Button { if item.current != true { Task { await PRDetailUI.shared.openStackMember(item.number, app) } } } label: {
                        HStack(spacing: 5) {
                            Image(systemName: PRState.symbol(item.state)).font(.system(size: 10.5)).foregroundStyle(PRState.color(item.state))
                            Text("#\(item.number)").font(.inter(12, .semibold)).foregroundStyle(Color.cText)
                            if let c = item.checks { PRCheckGlyph(state: c).font(.system(size: 10)) }
                        }
                        .padding(.horizontal, 8).frame(height: 24)
                        .background(RoundedRectangle(cornerRadius: 6).fill(item.current == true ? Color.cSelected : Color.clear))
                        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(item.current == true ? Color.cAccent.opacity(0.6) : Color.cBorder, lineWidth: 1))
                    }
                    .buttonStyle(.plain).help(item.title)
                }
            }
        }
        .accessibilityIdentifier("pr-stack")
    }
}

// MARK: - Sidebar

private struct PRSidebar: View {
    @Environment(AppModel.self) private var app
    let d: PullRequestDetail

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            section("Reviewers") {
                let latest = latestReviews
                if latest.isEmpty && d.requestedReviewers.isEmpty { Text("No reviews yet").font(.inter(12.5)).foregroundStyle(Color.cText3) }
                ForEach(latest, id: \.0) { login, state in
                    HStack(spacing: 6) {
                        PRAvatar(login: login, size: 18)
                        Text(login).font(.inter(12.5)).foregroundStyle(Color.cText)
                        Spacer()
                        Text(state == "APPROVED" ? "Approved" : state == "CHANGES_REQUESTED" ? "Changes" : "Commented").font(.inter(11.5))
                            .foregroundStyle(state == "APPROVED" ? Color(hexString: "#2F9E6E") : state == "CHANGES_REQUESTED" ? Color(hexString: "#E5484D") : Color.cText3)
                    }
                }
                ForEach(d.requestedReviewers.filter { r in !latest.contains { $0.0 == r.login } }, id: \.login) { r in
                    HStack(spacing: 6) {
                        PRAvatar(login: r.login, size: 18)
                        Text(r.login).font(.inter(12.5)).foregroundStyle(Color.cText)
                        Spacer()
                        Text("Requested").font(.inter(11.5)).foregroundStyle(Color.cText3)
                    }
                }
            }
            section("Checks") {
                HStack(spacing: 6) { PRCheckGlyph(state: d.checks.state); Text(d.checks.summary).font(.inter(12.5)).foregroundStyle(Color.cText) }
                ForEach(d.checks.items, id: \.name) { c in
                    HStack(spacing: 6) {
                        PRCheckGlyph(state: c.state).font(.system(size: 11))
                        Text(c.name).font(.inter(12)).foregroundStyle(Color.cText2).lineLimit(1)
                        Spacer()
                        if c.required { Text("Required").font(.inter(10.5, .medium)).foregroundStyle(Color.cText3) }
                    }
                }
            }
            section("Labels", trailing: d.can.labels ? AnyView(labelsButton) : nil) {
                if d.labels.isEmpty { Text("No labels").font(.inter(12.5)).foregroundStyle(Color.cText3) }
                PRLabelFlow(labels: d.labels)
                if PRDetailUI.shared.labelsOpen { PRLabelEditor(d: d) }
            }
            if let r = d.risk { section("Risk") { PRRiskView(risk: r) } }
            if let s = d.stack {
                section("Stack") {
                    ForEach(s.items) { item in
                        Button { if item.current != true { Task { await PRDetailUI.shared.openStackMember(item.number, app) } } } label: {
                            HStack(spacing: 6) {
                                Image(systemName: PRState.symbol(item.state)).font(.system(size: 11)).foregroundStyle(PRState.color(item.state))
                                Text("#\(item.number)").font(.inter(12, .semibold)).foregroundStyle(Color.cText)
                                Text(item.title).font(.inter(12)).foregroundStyle(item.current == true ? Color.cText : Color.cText2).lineLimit(1)
                                Spacer(minLength: 4)
                                if let rv = item.review { Text(PRReviewText.decision(rv)).font(.inter(10.5)).foregroundStyle(Color.cText3).lineLimit(1) }
                                if let c = item.checks { PRCheckGlyph(state: c).font(.system(size: 10.5)) }
                            }
                            .padding(.vertical, 3).padding(.horizontal, 4)
                            .background(RoundedRectangle(cornerRadius: 5).fill(item.current == true ? Color.cSelected : Color.clear))
                        }
                        .buttonStyle(.plain)
                    }
                    Text(s.kind == "native" ? "GitHub stack · includes open pull requests below" : "Inferred from branches · each merges on its own").font(.inter(11)).foregroundStyle(Color.cText3)
                }
            }
            section("Details") {
                row("Branch", d.head.ref ?? "")
                row("Into", d.base.ref ?? "")
                row("GitHub", d.actingAs.mode == "user" ? "Acting as @\(d.actingAs.login ?? "you")" : "Read as the Tangent app")
            }
        }
        .accessibilityIdentifier("pr-sidebar")
    }

    /// Each reviewer's latest verdict, in the order they last reviewed.
    private var latestReviews: [(String, String)] {
        var out: [(String, String)] = []
        for e in d.activity where e.kind == "review" {
            out.removeAll { $0.0 == e.author.login }
            out.append((e.author.login, e.state ?? "COMMENTED"))
        }
        return out
    }

    private var labelsButton: some View {
        Button { PRDetailUI.shared.labelsOpen.toggle() } label: { Image(systemName: "plus").font(.system(size: 11, weight: .semibold)).foregroundStyle(Color.cText3) }
            .buttonStyle(.plain).help("Edit labels")
    }

    private func row(_ k: String, _ v: String) -> some View {
        HStack(alignment: .top, spacing: 8) {
            Text(k).font(.inter(12)).foregroundStyle(Color.cText3).frame(width: 52, alignment: .leading)
            Text(v).font(.inter(12)).foregroundStyle(Color.cText2).lineLimit(2)
        }
    }

    private func section<C: View>(_ title: String, trailing: AnyView? = nil, @ViewBuilder content: () -> C) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack { Text(title).font(.inter(12, .medium)).foregroundStyle(Color.cText3); Spacer(); trailing }
            content()
        }
    }
}

private struct PRLabelFlow: View {
    let labels: [PRLabel]
    var body: some View {
        // A simple wrap: rows of up to three.
        let rows = stride(from: 0, to: labels.count, by: 3).map { Array(labels[$0..<min($0 + 3, labels.count)]) }
        VStack(alignment: .leading, spacing: 5) {
            ForEach(rows.indices, id: \.self) { i in
                HStack(spacing: 5) { ForEach(rows[i]) { PRLabelChip(label: $0) } }
            }
        }
    }
}

struct PRLabelChip: View {
    let label: PRLabel
    var body: some View {
        HStack(spacing: 5) {
            Circle().fill(Color(hexString: "#" + (label.color ?? "8A8F98"))).frame(width: 8, height: 8)
            Text(label.name).font(.inter(11.5, .medium)).foregroundStyle(Color.cText)
        }
        .padding(.horizontal, 7).frame(height: 22)
        .overlay(Capsule().strokeBorder(Color.cBorder, lineWidth: 1))
    }
}

/// The label picker the sidebar's + opens: every repository label, applied ones checked.
private struct PRLabelEditor: View {
    @Environment(AppModel.self) private var app
    let d: PullRequestDetail
    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            ForEach(d.repoLabels) { l in
                let on = d.labels.contains { $0.name == l.name }
                Button { Task { await PRDetailUI.shared.toggleLabel(app, l.name) } } label: {
                    HStack(spacing: 6) {
                        Image(systemName: on ? "checkmark.square.fill" : "square").font(.system(size: 12)).foregroundStyle(on ? Color.cAccent : Color.cText3)
                        Circle().fill(Color(hexString: "#" + (l.color ?? "8A8F98"))).frame(width: 8, height: 8)
                        Text(l.name).font(.inter(12)).foregroundStyle(Color.cText)
                        Spacer()
                    }
                    .padding(.vertical, 3).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
        }
        .padding(8)
        .background(RoundedRectangle(cornerRadius: 8).fill(Color.cPanelRaised))
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
        .accessibilityIdentifier("pr-label-editor")
    }
}

/// The provider's risk rating: level, reasons, the areas highest first, who reported it (REV-33).
private struct PRRiskView: View {
    let risk: PRRisk

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 6) {
                PRRiskBars(level: risk.level)
                Text(risk.title).font(.inter(12.5, .semibold)).foregroundStyle(PRRiskBars.color(risk.level))
            }
            ForEach(risk.explanations, id: \.self) { Text($0).font(.inter(12)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true) }
            if !risk.areas.isEmpty {
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(Array(risk.areas.enumerated()), id: \.offset) { _, a in
                        HStack(spacing: 6) {
                            Rectangle().fill(Color.cBorder).frame(width: 1, height: 16)
                            PRRiskBars(level: a.level, small: true)
                            Text(a.name).font(.inter(12)).foregroundStyle(Color.cText).lineLimit(1)
                            Spacer()
                        }
                        .help(a.explanation ?? PRExtension.RiskScore.title(a.level))
                    }
                }
            }
            if let r = risk.reporter {
                Text("Reported by \(r.login)\(risk.updatedAt.map { " · \(PRTime.short($0))" } ?? "")").font(.inter(11)).foregroundStyle(Color.cText3)
            }
        }
        .accessibilityIdentifier("pr-risk")
    }
}

struct PRRiskBars: View {
    let level: Int
    var small = false

    static func color(_ level: Int) -> Color {
        switch level {
        case 1: Color(hexString: "#2F9E6E")
        case 2: Color(hexString: "#8A8F98")
        case 3: Color(hexString: "#D9822B")
        default: Color(hexString: "#E5484D")
        }
    }

    var body: some View {
        HStack(alignment: .bottom, spacing: 1.5) {
            ForEach(1...4, id: \.self) { i in
                RoundedRectangle(cornerRadius: 1).fill(i <= level ? Self.color(level) : Color.cBorder)
                    .frame(width: small ? 2.5 : 3, height: CGFloat(i) * (small ? 2 : 2.8) + 2)
            }
        }
        .accessibilityLabel(PRExtension.RiskScore.title(level))
    }
}

enum PRTime {
    static func short(_ iso: String) -> String {
        let f = ISO8601DateFormatter()
        guard let d = f.date(from: iso) else { return "" }
        let out = DateFormatter()
        out.locale = Locale(identifier: "en_US_POSIX")
        out.dateFormat = Calendar.current.isDate(d, equalTo: Date(), toGranularity: .year) ? "MMM d" : "MMM d, yyyy"
        return out.string(from: d)
    }
}

// MARK: - Changes

/// The comment box under a diff line (REV-10); the diff itself is `DiffViewer`.
struct PRLineComposer: View {
    @Environment(AppModel.self) private var app
    let row: PRDiffRow

    var body: some View {
        @Bindable var ui = PRDetailUI.shared
        VStack(alignment: .leading, spacing: 8) {
            Text("Comment on \(row.path):\(row.anchor?.line ?? 0)").font(.inter(12, .medium)).foregroundStyle(Color.cText2)
            TextField("Leave a comment on this line…", text: $ui.lineDraft, axis: .vertical).textFieldStyle(.plain).font(.inter(13)).lineLimit(1...6)
            if let e = ui.lineError {
                Text(e).font(.inter(12)).foregroundStyle(Color.red).fixedSize(horizontal: false, vertical: true).accessibilityIdentifier("pr-line-error")
            }
            HStack {
                Button("Cancel") { ui.lineComment = nil }.buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                Spacer()
                Button {
                    guard let a = row.anchor else { return }
                    Task { await ui.newThread(app, path: row.path, line: a.line, side: a.side, ui.lineDraft) }
                } label: {
                    Text("Comment").font(.inter(12.5, .semibold)).foregroundStyle(.white)
                        .padding(.horizontal, 12).frame(height: 28).background(Color.cAccentFill, in: RoundedRectangle(cornerRadius: 6))
                }
                .buttonStyle(.plain)
            }
        }
        .padding(12)
        .background(RoundedRectangle(cornerRadius: 10).fill(Color.cPanelRaised))
        .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Color.cAccent.opacity(0.6), lineWidth: 1))
        .accessibilityIdentifier("pr-line-composer")
    }
}

#if os(macOS)
private struct PullRequestTaskSheet: View {
    @Environment(AppModel.self) private var app
    @Environment(\.dismiss) private var dismiss
    let detail: PullRequestDetail
    @State private var task = PullRequestTask.review
    @State private var issueId: String?
    @State private var query = ""
    @State private var instructions = ""
    @State private var problem: String?
    @State private var busy = false

    private var matches: [Issue] {
        let ws = app.workspace
        if !query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            return ws.search(query, limit: 8).filter { $0.archivedAt == nil }
        }
        var ids = Set(ws.attachments.values.filter { PRRef(attachment: $0) == detail.ref }.map(\.issueId))
        for word in detail.title.split(whereSeparator: { !$0.isLetter && !$0.isNumber && $0 != "-" }) where word.contains("-") {
            if let issue = ws.issue(forKey: String(word)) { ids.insert(issue.id) }
        }
        return ids.sorted().compactMap { ws.issues[$0] }.filter { $0.archivedAt == nil }
    }

    private func issueRow(_ issue: Issue) -> some View {
        HStack(spacing: 8) {
            Text(app.workspace.identifier(issue)).foregroundStyle(Color.cText3)
            Text(issue.title).foregroundStyle(Color.cText).lineLimit(1)
            Spacer(minLength: 4)
        }.font(.inter(13)).frame(height: 25).contentShape(Rectangle())
    }

    @ViewBuilder private var destination: some View {
        Text("Follow progress on").font(.inter(12, .medium)).foregroundStyle(Color.cText2)
        if let issueId, let issue = app.workspace.issues[issueId] {
            HStack {
                issueRow(issue)
                Button("Change") { self.issueId = nil; problem = nil }
                    .buttonStyle(.plain).font(.inter(12)).foregroundStyle(Color.cAccent)
            }
        } else {
            TextField("Search issues by title or ID", text: $query).textFieldStyle(.roundedBorder)
            let results = matches
            if results.isEmpty {
                Text(query.isEmpty ? "Choose an issue to share the session with its viewers." : "No matching issues. Try another title or ID.")
                    .font(.inter(12)).foregroundStyle(Color.cText3)
            } else {
                ScrollView {
                    VStack(spacing: 1) {
                        ForEach(results) { issue in
                            Button { issueId = issue.id; problem = nil } label: { issueRow(issue) }
                                .buttonStyle(.plain).pointTarget("review|issue|" + app.workspace.identifier(issue))
                        }
                    }
                }.frame(height: min(104, CGFloat(results.count) * 26))
            }
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Delegate to Tangent Code").font(.inter(18, .semibold))
            HStack(spacing: 7) {
                Image(systemName: "arrow.triangle.pull")
                Text(detail.ref.description).lineLimit(1)
                Text(detail.head.ref ?? "").lineLimit(1).truncationMode(.middle)
                Text(String((detail.head.sha ?? "").prefix(8))).monospaced()
            }.font(.inter(12)).foregroundStyle(Color.cText2)
            Divider()
            VStack(alignment: .leading, spacing: 2) {
                ForEach(PullRequestTask.allCases, id: \.self) { choice in
                    Button { task = choice; problem = nil } label: {
                        HStack(spacing: 9) {
                            Image(systemName: task == choice ? "largecircle.fill.circle" : "circle")
                                .foregroundStyle(task == choice ? Color.cAccent : Color.cText3)
                            Text(choice.title).font(.inter(13))
                            Spacer()
                        }.frame(height: 25).contentShape(Rectangle())
                    }.buttonStyle(.plain).accessibilityAddTraits(task == choice ? .isSelected : [])
                        .pointTarget("review|task|" + choice.rawValue)
                }
            }
            if task != .rebase {
                TextField("Additional instructions (optional)", text: $instructions, axis: .vertical)
                    .lineLimit(2...5).textFieldStyle(.roundedBorder)
            }
            destination
            CodingSigningRow(rebase: task == .rebase) {
                dismiss()
                PRDetailUI.shared.close()
            }
            Text(task == .rebase
                 ? "GitHub will rebase this branch onto \(detail.base.ref ?? "its base"). Commit IDs can change. No model or test run is involved."
                 : "Your model receives the issue, selected source files and relevant feedback. Passing changes go directly to this branch using your GitHub account.")
                .font(.inter(12)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
            if let problem {
                Text(problem).font(.inter(12)).foregroundStyle(Color.red).fixedSize(horizontal: false, vertical: true)
            }
            Divider()
            HStack {
                if busy { ProgressView().controlSize(.small) }
                Spacer()
                BarButton(title: "Cancel") { dismiss() }.keyboardShortcut(.cancelAction)
                BarButton(title: task == .rebase ? "Rebase branch" : "Start task", prominent: true) {
                    Task { await start() }
                }.disabled(issueId.flatMap { app.workspace.issues[$0] } == nil)
                    .pointTarget("review|task|submit")
            }
        }.padding(22).frame(width: 454).disabled(busy).interactiveDismissDisabled(busy)
    }

    private func start() async {
        guard !busy, let issueId, let server = app.sync.config else { return }
        busy = true
        defer { busy = false }
        do {
            let session = try await task.start(server, issue: issueId, detail: detail, instructions: instructions)
            guard app.sync.config == server, PRDetailUI.shared.ref == detail.ref else { return }
            dismiss()
            PRDetailUI.shared.close()
            app.open(issueId)
            AgentSessionsUI.shared.expanded.insert(session)
            AgentSessionsUI.shared.scrollTarget = session
        } catch {
            problem = (error as? Membership.Failure)?.message ?? "Couldn’t confirm the task. Check the issue before trying again."
        }
    }
}
#endif
