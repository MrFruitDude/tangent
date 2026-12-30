import AppKit
import SwiftUI
import TangentKit

// Pinned: documents, issues, projects, views and links, added from one field or by dropping them.
// The sections and links a home had before are listed below the pins and keep working.

struct HomePins: View {
    @Environment(AppModel.self) private var app
    let home: HomeKind
    @State private var dropping = false
    @State private var trouble: String?
    @State private var renaming: String?
    @State private var newName = ""

    var body: some View {
        let ws = app.workspace
        let pinned = ws.pinnedResources(home: home)
        let sections = ws.homeSections(home: home)
        let loose = ws.homeListItems(home: home, section: nil)
        let editable = ws.canEditHome(home)
        VStack(alignment: .leading, spacing: 10) {
            if editable { HomePinField(home: home) }
            if !pinned.isEmpty {
                VStack(spacing: 0) {
                    ForEach(Array(pinned.enumerated()), id: \.element.id) { i, r in
                        HomePinRow(resource: r, editable: editable, place: (i, pinned.count))
                            .homeDrag(.pin(r.id), enabled: editable) { item in
                                switch item {
                                case .pin(let id): ws.movePin(id, to: i)
                                case .item(let id): ws.setHomePinned(id, true); ws.movePin(id, to: i)
                                case .section: return false
                                }
                                return true
                            } other: { pin([$0]) }
                    }
                }
            } else if !editable || (sections.isEmpty && loose.isEmpty) {
                HomeEmpty(editable ? "Search above, paste a link, or drop something here to keep it at hand for everyone." : "Nothing is pinned yet.")
            }
            if let trouble { Text(trouble).font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true) }
            ForEach(Array(sections.enumerated()), id: \.element.id) { at, s in section(s, at: at, editable) }
            if TeamHomeUI.shared.addingSection == home { HomeSectionForm() }
            if !loose.isEmpty {
                VStack(alignment: .leading, spacing: 0) {
                    heading(sections.isEmpty ? "Links" : "Other")
                    items(loose, section: nil, editable)
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .topLeading)
        .contentShape(Rectangle())
        .background { if dropping { RoundedRectangle(cornerRadius: 8).fill(Color.cAccent.opacity(0.08)).padding(-8) } }
        .overlay { if dropping { RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cAccent, lineWidth: 1).padding(-8).allowsHitTesting(false) } }
        .modifier(HomePinDrop(enabled: editable, targeted: $dropping, drop: pin))
        .alert("Rename section", isPresented: Binding(get: { renaming != nil }, set: { if !$0 { renaming = nil } })) {
            TextField("Section name", text: $newName)
            Button("Save") { if let id = renaming { ws.renameHomeSection(id, newName) }; renaming = nil }
            Button("Cancel", role: .cancel) { renaming = nil }
        }
    }

    private func heading(_ title: String) -> some View {
        Text(title).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2).frame(maxWidth: .infinity, minHeight: 26, alignment: .leading)
    }

    private func section(_ s: HomeSection, at: Int, _ editable: Bool) -> some View {
        let ws = app.workspace
        let list = ws.homeListItems(home: home, section: s.id)
        return VStack(alignment: .leading, spacing: 0) {
            HStack {
                heading(s.name)
                if editable {
                    Menu {
                        Button("Rename section…") { newName = s.name; renaming = s.id }
                        Button("Delete section", role: .destructive) { ws.deleteHomeSection(s.id) }
                    } label: { Glyph(name: "ellipsis", size: 14).foregroundStyle(Color.cText3).frame(width: 22, height: 22) }
                        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize().accessibilityLabel("\(s.name) options")
                }
            }
            .homeDrag(.section(s.id), enabled: editable) { item in
                switch item {
                case .section(let id): ws.moveHomeSection(id, to: at)
                case .item(let id): ws.moveHomeResource(id, toSection: s.id, at: 0)
                case .pin: return false
                }
                return true
            }
            items(list, section: s.id, editable)
            if list.isEmpty { HomeQuietText("Drag an item here.").padding(.vertical, 4) }
        }
    }

    private func items(_ list: [HomeResource], section: String?, _ editable: Bool) -> some View {
        ForEach(Array(list.enumerated()), id: \.element.id) { i, r in
            HomePinRow(resource: r, editable: editable, place: nil)
                .homeDrag(.item(r.id), enabled: editable) { item in
                    guard case .item(let id) = item else { return false }
                    app.workspace.moveHomeResource(id, toSection: section, at: i)
                    return true
                } other: { pin([$0]) }
        }
    }

    /// Something dropped here: from a board, a list, the browser or another app.
    private func pin(_ texts: [String]) -> Bool {
        let ws = app.workspace
        guard let text = texts.first else { return false }
        if let own = HomeDragItem(text: text) {
            guard case .item(let id) = own else { return false }
            ws.setHomePinned(id, true)
            return true
        }
        guard let pin = ws.homePin(from: text) else { trouble = "Drop a document, an issue, a project, a view or a link."; return false }
        trouble = ws.homePinTrouble(pin, home: home)
        return ws.addHomePin(pin, home: home) != nil
    }
}

private struct HomePinDrop: ViewModifier {
    let enabled: Bool
    @Binding var targeted: Bool
    let drop: ([String]) -> Bool

    func body(content: Content) -> some View {
        if enabled {
            // A link dragged from a browser comes as a URL, everything of Tangent's as text.
            content.dropDestination(for: HomeDropped.self) { items, _ in drop(items.map(\.text)) } isTargeted: { targeted = $0 }
        } else {
            content
        }
    }
}

/// Text or a web address, whichever the other side offers.
struct HomeDropped: Transferable {
    let text: String
    static var transferRepresentation: some TransferRepresentation {
        ProxyRepresentation(importing: { (url: URL) in HomeDropped(text: url.absoluteString) })
        ProxyRepresentation(importing: { (text: String) in HomeDropped(text: text) })
    }
}

/// "…" on the widget: a new section, a new document.
struct HomePinsMenu: View {
    @Environment(AppModel.self) private var app
    let home: HomeKind

    var body: some View {
        if app.workspace.canEditHome(home) {
            Menu {
                Button("New document") { HomeActions.newPage(app, home: home, title: "Untitled", pinned: true, open: true) }
                Button("New section") { TeamHomeUI.shared.addingSection = home; TeamHomeUI.shared.sectionName = "" }
            } label: { Glyph(name: "ellipsis", size: 15).foregroundStyle(Color.cText2).frame(width: 24, height: 24).contentShape(Rectangle()) }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize().help("More").accessibilityLabel("Pinned options")
        }
    }
}

// MARK: - The field

/// Finds what to pin. Return takes the first result, the arrow keys choose another.
private struct HomePinField: View {
    @Environment(AppModel.self) private var app
    let home: HomeKind
    @State private var query = ""
    @State private var chosen = 0
    @FocusState private var focused: Bool

    var body: some View {
        let found = focused || !query.isEmpty ? app.workspace.homePinSuggestions(query, home: home) : []
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Glyph(name: "search", size: 13).foregroundStyle(Color.cText3)
                TextField("", text: $query, prompt: Text("Pin a document, issue, project, view or link").foregroundStyle(Color.cText3))
                    .textFieldStyle(.plain).font(.inter(13)).focused($focused)
                    .onSubmit { if found.indices.contains(chosen) { add(found[chosen]) } }
                    .onKeyPress(.downArrow) { chosen = min(chosen + 1, max(0, found.count - 1)); return .handled }
                    .onKeyPress(.upArrow) { chosen = max(chosen - 1, 0); return .handled }
                    .onKeyPress(.escape) { query = ""; focused = false; return .handled }
                if !query.isEmpty {
                    Button { query = "" } label: { Glyph(name: "x", size: 12) }.buttonStyle(GlyphButtonStyle()).accessibilityLabel("Clear")
                }
            }
            .padding(.horizontal, 10).frame(height: 32)
            if focused || !query.isEmpty {
                Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline)
                VStack(alignment: .leading, spacing: 0) {
                    if query.isEmpty, !found.isEmpty { HomeQuietText("Recent documents").padding(.horizontal, 10).padding(.top, 8).padding(.bottom, 2) }
                    ForEach(Array(found.enumerated()), id: \.element) { i, pin in
                        Button { add(pin) } label: {
                            HStack(spacing: 8) {
                                HomePinIcon(pin: pin).frame(width: 18)
                                Text(title(pin)).font(.inter(13)).foregroundStyle(Color.cText).lineLimit(1)
                                Spacer(minLength: 4)
                                Text(kind(pin)).font(.inter(12)).foregroundStyle(Color.cText3).fixedSize()
                            }
                            .padding(.horizontal, 8).frame(height: 30)
                            .background(i == chosen ? Color.cMenuActive : .clear, in: RoundedRectangle(cornerRadius: 6))
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain).onHover { if $0 { chosen = i } }
                    }
                    if found.isEmpty {
                        Text(query.isEmpty ? "Type to search, or paste a link." : reason).font(.inter(12.5)).foregroundStyle(Color.cText2)
                            .fixedSize(horizontal: false, vertical: true).padding(.horizontal, 8).padding(.vertical, 8)
                    }
                }
                .padding(4)
            }
        }
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(focused ? Color.cBorderStrong : Color.cBorder, lineWidth: 1))
        .onChange(of: query) { chosen = 0 }
    }

    /// Why what was typed exactly can't be pinned, else that nothing was found.
    private var reason: String {
        app.workspace.homePin(from: query).flatMap { app.workspace.homePinTrouble($0, home: home) } ?? "Nothing found that everyone here can open."
    }

    private func add(_ pin: HomePin) {
        app.workspace.addHomePin(pin, home: home)
        query = ""
        focused = false
    }

    private func title(_ pin: HomePin) -> String {
        let ws = app.workspace
        return switch pin {
        case .document(let id): ws.documents[id]?.title ?? ""
        case .issue(let id): ws.issues[id].map { "\(ws.identifier($0)) \($0.title)" } ?? ""
        case .project(let id): ws.projects[id]?.name ?? ""
        case .view(let id): ws.views[id]?.name ?? ""
        case .link(let url): url
        }
    }

    private func kind(_ pin: HomePin) -> String {
        switch pin {
        case .document: "Document"
        case .issue: "Issue"
        case .project: "Project"
        case .view: "View"
        case .link: "Link"
        }
    }
}

struct HomePinIcon: View {
    @Environment(AppModel.self) private var app
    let pin: HomePin?

    var body: some View {
        let ws = app.workspace
        switch pin {
        case .document(let id): if let d = ws.documents[id] { DocumentGlyph(document: d, size: 14) }
        case .issue(let id): StatusIcon(state: ws.issues[id].flatMap { ws.states[$0.stateId] }, size: 14)
        case .project(let id): if let p = ws.projects[id] { ProjectIcon(project: p, size: 15) }
        case .view: Glyph(name: "layers", size: 14).foregroundStyle(Color.cText2)
        case .link, nil: Glyph(name: "link", size: 14).foregroundStyle(Color.cText2)
        }
    }
}

// MARK: - A pinned thing

struct HomePinRow: View {
    @Environment(AppModel.self) private var app
    @Environment(\.openURL) private var openURL
    let resource: HomeResource
    let editable: Bool
    /// Where it stands among the pins.
    let place: (index: Int, count: Int)?

    @State private var hover = false

    var body: some View {
        let ws = app.workspace
        HomeRow(action: open) {
            HomePinIcon(pin: resource.pin).frame(width: 18)
            Text(ws.homeTitle(resource)).font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(1)
            Text(detail).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1).layoutPriority(-1)
            Spacer(minLength: 4)
        }
        .overlay(alignment: .trailing) {
            if editable, hover {
                Button { ws.setHomePinned(resource.id, !resource.pinned) } label: { Glyph(name: resource.pinned ? "x" : "pin", size: 13).frame(width: 26, height: 26) }
                    .buttonStyle(GlyphButtonStyle()).help(resource.pinned ? "Unpin" : "Pin")
            }
        }
        .onHover { hover = $0 }
        .contextMenu {
            if editable {
                if let place {
                    if place.index > 0 { Button("Move up") { ws.movePin(resource.id, to: place.index - 1) } }
                    if place.index < place.count - 1 { Button("Move down") { ws.movePin(resource.id, to: place.index + 1) } }
                }
                HomeResourceMenu(resource: resource)
            }
        }
    }

    private var detail: String {
        let ws = app.workspace
        switch resource.pin {
        case .issue(let id): return ws.issues[id].map(ws.identifier) ?? ""
        case .link(let url): return URL(string: url)?.host() ?? ""
        case .document, .project, .view, nil: return ""
        }
    }

    private func open() {
        switch resource.pin {
        case .document(let id): app.go(.document(id))
        case .issue(let id): app.open(id)
        case .project(let id): app.go(.project(id))
        case .view(let id): app.go(.view(id))
        case .link(let url): if let u = URL(string: url) { openURL(u) }
        case nil: break
        }
    }
}

/// The menu of a pinned or listed thing.
struct HomeResourceMenu: View {
    @Environment(AppModel.self) private var app
    let resource: HomeResource

    var body: some View {
        let ws = app.workspace
        Button(resource.pinned ? "Unpin" : "Pin") { ws.setHomePinned(resource.id, !resource.pinned) }
        let sections = ws.homeSections(home: resource.home)
        if !sections.isEmpty, !resource.pinned {
            Menu("Move to section") {
                Button("No section") { ws.moveHomeResource(resource.id, toSection: nil) }
                ForEach(sections) { s in Button(s.name) { ws.moveHomeResource(resource.id, toSection: s.id) } }
            }
        }
        if let link { Button("Copy link") { app.copy(link) } }
        Divider()
        Button("Remove", role: .destructive) { ws.deleteHomeResource(resource.id) }
    }

    private var link: String? {
        switch resource.pin {
        case .document(let id): Workspace.documentLink(id)
        case .issue(let id): app.workspace.issues[id].map { "tangent://issue/\(app.workspace.identifier($0))" }
        case .project(let id): "tangent://project/\(id)"
        case .view(let id): "tangent://view/\(id)"
        case .link(let url): url
        case nil: nil
        }
    }
}

// MARK: - Dragging

/// What is dragged on a home: a pin, a section or a section's item (as plain text, so the
/// pasteboard needs no custom type).
enum HomeDragItem: Equatable {
    case pin(String), section(String), item(String)

    var text: String {
        switch self {
        case .pin(let id): "tangent-home-pin:" + id
        case .section(let id): "tangent-home-section:" + id
        case .item(let id): "tangent-home-item:" + id
        }
    }

    init?(text: String) {
        let parts = text.split(separator: ":", maxSplits: 1).map(String.init)
        guard parts.count == 2 else { return nil }
        switch parts[0] {
        case "tangent-home-pin": self = .pin(parts[1])
        case "tangent-home-section": self = .section(parts[1])
        case "tangent-home-item": self = .item(parts[1])
        default: return nil
        }
    }
}

extension View {
    /// Drag this to reorder; a drop on it puts the dragged thing at its place (`perform`).
    /// Something from outside the page goes to `other`.
    @ViewBuilder func homeDrag(_ item: HomeDragItem, enabled: Bool, perform: @escaping (HomeDragItem) -> Bool, other: ((String) -> Bool)? = nil) -> some View {
        if enabled {
            self.draggable(item.text)
                .dropDestination(for: HomeDropped.self) { items, _ in
                    guard let t = items.first?.text else { return false }
                    guard let dropped = HomeDragItem(text: t) else { return other?(t) ?? false }
                    return dropped == item ? false : perform(dropped)
                }
        } else {
            self
        }
    }
}

struct HomeSectionForm: View {
    @Environment(AppModel.self) private var app
    @FocusState private var focused: Bool

    var body: some View {
        @Bindable var ui = TeamHomeUI.shared
        HStack(spacing: 8) {
            TextField("Section name", text: $ui.sectionName).textFieldStyle(.plain).font(.inter(13)).focused($focused).onSubmit { ui.submitSection(app.workspace) }
            BarButton(title: "Create section", prominent: true) { ui.submitSection(app.workspace) }
            Button { ui.addingSection = nil } label: { Glyph(name: "x", size: 12) }.buttonStyle(GlyphButtonStyle()).accessibilityLabel("Cancel")
        }
        .padding(.leading, 10).padding(.trailing, 6).frame(height: 38)
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorderStrong, lineWidth: 1))
        .onAppear { focused = !AppModel.automated }
    }
}

enum HomeActions {
    /// A new page placed where the home is (the team, or the workspace) and put on the home.
    @MainActor @discardableResult
    static func newPage(_ app: AppModel, home: HomeKind, title: String, pinned: Bool = false, open: Bool) -> String? {
        let ws = app.workspace
        let place: DocumentPlace = home.teamId.map(DocumentPlace.team) ?? .workspace
        guard let id = ws.createDocument(title: title, place: place) else { return nil }
        ws.addHomeDocument(home: home, documentId: id, pinned: pinned)
        if open { app.go(.document(id)) }
        return id
    }
}
