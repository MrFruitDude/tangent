import SwiftUI
import TangentKit

/// The pull request view (REV-08 … REV-34): opened from a pull request attachment (or by its
/// address), it reads the pull request from GitHub through the server (`pr_detail.rs`) and acts
/// on it there: comments, inline threads, reactions, review verdicts, merging (with the bypass
/// confirm), GitHub labels and stack navigation. It covers the content panel until closed (Esc
/// or the back button). What was read stays in memory (`PRDetailCache`), so a pull request seen
/// before, or pointed at in the list, shows at once and is read again behind it. Nothing is
/// written to disk.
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
    /// The title and branches folded to one line, once the page scrolls.
    var folded = false
    /// Which parts of the summary I opened or closed, by name.
    var sections: [String: Bool] = [:]
    /// The comments shown, and their order.
    var newestFirst = true
    var showBots = true
    var showResolved = true
    var allComments = false
    /// `overview`, `timeline`, `guide` or `changes` (the diff, where a click on a line opens a thread).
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

    /// For links in the page's text, which have no app at hand.
    @ObservationIgnored private weak var app: AppModel?
    @ObservationIgnored private var reads = 0

    /// A link to another pull request in this one's text; back comes here again.
    func follow(_ ref: PRRef) {
        guard let app, let cur = self.ref, ref != cur else { return }
        trail.append(cur)
        Task { await open(ref, app, keepTrail: true) }
    }

    func open(_ ref: PRRef, _ app: AppModel, keepTrail: Bool = false) async {
        self.app = app
        if !keepTrail { trail = [] }
        if self.ref != ref {
            detail = app.sync.config.flatMap { PRDetailCache.shared.detail(ref, $0) }
            folded = false; sections = [:]; allComments = false; comment = ""; replies = [:]; reviewEvent = nil; reviewBody = ""; bypassUnmet = nil; pickedMethod = nil; labelsOpen = false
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

    /// Reads the pull request again. A page with nothing to show gets its first part as soon as
    /// GitHub gives it, while the rest is on its way.
    func reload(_ app: AppModel) async {
        guard let ref, let c = app.sync.config else { return }
        reads += 1
        let read = reads
        loading = true
        needsGitHub = false
        if detail == nil {
            status = nil
            Task {
                guard let first = try? await PRActions.fetch(c, ref, summary: true), self.ref == ref, app.sync.config == c, detail == nil else { return }
                status = nil; needsGitHub = false
                detail = first
            }
        }
        defer { if read == reads { loading = false } }
        do {
            let loaded = try await PRDetailCache.shared.read(ref, c)
            // An answer that a later read overtook is older than what shows.
            guard self.ref == ref, app.sync.config == c, read == reads else { return }
            if detail != loaded { detail = loaded }
        } catch {
            guard self.ref == ref, app.sync.config == c, read == reads else { return }
            let f = error as? Membership.Failure
            needsGitHub = ["github_not_connected", "github_sign_in"].contains(f?.code ?? "")
            status = f?.message ?? "Your Tangent server didn’t answer. Check your connection, then try again."
        }
    }

    /// Reads the diff before the Code tab is clicked.
    func prefetchDiff(_ app: AppModel) async {
        guard let ref, diffRows.isEmpty, !readingDiff.contains(ref) else { return }
        await loadDiff(app)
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
    @ObservationIgnored private var readingDiff: Set<PRRef> = []
    func loadDiff(_ app: AppModel) async {
        guard let ref, let c = app.sync.config else { return }
        readingDiff.insert(ref)
        defer { readingDiff.remove(ref) }
        do {
            // The server's rows say which lines take a comment; older servers send only the diff.
            let rows = try await GitHubAppState.diffRows(c, repo: ref.repo, number: ref.number)
            guard self.ref == ref else { return }
            diffRows = rows
            diffStatus = nil
        } catch {
            guard self.ref == ref else { return }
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

/// Pull requests read in this run of the app, in memory only: the last 40, for each server and
/// account. A row the pointer rests on and the first rows of the list are read ahead, a few at a
/// time, so most open with everything there.
@MainActor
final class PRDetailCache {
    static let shared = PRDetailCache()
    private struct Key: Hashable { var server: URL, token: String, ref: PRRef }
    private struct Kept { var detail: PullRequestDetail, at: Date }
    private static let limit = 40, readsAtOnce = 2

    private var kept: [Key: Kept] = [:]
    private var reading: [Key: Task<PullRequestDetail, Error>] = [:]
    private var ahead: [(PRRef, ServerConfig)] = []
    private var readingAhead = 0

    private func key(_ ref: PRRef, _ c: ServerConfig) -> Key { Key(server: c.url, token: c.token, ref: ref) }

    func detail(_ ref: PRRef, _ c: ServerConfig) -> PullRequestDetail? { kept[key(ref, c)]?.detail }

    /// GitHub's answer now. Whoever asks while it is being read ahead gets that same answer.
    func read(_ ref: PRRef, _ c: ServerConfig) async throws -> PullRequestDetail {
        let k = key(ref, c)
        if let t = reading[k], kept[k] == nil { return try await t.value }
        let t = Task { try await PRActions.fetch(c, ref) }
        reading[k] = t
        defer { if reading[k] == t { reading[k] = nil } }
        let d = try await t.value
        kept[k] = Kept(detail: d, at: Date())
        if kept.count > Self.limit, let oldest = kept.min(by: { $0.value.at < $1.value.at })?.key { kept[oldest] = nil }
        return d
    }

    /// Reads it if it was never read, or changed on GitHub since.
    func readAhead(_ ref: PRRef, changed: Date?, _ c: ServerConfig, first: Bool = false) {
        let k = key(ref, c)
        if let have = kept[k], changed.map({ $0 <= have.at }) ?? true { return }
        guard reading[k] == nil else { return }
        ahead.removeAll { $0.0 == ref }
        if first { ahead.insert((ref, c), at: 0) } else { ahead.append((ref, c)) }
        next()
    }

    private func next() {
        guard readingAhead < Self.readsAtOnce, !ahead.isEmpty else { return }
        let (ref, c) = ahead.removeFirst()
        readingAhead += 1
        Task {
            do { _ = try await read(ref, c) } catch { ahead = [] }  // GitHub is refusing or away: don't insist
            readingAhead -= 1
            next()
        }
        next()
    }

    func releaseMemory() { kept = [:]; ahead = [] }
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

/// A GitHub person: their picture, or a monogram on a colour from their login until it is here.
struct PRAvatar: View {
    let login: String
    var size: CGFloat = 20
    /// Their picture's address as GitHub sent it; only GitHub's own host is asked.
    var url: String?
    @State private var loads = 0

    var body: some View {
        let _ = loads
        let source = url.flatMap { u in u.hasPrefix("https://avatars.githubusercontent.com/") ? u + (u.contains("?") ? "&" : "?") + "s=80" : nil }
        Group {
            if let source, let image = MediaCache.shared.image(source) {
                #if os(macOS)
                Image(nsImage: image).resizable().aspectRatio(contentMode: .fill)
                #else
                Image(uiImage: image).resizable().aspectRatio(contentMode: .fill)
                #endif
            } else {
                // Tangent's palette, never a vendor's colour.
                Circle().fill(Color(hexString: TangentPalette.person(login)))
                    .overlay(Text(login.prefix(1).uppercased()).font(.inter(size * 0.48, .semibold)).foregroundStyle(.white))
            }
        }
        .frame(width: size, height: size).clipShape(Circle())
        .onReceive(NotificationCenter.default.publisher(for: MediaCache.didLoad)) { n in if let source, n.object as? String == source { loads += 1 } }
    }
}

// MARK: - Merge

/// Checks, what stands in the way, and the merge button with the bypass confirm (REV-12) and
/// my merge method (REV-13).
struct PRMergeBox: View {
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

    static func color(_ d: String) -> Color {
        switch d {
        case "APPROVED": PRLook.good
        case "CHANGES_REQUESTED": PRLook.bad
        case "REVIEW_REQUIRED": PRLook.waiting
        default: Color.cText2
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

/// A thread on a line of code: the file and line, the last lines of the hunk, the comments with
/// their reactions, and a reply field (REV-10).
struct PRThreadCard: View {
    @Environment(AppModel.self) private var app
    let thread: PRThread
    let canReact: Bool
    /// A resolved thread shows its first line until it is opened.
    @State private var opened = false

    var body: some View {
        let ui = PRDetailUI.shared
        let folded = thread.resolved == true && !opened
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 6) {
                Image(systemName: "doc.text").font(.system(size: 11)).foregroundStyle(Color.cText3)
                Text("\(thread.path)\(thread.line.map { ":\($0)" } ?? "")").font(.system(size: 11.5, design: .monospaced)).foregroundStyle(Color.cText2)
                if folded, let c = thread.comments.first { Text("\(c.author.name): \(GitHubInline.plain(c.parsed.text))").font(.inter(12)).foregroundStyle(Color.cText3) }
                Spacer(minLength: 8)
                if thread.outdated { Text("Outdated").font(.inter(11.5)).foregroundStyle(Color.cText3).fixedSize() }
                if thread.resolved == true {
                    Label("Resolved", systemImage: "checkmark.circle").font(.inter(11.5, .medium)).foregroundStyle(PRLook.good).fixedSize()
                    Image(systemName: "chevron.down").font(.system(size: 9, weight: .semibold)).foregroundStyle(Color.cText3).rotationEffect(.degrees(folded ? 0 : 180))
                }
            }
            .lineLimit(1).padding(.horizontal, 10).frame(height: 32).background(Color.cHover.opacity(0.6)).contentShape(Rectangle())
            .onTapGesture { if thread.resolved == true { opened.toggle() } }
            if !folded { conversation(ui) }
        }
        .background(RoundedRectangle(cornerRadius: 9).fill(Color.cPanel))
        .clipShape(RoundedRectangle(cornerRadius: 9))
        .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
        .accessibilityElement(children: .contain).accessibilityIdentifier("pr-thread-\(thread.id)")
    }

    @ViewBuilder private func conversation(_ ui: PRDetailUI) -> some View {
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
                            PRAvatar(login: c.author.login, size: 18, url: c.author.avatarUrl)
                            Text(c.author.name).font(.inter(12.5, .semibold)).foregroundStyle(Color.cText)
                            if let t = c.createdAt.flatMap(PRTime.ago) { Text(t).font(.inter(11.5)).foregroundStyle(Color.cText3) }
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
            .padding(12)
    }
}

/// Reaction chips (tap one to add it, or to remove it when it's mine) and the emoji picker.
struct PRReactions: View {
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
struct PRCommentComposer: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        @Bindable var ui = PRDetailUI.shared
        VStack(alignment: .leading, spacing: 10) {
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
struct PRLabelEditor: View {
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
        .accessibilityIdentifier("pr-label-editor")
    }
}

/// The provider's risk rating: level, reasons, the areas highest first, who reported it (REV-33).
struct PRRiskView: View {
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
    /// "3 hours ago", from GitHub's time.
    static func ago(_ iso: String) -> String? { try? DateText.relative(Date(iso, strategy: .iso8601)) }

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
struct PullRequestTaskSheet: View {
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
