import SwiftUI
import Observation
import TangentKit

// Documents (DOC-01..06, DOC-12..14, PROJ-12, INIT-11): the Documents page with Recent, My documents, Shared
// with me and Workspace; a page with its place, sharing, followers, sub-pages, references and
// comments (inline on selected text or not); and the Documents sections on a project, an
// initiative and an issue. The rules live on the server (server/src/documents.rs) and in the kit
// (Workspace+Documents.swift); these views only call them.

/// Page state that outlives a view: the Documents tab, open sheets, and inline comment drafts.
@MainActor
@Observable
final class DocumentsUI {
    static let shared = DocumentsUI()
    var tab: DocumentsTab = .recent
    /// The page whose Share sheet is open.
    var sharing: String?
    /// Pages showing their resolved threads.
    var showResolved: Set<String> = []
    /// A comment waiting for its text, on selected text of a page.
    var inlineDraft: (documentId: String, quote: String, offset: Int)?

    /// Where "New page" on the Documents page puts a page.
    var newPagePlace: DocumentPlace { tab == .workspace ? .workspace : .personal }

    /// Starts a comment on the selected text of a page's body editor.
    @discardableResult
    func startInlineComment(_ ws: Workspace, documentId: String, range: NSRange) -> Bool {
        let live = MarkdownEditorController.named(DocumentPage.bodyEditor).flatMap { $0.view == nil ? nil : $0.text }
        guard let q = ws.documentQuote(documentId, liveText: live, range: range) else { return false }
        inlineDraft = (documentId, q.quote, q.offset)
        MarkdownEditorController.named(DocumentPage.commentEditor)?.focus()
        return true
    }

    /// The comment box's send: on the quoted text when there is a draft for this page.
    @discardableResult
    func post(_ ws: Workspace, documentId: String, body: String) -> String? {
        if let d = inlineDraft, d.documentId == documentId {
            inlineDraft = nil
            return ws.addDocumentComment(documentId, body: body, quote: d.quote, offset: d.offset)
        }
        return ws.addDocumentComment(documentId, body: body)
    }
}

/// A page's icon: its emoji when it has one, else a document glyph.
struct DocumentGlyph: View {
    let document: TangentKit.Document
    var size: CGFloat = 15

    var body: some View {
        if let icon = document.icon, !icon.isEmpty {
            Text(icon).font(.system(size: size))
        } else {
            Glyph(name: "file-text", size: size).foregroundStyle(Color.cText2)
        }
    }
}

/// The icon of a place: a lock for private pages, a globe for the workspace, the team's, a
/// project's box, an initiative's target, an issue's.
struct PlaceIcon: View {
    @Environment(AppModel.self) private var app
    let place: DocumentPlace
    var size: CGFloat = 13

    var body: some View {
        switch place {
        case .personal: Image(systemName: "lock").font(.system(size: size - 2, weight: .medium)).foregroundStyle(Color.cText3)
        case .workspace: Image(systemName: "globe").font(.system(size: size - 1)).foregroundStyle(Color.cText3)
        case .team(let id):
            #if os(macOS)
            if let t = app.workspace.teams[id] { TeamIcon(team: t, size: size) } else { Glyph(name: "users", size: size) }
            #else
            let _ = id
            Glyph(name: "users", size: size).foregroundStyle(Color.cText3)
            #endif
        case .project: Glyph(name: "box", size: size).foregroundStyle(Color.cText3)
        case .initiative: Glyph(name: "target", size: size).foregroundStyle(Color.cText3)
        case .issue: Glyph(name: "copy", size: size).foregroundStyle(Color.cText3)
        }
    }
}

struct DocumentListHeader: View {
    var body: some View {
        HStack(spacing: 12) {
            Text("Title").frame(maxWidth: .infinity, alignment: .leading)
            Text("Location").frame(width: 150, alignment: .leading)
            Text("Updated").frame(width: 90, alignment: .leading)
            Text("Created by").frame(width: 70, alignment: .leading)
        }
        .font(.inter(12, .medium)).foregroundStyle(Color.cText3)
        .padding(.horizontal, PageRow<EmptyView>.contentLeading).frame(height: 32)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
    }
}

/// One page in a list, indented under its parent.
struct DocumentListRow: View {
    @Environment(AppModel.self) private var app
    let document: TangentKit.Document
    let depth: Int

    var body: some View {
        let ws = app.workspace
        let place = ws.place(ofDocument: document.id)
        PageRow(height: Tokens.rowHeight, action: { app.go(.document(document.id)) }) {
            HStack(spacing: 8) {
                if depth > 0 { Color.clear.frame(width: CGFloat(depth) * 18, height: 1) }
                DocumentGlyph(document: document, size: 14)
                Text(document.title).font(.inter(13.5, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                let n = ws.subPages(of: document.id).count
                if n > 0 && depth == 0 { Text("\(n)").font(.inter(12)).foregroundStyle(Color.cText3) }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            HStack(spacing: 6) {
                PlaceIcon(place: place, size: 12)
                Text(ws.placeTitle(place)).font(.inter(12.5)).foregroundStyle(Color.cText3).lineLimit(1)
            }
            .frame(width: 150, alignment: .leading)
            Text(DateText.relative(document.updatedAt)).font(.inter(12.5)).foregroundStyle(Color.cText3).frame(width: 90, alignment: .leading)
            AuthorAvatar(userId: document.creatorId, agentId: document.agentId, size: 18).frame(width: 70, alignment: .leading)
        }
        .contextMenu { DocumentMenuItems(documentId: document.id) }
    }
}

/// The page menu: new sub-page, move under another page, detach, copy link, delete.
struct DocumentMenuItems: View {
    @Environment(AppModel.self) private var app
    let documentId: String

    var body: some View {
        let ws = app.workspace
        if let d = ws.documents[documentId] {
            if ws.canAddSubPage(under: d.id) {
                Button("New sub-page") { if let id = ws.createDocument(title: "Untitled", parentId: d.id) { app.go(.document(id)) } }
            }
            if ws.canMoveDocument(d.id) {
                Menu("Move to…") {
                    let candidates = ws.parentCandidates(forDocument: d.id)
                    if candidates.isEmpty { Text("No page has room for it") }
                    ForEach(candidates) { p in Button(p.title) { ws.reparentDocument(d.id, under: p.id) } }
                }
                if d.parentId != nil { Button("Detach from parent page") { ws.detachDocument(d.id) } }
            }
            if ws.canShareDocument(d.id) { Button("Share…") { DocumentsUI.shared.sharing = d.id } }
            Button("Copy link") { app.copy(Workspace.documentLink(d.id)) }
            DocumentCollabMenuItems(documentId: d.id)
            AgentEditMenuItems(documentId: d.id)  // DOC-10 (AIWritingViews.swift)
            if ws.canEditDocument(d.id) {
                Divider()
                Button("Delete page", role: .destructive) {
                    let back: Destination = d.parentId.map { .document($0) } ?? .documents
                    ws.deleteDocument(d.id)
                    if app.destination == .document(d.id) { app.go(back) }
                }
            }
        }
    }
}

// MARK: - A page

struct DocumentPage: View {
    @Environment(AppModel.self) private var app
    let documentId: String
    var compact = false
    @State private var title = ""
    @State private var text = ""
    @State private var editingBody = false
    /// The open editor's view of the shared body: merges co-editors' changes into unsent typing (DOC-07).
    @State private var sync: DocumentBodySync?
    @State private var saveTask: Task<Void, Never>?
    @State private var comment = ""
    @FocusState private var titleFocused: Bool

    static let bodyEditor = "document-body"
    static let commentEditor = "document-comment"

    var body: some View {
        // The editor exists only with the page's text in it: it saves what it holds.
        Group {
            if let d = app.workspace.documents[documentId], !app.workspace.hasDetail(.document(documentId)) {
                VStack(alignment: .leading, spacing: 22) {
                    Text(d.title.isEmpty ? "Untitled" : d.title).font(.inter(compact ? 24 : 30, .semibold)).foregroundStyle(Color.cText)
                    DetailPlaceholder(ref: .document(d.id), lines: 5)
                    Spacer(minLength: 0)
                }
                .padding(.horizontal, compact ? 18 : 64).padding(.vertical, compact ? 38 : 48)
                .frame(maxWidth: 860, alignment: .leading)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
            } else {
                page
            }
        }
        .holdsDetail(.document(documentId))
    }

    @ViewBuilder private var page: some View {
        let ws = app.workspace
        if let d = ws.documents[documentId] {
            let editable = ws.canEditDocument(d.id)
            ScrollViewReader { proxy in
                ScrollView {
                    VStack(alignment: .leading, spacing: 0) {
                        if compact { pageToolbar(d, editable: editable) }
                        ReminderBanner(target: .document(d.id)).padding(.top, 14)
                        TextField("Untitled", text: $title, axis: .vertical)
                            .textFieldStyle(.plain).font(.inter(compact ? 24 : 30, .semibold)).foregroundStyle(Color.cText)
                            .focused($titleFocused).disabled(!editable)
                            .onSubmit { ws.renameDocument(d.id, title) }
                            .padding(.top, 22)
                        byline(d).padding(.top, 8)
                        if !compact {
                            ForEach(ws.subPages(of: d.id)) { child in DocumentMiniRow(document: child) }
                                .padding(.top, 4)
                        }
                        DocumentAuthorshipLegend(documentId: d.id).padding(.top, 10)
                        AgentEditBar(documentId: d.id).padding(.top, 10)  // DOC-10
                        if editable, ws.offersTemplates(d.id) {  // DOC-11 (ProjectTemplateViews.swift)
                            DocumentTemplateStrip(documentId: d.id) {
                                if let n = ws.documents[d.id] { title = n.title; text = n.body }
                            }
                            .padding(.top, 14)
                        }
                        let anchors = ws.documentAnchors(d.id).filter { $0.range != nil }
                        MarkdownEditor(text: $text, placeholder: "Write something, or type / for blocks and @ to mention people and pages…", size: 15,
                                       editable: editable,
                                       onBeginEditing: { editingBody = true },
                                       onEndEditing: { editingBody = false; save() }, name: Self.bodyEditor,
                                       highlights: text == d.body ? anchors.compactMap(\.range) : [],
                                       onHighlightClick: { i in if anchors.indices.contains(i) { app.focusedCommentId = anchors[i].comment.id } })
                            .onContinuousHover { DocumentCollabUI.shared.hover(d.id, $0) }
                            .overlay(alignment: .topLeading) { HeadingLinkGutter(documentId: d.id) }
                            .overlay(alignment: .topLeading) { AgentEditGutter(documentId: d.id) }
                            .frame(minHeight: 120, alignment: .top)
                            .padding(.top, 18)
                        HStack { Spacer(); DocumentInlineCommentButton(documentId: d.id) }.padding(.top, 6)
                        if compact { DocumentSubPages(documentId: d.id).padding(.top, 22) }
                        DocumentReferences(documentId: d.id).padding(.top, 18)
                        comments(d).padding(.top, 30)
                    }
                    .padding(.horizontal, compact ? 18 : 64).padding(.vertical, compact ? 16 : 26)
                    .frame(maxWidth: 860, alignment: .leading)
                    .frame(maxWidth: .infinity)
                }
                .task(id: "\(documentId)|\(app.focusedCommentId ?? "")") {
                    guard let c = app.focusedCommentId.flatMap({ ws.comments[$0] }), c.documentId == documentId else { return }
                    for delay in [150, 400] {
                        try? await Task.sleep(for: .milliseconds(delay))
                        if Task.isCancelled { return }
                        proxy.scrollTo(CommentThreadCard.anchor(c.parentId ?? c.id), anchor: .top)
                    }
                }
            }
            #if os(macOS)
            .onChange(of: documentId, initial: true) { app.recordDocumentView(documentId) }
            #endif
            .onAppear { title = d.title; text = d.body; sync = DocumentBodySync(body: d.body, revision: d.revision); hookEditor() }
            .onChange(of: documentId) {
                title = ws.documents[documentId]?.title ?? ""; text = ws.documents[documentId]?.body ?? ""
                sync = ws.documents[documentId].map { DocumentBodySync(body: $0.body, revision: $0.revision) }
                hookEditor()
            }
            .onChange(of: d.title) { if !titleFocused { title = d.title } }
            // A co-editor's change (or the server's answer to mine) arrives live. The replica's
            // revision also moves when my own write is answered with no visible change to the row.
            .onChange(of: d.body) { takeIn() }
            .onChange(of: ws.revision) { takeIn() }
            .onChange(of: d.revision) {
                takeIn()
                Task { await DocumentCollabUI.shared.refreshAuthorship(app, documentId) }
            }
            // Pages save as you type.
            .onChange(of: text) {
                scheduleSave()
                if DocumentCollabUI.shared.authorshipOn.contains(documentId) { DocumentCollabUI.shared.applyTints(app, documentId) }
            }
            .onChange(of: titleFocused) { _, now in if !now { ws.renameDocument(d.id, title) } }
            .task(id: DocumentCollabUI.shared.pendingHeading.map { $0.documentId + "#" + $0.anchor } ?? "") { await revealPendingHeading() }
            .onDisappear { saveTask?.cancel(); save() }
            .overlay {
                if DocumentCollabUI.shared.historyFor == documentId {
                    ZStack {
                        Color.cScrim.onTapGesture { DocumentCollabUI.shared.historyFor = nil }
                        DocumentHistoryDialog(documentId: documentId)
                    }
                }
            }
            .sheet(isPresented: Binding(get: { compact && DocumentsUI.shared.sharing == documentId }, set: { if !$0 { DocumentsUI.shared.sharing = nil } })) {
                DocumentShareSheet(documentId: documentId)
            }
        } else {
            PageEmpty(glyph: "file-text", title: "This page isn't available", detail: "It was deleted, or it isn't shared with you anymore.")
        }
    }

    private func save() {
        let ws = app.workspace
        guard ws.documents[documentId] != nil, ws.canEditDocument(documentId), sync != nil || ws.hasDetail(.document(documentId)) else { return }
        var s = sync ?? DocumentBodySync(body: ws.documents[documentId]!.body, revision: ws.documents[documentId]!.revision)
        if let out = s.outgoing(text) { ws.saveDocumentBody(documentId, out.body, baseRevision: out.baseRevision) }
        sync = s
    }

    private func scheduleSave() {
        saveTask?.cancel()
        saveTask = Task { @MainActor in
            try? await Task.sleep(for: .milliseconds(450))
            if !Task.isCancelled { save() }
        }
    }

    /// Takes in the page's body as the replica has it now: merged into the editor's unsent text.
    private func takeIn() {
        let ws = app.workspace
        guard let d = ws.documents[documentId], !d.isTextMissing else { return }
        var s = sync ?? DocumentBodySync(body: d.body, revision: d.revision)
        if let merged = s.incoming(body: d.body, revision: d.revision, pending: ws.hasPendingBody(d.id), editor: text) { text = merged }
        sync = s
    }

    /// The body editor's heading links and authorship tints.
    private func hookEditor() {
        let id = documentId
        DispatchQueue.main.async {
            MarkdownEditorController.named(Self.bodyEditor)?.headingLink = { [app] h in app.copy(DocumentOutline.link(document: id, heading: h)) }
            DocumentCollabUI.shared.applyTints(app, id)
        }
    }

    /// A heading link opened this page: scroll to the heading once the editor has laid out.
    private func revealPendingHeading() async {
        guard let p = DocumentCollabUI.shared.pendingHeading, p.documentId == documentId else { return }
        for delay in [150, 450] {
            try? await Task.sleep(for: .milliseconds(delay))
            if Task.isCancelled { return }
            guard let h = DocumentOutline.heading(p.anchor, in: text) else { continue }
            MarkdownEditorController.named(Self.bodyEditor)?.reveal(h)
        }
        DocumentCollabUI.shared.pendingHeading = nil
    }

    /// Breadcrumb of parent pages, the place, and the page's actions.
    @ViewBuilder private func pageToolbar(_ d: TangentKit.Document, editable: Bool) -> some View {
        let ws = app.workspace
        HStack(spacing: 8) {
            DocumentPlaceMenu(documentId: d.id)
            ForEach(ws.ancestors(ofDocument: d.id)) { a in
                Glyph(name: "chevron-right", size: 11).foregroundStyle(Color.cText3)
                Button { app.go(.document(a.id)) } label: {
                    HStack(spacing: 5) { DocumentGlyph(document: a, size: 12); Text(a.title).font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(1) }
                }
                .buttonStyle(.plain)
            }
            if !editable {
                Text("View only").font(.inter(11.5, .medium)).foregroundStyle(Color.cText3)
                    .padding(.horizontal, 7).frame(height: 20).background(Color.cHover, in: Capsule())
            }
            Spacer()
            // INBOX-10: "Remind me" on a page (the banner below shows one that is set).
            // A chip, as on a project and an initiative, beside Following and Share.
            if ws.reminder(on: .document(d.id)) == nil { Chip { RemindMeMenu(target: .document(d.id)) } }
            DocumentFollowButton(documentId: d.id)
            if ws.canShareDocument(d.id) || !ws.shares(ofDocument: d.id).isEmpty {
                Button { DocumentsUI.shared.sharing = d.id } label: {
                    HStack(spacing: 5) {
                        Image(systemName: "person.badge.plus").font(.system(size: 11.5))
                        Text("Share").font(.inter(12.5, .medium))
                        let n = ws.shares(ofDocument: d.id).count
                        if n > 0 { Text("\(n)").font(.inter(12)).foregroundStyle(Color.cText3) }
                    }
                    .foregroundStyle(Color.cText2).padding(.horizontal, 9).frame(height: 26)
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain).help("Share this page with people")
            }
            Menu { DocumentMenuItems(documentId: d.id) } label: {
                Glyph(name: "ellipsis", size: 15).foregroundStyle(Color.cText2).frame(width: 26, height: 26).contentShape(Rectangle())
            }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            .help("Page actions")
        }
    }

    private func byline(_ d: TangentKit.Document) -> some View {
        let ws = app.workspace
        let creator = ws.author(d.creatorId, agent: d.agentId)?.signature ?? "Someone"
        let editor = d.updatedAt.timeIntervalSince(d.createdAt) >= 1 ? ws.author(d.updatedBy, agent: d.updatedByAgentId)?.signature : nil
        return HStack(spacing: 6) {
            AuthorAvatar(userId: d.creatorId, agentId: d.agentId, size: 16)
            Text("\(creator) created this \(DateText.relative(d.createdAt))" + (editor.map { " · edited by \($0) \(DateText.relative(d.updatedAt))" } ?? ""))
                .font(.inter(12.5)).foregroundStyle(Color.cText3)
            if !compact && ws.canAddSubPage(under: d.id) {
                Spacer(minLength: 8)
                Button {
                    if let id = ws.createDocument(title: "Untitled", parentId: d.id) { app.go(.document(id)) }
                } label: {
                    HStack(spacing: 4) { Glyph(name: "plus", size: 12); Text("Add page").font(.inter(12.5, .medium)) }
                        .foregroundStyle(Color.cText2)
                }.buttonStyle(.plain).fixedSize()
            }
        }
    }

    /// Threads on the page: open ones, resolved ones on request, and the comment box.
    @ViewBuilder private func comments(_ d: TangentKit.Document) -> some View {
        let ws = app.workspace
        let ui = DocumentsUI.shared
        let showResolved = ui.showResolved.contains(d.id)
        let threads = ws.documentThreads(d.id, includeResolved: showResolved)
        let resolved = ws.resolvedThreadCount(ofDocument: d.id)
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("Comments").font(.inter(14, .semibold)).foregroundStyle(Color.cText)
                Spacer()
                if resolved > 0 {
                    Button(showResolved ? "Hide resolved" : "Show resolved (\(resolved))") {
                        if showResolved { ui.showResolved.remove(d.id) } else { ui.showResolved.insert(d.id) }
                    }
                    .buttonStyle(.plain).font(.inter(12.5)).foregroundStyle(Color.cText3)
                }
            }
            ForEach(threads) { root in
                CommentThreadCard(root: root).id(CommentThreadCard.anchor(root.id))
            }
            VStack(alignment: .leading, spacing: 8) {
                if let draft = ui.inlineDraft, draft.documentId == d.id {
                    HStack(spacing: 8) {
                        Rectangle().fill(Color.cAccent).frame(width: 2)
                        Text(draft.quote).font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(3)
                        Spacer()
                        Button { ui.inlineDraft = nil } label: { Glyph(name: "x", size: 12).foregroundStyle(Color.cText3) }.buttonStyle(.plain)
                    }
                    .fixedSize(horizontal: false, vertical: true)
                }
                HStack(alignment: .bottom, spacing: 8) {
                    MarkdownEditor(text: $comment, placeholder: "Leave a comment…", size: 13.5, onSubmit: send, name: Self.commentEditor)
                        .frame(maxHeight: 200)
                    Button(action: send) {
                        Image(systemName: "arrow.up").font(.system(size: 11, weight: .bold)).foregroundStyle(.white)
                            .frame(width: 22, height: 22).background(Color.cAccent.opacity(comment.isEmpty ? 0.4 : 1), in: Circle())
                    }
                    .buttonStyle(.plain).help("Comment")
                }
            }
            .padding(12)
            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
            .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
        }
    }

    private func send() {
        let body = comment.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !body.isEmpty else { return }
        DocumentsUI.shared.post(app.workspace, documentId: documentId, body: body)
        comment = ""
    }
}

/// "Comment" on the selected text of a page.
struct DocumentInlineCommentButton: View {
    @Environment(AppModel.self) private var app
    let documentId: String
    @State private var tick = 0

    var body: some View {
        let c = MarkdownEditorController.named(DocumentPage.bodyEditor)
        let sel = c?.selection ?? NSRange(location: 0, length: 0)
        let _ = tick
        Group {
            if sel.length > 0 {
                Button { DocumentsUI.shared.startInlineComment(app.workspace, documentId: documentId, range: sel) } label: {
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
                .buttonStyle(.plain).help("Comment on the selected text")
            }
        }
        .task(id: tick) { try? await Task.sleep(for: .milliseconds(300)); tick += 1 }
    }
}

/// Where a page lives: a menu to move a top page; a sub-page lives with its top page.
struct DocumentPlaceMenu: View {
    @Environment(AppModel.self) private var app
    let documentId: String

    var body: some View {
        let ws = app.workspace
        let place = ws.place(ofDocument: documentId)
        let top = ws.documents[documentId]?.parentId == nil
        let label = HStack(spacing: 6) {
            PlaceIcon(place: place, size: 12)
            Text(ws.placeTitle(place)).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2).lineLimit(1)
            if top && ws.canMoveDocument(documentId) { Glyph(name: "chevron-down", size: 11).foregroundStyle(Color.cText3) }
        }
        .padding(.horizontal, 8).frame(height: 24)
        .background(Color.cHover, in: RoundedRectangle(cornerRadius: 6))
        if top && ws.canMoveDocument(documentId) {
            Menu {
                Section("Who sees this page") {
                    ForEach(ws.placeChoices(), id: \.self) { p in
                        Button {
                            ws.moveDocument(documentId, to: p)
                        } label: {
                            Text(p == .personal ? "Private: only you and people you share with" : ws.placeTitle(p))
                        }
                        .disabled(p == place)
                    }
                }
            } label: { label }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            .help("Move the page: its new place's people see it and may edit it")
        } else {
            label.help(top ? "Where this page lives" : "Sub-pages live where their top page lives")
        }
    }
}

struct DocumentFollowButton: View {
    @Environment(AppModel.self) private var app
    let documentId: String
    var iconOnly = false

    var body: some View {
        let ws = app.workspace
        let on = ws.followsDocument(documentId)
        let followers = ws.documentFollowers(documentId)
        Menu {
            Button(on ? "Unfollow" : "Follow") { ws.setFollowingDocument(documentId, !on) }
            Section("Followers") {
                ForEach(followers) { u in Text(u.name) }
            }
            Menu("Add a follower") {
                ForEach(ws.sortedUsers.filter { u in u.active && !followers.contains(where: { $0.id == u.id }) }) { u in
                    Button(u.name) { ws.setFollowingDocument(documentId, true, userId: u.id) }
                }
            }
        } label: {
            if iconOnly {
                Image(systemName: on ? "bell.badge" : "bell").font(.system(size: 13, weight: .medium))
                    .foregroundStyle(Color.cText2).frame(width: 26, height: 28).contentShape(Rectangle())
                    .accessibilityLabel(on ? "Following" : "Follow")
            } else {
                HStack(spacing: 5) {
                    Glyph(name: "bell", size: 12)
                    Text(on ? "Following" : "Follow").font(.inter(12.5, .medium))
                    if !followers.isEmpty { Text("\(followers.count)").font(.inter(12)).foregroundStyle(Color.cText3) }
                }
                .foregroundStyle(on ? Color.cText2 : Color.cText3)
                .padding(.horizontal, 9).frame(height: 26)
                .background(on ? Color.cSidebarSelected : .clear, in: RoundedRectangle(cornerRadius: 6))
                .contentShape(Rectangle())
            }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("Followers hear about comments and big edits")
    }
}

/// A page's sub-pages, and "Add sub-page" while levels remain.
struct DocumentSubPages: View {
    @Environment(AppModel.self) private var app
    let documentId: String

    var body: some View {
        let ws = app.workspace
        let kids = ws.subPages(of: documentId)
        let canAdd = ws.canAddSubPage(under: documentId)
        if !kids.isEmpty || canAdd {
            VStack(alignment: .leading, spacing: 4) {
                let add: (() -> Void)? = canAdd && !kids.isEmpty ? { addSub() } : nil
                SectionTitle(title: kids.isEmpty ? "Sub-pages" : "Sub-pages · \(kids.count)", action: add)
                ForEach(kids) { k in DocumentMiniRow(document: k) }
                if kids.isEmpty { AddRow(title: "Add a sub-page", action: addSub) }
            }
        }
    }

    private func addSub() {
        if let id = app.workspace.createDocument(title: "Untitled", parentId: documentId) { app.go(.document(id)) }
    }
}

/// Where a page is linked from (DOC-14): issues, pages and comments that reference it.
struct DocumentReferences: View {
    @Environment(AppModel.self) private var app
    let documentId: String

    var body: some View {
        let ws = app.workspace
        let refs = ws.references(toDocument: documentId)
        if !refs.isEmpty {
            VStack(alignment: .leading, spacing: 4) {
                SectionTitle(title: "Referenced in")
                ForEach(refs, id: \.self) { r in
                    switch r {
                    case .issue(let id):
                        if let i = ws.issues[id] {
                            row(glyph: "copy", title: "\(ws.identifier(i)) \(i.title)") { app.open(i.id) }
                        }
                    case .document(let id):
                        if let d = ws.documents[id] { DocumentMiniRow(document: d) }
                    case .comment(let id):
                        if let c = ws.comments[id] {
                            row(glyph: "message-square", title: "Comment by \(ws.author(c.userId, agent: c.agentId)?.signature ?? "someone")") { app.openComment(c.id) }
                        }
                    }
                }
            }
        }
    }

    private func row(glyph: String, title: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 8) {
                Glyph(name: glyph, size: 13).foregroundStyle(Color.cText3)
                Text(title).font(.inter(13)).foregroundStyle(Color.cText).lineLimit(1)
                Spacer()
            }
            .padding(.horizontal, 8).frame(height: 30).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}

/// A compact page row for overviews and sub-page lists.
struct DocumentMiniRow: View {
    @Environment(AppModel.self) private var app
    let document: TangentKit.Document
    @State private var hover = false

    var body: some View {
        let ws = app.workspace
        Button { app.go(.document(document.id)) } label: {
            HStack(spacing: 8) {
                DocumentGlyph(document: document, size: 13)
                Text(document.title).font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                let n = ws.subPages(of: document.id).count
                if n > 0 { Text("\(n) sub-page\(n == 1 ? "" : "s")").font(.inter(12)).foregroundStyle(Color.cText3) }
                Spacer()
                Text(DateText.relative(document.updatedAt)).font(.inter(12)).foregroundStyle(Color.cText3)
            }
            .padding(.horizontal, 8).frame(height: 32)
            .background(hover ? Color.cHover : .clear, in: RoundedRectangle(cornerRadius: 6))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hover = $0 }
        .contextMenu { DocumentMenuItems(documentId: document.id) }
    }
}

/// The Documents section of a project, an initiative or an issue (DOC-02, PROJ-12, INIT-11).
struct DocumentsSection: View {
    @Environment(AppModel.self) private var app
    let place: DocumentPlace
    var title = "Documents"
    /// A project's agents can write dozens of pages: the newest few show, the rest on request.
    private static let short = 5
    @State private var all = false
    private var canCreate: Bool {
        if case .issue(let id) = place { return app.workspace.issues[id]?.archivedAt == nil }
        if case .project(let id) = place { return app.workspace.projects[id]?.isLive == true }
        return true
    }

    var body: some View {
        let ws = app.workspace
        let docs = ws.documents(at: place)
        VStack(alignment: .leading, spacing: 4) {
            let add: (() -> Void)? = docs.isEmpty || !canCreate ? nil : { create() }
            SectionTitle(title: title, action: add)
            let shown = ShortList.shown(docs.count, limit: Self.short, all: all)
            // Folded, the pages changed last; unfolded, all of them in their own order.
            ForEach(shown < docs.count ? Array(docs.sorted { $0.updatedAt > $1.updatedAt }.prefix(shown)) : docs) { d in DocumentMiniRow(document: d) }
            ShowAllButton(total: docs.count, shown: shown, all: $all)
            if docs.isEmpty && canCreate { AddRow(title: "New document", action: create) }
        }
        .onChange(of: place) { all = false }
    }

    private func create() {
        if let id = app.workspace.createDocument(title: "Untitled", place: place) { app.go(.document(id)) }
    }
}

// MARK: - Share sheet

/// Who a page is shared with, with edit or view access each, and adding people (DOC-05).
struct DocumentShareSheet: View {
    @Environment(AppModel.self) private var app
    @Environment(\.dismiss) private var dismiss
    let documentId: String
    var popover = false
    @State private var access: DocumentAccess = .edit
    @State private var query = ""

    var body: some View {
        let ws = app.workspace
        let d = ws.documents[documentId]
        let canShare = ws.canShareDocument(documentId)
        VStack(alignment: .leading, spacing: 12) {
            if !popover {
                Text("Share “\(d?.title ?? "page")”").font(.inter(15, .semibold)).foregroundStyle(Color.cText).lineLimit(2)
            }
            if canShare {
                TextField("Add people…", text: $query)
                    .textFieldStyle(.plain).font(.inter(13)).padding(.horizontal, 10).frame(height: 32)
                    .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
                if !query.isEmpty { suggestions }
            } else if ws.me?.isGuest == true {
                Text("Guests can only change sharing on their own pages.").font(.inter(12.5)).foregroundStyle(Color.cText3)
            }
            Text("People with access").font(.inter(12, .medium)).foregroundStyle(Color.cText2)
            ScrollView {
                VStack(spacing: 0) {
                    if let c = d?.creatorId.flatMap({ ws.users[$0] }) {
                        person(c) { Text("Owner").font(.inter(12.5)).foregroundStyle(Color.cText3) }
                    }
                    ForEach(ws.shares(ofDocument: documentId)) { s in
                        if let u = ws.users[s.userId] {
                            person(u) {
                                if canShare {
                                    Menu {
                                        ForEach(DocumentAccess.allCases, id: \.self) { a in Button(a.title) { ws.setShareAccess(s.id, a) }.disabled(a == s.access) }
                                        Divider()
                                        Button("Remove", role: .destructive) { ws.removeShare(s.id) }
                                    } label: {
                                        HStack(spacing: 4) { Text(s.access.title).font(.inter(12.5)); Glyph(name: "chevron-down", size: 11) }.foregroundStyle(Color.cText2)
                                    }
                                    .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                                } else if s.userId == ws.meId {
                                    Button("Leave") {
                                        ws.removeShare(s.id)
                                        if popover { DocumentsUI.shared.sharing = nil } else { dismiss() }
                                    }.buttonStyle(.plain).font(.inter(12.5)).foregroundStyle(Color.cText2)
                                } else {
                                    Text(s.access.title).font(.inter(12.5)).foregroundStyle(Color.cText3)
                                }
                            }
                        }
                    }
                }
            }
            .frame(height: min(152, CGFloat(ws.shares(ofDocument: documentId).count + (d?.creatorId == nil ? 0 : 1)) * 38))
            Divider()
            HStack(spacing: 8) {
                DocumentPlaceMenu(documentId: documentId).help(placeLine)
                Spacer(minLength: 0)
                Button { app.copy(Workspace.documentLink(documentId)) } label: {
                    HStack(spacing: 5) { Glyph(name: "link", size: 12); Text("Copy link").font(.inter(12, .medium)) }
                        .foregroundStyle(Color.cText).padding(.horizontal, 10).frame(height: 28)
                        .background(Color.cHover, in: Capsule()).contentShape(Capsule())
                }.buttonStyle(.plain).fixedSize()
                if !popover { BarButton(title: "Done", prominent: true) { dismiss() } }
            }
        }
        .padding(popover ? 12 : 20)
        .frame(width: popover ? 400 : 440)
    }

    private var suggestions: some View {
        let ws = app.workspace
        let candidates = ws.shareCandidates(forDocument: documentId).filter {
            $0.name.localizedCaseInsensitiveContains(query) || $0.email?.localizedCaseInsensitiveContains(query) == true
        }
        return VStack(alignment: .leading, spacing: 4) {
            if candidates.isEmpty {
                Text("No matches").font(.inter(12)).foregroundStyle(Color.cText3)
            } else {
                Picker("Access", selection: $access) {
                    ForEach(DocumentAccess.allCases, id: \.self) { Text($0.title).tag($0) }
                }.font(.inter(12))
                ScrollView {
                    LazyVStack(spacing: 0) {
                        ForEach(candidates) { user in
                            person(user) {
                                Button("Add") {
                                    if ws.shareDocument(documentId, with: user.id, access: access) != nil { query = "" }
                                }.buttonStyle(.bordered).controlSize(.small)
                            }
                        }
                    }
                }.frame(height: min(152, CGFloat(candidates.count) * 38))
            }
        }
    }

    private var placeLine: String {
        let ws = app.workspace
        switch ws.place(ofDocument: documentId) {
        case .personal: return "Private: only the people below see this page."
        case .workspace: return "Everyone in the workspace (not guests) sees and edits this page, and the people below."
        case let p: return "Everyone in \(ws.placeTitle(p)) sees and edits this page, and the people below."
        }
    }

    private func person<Trailing: View>(_ u: User, @ViewBuilder trailing: () -> Trailing) -> some View {
        HStack(spacing: 10) {
            Avatar(user: u, size: 18)
            VStack(alignment: .leading, spacing: 1) {
                Text(u.name + (u.isGuest ? " (guest)" : "")).lineLimit(1).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                if let e = u.email { Text(e).lineLimit(1).font(.inter(11.5)).foregroundStyle(Color.cText3) }
            }
            Spacer()
            trailing()
        }
        .frame(height: 38)
    }
}
