import SwiftUI
import TangentKit
#if os(macOS)
import AppKit
#endif

/// The Tangent agent on the client: the ⌘J chat with live progress and queued follow-ups (AI-02,
/// AI-60). On a Mac it runs on the person's own subscription (macOS/LocalAgentCenter.swift); with
/// an API key it also runs on the server (`server/src/agent/`). Also here: sending a selection as context (AI-62), the
/// inline `@Tangent` answer in comments and descriptions (AI-05), and what holds for the whole
/// workspace in Settings › Tangent Agent (AI-01 off-switch, MEM-16, AI-11..13).
///
/// One model drives every surface, so the keyboard, menus, buttons and automation run the same
/// calls.
@MainActor @Observable
final class AgentChatModel {
    static let shared = AgentChatModel()

    /// Everything that belongs to the signed-in person (TangentKit `AgentChatState`).
    var state = AgentChatState()
    var open: Bool { get { state.open } set { state.open = newValue } }
    var maximized: Bool { get { state.maximized } set { state.maximized = newValue } }
    var showHistory: Bool { get { state.showHistory } set { state.showHistory = newValue } }
    var chats: [AgentChat] { get { state.chats } set { state.chats = newValue } }
    /// The chat on screen; nil for a new one.
    var chat: AgentChat? { get { state.chat } set { state.chat = newValue } }
    var messages: [AgentMessage] { get { state.messages } set { state.messages = newValue } }
    var draft: String { get { state.draft } set { state.draft = newValue } }
    /// Text sent along as context with the next message (AI-62).
    var selection: String? { get { state.selection } set { state.selection = newValue } }
    var error: String? { get { state.error } set { state.error = newValue } }
    var sending: Bool { get { state.sending } set { state.sending = newValue } }
    var settings: AgentSettings { get { state.settings } set { state.settings = newValue } }
    var settingsLoaded: Bool { get { state.settingsLoaded } set { state.settingsLoaded = newValue } }
    var inlineError: String? { get { state.inlineError } set { state.inlineError = newValue } }
    /// Bumped to move keyboard focus into the composer.
    var focusRequest = 0
    /// Editors (by object) waiting for an inline answer.
    var inlineBusy: Set<ObjectIdentifier> = []
    /// The project composer (AgentChatTabs.swift): the draft as last saved, and an autosave on its way.
    @ObservationIgnored var savedDraft: AgentProjectDraft?
    @ObservationIgnored var draftSave: Task<Void, Never>?
    var draftSaving = false
    /// A skill being written or edited by hand (Settings, AgentChatTabs.swift).
    var skillForm: AgentSkillForm?
    /// The page on screen goes along with questions (the composer's page button).
    var attachPage = false
    /// This new chat needs the server's agent: only that one can import documents.
    var needsServer = false
    #if os(macOS)
    /// Files that go along with the next question, and the panel's open menu (AgentPanel.swift).
    var files: [AgentPanelFile] = []
    var menu: AgentPanelMenu?
    #endif

    @ObservationIgnored private var stream: Task<Void, Never>?
    @ObservationIgnored private var streamKey: String?

    /// Switching account or signing out (`AppModel.resetAccountState`): the previous person's
    /// transcript, chats, draft, selection and settings go, the live stream closes, and answers
    /// still on their way for that account are dropped.
    func resetForAccount() {
        stream?.cancel()
        stream = nil
        streamKey = nil
        draftSave?.cancel()
        savedDraft = nil
        state.resetForAccount()
        inlineBusy = []
        skillForm = nil
        attachPage = false
        needsServer = false
        #if os(macOS)
        files = []
        menu = nil
        LocalAgentCenter.shared.reset()
        #endif
    }

    var working: Bool { chat?.working ?? false }

    // MARK: Opening

    /// ⌘J: with text selected, open the chat with it as context; otherwise open or close.
    func toggle(_ app: AppModel, selection: String? = nil) {
        if let s = AgentRules.selectionContext(selection) {
            self.selection = s
            open = true
        } else {
            open.toggle()
        }
        if open {
            showHistory = false
            state.ensureTab()
            focusRequest += 1
            Task { await prepare(app) }
        }
    }

    /// Out of the way, with the chat kept.
    func close() {
        open = false
        maximized = false
        #if os(macOS)
        menu = nil
        #endif
    }

    /// The panel's ✕: done with this chat. It stays in the history.
    func dismiss() {
        close()
        if chat != nil { newChat() }
    }

    var importingStep: Int?

    func startImport(_ app: AppModel, source: DocumentImportSource? = nil) {
        open = true
        newChat()
        needsServer = true
        selection = nil
        draft = source.map { "Import into My documents from \($0.title): " } ?? "Import into My documents from "
        Task { await prepare(app) }
    }

    @discardableResult
    func confirmImport(_ message: AgentMessage, _ app: AppModel) async -> Bool {
        guard importingStep == nil, let plan = message.meta?.documentImport, !plan.complete, chat?.id == message.chatId else { return false }
        importingStep = message.id
        defer { importingStep = nil }
        return await run(app, "Couldn't import documents") { c in
            let updated = try await AgentAPI.confirmImport(c, message: message, offset: plan.offset)
            return { s in
                if s.chat?.id == updated.chatId, let i = s.messages.firstIndex(where: { $0.id == updated.id }) {
                    s.messages[i] = updated
                }
            }
        }
    }

    /// Load settings and the chat list, and listen for live events.
    func prepare(_ app: AppModel) async {
        connectStream(app)
        await loadSettings(app)
        await loadChats(app)
        await loadSkills(app)
        await loadDraftForTab(app)
        if let id = chat?.id { await markRead(id, app) }
    }

    /// Calls the server; `body` returns the change to make with its answer, which is applied
    /// only if the account is still the one the request was made for.
    private func run(_ app: AppModel, _ what: String, _ body: (ServerConfig) async throws -> ((inout AgentChatState) -> Void)?) async -> Bool {
        guard let config = app.sync.config else { error = "\(what): not connected to a server"; return false }
        let epoch = state.epoch
        do {
            let change = try await body(config)
            return state.apply(epoch: epoch) { s in change?(&s); s.error = nil }
        } catch {
            let message = "\(what): \((error as? Membership.Failure)?.message ?? error.localizedDescription)"
            state.apply(epoch: epoch) { $0.error = message }
            return false
        }
    }

    private(set) var savingCode = false

    @discardableResult
    func setCode(_ value: CodeIntelligence, _ app: AppModel) async -> Bool {
        guard settings.canManage, !savingCode, let connected = settings.codeRepositories else { return false }
        savingCode = true
        defer { savingCode = false }
        return await run(app, "Couldn’t update Code Intelligence") { c in
            let s = try await AgentAPI.putSettings(c, value.request(for: connected))
            return { $0.settings = s }
        }
    }

    func loadSettings(_ app: AppModel) async {
        _ = await run(app, "Couldn't load agent settings") { c in
            let s = try await AgentAPI.settings(c)
            return { $0.settings = s; $0.settingsLoaded = true }
        }
    }

    func loadChats(_ app: AppModel) async {
        let baseline = AgentUnreadBaseline.baseline()
        _ = await run(app, "Couldn't load chats") { c in
            let list = try await AgentAPI.chats(c)
            // Unpublished project drafts for history's Drafts section; none from an older server.
            let drafts = (try? await AgentAPI.projectDrafts(c)) ?? []
            return { $0.chats = list; $0.projectDrafts = drafts; $0.unreadBaseline = baseline; $0.refreshTabTitles() }
        }
        #if os(macOS)
        addLocalChats(app)
        #endif
        await markPreUpgradeChatsRead(app, baseline: baseline)
    }

    /// Chats from before unread marks (server `last_read_id` 0) are read: tell the server once, so
    /// other devices agree.
    private func markPreUpgradeChatsRead(_ app: AppModel, baseline: Date) async {
        guard let c = app.sync.config else { return }
        for id in AgentUnreadBaseline.staleUnread(chats, baseline: baseline) where !LocalAgentChat.isLocal(id) {
            if (try? await AgentAPI.markRead(c, chat: id)) != nil, let i = chats.firstIndex(where: { $0.id == id }) { chats[i].unread = false }
        }
    }

    /// New chat: a tab of its own (AI-03).
    func newChat() {
        state.newTab()
        chat = nil
        messages = []
        draft = ""
        state.projectDraft = nil
        savedDraft = nil
        showHistory = false
        error = nil
        attachPage = false
        needsServer = false
        #if os(macOS)
        files = []
        menu = nil
        #endif
        focusRequest += 1
    }

    func openChat(_ id: String, _ app: AppModel) async {
        #if os(macOS)
        if LocalAgentChat.isLocal(id) { openLocalChat(id, app); return }
        #endif
        _ = await run(app, "Couldn't open the chat") { c in
            let full = try await AgentAPI.chat(c, id: id)
            let listed = state.chats.first { $0.id == id }
            return { s in
                s.chat = full; s.messages = full.messages ?? []
                s.showChat(id: full.id, title: full.title, projectDraftId: listed?.projectDraftId)
            }
        }
        showHistory = false
        focusRequest += 1
        await loadDraftForTab(app)
        await markRead(id, app)
    }

    private func reload(_ app: AppModel) async {
        guard let id = chat?.id, !LocalAgentChat.isLocal(id) else { return }
        _ = await run(app, "Couldn't refresh the chat") { c in
            let full = try await AgentAPI.chat(c, id: id)
            return { s in if s.chat?.id == full.id { s.chat = full; s.messages = full.messages ?? [] } }
        }
    }

    // MARK: Sending

    /// What the server's agent can be pointed at: the page on screen, when it is one thing.
    func context(_ app: AppModel) -> (kind: String, id: String)? {
        if let d = state.currentTab?.projectDraftId { return ("project_draft", d) }
        if let i = app.openIssueId { return ("issue", i) }
        switch app.destination {
        case .project(let id): return ("project", id)
        case .initiative(let id): return ("initiative", id)
        case .document(let id): return ("document", id)
        default: return nil
        }
    }

    /// Send the composer's text: start a chat, send now, or queue it behind the running turn.
    @discardableResult
    func send(_ app: AppModel, text: String? = nil) async -> Bool {
        let message = (text ?? draft).trimmingCharacters(in: .whitespacesAndNewlines)
        guard !message.isEmpty, !sending else { return false }
        #if os(macOS)
        if case .local(let kind)? = engine { return sendLocal(message, kind, app) }
        guard let outgoing = withFiles(message) else { return false }
        #else
        let outgoing = message
        #endif
        var body: [String: Any] = ["message": outgoing]
        if let ctx = context(app), attachPage || ctx.kind == "project_draft", let c = AgentRules.contextBody(kind: ctx.kind, id: ctx.id) { body["context"] = c }
        if let s = selection { body["selection"] = s }
        sending = true; defer { sending = false }
        connectStream(app)
        let ok = await run(app, "Couldn't send") { c in
            if let id = chat?.id {
                let (m, queued) = try await AgentAPI.send(c, chat: id, AgentAPI.json(body))
                return { s in
                    s.messages = AgentRules.merge(m, into: s.messages)
                    if !queued { s.chat?.status = "working" }
                }
            } else {
                let started = try await AgentAPI.start(c, AgentAPI.json(body))
                return { $0.chat = started; $0.messages = started.messages ?? []; $0.chatStarted(id: started.id, title: started.title) }
            }
        }
        if ok {
            draft = ""
            selection = nil
            #if os(macOS)
            files = []
            #endif
            await loadChats(app)
        }
        return ok
    }

    func stop(_ app: AppModel) async {
        guard let id = chat?.id else { return }
        #if os(macOS)
        if LocalAgentChat.isLocal(id) { LocalAgentCenter.shared.stop(id, app); return }
        #endif
        _ = await run(app, "Couldn't stop") { c in try await AgentAPI.stop(c, chat: id); return nil }
    }

    func delete(_ id: String, _ app: AppModel) async {
        #if os(macOS)
        if LocalAgentChat.isLocal(id) {
            LocalAgentCenter.shared.delete(id)
            if chat?.id == id { newChat() }
            await loadChats(app)
            return
        }
        #endif
        _ = await run(app, "Couldn't delete the chat") { c in try await AgentAPI.delete(c, chat: id); return nil }
        if chat?.id == id { newChat() }
        await loadChats(app)
    }

    // MARK: Live events

    private func connectStream(_ app: AppModel) {
        guard let config = app.sync.config else { return }
        let key = config.url.absoluteString + "|" + config.token
        if streamKey == key, stream != nil { return }
        stream?.cancel()
        streamKey = key
        stream = Task { [weak self] in
            while !Task.isCancelled {
                guard let url = AgentAPI.streamURL(config) else { return }
                let task = URLSession.shared.webSocketTask(with: url)
                task.resume()
                while !Task.isCancelled {
                    guard let msg = try? await task.receive() else { break }
                    let data: Data
                    switch msg {
                    case .string(let s): data = Data(s.utf8)
                    case .data(let d): data = d
                    @unknown default: continue
                    }
                    if let event = AgentEvent.parse(data) { await self?.handle(event, app) }
                }
                task.cancel(with: .goingAway, reason: nil)
                try? await Task.sleep(nanoseconds: 2_000_000_000)
            }
        }
    }

    func handle(_ event: AgentEvent, _ app: AppModel) async {
        switch event {
        case .ready: await reload(app)
        case .message(let m):
            if m.chatId == chat?.id { messages = AgentRules.merge(m, into: messages) }
        case .status(let id, let status):
            if id == chat?.id { chat?.status = status }
            if let i = chats.firstIndex(where: { $0.id == id }) { chats[i].status = status }
            // The chat on screen is read as its answer lands; others light up their tab.
            if status == "idle", id == chat?.id, open { await markRead(id, app) }
            if status == "idle" { await loadChats(app) }
        case .draft(let d): draftChanged(d)
        case .delivered(let id):
            if id == chat?.id { await reload(app) }
        case .resync: await reload(app)
        }
    }

    // MARK: Inline (AI-05)

    /// Answer the `@Tangent` request in an editor and put the result in its place.
    @discardableResult
    func answerMention(in controller: MarkdownEditorController, _ app: AppModel) async -> Bool {
        let text = controller.text
        guard AgentRules.mention(in: text) != nil else { return false }
        let key = ObjectIdentifier(controller)
        inlineBusy.insert(key); defer { inlineBusy.remove(key) }
        let field = (controller.name ?? "").contains("description") ? "description" : "comment"
        let ctx = context(app)
        var answer: AgentInlineAnswer?
        guard let config = app.sync.config else { inlineError = "Not connected to a server"; return false }
        do { answer = try await AgentAPI.inline(config, text: text, kind: ctx?.kind, id: ctx?.id, field: field); inlineError = nil }
        catch { inlineError = (error as? Membership.Failure)?.message ?? error.localizedDescription; return false }
        guard let answer, let view = controller.view, let done = AgentRules.applyAnswer(answer.text, to: view.markdown) else { return false }
        view.applyEdit(MarkdownEdit(done.text, NSRange(location: done.caret, length: 0)))
        if !view.hasFocus { controller.commit?() }
        return true
    }

    // MARK: Settings

    @discardableResult
    func setSwitch(_ key: String, _ on: Bool, _ app: AppModel) async -> Bool {
        await run(app, "Couldn't change the setting") { c in
            let s = try await AgentAPI.putSettings(c, AgentAPI.json([key: on]))
            return { $0.settings = s }
        }
    }

    @discardableResult
    func saveGuidance(workspace: Bool, _ text: String, _ app: AppModel) async -> Bool {
        await run(app, "Couldn't save the guidance") { c in
            let s = try await AgentAPI.setGuidance(c, workspace: workspace, text)
            return { $0.settings = s }
        }
    }
}

// MARK: - Transcript (the panel itself is macOS/AgentPanel.swift)

/// One exchange: the question, the agent's steps as it works, then its answer.
struct AgentTurnView: View {
    let turn: AgentRules.Turn
    let live: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            ForEach(turn.asks) { ask in
                HStack {
                    Spacer(minLength: 40)
                    VStack(alignment: .trailing, spacing: 6) {
                        if let sel = ask.meta?.selection {
                            Text(sel).font(.inter(11.5)).foregroundStyle(Color.cText3).lineLimit(2)
                                .padding(.leading, 8)
                                .overlay(alignment: .leading) { Rectangle().fill(Color.cBorderStrong).frame(width: 2) }
                        }
                        Text(ask.content).font(.inter(13.5)).foregroundStyle(Color.cText).textSelection(.enabled)
                            .fixedSize(horizontal: false, vertical: true)
                        if ask.queued {
                            Text("Queued").font(.inter(10.5, .medium)).foregroundStyle(Color.cText3)
                        }
                    }
                    .padding(.horizontal, 12).padding(.vertical, 8)
                    .background(Color.cHover, in: RoundedRectangle(cornerRadius: 10))
                    .opacity(ask.queued ? 0.7 : 1)
                }
            }
            if !turn.steps.isEmpty {
                VStack(alignment: .leading, spacing: 5) {
                    ForEach(turn.steps) { step in
                        if let plan = step.meta?.documentImport {
                            AgentImportCard(message: step, plan: plan)
                        } else {
                            switch step.meta?.tool {
                            case "thinking": AgentThoughtRow(step: step)
                            case "note": MarkdownEditor(text: .constant(step.content), placeholder: "", size: 13.5, editable: false).padding(.vertical, 4)
                            default: AgentStepRow(step: step)
                            }
                            if step.meta?.tool == "import_documents", step.meta?.state == "failed" {
                                ImportConnectorButton()
                            }
                        }
                    }
                }
                .padding(.leading, 2)
            }
            if let a = turn.answer {
                if a.role == "error" {
                    HStack(alignment: .top, spacing: 6) {
                        Image(systemName: "exclamationmark.circle").font(.system(size: 12)).foregroundStyle(Color.red)
                        Text(a.content).font(.inter(13)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
                    }
                } else {
                    MarkdownEditor(text: .constant(a.content), placeholder: "", size: 13.5, editable: false)
                }
            } else if live, !(turn.asks.first?.queued ?? false), turn.steps.allSatisfy({ $0.meta?.state != "running" }) {
                HStack(spacing: 6) {
                    ProgressView().controlSize(.mini)
                    Text("Thinking…").font(.inter(12.5)).foregroundStyle(Color.cText3)
                }
            }
        }
    }
}

/// What the agent thought, folded away: it can be long, and the answer is what matters.
struct AgentThoughtRow: View {
    let step: AgentMessage
    @State private var open = false

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Button { withAnimation(.easeOut(duration: 0.12)) { open.toggle() } } label: {
                HStack(spacing: 5) {
                    Text(step.meta?.state == "running" ? "Thinking…" : "Thought").font(.inter(12.5))
                    Glyph(name: open ? "chevron-down" : "chevron-right", size: 11)
                }
                .foregroundStyle(Color.cText3).contentShape(Rectangle())
            }
            .buttonStyle(.plain).accessibilityHint(open ? "Hides what it thought" : "Shows what it thought")
            if open {
                Text(step.content).font(.inter(12.5)).foregroundStyle(Color.cText3).textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
                    .padding(.leading, 10)
                    .overlay(alignment: .leading) { Rectangle().fill(Color.cBorder).frame(width: 2) }
            }
        }
    }
}

/// A progress line: what the agent did (or is doing) and how it went.
struct AgentStepRow: View {
    let step: AgentMessage

    var body: some View {
        HStack(spacing: 7) {
            Group {
                switch step.meta?.state {
                case "running": ProgressView().controlSize(.mini).frame(width: 12, height: 12)
                case "failed": Image(systemName: "xmark.circle").foregroundStyle(Color.cText3)
                default: Image(systemName: "checkmark.circle").foregroundStyle(Color.cText3)
                }
            }
            .font(.system(size: 11)).frame(width: 14)
            Text(step.content).font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(1)
            if let d = step.meta?.detail, !d.isEmpty {
                Text(d).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
            }
        }
    }
}

/// Past chats, newest first, by recency.
struct AgentHistoryList: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let model = AgentChatModel.shared
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                if model.chats.isEmpty && model.state.projectDrafts.isEmpty {
                    Text("No chats yet.").font(.inter(13)).foregroundStyle(Color.cText3).padding(.top, 8)
                }
                ForEach(AgentRules.history(model.chats, drafts: model.state.projectDrafts, now: Date(), page: model.context(app).map { "\($0.kind):\($0.id)" }), id: \.title) { section in
                    VStack(alignment: .leading, spacing: 2) {
                        Text(section.title).font(.inter(11.5, .medium)).foregroundStyle(Color.cText3).padding(.horizontal, 8).padding(.bottom, 4)
                        ForEach(section.items) { item in
                            switch item {
                            case .chat(let chat):
                                AgentHistoryRow(title: chat.title.isEmpty ? "Untitled chat" : chat.title, preview: chat.preview, working: chat.working,
                                                current: chat.id == model.chat?.id) { Task { await model.openChat(chat.id, app) } }
                            case .draft(let d):
                                AgentHistoryRow(title: AgentRules.draftTitle(d), preview: d.brief.isEmpty ? "Project draft" : d.brief, glyph: "box",
                                                current: d.id == model.state.projectDraft?.id) { Task { await model.openDraft(d, app) } }
                            }
                        }
                    }
                }
            }
            .padding(12)
        }
    }
}

struct AgentHistoryRow: View {
    let title: String
    var preview: String? = nil
    var working = false
    /// A project draft's mark (AI-59).
    var glyph: String? = nil
    let current: Bool
    let open: () -> Void
    @State private var hover = false

    var body: some View {
        Button(action: open) {
            HStack(spacing: 8) {
                if let glyph { Glyph(name: glyph, size: 12).foregroundStyle(Color.cText3) }
                VStack(alignment: .leading, spacing: 2) {
                    Text(title).font(.inter(13)).foregroundStyle(Color.cText).lineLimit(1)
                    if let p = preview { Text(p).font(.inter(11.5)).foregroundStyle(Color.cText3).lineLimit(1) }
                }
                Spacer(minLength: 6)
                if working { ProgressView().controlSize(.mini) }
            }
            .padding(.horizontal, 8).padding(.vertical, 6)
            .background(RoundedRectangle(cornerRadius: 7).fill(current ? Color.cSelected : hover ? Color.cHover : .clear))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hover = $0 }
    }
}

// MARK: - Inline @Tangent (AI-05)

/// Under an editor whose text mentions `@Tangent`: what will be asked, and the button that puts
/// the answer in place of the mention, ready to post.
struct AgentMentionBar: View {
    @Environment(AppModel.self) private var app
    let controller: MarkdownEditorController
    let request: String

    var body: some View {
        let model = AgentChatModel.shared
        let busy = model.inlineBusy.contains(ObjectIdentifier(controller))
        HStack(spacing: 8) {
            Image(systemName: "sparkle").font(.system(size: 11, weight: .semibold)).foregroundStyle(Color.cAccent)
            if busy {
                ProgressView().controlSize(.mini)
                Text("Writing…").font(.inter(12)).foregroundStyle(Color.cText2)
            } else {
                Text("Tangent: \(request)").font(.inter(12)).foregroundStyle(Color.cText2).lineLimit(1)
            }
            Spacer(minLength: 6)
            if let e = model.inlineError, !busy { Text(e).font(.inter(11.5)).foregroundStyle(Color.red).lineLimit(1) }
            Button { Task { await model.answerMention(in: controller, app) } } label: {
                Text("Write it").font(.inter(12, .medium)).foregroundStyle(Color.cText)
                    .padding(.horizontal, 9).frame(height: 22)
                    .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
            }
            .buttonStyle(.plain).disabled(busy)
            .help("Replace the mention with Tangent's answer, ready to post")
        }
        .padding(.horizontal, 8).frame(height: 30)
        .background(Color.cHover.opacity(0.6), in: RoundedRectangle(cornerRadius: 7))
    }
}

// MARK: - Settings

private struct CodeIntelligenceSection: View {
    @Environment(AppModel.self) private var app
    let value: CodeIntelligence
    let connected: [String]
    @State private var query = ""
    @State private var sharedQuery = ""

    private func binding<T>(_ key: WritableKeyPath<CodeIntelligence, T>) -> Binding<T> {
        Binding(get: { value[keyPath: key] }, set: { newValue in
            var next = value
            next[keyPath: key] = newValue
            Task { await AgentChatModel.shared.setCode(next, app) }
        })
    }

    var body: some View {
        SettingsSection(title: "Code Intelligence", detail: "Ask the agent how code works, who wrote it, or which pull request changed it. Guests can’t use Code Intelligence.") {
            SettingsRow(label: "Enable Code Intelligence", detail: "By default, members can only ask about repositories they can read on GitHub.", last: !value.enabled) {
                Toggle("Enable Code Intelligence", isOn: binding(\.enabled)).labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
            }
            if value.enabled {
                if connected.isEmpty {
                    SettingsRow(label: "No repositories available", detail: "Connect GitHub and turn on repository code access.", last: true) {
                        BarButton(title: "GitHub settings") {
                            app.go(.settings(.integrations))
                            app.settingsScrollTarget = "integrations-github-code"
                        }
                    }
                } else {
                    repositoryPicker("Repository access", connected, all: binding(\.allRepositories), selection: binding(\.repositories), query: $query)
                    SettingsRow(label: "Extend access to all members", detail: "Allow members without GitHub access to ask questions about the repositories you choose.") {
                        Toggle("Extend access to all members", isOn: binding(\.extend)).labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
                    }
                    if value.extend {
                        repositoryPicker("Available to all members", value.selected(from: connected), all: binding(\.extendAll), selection: binding(\.shared), query: $sharedQuery)
                    }
                    CodeChannelRow(slack: true)
                    CodeChannelRow(slack: false, last: true)
                }
            }
        }
        .disabled(AgentChatModel.shared.savingCode)
    }

    @ViewBuilder private func repositoryPicker(_ title: String, _ options: [String], all: Binding<Bool>, selection: Binding<[String]>, query: Binding<String>) -> some View {
        SettingsRow(label: title) {
            Picker(title, selection: all) {
                Text("All repositories").tag(true)
                Text("Selected repositories").tag(false)
            }
            .labelsHidden().fixedSize()
        }
        if !all.wrappedValue {
            let filtered = options.filter { query.wrappedValue.isEmpty || $0.localizedCaseInsensitiveContains(query.wrappedValue) }
            VStack(alignment: .leading, spacing: 8) {
                if options.count > 6 {
                    TextField("Find a repository", text: query).textFieldStyle(.roundedBorder)
                }
                if filtered.isEmpty {
                    Text(options.isEmpty ? "Select a repository above first." : "No matching repositories").foregroundStyle(Color.cText3)
                } else {
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 0) {
                            ForEach(filtered, id: \.self) { id in
                                Toggle(isOn: Binding(get: { selection.wrappedValue.contains(id) }, set: { on in
                                    selection.wrappedValue = on ? selection.wrappedValue + [id] : selection.wrappedValue.filter { $0 != id }
                                })) {
                                    HStack(spacing: 7) {
                                        Glyph(name: "git-branch", size: 14).foregroundStyle(Color.cText2)
                                        Text(id.hasPrefix("github.com/") ? String(id.dropFirst(11)) : id).lineLimit(1).truncationMode(.middle)
                                    }
                                }
                                #if os(macOS)
                                .toggleStyle(.checkbox)
                                #endif
                                .frame(height: 30)
                            }
                        }
                    }
                    .frame(height: CGFloat(min(6, filtered.count)) * 30)
                }
            }
            .font(.inter(13)).foregroundStyle(Color.cText).padding(.horizontal, 16).padding(.vertical, 10)
        }
    }
}

/// Shared by Agent settings and the two chat integrations.
struct CodeChannelRow: View {
    @Environment(AppModel.self) private var app
    let slack: Bool
    var last = false
    var body: some View {
        let model = AgentChatModel.shared
        let label = slack ? "Code Intelligence in Slack" : "Code Intelligence in Microsoft Teams"
        VStack(spacing: 0) {
            if let policy = model.settings.codeIntelligence, model.settings.canManage {
                SettingsRow(label: label, detail: policy.enabled ? "Only in direct messages and internal channels." : "Enable Code Intelligence in Agent settings first.", last: last) {
                    Toggle(label, isOn: Binding(get: { slack ? policy.slack : policy.teams }, set: { on in
                        var updated = policy
                        if slack { updated.slack = on } else { updated.teams = on }
                        Task { await model.setCode(updated, app) }
                    })).labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small).disabled(!policy.enabled || model.savingCode)
                }
            }
        }
        .task { if !model.settingsLoaded { await model.loadSettings(app) } }
    }
}

/// The agent for everyone here: the workspace switch, the guest toggle, Code Intelligence and
/// workspace guidance (Settings › Tangent Agent).
struct AgentWorkspaceSections: View {
    @Environment(AppModel.self) private var app
    @State private var guidance = ""

    var body: some View {
        let model = AgentChatModel.shared
        let s = model.settings
        VStack(alignment: .leading, spacing: 0) {
            SettingsSection(title: "For everyone in this workspace", detail: s.canManage ? nil : "Only admins change these.") {
                SettingsRow(label: "Agent", detail: "When off, nobody here can chat with the agent or call it from comments and descriptions.") {
                    Toggle("Enable agent", isOn: Binding(get: { s.enabled }, set: { on in Task { await model.setSwitch("enabled", on, app) } }))
                        .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small).disabled(!s.canManage)
                }
                SettingsRow(label: "Keep guests away from agents", detail: "Guests can't use the agent, coding sessions or other AI features that spend the workspace's AI budget.", last: true) {
                    Toggle("Keep guests away from agents", isOn: Binding(get: { s.blockGuests }, set: { on in Task { await model.setSwitch("block_guests", on, app) } }))
                        .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small).disabled(!s.canManage)
                }
            }
            .id("access")

            if s.canManage, let policy = s.codeIntelligence {
                CodeIntelligenceSection(value: policy, connected: s.codeRepositories ?? [])
                    .id("code-intelligence")
            }

            SettingsSection(title: "Workspace guidance",
                            detail: "Standing instructions the agent follows in everything it writes for anyone here: naming, what a bug report contains, how updates read. " +
                                (s.canEditWorkspaceGuidance ? "" : "You can read this; people with the “Modify agent guidance” permission (Members › Workspace permissions) can change it.")) {
                GuidanceEditor(name: "guidance-workspace", text: $guidance, placeholder: "For example: Issue titles are short and in sentence case. Bug reports have Steps, Expected and Actual sections.",
                               editable: s.canEditWorkspaceGuidance, saved: s.workspaceGuidance) {
                    Task { await model.saveGuidance(workspace: true, guidance, app) }
                }
            }
            .id("workspace-guidance")
        }
        .onAppear { guidance = s.workspaceGuidance }
        .onChange(of: model.settings.workspaceGuidance) { _, v in guidance = v }
    }
}

/// A guidance text box with a Save button that lights up when the text changed.
struct GuidanceEditor: View {
    let name: String
    @Binding var text: String
    let placeholder: String
    let editable: Bool
    let saved: String
    let save: () -> Void

    var body: some View {
        VStack(alignment: .trailing, spacing: 10) {
            MarkdownEditor(text: $text, placeholder: placeholder, size: 13, editable: editable, name: name, allowsInlineAgent: false)
                .frame(minHeight: 120, alignment: .topLeading)
                .zIndex(1)
            if editable {
                HStack(spacing: 10) {
                    Text("Type @ to link a document").font(.inter(11.5)).foregroundStyle(Color.cText3)
                    Spacer(minLength: 0)
                    Text("\(text.count) / 8000").font(.inter(11.5)).foregroundStyle(text.count > 8000 ? Color.red : Color.cText3)
                    // The shared confirm look, with its one disabled style (PlanningViews.swift).
                    Button(action: save) { Text("Save").font(.inter(13, .medium)) }
                        .buttonStyle(BarButtonStyle(prominent: true)).disabled(text == saved || text.count > 8000)
                }
            }
        }
        .padding(14)
    }
}

struct ImportConnectorButton: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        Button("Connect a source…") {
            AIWritingUI.shared.importOpen = false
            AgentChatModel.shared.close()
            app.go(.settings(.agentPersonal))
            app.settingsScrollTarget = "mcp-connectors"
        }.buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.cAccent)
    }
}

private struct AgentImportCard: View {
    @Environment(AppModel.self) private var app
    let message: AgentMessage
    let plan: AgentDocumentImport
    @State private var expanded = false

    private var destination: String {
        let ws = app.workspace
        let id = plan.destination.id ?? ""
        switch plan.destination.kind {
        case "personal": return "My documents"
        case "workspace": return "Workspace · everyone"
        case "team": return "Team · " + ws.placeTitle(DocumentPlace.team(id))
        case "project": return "Project · " + ws.placeTitle(DocumentPlace.project(id))
        case "page": return "Under " + (ws.documents[id]?.title ?? id)
        default: return plan.destination.kind
        }
    }

    var body: some View {
        let model = AgentChatModel.shared
        let busy = model.importingStep == message.id
        VStack(alignment: .leading, spacing: 10) {
            Label(plan.complete ? "Import report" : "Review import", systemImage: "doc.on.doc")
                .font(.inter(13.5, .semibold)).foregroundStyle(Color.cText)
            Text("\(plan.reader.name) → \(destination)").font(.inter(12.5, .medium))
                .foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
            if !plan.complete {
                Divider()
                ForEach(plan.next) { page in
                    HStack(spacing: 7) {
                        Image(systemName: "doc.text").foregroundStyle(Color.cText3)
                        Text(page.title).lineLimit(1).foregroundStyle(Color.cText)
                    }.help(page.id)
                }
                if plan.destination.kind != "personal" {
                    Text("The copies will inherit access from this destination.")
                        .foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                }
            }
            if plan.offset > 0 {
                Divider()
                Text("\(plan.imported.count) pages imported · \(plan.offset) of \(plan.pages.count) sources checked")
                    .font(.inter(12, .medium)).foregroundStyle(Color.cText2)
                if !plan.imported.isEmpty {
                    DisclosureGroup("Open imported pages", isExpanded: $expanded) {
                        ForEach(plan.imported) { page in
                            Button {
                                app.go(.document(page.id))
                            } label: {
                                Text(page.title).lineLimit(1).frame(maxWidth: .infinity, alignment: .leading)
                            }.buttonStyle(.plain).foregroundStyle(Color.cAccent)
                        }
                    }
                }
                if !plan.gaps.isEmpty {
                    Text("What stayed behind").font(.inter(12, .medium)).foregroundStyle(Color.cText)
                    ForEach(Array(plan.gaps.enumerated()), id: \.offset) { item in
                        Text(item.element).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
                    }
                }
            }
            if !plan.complete {
                HStack {
                    Text("\(plan.next.count) of \(plan.pages.count - plan.offset) left").foregroundStyle(Color.cText3)
                    Spacer()
                    if busy { ProgressView().controlSize(.small) }
                    BarButton(title: plan.action, prominent: true) {
                        Task { await model.confirmImport(message, app) }
                    }.disabled(model.importingStep != nil)
                }
            }
        }
        .font(.inter(12.5)).padding(12).frame(maxWidth: .infinity, alignment: .leading)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
        .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder))
    }
}
