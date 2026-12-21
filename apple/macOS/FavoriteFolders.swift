import SwiftUI
import TangentKit

/// The sidebar's Favorites: favorites and folders in their saved order. Drag a favorite onto a
/// folder to file it, onto a top-level row or the section header to take it out again; the
/// context menus do the same (NAV-01, NAV-02, NAV-03).
struct FavoritesSidebarSection: View {
    @Environment(AppModel.self) private var app
    @State private var open = true
    /// Folders the person collapsed.
    @State private var collapsed: Set<String> = []
    @State private var headerHover = false

    var body: some View {
        let tree = app.sidebarFavoriteTree
        Group {
            if !tree.isEmpty {
                header
                if open {
                    ForEach(Array(tree.enumerated()), id: \.element.id) { i, node in
                        if node.favorite.kind == .folder {
                            folderRow(node, index: i, count: tree.count)
                            if !collapsed.contains(node.id) {
                                ForEach(Array(node.children.enumerated()), id: \.element.id) { j, child in
                                    row(child, index: j, count: node.children.count, in: node.favorite).padding(.leading, 17)
                                }
                            }
                        } else {
                            row(node.favorite, index: i, count: tree.count, in: nil)
                        }
                    }
                }
            }
        }
        // The folder name prompt is not here: this Group draws nothing until there are
        // favorites, and an alert's text field crashed AppKit when closed right after opening.
        // It is a sheet on the window backdrop (`FavoriteFolderPromptHost`).
    }

    /// Creates or renames the folder the prompt describes (the sheet's button, Return, and the
    /// `folder-prompt commit` automation verb). A blank name keeps the prompt open.
    static func commitFolderPrompt(_ app: AppModel) {
        guard let p = KeyboardUI.shared.folderPrompt, p.canCommit else { return }
        KeyboardUI.shared.folderPrompt = nil
        app.workspace.commitFolderPrompt(p)
    }

    private var header: some View {
        Button { open.toggle() } label: {
            HStack(spacing: 6) {
                Text("Favorites").font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                Image(systemName: "triangle.fill").font(.system(size: 5.5)).foregroundStyle(Color.cText3)
                    .rotationEffect(.degrees(open ? 180 : 90))
                Spacer()
                // Hovering the section shows "New folder" on the right (NAV-03).
                if headerHover {
                    Button { KeyboardUI.shared.folderPrompt = .init(folderId: nil, name: "") } label: {
                        Image(systemName: "folder.badge.plus").font(.system(size: 11)).foregroundStyle(Color.cText3)
                            .frame(width: 18, height: 18).contentShape(Rectangle())
                    }
                    .buttonStyle(.plain).help("New folder")
                }
            }
            .padding(.horizontal, 8).frame(height: 28).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { headerHover = $0 }
        .padding(.top, 16)
        // Dropping on the header takes a favorite out of its folder, to the end of the list.
        .dropDestination(for: String.self) { ids, _ in
            guard let id = ids.first, app.workspace.favorites[id] != nil else { return false }
            app.workspace.fileFavorite(id, in: nil)
            return true
        }
        .contextMenu { Button("New folder…") { KeyboardUI.shared.folderPrompt = .init(folderId: nil, name: "") } }
    }

    private func folderRow(_ node: Workspace.FavoriteNode, index: Int, count: Int) -> some View {
        let ws = app.workspace
        let folder = node.favorite
        let shut = collapsed.contains(folder.id)
        return Button {
            if shut { collapsed.remove(folder.id) } else { collapsed.insert(folder.id) }
        } label: {
            HStack(spacing: 6) {
                Image(systemName: shut ? "folder" : "folder.fill").font(.system(size: 12)).foregroundStyle(Color.cText2).frame(width: 14, height: 14)
                Text(folder.name ?? "Folder").font(.inter(13, .medium)).foregroundStyle(Color.cText2).lineLimit(1)
                Image(systemName: "triangle.fill").font(.system(size: 5.5)).foregroundStyle(Color.cText3).rotationEffect(.degrees(shut ? 90 : 180))
                Spacer()
                if shut, !node.children.isEmpty { Text("\(node.children.count)").font(.inter(12, .medium)).foregroundStyle(Color.cText3) }
            }
            .padding(.horizontal, 7).frame(height: 28).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .draggable(folder.id)
        // Drop a favorite on a folder: it goes inside, at the end. A folder dropped here reorders.
        .dropDestination(for: String.self) { ids, _ in
            guard let id = ids.first, id != folder.id, let dragged = ws.favorites[id] else { return false }
            if dragged.kind == .folder { ws.moveFavorite(id, to: index) } else { ws.fileFavorite(id, in: folder.id) }
            collapsed.remove(folder.id)
            return true
        }
        .contextMenu {
            Button("Rename…") { KeyboardUI.shared.folderPrompt = .init(folderId: folder.id, name: folder.name ?? "") }
            Button("Move up") { ws.moveFavorite(folder.id, to: index - 1) }.disabled(index == 0)
            Button("Move down") { ws.moveFavorite(folder.id, to: index + 1) }.disabled(index == count - 1)
            Divider()
            Button("Delete folder") { ws.deleteFavoriteFolder(folder.id) }
        }
    }

    private func row(_ f: Favorite, index: Int, count: Int, in folder: Favorite?) -> some View {
        let ws = app.workspace
        return SidebarItem(title: app.favoriteTitle(f), glyph: "star", selected: app.isSelected(f), icon: icon(f),
                           onRemove: { ws.toggleFavorite(f.kind, f.targetId) }) {
            app.open(favorite: f)
        }
        .draggable(f.id)
        // Dropping on a row puts the dragged favorite at this row's place, in this row's folder.
        .dropDestination(for: String.self) { ids, _ in
            guard let id = ids.first, id != f.id, let dragged = ws.favorites[id] else { return false }
            if dragged.folderId == f.folderId { ws.moveFavorite(id, to: index) }
            else if dragged.kind != .folder || folder == nil { ws.fileFavorite(id, in: folder?.id, at: index) }
            return true
        }
        .contextMenu {
            if let url = app.favoriteURL(f) { Button("Copy URL") { app.copy(url.absoluteString) } }
            Button("Open in new tab") { app.openFavoriteTab(f) }
            Divider()
            Menu("Move to") {
                Button("Move up") { ws.moveFavorite(f.id, to: index - 1) }.disabled(index == 0)
                Button("Move down") { ws.moveFavorite(f.id, to: index + 1) }.disabled(index == count - 1)
                Divider()
                if folder != nil {
                    Button("Move out of folder") { ws.fileFavorite(f.id, in: nil) }
                }
                ForEach(ws.favoriteTree.filter { $0.favorite.kind == .folder && $0.id != folder?.id }) { node in
                    Button(node.favorite.name ?? "Folder") { ws.fileFavorite(f.id, in: node.id) }
                }
                Divider()
                Button("New folder…") { KeyboardUI.shared.folderPrompt = .init(folderId: nil, name: "", filing: f.id) }
            }
            Divider()
            Button("Remove favorite") { ws.toggleFavorite(f.kind, f.targetId) }
        }
    }

    private func icon(_ f: Favorite) -> AnyView {
        let ws = app.workspace
        switch f.kind {
        case .team: return AnyView(ws.teams[f.targetId].map { TeamIcon(team: $0, size: 14) })
        case .project: return AnyView(ws.projects[f.targetId].map { ProjectIcon(project: $0, size: 14) })
        case .issue: return AnyView(StatusIcon(state: ws.issues[f.targetId].flatMap { ws.states[$0.stateId] }, size: 14))
        case .label: return AnyView(ws.labels[f.targetId].map { LabelDot(color: $0.color).frame(width: 14, height: 14) })
        case .page:
            if case .team(let t, let page)? = FavoritePage(targetId: f.targetId), let team = ws.teams[t] {
                if page == .currentCycle || page == .upcomingCycle { return AnyView(Glyph(name: "rotate-ccw", size: 14)) }
                return AnyView(TeamIcon(team: team, size: 14))
            }
            return AnyView(Glyph(name: app.destination(of: f)?.glyph ?? "star", size: 14))
        case .document: return AnyView(ws.documents[f.targetId].map { DocumentGlyph(document: $0, size: 13) })
        case .pullRequest: return AnyView(Glyph(name: "git-pull-request", size: 14))
        default: return AnyView(Glyph(name: app.destination(of: f)?.glyph ?? "star", size: 14))
        }
    }
}

/// Presents the favorites folder name prompt as a sheet. It hangs off the window backdrop,
/// which always exists, so "Create favorites folder…" works before there are favorites.
struct FavoriteFolderPromptHost: ViewModifier {
    func body(content: Content) -> some View {
        let ui = KeyboardUI.shared
        content.sheet(isPresented: Binding(get: { ui.folderPrompt != nil }, set: { if !$0 { ui.folderPrompt = nil } })) {
            FolderNameSheet()
        }
    }
}

/// The folder name sheet: the name, then Cancel and Create (or Rename). Return commits when
/// the name is not blank; Escape cancels.
private struct FolderNameSheet: View {
    @Environment(AppModel.self) private var app
    @FocusState private var focused: Bool

    var body: some View {
        let ui = KeyboardUI.shared
        let prompt = ui.folderPrompt ?? FavoriteFolderPrompt(folderId: nil, name: "")
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Image(systemName: "folder").font(.system(size: 12)).foregroundStyle(Color.cText3)
                Text(prompt.title).font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                Spacer()
                Button { ui.folderPrompt = nil } label: {
                    Image(systemName: "xmark").font(.system(size: 12, weight: .medium)).foregroundStyle(Color.cText3)
                }
                .buttonStyle(.plain).keyboardShortcut(.cancelAction).accessibilityLabel("Cancel")
            }
            TextField("Folder name", text: Binding(get: { ui.folderPrompt?.name ?? "" }, set: { ui.folderPrompt?.name = $0 }))
                .textFieldStyle(.plain).font(.inter(17, .semibold)).foregroundStyle(Color.cText)
                .padding(.top, 14)
                .focused($focused)
                .onSubmit { FavoritesSidebarSection.commitFolderPrompt(app) }
            HStack(spacing: 8) {
                Spacer()
                BarButton(title: "Cancel") { ui.folderPrompt = nil }.fixedSize()
                BarButton(title: prompt.action, prominent: true) { FavoritesSidebarSection.commitFolderPrompt(app) }
                    .fixedSize()
                    .disabled(!prompt.canCommit)
            }
            .padding(.top, 18)
        }
        .padding(20)
        .frame(width: 380)
        .background(Color.cPanel)
        .onAppear { focused = true }
    }
}
