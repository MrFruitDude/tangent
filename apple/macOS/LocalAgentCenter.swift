import AppKit
import CryptoKit
import SwiftUI
import TangentKit

/// The person's own agents on this Mac: which are connected, what they offer, and the chats they
/// run. The panel (AgentChat.swift) and Settings › Tangent Agent both read it.
@MainActor @Observable
final class LocalAgentCenter {
    static let shared = LocalAgentCenter()

    /// What the person chose, with the last answer of each connected agent.
    var prefs = LocalAgentPrefs.load() { didSet { if prefs != oldValue { prefs.save() } } }
    /// What a look at an agent that isn't connected found.
    private(set) var found: [String: LocalAgentStatus] = [:]
    private(set) var checking: Set<String> = []
    /// Chats of this account on this Mac, newest first.
    private(set) var chats: [LocalAgentChat] = []

    /// Called after a chat changed (AgentChatModel shows it).
    @ObservationIgnored var changed: (LocalAgentChat) -> Void = { _ in }

    /// A running program and what it was started with.
    private final class Live {
        var run: LocalAgentRun?
        var access: LocalAgentAccess?
        var config: ServerConfig?
        let choice: LocalAgentChoice
        var starting: Task<Void, Never>?
        var idle: Task<Void, Never>?
        init(_ choice: LocalAgentChoice) { self.choice = choice }
    }
    @ObservationIgnored private var live: [String: Live] = [:]
    /// Questions waiting for the running answer, by chat.
    @ObservationIgnored private var queue: [String: [LocalAgentPrompt]] = [:]
    @ObservationIgnored private var checkedAt: [String: Date] = [:]
    @ObservationIgnored private var account: String?
    @ObservationIgnored private var saves: [String: Task<Void, Never>] = [:]
    /// A program is ended after this long without a question. The next one continues the chat.
    private static let idleAfter: Duration = .seconds(600)

    private init() {
        NotificationCenter.default.addObserver(forName: NSApplication.willTerminateNotification, object: nil, queue: .main) { _ in
            MainActor.assumeIsolated { LocalAgentCenter.shared.endAll(tellServer: false) }
        }
    }

    // MARK: Agents

    func status(_ id: String) -> LocalAgentStatus { (prefs.connected.contains(id) ? prefs.seen[id] : found[id]) ?? LocalAgentStatus() }

    private func note(_ id: String, _ s: LocalAgentStatus) {
        var s = s
        // Keep the models it had while it is signed out or away, so a choice isn't lost.
        if s.models.isEmpty, let before = prefs.seen[id] { s.models = before.models }
        if prefs.connected.contains(id) { prefs.seen[id] = s } else { found[id] = s }
    }

    /// Look at an agent again. `fresh` also asks the shell again where programs are.
    @discardableResult
    func check(_ kind: LocalAgentKind, fresh: Bool = false) async -> LocalAgentStatus {
        guard !checking.contains(kind.id) else { return status(kind.id) }
        checking.insert(kind.id)
        defer { checking.remove(kind.id) }
        if fresh { _ = await LocalAgentFinder.shared.environment(fresh: true) }
        let s = await LocalAgentProbe.look(at: kind)
        checkedAt[kind.id] = Date()
        note(kind.id, s)
        return s
    }

    /// Check the connected ones, one after the other and not again for ten minutes: each check
    /// starts a program. Until then the last answer stands.
    func checkConnected() async {
        for id in prefs.connected where checkedAt[id].map({ Date().timeIntervalSince($0) > 600 }) ?? true {
            if let k = LocalAgentKind.named(id) { await check(k) }
        }
    }

    /// Which of the others are installed. Nothing is started for this.
    func findInstalled() async {
        for k in LocalAgentKind.all where !prefs.connected.contains(k.id) {
            let there = await LocalAgentFinder.shared.locate(k) != nil
            if !there { found[k.id] = LocalAgentStatus(.missing) } else if found[k.id]?.state == .missing { found[k.id] = nil }
        }
    }

    /// Connect: check it, and add it once it is ready.
    @discardableResult
    func connect(_ kind: LocalAgentKind) async -> Bool {
        let s = await check(kind, fresh: true)
        guard s.isReady else { return false }
        prefs.connect(kind.id)
        prefs.seen[kind.id] = s
        found[kind.id] = nil
        return true
    }

    func disconnect(_ id: String) {
        for c in chats where c.kind == id { end(c.id) }
        prefs.disconnect(id)
    }

    // MARK: Chats

    private func open(_ app: AppModel) -> String? {
        guard let c = app.sync.config, let me = app.workspace.meId else { return nil }
        let key = SHA256.hash(data: Data("\(c.url.absoluteString)|\(me)".utf8)).prefix(12).map { String(format: "%02x", $0) }.joined()
        if key != account {
            reset()
            account = key
            load()
        }
        return key
    }

    /// Signed out or switched account: its programs end and its chats leave the screen.
    func reset() {
        endAll(tellServer: true)
        saves.values.forEach { $0.cancel() }
        for c in chats where saves[c.id] != nil { write(c) }
        saves = [:]
        chats = []
        account = nil
    }

    private func load() {
        guard let account, let dir = LocalAgentFolder.chats(account) else { return }
        let files = (try? FileManager.default.contentsOfDirectory(at: dir, includingPropertiesForKeys: nil)) ?? []
        chats = files.filter { $0.pathExtension == "json" }.compactMap { (try? Data(contentsOf: $0)).flatMap { try? JSONDecoder().decode(LocalAgentChat.self, from: $0) } }
            .sorted { $0.updatedAt > $1.updatedAt }
    }

    private func write(_ chat: LocalAgentChat) {
        guard let account, let dir = LocalAgentFolder.chats(account), let data = try? JSONEncoder().encode(chat) else { return }
        let url = dir.appending(path: "\(chat.id).json")
        try? data.write(to: url, options: .atomic)
        try? FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: url.path)
    }

    /// Chats for the history, read from disk once per account.
    func list(_ app: AppModel) -> [LocalAgentChat] {
        _ = open(app)
        return chats
    }

    func chat(_ id: String?) -> LocalAgentChat? { chats.first { $0.id == id } }

    private func update(_ id: String, _ change: (inout LocalAgentChat) -> Void) {
        guard let i = chats.firstIndex(where: { $0.id == id }) else { return }
        change(&chats[i])
        let chat = chats[i]
        saves[id]?.cancel()
        saves[id] = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(chat.working ? 1500 : 50))
            guard !Task.isCancelled, let self, let now = self.chat(id) else { return }
            self.write(now)
            self.saves[id] = nil
        }
        changed(chat)
    }

    func markRead(_ id: String) { if chat(id)?.unread == true { update(id) { $0.unread = false } } }

    func delete(_ id: String) {
        end(id)
        saves[id]?.cancel()
        saves[id] = nil
        chats.removeAll { $0.id == id }
        if let account, let dir = LocalAgentFolder.chats(account) { try? FileManager.default.removeItem(at: dir.appending(path: "\(id).json")) }
    }

    /// A question as shown, and as sent.
    struct Question {
        var shown: String
        var selection: String?
        var files: [String] = []
        var context: String?
        var prompt: LocalAgentPrompt
    }

    /// Ask in `id`, or in a new chat with `kind`. Returns the chat's id, or nil when not signed in.
    @discardableResult
    func ask(_ q: Question, in id: String?, kind: LocalAgentKind, choice: LocalAgentChoice, _ app: AppModel) -> String? {
        guard open(app) != nil else { return nil }
        let chatId: String
        if let id, chat(id) != nil { chatId = id } else {
            let new = LocalAgentChat(kind: kind.id, choice: choice)
            chats.insert(new, at: 0)
            chatId = new.id
        }
        let busy = chat(chatId)?.working ?? false
        update(chatId) {
            $0.choice = choice
            $0.ask(q.shown, selection: q.selection, files: q.files, context: q.context, queued: busy)
        }
        if busy { queue[chatId, default: []].append(q.prompt) } else { deliver(q.prompt, chatId, app) }
        return chatId
    }

    private func deliver(_ prompt: LocalAgentPrompt, _ id: String, _ app: AppModel) {
        guard let chat = chat(id), let kind = LocalAgentKind.named(chat.kind) else { return }
        if let l = live[id], let run = l.run, run.alive, l.choice == chat.choice, l.config == app.sync.config, l.access?.isEnding(now: Date()) == false {
            l.idle?.cancel()
            run.send(prompt)
            return
        }
        end(id)
        let l = Live(chat.choice)
        live[id] = l
        l.starting = Task { [weak self, weak app] in
            guard let self, let app else { return }
            do {
                try await self.start(l, kind, chat, prompt, app)
            } catch is CancellationError {
            } catch {
                guard self.live[id] === l else { return }
                self.happened(.finished(.failed((error as? Membership.Failure)?.message ?? error.localizedDescription)), id, app)
            }
        }
    }

    private func start(_ l: Live, _ kind: LocalAgentKind, _ chat: LocalAgentChat, _ prompt: LocalAgentPrompt, _ app: AppModel) async throws {
        guard let config = app.sync.config else { throw Membership.Failure(status: 0, message: "Not connected to a server.") }
        guard let found = await LocalAgentFinder.shared.locate(kind) else {
            note(kind.id, LocalAgentStatus(.missing))
            throw Membership.Failure(status: 0, message: "\(kind.program) isn't installed on this Mac. Install it with “\(kind.install)” in Terminal, then ask again.")
        }
        guard let folder = LocalAgentFolder.work(kind.id), let server = URL(string: "/mcp", relativeTo: config.url)?.absoluteURL else {
            throw Membership.Failure(status: 0, message: "Tangent couldn't make a folder for the agent.")
        }
        let model = status(kind.id).models.first { $0.id == chat.choice.model }
        let access = try await AgentAPI.startLocal(config, kind: kind, model: model?.title ?? chat.choice.model, effort: chat.choice.effort, machine: nil)
        // Stopped, or signed out, while this was on its way.
        guard live[chat.id] === l, !Task.isCancelled else {
            await AgentAPI.endLocal(config, token: access.token)
            throw CancellationError()
        }
        l.access = access
        l.config = config
        let ws = app.workspace, settings = AgentChatModel.shared.settings
        let system = LocalAgentWords.system(person: ws.me?.name ?? "this person", workspace: app.accounts.active?.title ?? "this workspace",
                                            team: settings.workspaceGuidance, personal: settings.personalGuidance)
        let setup = LocalAgentSetup(server: server, system: system, model: chat.choice.model, effort: chat.choice.effort, resume: chat.session, directory: folder.path, token: access.token)
        let id = chat.id
        l.run = try LocalAgentRun(kind, setup, path: found.path, environment: found.environment, onEvent: { [weak self, weak app] e in
            guard let self, let app, self.live[id] === l else { return }
            self.happened(e, id, app)
        }, onEnd: { [weak self, weak app] text in
            guard let self, let app, self.live[id] === l, self.chat(id)?.working == true else { return }
            let last = text.split(separator: "\n").last.map { ": \(String($0).prefix(200))" } ?? ""
            self.happened(.finished(.failed("\(kind.program) stopped unexpectedly\(last)")), id, app)
        })
        l.run?.send(prompt)
    }

    private func happened(_ event: LocalAgentEvent, _ id: String, _ app: AppModel) {
        if case .status(let s) = event {
            if let kind = chat(id)?.kind, !s.models.isEmpty || !s.isReady { note(kind, s) }
            return
        }
        guard case .finished(let how) = event else { update(id) { $0.apply(event) }; return }
        guard chat(id)?.working == true else { return }
        let seen = AgentChatModel.shared.open && AgentChatModel.shared.chat?.id == id
        update(id) { $0.apply(event); $0.unread = !seen }
        if case .signedOut = how, let kind = chat(id)?.kind { note(kind, LocalAgentStatus(.signedOut)) }
        if how != .done, how != .stopped { end(id) }
        // What was asked meanwhile goes out as one question. After a failure it would only fail
        // again, so it stays in the chat for the person to send once that is fixed.
        if let waiting = queue.removeValue(forKey: id), !waiting.isEmpty {
            let goesOn = how == .done || how == .stopped
            update(id) { $0.release(working: goesOn) }
            guard goesOn else { return }
            deliver(LocalAgentPrompt(waiting.map(\.text).joined(separator: "\n\n"), images: waiting.flatMap(\.images)), id, app)
            return
        }
        rest(id)
    }

    /// End a program nobody has asked anything for a while.
    private func rest(_ id: String) {
        guard let l = live[id] else { return }
        l.idle?.cancel()
        l.idle = Task { [weak self] in
            try? await Task.sleep(for: Self.idleAfter)
            guard !Task.isCancelled, let self, self.live[id] === l, self.chat(id)?.working != true else { return }
            self.end(id)
        }
    }

    /// Stop the running answer. What waited goes out next, as with the server's agent.
    func stop(_ id: String, _ app: AppModel) {
        guard chat(id)?.working == true else { return }
        guard let l = live[id], let run = l.run, run.alive else {
            end(id)
            happened(.finished(.stopped), id, app)
            return
        }
        run.stop()
        Task { [weak self, weak app] in
            try? await Task.sleep(for: .seconds(5))
            guard let self, let app, self.live[id] === l, self.chat(id)?.working == true, run === l.run else { return }
            self.end(id)
            self.happened(.finished(.stopped), id, app)
        }
    }

    private func end(_ id: String, tellServer: Bool = true) {
        guard let l = live.removeValue(forKey: id) else { return }
        l.starting?.cancel()
        l.idle?.cancel()
        l.run?.end()
        if tellServer, let config = l.config, let access = l.access { Task { await AgentAPI.endLocal(config, token: access.token) } }
    }

    private func endAll(tellServer: Bool) {
        for id in Array(live.keys) { end(id, tellServer: tellServer) }
        queue = [:]
    }
}
