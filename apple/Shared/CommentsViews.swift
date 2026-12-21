import SwiftUI
import UniformTypeIdentifiers
import TangentKit
#if os(macOS)
import AppKit
#endif

// Emoji (picker, reactions, custom emoji), comment attachments, inline-comment highlights,
// comment links and issues from comments, and editing who follows issues. The data side is
// `TangentKit/Workspace+Comments.swift` and `server/src/comments.rs`.

// MARK: Emoji

/// One emoji: the character, or a workspace emoji's image (`:name:`).
struct EmojiGlyph: View {
    @Environment(AppModel.self) private var app
    let value: String
    var size: CGFloat = 14
    @State private var loaded = 0

    var body: some View {
        if let custom = app.workspace.customEmoji(for: value) {
            Group {
                if let image = MediaCache.shared.image(custom.url) {
                    #if os(macOS)
                    Image(nsImage: image).resizable().scaledToFit()
                    #else
                    Image(uiImage: image).resizable().scaledToFit()
                    #endif
                } else {
                    RoundedRectangle(cornerRadius: 3).fill(Color.cBorder)
                }
            }
            .frame(width: size + 2, height: size + 2)
            .id(loaded)
            .onReceive(NotificationCenter.default.publisher(for: MediaCache.didLoad)) { n in
                if (n.object as? String) == custom.url { loaded += 1 }
            }
            .help(custom.shortcode)
            .accessibilityLabel(custom.shortcode)
        } else {
            Text(value).font(.system(size: size))
        }
    }
}

/// The emoji picker: a search field, the workspace's own emoji, then every named emoji by
/// category. Typing or pasting any emoji into the search offers it as is.
struct EmojiPicker: View {
    @Environment(AppModel.self) private var app
    let pick: (String) -> Void
    @State private var query = ""
    @FocusState private var searching: Bool

    private let columns = Array(repeating: GridItem(.fixed(30), spacing: 2), count: 9)

    var body: some View {
        let ws = app.workspace
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 6) {
                Image(systemName: "magnifyingglass").font(.system(size: 11)).foregroundStyle(Color.cText3)
                TextField("Search emoji…", text: $query).textFieldStyle(.plain).font(.inter(13)).focused($searching)
                    .onSubmit { if let first = ws.emojiChoices(matching: query, limit: 1).first { pick(first.value) } }
            }
            .padding(.horizontal, 10).frame(height: 32)
            Rectangle().fill(Color.cBorder).frame(height: 1)
            ScrollView {
                LazyVGrid(columns: columns, alignment: .leading, spacing: 2, pinnedViews: []) {
                    if query.isEmpty {
                        let custom = ws.sortedCustomEmoji
                        if !custom.isEmpty {
                            section("Workspace")
                            ForEach(custom) { e in cell(e.shortcode, name: e.name) }
                        }
                        ForEach(EmojiCatalog.Category.allCases, id: \.self) { cat in
                            section(cat.title)
                            ForEach(EmojiCatalog.all.filter { $0.category == cat }, id: \.emoji) { e in cell(e.emoji, name: e.names[0]) }
                        }
                    } else {
                        let found = ws.emojiChoices(matching: query, limit: 120)
                        if found.isEmpty {
                            Text("No emoji match").font(.inter(12.5)).foregroundStyle(Color.cText3).padding(8)
                                .gridCellColumns(9)
                        }
                        ForEach(found) { e in cell(e.value, name: e.name) }
                    }
                }
                .padding(6)
            }
            .frame(height: 260)
        }
        .frame(width: 300)
        .background(Color.cPanelRaised)
        .onAppear { searching = true }
    }

    private func section(_ title: String) -> some View {
        Text(title).font(.inter(11.5, .medium)).foregroundStyle(Color.cText3)
            .frame(maxWidth: .infinity, alignment: .leading).padding(.top, 6).padding(.leading, 2)
            .gridCellColumns(9)
    }

    private func cell(_ value: String, name: String) -> some View {
        Button { pick(value) } label: {
            EmojiGlyph(value: value, size: 19).frame(width: 30, height: 30).contentShape(Rectangle())
        }
        .buttonStyle(HoverRowStyle())
        .help(":\(name):")
        .accessibilityLabel(name.replacingOccurrences(of: "_", with: " "))
    }
}

/// The "add reaction" button: opens the picker and toggles my reaction with what was picked.
struct AddReactionButton: View {
    @Environment(AppModel.self) private var app
    let target: ReactionTarget
    var compact = false
    @State private var open = false

    var body: some View {
        Button { open = true } label: {
            Glyph(name: "smile", size: 14).foregroundStyle(Color.cText3)
                .frame(width: compact ? 22 : 28, height: compact ? 22 : 24)
                .overlay { if !compact { Capsule().strokeBorder(Color.cBorder, lineWidth: 1) } }
                .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .help("Add reaction").accessibilityLabel("Add reaction")
        .popover(isPresented: $open, arrowEdge: .bottom) {
            EmojiPicker { e in app.workspace.toggleReaction(e, on: target); open = false }
        }
    }
}

/// Inserts an emoji into a named editor (the comment box's emoji button).
struct InsertEmojiButton: View {
    let editor: String
    @State private var open = false

    var body: some View {
        Button { open = true } label: {
            Glyph(name: "smile", size: 14).foregroundStyle(Color.cText3)
                .frame(width: 24, height: 24).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help("Insert emoji (or type : and a name)").accessibilityLabel("Insert emoji")
        .popover(isPresented: $open, arrowEdge: .bottom) {
            EmojiPicker { e in MarkdownEditorController.named(editor)?.insertEmoji(e); open = false }
        }
    }
}

// MARK: Attachments in comments

/// Attaches files to a named editor: the paperclip button. ⌘⇧A in the editor and dropping or
/// pasting files do the same, through `MarkdownEditorController.attach` (one upload path).
struct AttachFilesButton: View {
    let editor: String
    #if os(iOS)
    @State private var importing = false
    #endif

    var body: some View {
        Button {
            guard let c = MarkdownEditorController.named(editor) else { return }
            #if os(macOS)
            FileChooser.choose(for: c)
            #else
            importing = true
            #endif
        } label: {
            Glyph(name: "paperclip", size: 14).foregroundStyle(Color.cText3).frame(width: 24, height: 24).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help("Attach files (⌘⇧A, or drop them in)").accessibilityLabel("Attach files")
        #if os(iOS)
        .fileImporter(isPresented: $importing, allowedContentTypes: [.item], allowsMultipleSelection: true) { result in
            guard case .success(let urls) = result, let c = MarkdownEditorController.named(editor) else { return }
            for url in urls {
                let scoped = url.startAccessingSecurityScopedResource()
                defer { if scoped { url.stopAccessingSecurityScopedResource() } }
                if let data = try? Data(contentsOf: url) { c.attachAtCaretOrEnd(data, filename: url.lastPathComponent) }
            }
        }
        #endif
    }
}

#if os(macOS)
/// The file chooser behind the paperclip and ⌘⇧A: a sheet on the editor's window.
enum FileChooser {
    @MainActor static func choose(for c: MarkdownEditorController) {
        guard !AppModel.automated else { return }   // automation attaches with `editor <name> attach <path>`
        let panel = NSOpenPanel()
        panel.allowsMultipleSelection = true
        panel.canChooseDirectories = false
        let done: (NSApplication.ModalResponse) -> Void = { r in
            guard r == .OK else { return }
            for url in panel.urls { if let data = try? Data(contentsOf: url) { c.attachAtCaretOrEnd(data, filename: url.lastPathComponent) } }
        }
        if let window = c.view?.window { panel.beginSheetModal(for: window, completionHandler: done) } else { panel.begin(completionHandler: done) }
    }
}
#endif

// MARK: Inline comments

extension MarkdownEditorController {
    func setHighlights(_ ranges: [NSRange]) {
        guard ranges != highlights else { return }
        highlights = ranges
        #if os(macOS)
        (view as? MarkdownNSTextView)?.restyle()
        #else
        (view as? MarkdownUITextView)?.restyle()
        #endif
    }

    /// Shades inline-comment anchors (after Markdown styling).
    func shadeHighlights(_ storage: NSTextStorage) {
        let n = storage.length
        for r in highlights where r.location + r.length <= n {
            storage.addAttribute(.backgroundColor, value: Tokens.accent.withAlphaComponent(0.16), range: r)
            storage.addAttribute(.underlineStyle, value: NSUnderlineStyle.single.rawValue, range: r)
            storage.addAttribute(.underlineColor, value: Tokens.accent.withAlphaComponent(0.55), range: r)
        }
    }
}

/// The quoted description text an inline comment was left on, above its thread.
struct InlineQuote: View {
    let quote: String
    let found: Bool

    var body: some View {
        HStack(alignment: .top, spacing: 8) {
            RoundedRectangle(cornerRadius: 1).fill(found ? Color.cAccent.opacity(0.7) : Color.cBorder).frame(width: 2)
            VStack(alignment: .leading, spacing: 2) {
                Text(quote).font(.inter(12.5)).foregroundStyle(found ? Color.cText2 : Color.cText3)
                    .strikethrough(!found, color: Color.cText3).lineLimit(3)
                if !found { Text("This text was changed in the description").font(.inter(11.5)).foregroundStyle(Color.cText3) }
            }
        }
        .fixedSize(horizontal: false, vertical: true)
        .accessibilityElement(children: .combine)
        .accessibilityLabel("Comment on: \(quote)")
    }
}

/// The comment box's header while it holds a comment on part of the description.
struct InlineDraftBanner: View {
    @Environment(AppModel.self) private var app
    let draft: InlineDraft

    var body: some View {
        HStack(alignment: .top, spacing: 8) {
            InlineQuote(quote: draft.quote, found: true)
            Spacer(minLength: 8)
            Button { app.inlineDraft = nil } label: {
                Glyph(name: "x", size: 12).foregroundStyle(Color.cText3).frame(width: 18, height: 18).contentShape(Rectangle())
            }
            .buttonStyle(.plain).help("Comment on the whole issue instead")
        }
    }
}

/// A comment waiting to be posted on a span of an issue's description.
struct InlineDraft: Equatable {
    var issueId: String
    var quote: String
    var offset: Int
}

extension AppModel {
    /// "Comment" on selected description text: the comment box quotes it until posted.
    @discardableResult
    /// The selection is in the description editor's live text, which may hold unsaved edits:
    /// those are saved first and the quote is cut from that text (`Workspace.inlineQuote`).
    func startInlineComment(issueId: String, range: NSRange) -> Bool {
        let live = MarkdownEditorController.named("description").flatMap { $0.view == nil ? nil : $0.text }
        guard let q = workspace.inlineQuote(issueId: issueId, liveText: live, range: range) else { return false }
        inlineDraft = InlineDraft(issueId: issueId, quote: q.quote, offset: q.offset)
        MarkdownEditorController.named("comment")?.focus()
        return true
    }

    /// The comment box's send: on the quoted description text when there is one, else on the issue.
    @discardableResult
    func postComment(issueId: String, body: String) -> String? {
        if let d = inlineDraft, d.issueId == issueId {
            inlineDraft = nil
            return workspace.addInlineComment(issueId: issueId, body: body, quote: d.quote, offset: d.offset)
        }
        return workspace.addComment(issueId: issueId, body: body)
    }

    // MARK: Comment links and issues from comments

    /// "Copy link" on a comment: the server address when connected (it opens the app).
    @discardableResult
    func copyCommentLink(_ id: String) -> String {
        let link = workspace.commentLink(id, server: sync.config?.url)
        copy(link)
        return link
    }

    /// Opens the issue a comment is on with the comment in view (a `tangent://comment/<id>` link).
    func openComment(_ id: String) {
        // A comment on a page opens the page with its thread in view (DocumentViews.swift).
        if let c = workspace.comments[id], let doc = c.documentId {
            let rid = c.parentId ?? c.id
            if workspace.comments[rid]?.isResolved == true { DocumentsUI.shared.showResolved.insert(doc); expandedResolved.insert(rid) }
            go(.document(doc)); focusedCommentId = id
            return
        }
        guard let c = workspace.comments[id], let issueId = c.issueId else { return }
        let rid = c.parentId ?? c.id
        if workspace.comments[rid]?.isResolved == true { expandedResolved.insert(rid) }
        open(issueId)
        focusedCommentId = id
    }

    /// "New issue from comment": the composer, quoting the comment and linking back to it.
    func newIssue(fromComment id: String) {
        guard let f = workspace.issueFields(fromComment: id, server: sync.config?.url) else { return }
        var d = NewIssueDraft(f)
        d.stateId = d.stateId ?? workspace.defaultState(team: d.teamId)?.id
        newIssue = d
    }
}

// MARK: Following

/// Who follows the chosen issues: me, and everyone else who can see them, with a tick for those
/// who follow all of them (a dash for some). Toggling adds or removes them on every issue.
struct FollowersEditor: View {
    @Environment(AppModel.self) private var app
    let issueIds: [String]
    @State private var query = ""

    var body: some View {
        let ws = app.workspace
        let people = ws.possibleFollowers(issueIds).filter { query.isEmpty || $0.name.localizedCaseInsensitiveContains(query) }
        VStack(alignment: .leading, spacing: 0) {
            TextField("Add or remove followers…", text: $query).textFieldStyle(.plain).font(.inter(13))
                .padding(.horizontal, 10).frame(height: 32)
            Rectangle().fill(Color.cBorder).frame(height: 1)
            ScrollView {
                VStack(spacing: 0) {
                    ForEach(people) { u in
                        let state = ws.followState(issueIds, userId: u.id)
                        Button { ws.setFollowing(issueIds, state != .all, userId: u.id) } label: {
                            HStack(spacing: 8) {
                                Image(systemName: state == .all ? "checkmark.square.fill" : state == .some ? "minus.square.fill" : "square")
                                    .font(.system(size: 13)).foregroundStyle(state == .none ? Color.cText3 : Color.cAccent)
                                Avatar(user: u, size: 18)
                                Text(u.id == ws.meId ? "\(u.name) (you)" : u.name).font(.inter(13)).foregroundStyle(Color.cText).lineLimit(1)
                                Spacer(minLength: 0)
                            }
                            .padding(.horizontal, 10).frame(height: 30).contentShape(Rectangle())
                        }
                        .buttonStyle(HoverRowStyle())
                        .accessibilityAddTraits(state == .all ? .isSelected : [])
                    }
                }
                .padding(4)
            }
            .frame(maxHeight: 280)
        }
        .frame(width: 260)
        .background(Color.cPanelRaised)
    }
}

// MARK: Settings › Emoji

/// The workspace's own emoji: admins add PNG, JPEG or GIF images and name them.
struct EmojiSettings: View {
    @Environment(AppModel.self) private var app
    @State private var name = ""
    @State private var error: String?
    @State private var busy = false
    #if os(iOS)
    @State private var importing = false
    #endif

    var body: some View {
        let ws = app.workspace
        let admin = ws.me?.isAdmin == true
        VStack(alignment: .leading, spacing: 0) {
            Text("Emoji").font(.inter(20, .semibold)).foregroundStyle(Color.cText).padding(.bottom, 6)
            Text("Your workspace's own emoji, for reactions and text as :name:.").font(.inter(13)).foregroundStyle(Color.cText3).padding(.bottom, 24)
            if admin {
                SettingsSection(title: "Add emoji", detail: "A square PNG, JPEG or GIF of at most 512 KB. Names use letters, digits, _, + and -.") {
                    SettingsRow(label: "Name", last: true) {
                        HStack(spacing: 8) {
                            TextField("party_parrot", text: $name).textFieldStyle(.roundedBorder).frame(width: 180)
                            Button(busy ? "Uploading…" : "Choose image…") { choose() }.disabled(busy || EmojiNameRule.clean(name) == nil)
                        }
                    }
                }
                if let error { Text(error).font(.inter(12.5)).foregroundStyle(.red).padding(.top, -20).padding(.bottom, 20) }
            }
            SettingsSection(title: "Workspace emoji", detail: ws.customEmoji.isEmpty ? "None yet." : nil) {
                ForEach(Array(ws.sortedCustomEmoji.enumerated()), id: \.element.id) { i, e in
                    SettingsRow(label: e.shortcode, detail: e.creatorId.flatMap { ws.users[$0]?.name }.map { "Added by \($0)" }, last: i == ws.customEmoji.count - 1) {
                        HStack(spacing: 12) {
                            EmojiGlyph(value: e.shortcode, size: 22)
                            if admin || e.creatorId == ws.meId {
                                Button("Remove") { ws.removeCustomEmoji(e.id) }.buttonStyle(.plain).font(.inter(12.5)).foregroundStyle(Color.cText3)
                            }
                        }
                    }
                }
            }
        }
        #if os(iOS)
        .fileImporter(isPresented: $importing, allowedContentTypes: [.png, .jpeg, .gif]) { result in
            guard case .success(let url) = result else { return }
            let scoped = url.startAccessingSecurityScopedResource()
            defer { if scoped { url.stopAccessingSecurityScopedResource() } }
            if let data = try? Data(contentsOf: url) { Task { await add(data, filename: url.lastPathComponent) } }
        }
        #endif
    }

    private func choose() {
        #if os(macOS)
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [.png, .jpeg, .gif]
        panel.begin { r in
            guard r == .OK, let url = panel.url, let data = try? Data(contentsOf: url) else { return }
            Task { await add(data, filename: url.lastPathComponent) }
        }
        #else
        importing = true
        #endif
    }

    /// Uploads the image and adds the emoji (also used by automation).
    func add(_ data: Data, filename: String) async {
        busy = true
        defer { busy = false }
        error = await app.addCustomEmoji(name: name, data: data, filename: filename)
        if error == nil { name = "" }
    }
}

enum EmojiNameRule {
    /// `:Party_Parrot:` → `party_parrot`, or nil when it is not a usable name (as the server checks).
    static func clean(_ raw: String) -> String? {
        let n = raw.trimmingCharacters(in: CharacterSet(charactersIn: ": ")).lowercased()
        let ok = (2...32).contains(n.count) && n.allSatisfy { ($0.isASCII && ($0.isLetter || $0.isNumber)) || "_+-".contains($0) }
        return ok ? n : nil
    }
}

extension AppModel {
    /// Uploads an image and adds it as a workspace emoji. Returns why it failed, or nil.
    func addCustomEmoji(name: String, data: Data, filename: String) async -> String? {
        guard let clean = EmojiNameRule.clean(name) else { return "Names are 2-32 letters, digits, _, + or -." }
        guard workspace.me?.isAdmin == true else { return "Only workspace admins can add emoji." }
        let type = UTType(filenameExtension: (filename as NSString).pathExtension)?.preferredMIMEType ?? "application/octet-stream"
        do {
            let file = try await sync.upload(data, filename: filename, contentType: type)
            workspace.lastError = nil
            workspace.addCustomEmoji(name: clean, fileId: file.id)
            return nil
        } catch {
            return "The image could not be uploaded."
        }
    }
}

/// "Comment" on text selected in an issue's description: the comment box then quotes it.
struct InlineCommentButton: View {
    @Environment(AppModel.self) private var app
    let issueId: String
    @State private var tick = 0

    var body: some View {
        // Read through the controller so a selection change redraws this button.
        let c = MarkdownEditorController.named("description")
        let sel = c?.selection ?? NSRange(location: 0, length: 0)
        let _ = tick
        Group {
            if sel.length > 0 {
                Button { app.startInlineComment(issueId: issueId, range: sel) } label: {
                    HStack(spacing: 5) {
                        Glyph(name: "message-square", size: 12)
                        Text("Comment").font(.inter(12, .medium))
                    }
                    .foregroundStyle(Color.cText2)
                    .padding(.horizontal, 8).frame(height: 24)
                    .background(Color.cPanel, in: Capsule())
                    .overlay(Capsule().strokeBorder(Color.cBorder, lineWidth: 1))
                    .contentShape(Capsule())
                }
                .buttonStyle(.plain)
                .help("Comment on the selected text")
            }
        }
        .task { try? await Task.sleep(for: .milliseconds(300)); tick += 1 }
    }
}
