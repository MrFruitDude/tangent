import SwiftUI
import TangentKit
import UniformTypeIdentifiers

// The agent's panel (⌘J): white, in the bottom right corner, sized by its left and top edges.
// A title, an empty body until something is said, and one composer.

/// A file that goes along with the next question.
struct AgentPanelFile: Identifiable, Hashable {
    let id = UUID()
    let name: String
    let path: String
    /// Text, or an image as base64 with its type.
    var text: String?
    var image: String?
    var mime: String?
}

enum AgentPanelMenu: Hashable { case plus, skills, models }

/// Who answers the chat on screen.
enum AgentEngine: Equatable {
    case local(LocalAgentKind)
    /// The server's own agent, on an API key.
    case server
}

/// The page on screen, as the composer's chip shows it and as the agent is told about it.
struct AgentScreen: Equatable {
    var glyph: String
    var title: String
    /// "issue TNG-12, “Sync stalls”".
    var words: String
    /// `issue:<id>`, for the history's "Related to this page".
    var key: String?
}

// MARK: - The model's Mac side

extension AgentChatModel {
    private static let serverKey = "agent.useServer"
    /// New chats use the workspace's API key although an agent is connected.
    private var prefersServer: Bool {
        get { UserDefaults.standard.bool(forKey: Self.serverKey) }
        set { UserDefaults.standard.set(newValue, forKey: Self.serverKey) }
    }

    /// Nil: nobody can answer yet, so the panel says how to connect an agent. A chat stays with
    /// who began it. A server that doesn't say whether it has a key is taken at its word when asked.
    var engine: AgentEngine? {
        let center = LocalAgentCenter.shared
        if let id = chat?.id {
            guard LocalAgentChat.isLocal(id) else { return .server }
            return LocalAgentKind.named(center.chat(id)?.kind).map(AgentEngine.local)
        }
        let hasServer = settings.modelReady ?? true
        if needsServer || state.currentTab?.projectDraftId != nil || (prefersServer && hasServer) { return .server }
        if let kind = center.prefs.defaultKind { return .local(kind) }
        return hasServer && settingsLoaded ? .server : nil
    }

    /// The model and level of the chat on screen, or what a new one starts with.
    func choice(_ kind: LocalAgentKind) -> LocalAgentChoice { LocalAgentCenter.shared.prefs.resolved(kind.id) }

    /// Pick who answers. In a chat that another agent began, this starts a new one with the same draft.
    func pick(_ engine: AgentEngine, model: String? = nil) {
        if let now = self.engine, now != engine, chat != nil {
            let kept = (draft, files, attachPage)
            newChat()
            (draft, files, attachPage) = kept
        }
        switch engine {
        case .server: prefersServer = true
        case .local(let kind):
            prefersServer = false
            LocalAgentCenter.shared.prefs.preferred = kind.id
            if let model { LocalAgentCenter.shared.prefs.choices[kind.id, default: choice(kind)].model = model }
        }
    }

    func setEffort(_ effort: String, _ kind: LocalAgentKind) {
        var c = choice(kind)
        c.effort = effort
        LocalAgentCenter.shared.prefs.choices[kind.id] = c
    }

    // MARK: Local chats

    /// The chats on this Mac stand among the server's.
    func addLocalChats(_ app: AppModel) {
        let center = LocalAgentCenter.shared
        center.changed = { [weak self] in self?.showLocal($0) }
        chats = (chats.filter { !LocalAgentChat.isLocal($0.id) } + center.list(app).map(\.chat)).sorted { $0.updatedAt > $1.updatedAt }
        state.refreshTabTitles()
    }

    private func showLocal(_ c: LocalAgentChat) {
        if chat?.id == c.id {
            chat = c.chat
            messages = c.messages
        }
        if let i = chats.firstIndex(where: { $0.id == c.id }) { chats[i] = c.chat } else { chats.insert(c.chat, at: 0) }
        state.refreshTabTitles()
    }

    func openLocalChat(_ id: String, _ app: AppModel) {
        guard let c = LocalAgentCenter.shared.chat(id) else { error = "That chat isn't on this Mac."; return }
        chat = c.chat
        messages = c.messages
        error = nil
        state.showChat(id: c.id, title: c.title)
        showHistory = false
        LocalAgentCenter.shared.markRead(id)
        focusRequest += 1
    }

    func sendLocal(_ message: String, _ kind: LocalAgentKind, _ app: AppModel) -> Bool {
        guard settings.available || !settingsLoaded else { error = settings.unavailableReason; return false }
        let page = attachPage ? self.page(app) : nil
        let skill = LocalAgentWords.skill(in: message, state.skills)
        let text = LocalAgentWords.message(skill?.rest ?? message, page: page?.words, selection: selection, skill: skill?.skill,
                                           files: files.compactMap { f in f.text.map { (f.name, $0) } })
        let images = files.compactMap { f in f.image.map { LocalAgentPrompt.Image(path: f.path, mime: f.mime ?? "image/png", base64: $0) } }
        let q = LocalAgentCenter.Question(shown: message, selection: selection, files: files.map(\.name), context: page?.key, prompt: LocalAgentPrompt(text, images: images))
        addLocalChats(app)
        guard let id = LocalAgentCenter.shared.ask(q, in: chat?.id, kind: kind, choice: choice(kind), app), let c = LocalAgentCenter.shared.chat(id) else {
            error = "Sign in to Tangent first."
            return false
        }
        if chat?.id != id { state.chatStarted(id: id, title: c.title) }
        chat = c.chat
        messages = c.messages
        draft = ""
        selection = nil
        files = []
        error = nil
        return true
    }

    /// The server's agent takes text only, so files are written into the message.
    func withFiles(_ message: String) -> String? {
        if files.contains(where: { $0.image != nil }) { error = "This agent can't read images. Choose one of your own agents, or remove the image."; return nil }
        return files.isEmpty ? message : LocalAgentWords.message(message, files: files.compactMap { f in f.text.map { (f.name, $0) } })
    }

    func add(_ urls: [URL]) {
        for url in urls {
            let scoped = url.startAccessingSecurityScopedResource()
            defer { if scoped { url.stopAccessingSecurityScopedResource() } }
            let size = (try? url.resourceValues(forKeys: [.fileSizeKey]))?.fileSize ?? 0
            guard size <= LocalAgentFile.maxImage, let data = try? Data(contentsOf: url) else { error = "\(url.lastPathComponent) can't be read or is larger than 5 MB."; continue }
            switch LocalAgentFile.read(name: url.lastPathComponent, data: data) {
            case .success(.text(let t)): files.append(AgentPanelFile(name: url.lastPathComponent, path: url.path, text: t)); error = nil
            case .success(.image(let mime)): files.append(AgentPanelFile(name: url.lastPathComponent, path: url.path, image: data.base64EncodedString(), mime: mime)); error = nil
            case .failure(let e): error = e.message
            }
        }
        focusRequest += 1
    }

    // MARK: The page on screen

    func page(_ app: AppModel) -> AgentScreen? {
        let ws = app.workspace
        func page(_ glyph: String, _ kind: String, _ title: String, _ words: String, _ id: String) -> AgentScreen {
            AgentScreen(glyph: glyph, title: title, words: "\(words) “\(title)” (\(kind) id \(id))", key: "\(kind):\(id)")
        }
        if let id = app.openIssueId, let i = ws.issues[id] {
            let name = ws.identifier(i)
            return AgentScreen(glyph: "circle-dot", title: name, words: "issue \(name), “\(i.title)”", key: "issue:\(id)")
        }
        let title = app.title
        switch app.destination {
        case .settings: return nil
        case .project(let id): return page("box", "project", title, "the project", id)
        case .initiative(let id): return page("target", "initiative", title, "the initiative", id)
        case .document(let id): return page("file-text", "document", title, "the document", id)
        case .view(let id): return page("layers", "view", title, "the saved view", id)
        case .cycle(let id): return page("activity", "cycle", title, "the cycle", id)
        case .customer(let id): return page("building-2", "customer", title, "the customer", id)
        case .release(let id): return page("flag", "release", title, "the release", id)
        case .inbox: return AgentScreen(glyph: "inbox", title: title, words: "my inbox")
        case .myIssues: return AgentScreen(glyph: "circle-dot", title: title, words: "the issues assigned to me")
        case .team(let id), .triage(let id), .cycles(let id), .teamHome(let id), .archive(let id):
            let team = ws.teams[id].map { "\($0.name) (\($0.key))" } ?? "a team"
            return AgentScreen(glyph: "users", title: title, words: "“\(title)” of the team \(team)")
        default: return AgentScreen(glyph: "file-text", title: title, words: "the page “\(title)”")
        }
    }
}

// MARK: - Where it floats

/// The panel's place in the window: the bottom right corner at the size the person gave it, or the
/// whole content area.
struct AgentPanelLayer: View {
    @Environment(AppModel.self) private var app
    @State private var size = AgentPanelSize.load()
    @State private var start: CGSize?

    var body: some View {
        let full = AgentChatModel.shared.maximized
        GeometryReader { geo in
            let room = geo.size
            let fitted = AgentPanelSize.fitted(size, in: room)
            AgentPanel()
                .frame(width: full ? room.width : fitted.width, height: full ? room.height : fitted.height)
                .overlay(alignment: .leading) { if !full { edge(room, left: true, top: false).frame(width: 8).padding(.vertical, 8).offset(x: -4) } }
                .overlay(alignment: .top) { if !full { edge(room, left: false, top: true).frame(height: 8).padding(.horizontal, 8).offset(y: -4) } }
                .overlay(alignment: .topLeading) { if !full { edge(room, left: true, top: true).frame(width: 14, height: 14).offset(x: -4, y: -4) } }
                .frame(width: room.width, height: room.height, alignment: .bottomTrailing)
        }
        .padding(.top, Tokens.topStripHeight + 6).padding(.bottom, Tokens.panelInset + 6)
        .padding(.trailing, Tokens.panelInset + 6)
        .padding(.leading, (app.sidebarVisible ? app.panes.navigation : Tokens.panelInset) + 6)
        .transition(.opacity.combined(with: .scale(scale: 0.98, anchor: .bottomTrailing)))
    }

    private func edge(_ room: CGSize, left: Bool, top: Bool) -> some View {
        Color.clear.contentShape(Rectangle())
            .pointerStyle(.frameResize(position: left && top ? .topLeading : left ? .leading : .top))
            .gesture(DragGesture(minimumDistance: 1, coordinateSpace: .global)
                .onChanged { g in
                    let from = start ?? AgentPanelSize.fitted(size, in: room)
                    start = from
                    size = AgentPanelSize.dragged(from: from, by: g.translation, left: left, top: top, room: room)
                }
                .onEnded { _ in start = nil; AgentPanelSize.save(size) })
            .accessibilityHidden(true)
    }
}

// MARK: - The panel

struct AgentPanel: View {
    @Environment(AppModel.self) private var app
    @FocusState private var typing: Bool
    @State private var picking = false

    var body: some View {
        let model = AgentChatModel.shared
        ZStack(alignment: .bottom) {
            VStack(spacing: 0) {
                header(model)
                if model.showHistory {
                    AgentHistoryList()
                } else if !model.settings.available, model.settingsLoaded {
                    Text(model.settings.unavailableReason ?? "The agent isn't available.").font(.inter(13)).foregroundStyle(Color.cText2)
                        .multilineTextAlignment(.center).padding(24).frame(maxWidth: .infinity, maxHeight: .infinity)
                } else if model.state.currentTab?.projectDraftId != nil {
                    // The project composer (AI-59): the chat beside the draft it shapes.
                    HStack(spacing: 0) {
                        VStack(spacing: 0) { transcript(model); composer(model) }.frame(width: 400)
                        Rectangle().fill(Color.cSeparator).frame(width: Tokens.hairline)
                        AgentProjectComposerPane()
                    }
                } else {
                    transcript(model)
                    composer(model)
                }
            }
            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 12))
            .clipShape(RoundedRectangle(cornerRadius: 12))
            .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Color.cBorder, lineWidth: 1))
            .shadow(color: .black.opacity(0.14), radius: 22, y: 8)
            // Menus are white panels of the app, above everything else in it.
            if let menu = model.menu, !model.showHistory {
                Color.clear.contentShape(Rectangle()).onTapGesture { model.menu = nil }
                AgentPanelMenuView(menu: menu, pickFile: { model.menu = nil; picking = true })
                    .frame(maxWidth: .infinity, alignment: menu == .models ? .leading : .trailing)
                    .padding(.horizontal, 12).padding(.bottom, 46)
                    .frame(maxWidth: model.maximized ? 784 : .infinity)
            }
        }
        // ⌘⇧U adds a file from anywhere in the panel.
        .background { Button("") { picking = true }.keyboardShortcut("u", modifiers: [.command, .shift]).opacity(0).accessibilityHidden(true) }
        .fileImporter(isPresented: $picking, allowedContentTypes: [.text, .sourceCode, .json, .commaSeparatedText, .image, .data], allowsMultipleSelection: true) { result in
            if case .success(let urls) = result { model.add(urls) }
        }
        .dropDestination(for: URL.self) { urls, _ in
            let files = urls.filter(\.isFileURL)
            if !files.isEmpty { model.add(files) }
            return !files.isEmpty
        }
        .onChange(of: model.focusRequest, initial: true) { _, _ in DispatchQueue.main.async { typing = true } }
        .task { await LocalAgentCenter.shared.checkConnected() }
    }

    private func header(_ model: AgentChatModel) -> some View {
        HStack(spacing: 2) {
            // The title opens the other chats.
            Button {
                model.showHistory.toggle()
                model.menu = nil
                if model.showHistory { Task { await model.loadChats(app) } }
            } label: {
                Text(model.showHistory ? "Chats" : model.state.currentTab?.label ?? "New chat").font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain).help(model.showHistory ? "Back to the chat" : "Earlier chats")
            Spacer(minLength: 8)
            if model.showHistory {
                button("New chat", "plus") { model.newChat() }
            } else {
                PanelIcon(help: "Minimize (⌘J)", action: { withAnimation(.easeOut(duration: 0.14)) { model.close() } }) { Image(systemName: "minus").font(.system(size: 11, weight: .medium)) }
                button(model.maximized ? "Smaller" : "Full size", model.maximized ? "minimize-2" : "maximize-2") { model.maximized.toggle() }
            }
            button("Close", "x") { withAnimation(.easeOut(duration: 0.14)) { model.showHistory = false; model.dismiss() } }
        }
        .padding(.leading, 14).padding(.trailing, 8)
        .frame(height: 42)
    }

    private func button(_ help: String, _ glyph: String, _ action: @escaping () -> Void) -> some View {
        PanelIcon(help: help, action: action) { Glyph(name: glyph, size: 14) }
    }

    private func transcript(_ model: AgentChatModel) -> some View {
        ScrollViewReader { proxy in
            ScrollView {
                VStack(alignment: .leading, spacing: 18) {
                    ForEach(AgentRules.turns(model.messages)) { AgentTurnView(turn: $0, live: model.working) }
                    if let e = model.error { Text(e).font(.inter(12.5)).foregroundStyle(Color.red).fixedSize(horizontal: false, vertical: true) }
                    Color.clear.frame(height: 1).id("end")
                }
                .padding(.horizontal, 16).padding(.vertical, 8)
                .frame(maxWidth: model.maximized ? 760 : .infinity, alignment: .leading)
                .frame(maxWidth: .infinity)
            }
            .onChange(of: model.messages) { _, _ in proxy.scrollTo("end", anchor: .bottom) }
            .onAppear { proxy.scrollTo("end", anchor: .bottom) }
        }
    }

    // MARK: Composer

    @ViewBuilder private func composer(_ model: AgentChatModel) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            if let note = AgentRules.queueNote(model.messages) {
                Text(note).font(.inter(12)).foregroundStyle(Color.cText3).padding(.horizontal, 8)
            }
            if model.engine == nil, model.settingsLoaded {
                connect(model)
            } else {
                AgentSlashMenu()
                box(model)
            }
        }
        .padding(6)
        .frame(maxWidth: model.maximized ? 784 : .infinity)
        .frame(maxWidth: .infinity)
    }

    /// Nobody can answer yet.
    private func connect(_ model: AgentChatModel) -> some View {
        HStack(spacing: 10) {
            Text("No agent is connected yet.").font(.inter(13)).foregroundStyle(Color.cText2)
            Spacer(minLength: 8)
            BarButton(title: "Connect an agent", prominent: true) { openSettings(model) }.fixedSize()
        }
        .padding(.horizontal, 10).padding(.vertical, 8)
    }

    private func openSettings(_ model: AgentChatModel) {
        model.close()
        app.go(.settings(.agent))
    }

    private func box(_ model: AgentChatModel) -> some View {
        @Bindable var model = model
        let page = model.attachPage ? model.page(app) : nil
        let extras = page != nil || !model.files.isEmpty || model.selection != nil
        return VStack(alignment: .leading, spacing: 0) {
            if extras { attached(model, page) }
            VStack(alignment: .leading, spacing: 10) {
                TextField(model.working ? "Add a follow-up…" : "What would you like to work on or ask about?", text: $model.draft, axis: .vertical)
                    .textFieldStyle(.plain).font(.inter(13.5)).foregroundStyle(Color.cText).lineLimit(1...8)
                    .focused($typing)
                    // The `/` menu's keys (AI-10): ↑/↓ highlight, Return picks, Esc closes; otherwise as usual.
                    .onKeyPress(.upArrow) { model.state.slashKey(.up) == .handled ? .handled : .ignored }
                    .onKeyPress(.downArrow) { model.state.slashKey(.down) == .handled ? .handled : .ignored }
                    .onKeyPress(.escape) {
                        if model.menu != nil { model.menu = nil; return .handled }
                        return model.state.slashKey(.escape) == .handled ? .handled : .ignored
                    }
                    .onKeyPress(.return, phases: .down) { press in
                        guard press.modifiers.isEmpty, model.state.slashKey(.returnKey) == .handled else { return .ignored }
                        model.focusRequest += 1
                        return .handled
                    }
                    .onSubmit { Task { await model.send(app) } }
                HStack(spacing: 2) {
                    AgentModelButton()
                    Spacer(minLength: 6)
                    if canAttachPage(model) {
                        PanelIcon(help: model.attachPage ? "Leave this page out" : "Add the page you're on", on: model.attachPage, action: { model.attachPage.toggle(); model.focusRequest += 1 }) { Glyph(name: "focus", size: 14) }
                    }
                    PanelIcon(help: "Add a file or skill", on: model.menu == .plus || model.menu == .skills, action: { model.menu = model.menu == nil ? .plus : nil }) { Glyph(name: "plus", size: 15) }
                    send(model)
                }
            }
            .padding(.leading, 10).padding(.trailing, 6).padding(.top, 10).padding(.bottom, 6)
            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
            .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
        }
        .background(extras ? Color.cHover : .clear, in: RoundedRectangle(cornerRadius: 9))
    }

    /// The server's agent can only be pointed at one thing, not at a list.
    private func canAttachPage(_ model: AgentChatModel) -> Bool {
        if model.engine == .server { return model.context(app).map { $0.kind != "project_draft" } ?? false }
        return model.page(app) != nil
    }

    /// What goes along, on the grey strip above the text.
    private func attached(_ model: AgentChatModel, _ page: AgentScreen?) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            if let page { AttachedLine(glyph: page.glyph, text: page.title) { model.attachPage = false } }
            ForEach(model.files) { f in AttachedLine(glyph: "paperclip", text: f.name) { model.files.removeAll { $0.id == f.id } } }
            if let s = model.selection { AttachedLine(glyph: "message-square-text", text: s.replacingOccurrences(of: "\n", with: " ")) { model.selection = nil } }
        }
        .padding(.horizontal, 10).padding(.vertical, 6)
    }

    private func send(_ model: AgentChatModel) -> some View {
        let empty = model.draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        let stops = model.working && empty
        return Button { Task { if stops { await model.stop(app) } else { await model.send(app) } } } label: {
            Image(systemName: stops ? "stop.fill" : "arrow.up").font(.system(size: stops ? 9 : 12, weight: .semibold))
                .foregroundStyle(stops ? Color.cText : empty ? Color.cText3 : .white)
                .frame(width: 26, height: 26)
                .background(stops ? Color.cHover : empty ? .clear : Color.cAccentFill, in: Circle())
                .overlay(Circle().strokeBorder(empty ? Color.cBorder : .clear, lineWidth: 1))
                .contentShape(Circle())
        }
        .buttonStyle(.plain).disabled(empty && !stops)
        .accessibilityLabel(stops ? "Stop" : "Send")
        .help(stops ? "Stop" : model.working ? "Send when this answer is done (Return)" : "Send (Return)")
        .padding(.leading, 4)
    }
}

/// One thing that goes along with the question.
private struct AttachedLine: View {
    let glyph: String
    let text: String
    let remove: () -> Void
    @State private var hover = false

    var body: some View {
        HStack(spacing: 7) {
            Glyph(name: glyph, size: 13).foregroundStyle(Color.cText2)
            Text(text).font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(1)
            Spacer(minLength: 4)
            Button(action: remove) { Glyph(name: "x", size: 11).foregroundStyle(Color.cText3).frame(width: 18, height: 18).contentShape(Rectangle()) }
                .buttonStyle(.plain).opacity(hover ? 1 : 0).accessibilityLabel("Remove \(text)")
        }
        .frame(height: 18).contentShape(Rectangle())
        .onHover { hover = $0 }
    }
}

/// A quiet round icon button.
private struct PanelIcon<Icon: View>: View {
    let help: String
    var on = false
    let action: () -> Void
    @ViewBuilder let icon: Icon
    @State private var hover = false

    var body: some View {
        Button(action: action) {
            icon.foregroundStyle(on ? Color.cText : Color.cText2)
                .frame(width: 26, height: 26)
                .background(on || hover ? Color.cHover : .clear, in: Circle())
                .contentShape(Circle())
        }
        .buttonStyle(.plain).help(help).accessibilityLabel(help)
        .accessibilityAddTraits(on ? .isSelected : [])
        .onHover { hover = $0 }
    }
}

// MARK: - Who answers, and how hard it thinks

private struct AgentModelButton: View {
    @State private var hover = false

    var body: some View {
        let model = AgentChatModel.shared
        let on = model.menu == .models
        Button { model.menu = on ? nil : .models } label: {
            HStack(spacing: 5) {
                switch model.engine {
                case .local(let kind):
                    let choice = model.choice(kind)
                    if let p = AgentProvider.all.first(where: { $0.id == kind.id }) { AgentProviderLogo(provider: p, size: 13) }
                    Text(LocalAgentCenter.shared.status(kind.id).models.first { $0.id == choice.model }?.title ?? kind.title).foregroundStyle(Color.cText2).lineLimit(1)
                    if let e = choice.effort { Text(LocalAgentText.effort(e)).foregroundStyle(Color.cText3).lineLimit(1).layoutPriority(1) }
                case .server: Text("Workspace model").foregroundStyle(Color.cText2)
                case nil: Text("Choose a model").foregroundStyle(Color.cText3)
                }
                Glyph(name: "chevron-down", size: 11).foregroundStyle(Color.cText3)
            }
            .font(.inter(12.5))
            .padding(.horizontal, 7).frame(height: 26)
            .background(on || hover ? Color.cHover : .clear, in: RoundedRectangle(cornerRadius: 7))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain).padding(.leading, -5)
        .help("Model and reasoning").onHover { hover = $0 }
    }
}

// MARK: - Menus

private struct AgentPanelMenuView: View {
    @Environment(AppModel.self) private var app
    let menu: AgentPanelMenu
    let pickFile: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            switch menu {
            case .plus:
                MenuLine(title: "File", glyph: "paperclip", trailing: "⌘⇧U", action: pickFile)
                MenuLine(title: "Skill", glyph: "wand-sparkles", more: true) { AgentChatModel.shared.menu = .skills }
            case .skills: SkillChoices()
            case .models: ModelChoices()
            }
        }
        .padding(4)
        .frame(width: menu == .plus ? 190 : 270)
        .panelSurface()
        .transition(.opacity)
    }
}

private struct MenuLine: View {
    let title: String
    var glyph: String?
    var detail: String?
    var trailing: String?
    var checked = false
    var more = false
    let action: () -> Void
    @State private var hover = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 8) {
                if let glyph { Glyph(name: glyph, size: 14).foregroundStyle(Color.cText2) }
                Text(title).font(.inter(13)).foregroundStyle(Color.cText).lineLimit(1)
                if let detail { Text(detail).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1) }
                Spacer(minLength: 6)
                if let trailing { Text(trailing).font(.inter(12)).foregroundStyle(Color.cText3) }
                if checked { Glyph(name: "check", size: 13).foregroundStyle(Color.cText2) }
                if more { Glyph(name: "chevron-right", size: 12).foregroundStyle(Color.cText3) }
            }
            .padding(.horizontal, 8).frame(height: 30)
            .background(hover ? Color.cMenuActive : .clear, in: RoundedRectangle(cornerRadius: 6))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain).onHover { hover = $0 }
        .accessibilityAddTraits(checked ? .isSelected : [])
    }
}

/// A list as tall as what is in it, up to a limit, then it scrolls.
private struct ShortScroll<Content: View>: View {
    var limit: CGFloat
    @ViewBuilder let content: Content
    @State private var height: CGFloat = 0
    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) { content }
                .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { height = $0 }
        }
        .frame(height: min(max(height, 1), limit))
        .scrollBounceBehavior(.basedOnSize)
    }
}

private struct SkillChoices: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let model = AgentChatModel.shared
        if !model.state.skills.isEmpty {
            ShortScroll(limit: 240) {
                ForEach(model.state.skills) { s in
                    MenuLine(title: s.name, detail: s.team?.key) { model.menu = nil; model.runSkill(s, app) }
                }
            }
            Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline).padding(.vertical, 4)
        }
        MenuLine(title: "Create skill…", glyph: "plus") {
            model.close()
            model.skillForm = AgentSkillForm(teamId: nil)
            app.go(.settings(.agent))
            app.settingsScrollTarget = "skills"
        }
    }
}

private struct ModelChoices: View {
    @Environment(AppModel.self) private var app
    @State private var query = ""

    var body: some View {
        let model = AgentChatModel.shared, center = LocalAgentCenter.shared
        let kinds = center.prefs.active
        let count = kinds.reduce(0) { $0 + center.status($1.id).models.count }
        if count > 14 {
            TextField("Find a model", text: $query).textFieldStyle(.plain).font(.inter(13)).padding(.horizontal, 8).frame(height: 30)
            Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline).padding(.bottom, 4)
        }
        ShortScroll(limit: 270) {
            ForEach(kinds) { kind in
                let status = center.status(kind.id)
                let shown = status.models.filter { query.isEmpty || $0.title.localizedCaseInsensitiveContains(query) }
                if !shown.isEmpty || query.isEmpty {
                    Text(kind.title).font(.inter(12)).foregroundStyle(Color.cText3).padding(.horizontal, 8).frame(height: 26)
                }
                if !status.isReady, query.isEmpty, status.state != .unknown {
                    Text(LocalAgentText.detail(kind, status)).font(.inter(12.5)).foregroundStyle(Color.cText2).padding(.horizontal, 8).padding(.bottom, 6)
                        .fixedSize(horizontal: false, vertical: true)
                } else {
                    ForEach(shown) { m in
                        MenuLine(title: m.title, checked: model.engine == .local(kind) && model.choice(kind).model == m.id) { model.pick(.local(kind), model: m.id); model.focusRequest += 1 }
                    }
                }
            }
            if model.settings.modelReady ?? kinds.isEmpty, query.isEmpty {
                Text("API key").font(.inter(12)).foregroundStyle(Color.cText3).padding(.horizontal, 8).frame(height: 26)
                MenuLine(title: "Workspace model", checked: model.engine == .server) { model.pick(.server); model.focusRequest += 1 }
            }
        }
        if case .local(let kind)? = model.engine {
            let choice = model.choice(kind)
            if let m = center.status(kind.id).models.first(where: { $0.id == choice.model }), m.efforts.count > 1 {
                Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline).padding(.vertical, 4)
                HStack {
                    Text("Reasoning").foregroundStyle(Color.cText3)
                    Spacer()
                    Text(LocalAgentText.effort(choice.effort ?? "")).foregroundStyle(Color.cText)
                }
                .font(.inter(12)).padding(.horizontal, 8).padding(.top, 4)
                EffortTrack(levels: m.efforts, level: choice.effort) { model.setEffort($0, kind) }.padding(.horizontal, 8).padding(.vertical, 8)
            }
        }
        Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline).padding(.vertical, 4)
        MenuLine(title: "Agent settings…") { model.close(); app.go(.settings(.agent)) }
    }
}

/// Reasoning from least to most: click a step or drag along it.
struct EffortTrack: View {
    let levels: [String]
    let level: String?
    let set: (String) -> Void

    var body: some View {
        let at = level.flatMap { levels.firstIndex(of: $0) } ?? 0
        HStack(spacing: 3) {
            ForEach(Array(levels.enumerated()), id: \.element) { i, name in
                RoundedRectangle(cornerRadius: 3).fill(i <= at ? Color.cAccentFill : Color.cSelected).frame(height: 8)
                    .frame(maxWidth: .infinity).frame(height: 20).contentShape(Rectangle())
                    .help(LocalAgentText.effort(name))
            }
        }
        .overlay {
            GeometryReader { geo in
                Color.clear.contentShape(Rectangle()).gesture(DragGesture(minimumDistance: 0).onChanged { g in
                    let i = min(levels.count - 1, max(0, Int(g.location.x / max(geo.size.width, 1) * CGFloat(levels.count))))
                    if levels[i] != level { set(levels[i]) }
                })
            }
        }
        .accessibilityElement()
        .accessibilityLabel("Reasoning").accessibilityValue(LocalAgentText.effort(level ?? levels.first ?? ""))
        .accessibilityAdjustableAction { d in
            let i = d == .increment ? at + 1 : at - 1
            if levels.indices.contains(i) { set(levels[i]) }
        }
    }
}
