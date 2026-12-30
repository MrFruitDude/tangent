import SwiftUI
import TangentKit

extension AppModel {
    // Same server/user boundary and isolated automation suite as pinned tabs.
    var documentViews: [String: Date] {
        Self.tabDefaults.dictionary(forKey: pinnedTabsKey + ".documentViews") as? [String: Date] ?? [:]
    }

    func recordDocumentView(_ id: String) {
        guard workspace.meId != nil, sync.config != nil else { return }
        var dates = documentViews
        dates[id] = .now
        if dates.count > 300 {
            dates = Dictionary(uniqueKeysWithValues: dates.sorted { $0.value > $1.value }.prefix(300).map { ($0.key, $0.value) })
        }
        Self.tabDefaults.set(dates, forKey: pinnedTabsKey + ".documentViews")
    }

    func newLibraryDocument() {
        if let id = workspace.createDocument(title: "Untitled", place: DocumentsUI.shared.newPagePlace) {
            go(.document(id))
        }
    }
}

struct DocumentsHeader: View {
    var body: some View {
        Text("Documents").font(.inter(13.5, .medium)).foregroundStyle(Color.cText)
        Menu {
            Button("Workspace documents") { DocumentsUI.shared.tab = .workspace }
            DocumentImportButton()
        } label: {
            Glyph(name: "ellipsis", size: 14).foregroundStyle(Color.cText2).frame(width: 28, height: 28)
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).accessibilityLabel("Document options")
        Spacer()
    }
}

struct NewDocumentButton: View {
    @Environment(AppModel.self) private var app
    var body: some View {
        Button { app.newLibraryDocument() } label: {
            HStack(spacing: 6) {
                Glyph(name: "plus", size: 13)
                Text("New document").font(.inter(12.5, .medium))
            }
            .foregroundStyle(Color.cText2).padding(.horizontal, 8).frame(height: 28).contentShape(Rectangle())
        }
        .buttonStyle(.plain).help(DocumentsUI.shared.tab == .workspace ? "New workspace document" : "New private document")
    }
}

private enum LibraryFilter: String, CaseIterable {
    case all = "All locations", personal = "Private", workspace = "Workspace", team = "Teams"
    case project = "Projects", issue = "Issues", initiative = "Initiatives"

    func matches(_ place: DocumentPlace) -> Bool {
        switch (self, place) {
        case (.all, _), (.personal, .personal), (.workspace, .workspace), (.team, .team),
             (.project, .project), (.issue, .issue), (.initiative, .initiative): true
        default: false
        }
    }
}

struct DocumentsPage: View {
    @Environment(AppModel.self) private var app
    @State private var filter = LibraryFilter.all
    @State private var previews = true
    @State private var location = true
    @State private var folded = Set<String>()
    @State private var closedGroups = Set<String>()

    var body: some View {
        let ui = DocumentsUI.shared
        let library = DocumentLibrary(app.workspace, tab: ui.tab, viewed: app.documentViews,
                                      collapsed: folded, include: filter.matches)
        VStack(spacing: 0) {
            ViewBar(leading: { EmptyView() }, trailing: { controls })
            if library.groups.isEmpty {
                empty(ui.tab)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                GeometryReader { geo in
                    let columns = LibraryColumns(width: geo.size.width, showLocation: location)
                    ScrollView {
                        LazyVStack(spacing: 0) {
                            if previews && ui.tab == .recent {
                                DocumentShelf(entries: library.previews)
                            }
                            columns.layout(name: Text("Name"), location: Text("Location"), activity: Text("Last activity"))
                                .font(.inter(12, .medium)).foregroundStyle(Color.cText2).frame(height: 32)
                            ForEach(library.groups) { group in
                                groupHeader(group)
                                if !closedGroups.contains(group.id) {
                                    ForEach(group.rows) { item in
                                        LibraryRow(entry: item, columns: columns, collapsed: folded.contains(item.id)) {
                                            toggle(item.id, in: &folded)
                                        }
                                    }
                                }
                            }
                        }
                        .padding(.bottom, 24)
                    }
                    .id(ui.tab)
                }
            }
        }
        .onChange(of: ui.tab) { filter = .all; closedGroups.removeAll() }
        .overlay { DocumentImportOverlay() }
        .sheet(isPresented: Binding(get: { ui.sharing != nil }, set: { if !$0 { ui.sharing = nil } })) {
            if let id = ui.sharing { DocumentShareSheet(documentId: id) }
        }
    }

    private var controls: some View {
        HStack(spacing: 6) {
            Menu {
                Picker("Location", selection: $filter) {
                    ForEach(LibraryFilter.allCases, id: \.self) { value in Text(value.rawValue).tag(value) }
                }.pickerStyle(.inline)
            } label: { RoundFace(glyph: "list-filter", on: filter != .all) }
            .help("Filter by location").accessibilityLabel("Filter by location")
            Menu {
                if DocumentsUI.shared.tab == .recent { Toggle("Document previews", isOn: $previews) }
                Toggle("Location", isOn: $location)
            } label: { RoundFace(glyph: "sliders-horizontal", on: !location || !previews) }
            .help("Display options").accessibilityLabel("Display options")
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).padding(.trailing, 3)
    }

    @ViewBuilder private func empty(_ tab: DocumentsTab) -> some View {
        if filter != .all {
            PageEmpty(glyph: "list-filter", title: "No matching documents", detail: "", actionTitle: "Clear filter") { filter = .all }
        } else if tab == .shared {
            PageEmpty(glyph: "file-text", title: "Nothing shared with you", detail: "Documents shared directly with you appear here.", art: .documents)
        } else {
            PageEmpty(glyph: "file-text", title: tab == .workspace ? "No workspace documents" : "No documents yet",
                      detail: tab == .workspace ? "Share guides and notes with your workspace." : "Start a private draft and share it when you’re ready.",
                      art: .documents, actionTitle: "New document") { app.newLibraryDocument() }
        }
    }

    private func toggle(_ id: String, in set: inout Set<String>) {
        if !set.insert(id).inserted { set.remove(id) }
    }

    private func groupHeader(_ group: DocumentLibrary.Group) -> some View {
        Button { toggle(group.id, in: &closedGroups) } label: {
            HStack(spacing: 8) {
                LibraryTriangle(closed: closedGroups.contains(group.id)).frame(width: 20)
                Text(group.id).foregroundStyle(Color.cText)
                Text("\(group.count)").foregroundStyle(Color.cText2)
                Spacer()
            }
            .font(.inter(13, .medium)).padding(.leading, 10).frame(height: 36)
            .background(Color.cGroupHeader, in: RoundedRectangle(cornerRadius: 7)).contentShape(Rectangle())
        }
        .buttonStyle(.plain).padding(.horizontal, Tokens.panelInset).padding(.vertical, 2)
    }
}

private struct LibraryTriangle: View {
    let closed: Bool
    var body: some View {
        Image(systemName: "triangle.fill").font(.system(size: 5.5)).foregroundStyle(Color.cText3.opacity(0.72))
            .rotationEffect(.degrees(closed ? 90 : 180))
    }
}

/// Align column origins across the shelf, header and rows. Give the title the
/// location column's space when the window is too narrow for all three.
private struct LibraryColumns {
    let width: CGFloat
    let showLocation: Bool

    func layout(name: some View, location: some View, activity: some View) -> some View {
        let inset: CGFloat = width < 640 ? 22 : 46
        let activityWidth = max(132, width * 0.17 - 16)
        return HStack(spacing: 12) {
            name.frame(maxWidth: .infinity, alignment: .leading)
            if showLocation && width >= 640 {
                location.frame(width: max(130, width * 0.284 - 12), alignment: .leading)
            }
            if width >= 370 { activity.frame(width: activityWidth, alignment: .leading) }
        }
        .lineLimit(1).padding(.leading, inset).padding(.trailing, 16)
    }
}

private struct LibraryRow: View {
    @Environment(AppModel.self) private var app
    let entry: DocumentLibrary.Entry
    let columns: LibraryColumns
    let collapsed: Bool
    let toggle: () -> Void
    @State private var hovered = false

    private var activity: String {
        let verb = entry.activity.rawValue
        if Calendar.current.isDateInToday(entry.date) { return verb + " today" }
        if Calendar.current.isDateInYesterday(entry.date) { return verb + " yesterday" }
        return verb + " on " + DateText.short(entry.date)
    }

    var body: some View {
        ZStack {
            // Keep the row and the disclosure as two separate buttons. A parent tap
            // gesture can swallow clicks when SwiftUI also tracks a context menu.
            Button { app.go(.document(entry.id)) } label: {
                RoundedRectangle(cornerRadius: 6).fill(hovered ? Color.cHover : Color.clear)
                    .padding(.horizontal, Tokens.panelInset).contentShape(Rectangle())
            }
            .buttonStyle(.plain).accessibilityLabel(entry.document.title.isEmpty ? "Untitled" : entry.document.title)
            columns.layout(name: name, location: place.allowsHitTesting(false),
                           activity: Text(activity).foregroundStyle(Color.cText2).allowsHitTesting(false))
                .font(.inter(12))
        }
        .frame(height: 48).onHover { hovered = $0 }
        .contextMenu { DocumentMenuItems(documentId: entry.id) }
    }

    private var name: some View {
        HStack(spacing: 12) {
            LibraryIcon(document: entry.document).allowsHitTesting(false)
            Text(entry.document.title.isEmpty ? "Untitled" : entry.document.title)
                .font(.inter(13, .medium)).foregroundStyle(Color.cText).allowsHitTesting(false)
            if entry.childCount > 0 {
                Button(action: toggle) {
                    HStack(spacing: 8) {
                        Text("\(entry.childCount)").font(.inter(12.5)).foregroundStyle(Color.cText3)
                        LibraryTriangle(closed: collapsed)
                    }.padding(.horizontal, 4).frame(height: 28).contentShape(Rectangle())
                }
                .buttonStyle(.plain).fixedSize().accessibilityLabel(collapsed ? "Show sub-pages" : "Hide sub-pages")
            }
        }
        .overlay(alignment: .leading) {
            if entry.depth > 0 {
                Path { p in
                    p.move(to: CGPoint(x: -20, y: -36))
                    p.addLine(to: CGPoint(x: -20, y: -6))
                    p.addQuadCurve(to: CGPoint(x: -11, y: 1), control: CGPoint(x: -20, y: -2))
                }.stroke(Color.cText3.opacity(0.38), lineWidth: 1).frame(width: 1, height: 1).allowsHitTesting(false)
            }
        }
        .padding(.leading, CGFloat(entry.depth) * 28)
    }

    private var place: some View {
        let ws = app.workspace
        let place = ws.place(ofDocument: entry.id)
        return HStack(spacing: 6) {
            switch place {
            case .issue(let id) where ws.issues[id] != nil:
                if let issue = ws.issues[id] {
                    StatusIcon(state: ws.states[issue.stateId], size: 13)
                    Text(ws.identifier(issue)).foregroundStyle(Color.cText2).fixedSize()
                    Text(issue.title)
                }
            case .workspace:
                Image(systemName: "building.2").font(.system(size: 11)).foregroundStyle(Color.cText2)
                Text("Workspace")
            case .project(let id):
                Glyph(name: "box", size: 13).foregroundStyle(Color(hexString: ws.projects[id]?.color ?? "#929299"))
                Text(ws.placeTitle(place))
            default:
                PlaceIcon(place: place)
                Text(ws.placeTitle(place))
            }
        }.foregroundStyle(Color.cText)
    }
}

private struct LibraryIcon: View {
    let document: TangentKit.Document
    var muted = false
    var body: some View {
        Group {
            if let icon = document.icon, !icon.isEmpty { Text(icon).font(.system(size: 13)) }
            else { Image(systemName: "doc").font(.system(size: 13, weight: .medium)) }
        }
        .foregroundStyle(muted ? Color.cText3 : Color.cText2).frame(width: 16, height: 16)
    }
}

private struct DocumentShelf: View {
    @Environment(AppModel.self) private var app
    let entries: [DocumentLibrary.Entry]

    var body: some View {
        ScrollView(.horizontal) {
            HStack(spacing: 24) {
                ForEach(entries) { entry in
                    Button { app.go(.document(entry.id)) } label: { DocumentCard(entry: entry) }
                        .buttonStyle(.plain).accessibilityLabel(entry.document.title)
                        .contextMenu { DocumentMenuItems(documentId: entry.id) }
                }
            }
            .padding(.horizontal, 26).padding(.top, 24).padding(.bottom, 40)
        }
        .scrollIndicators(.hidden)
        .background(LinearGradient(colors: [Color.cGroupHeader.opacity(0.54), .clear],
                                   startPoint: .top, endPoint: .bottom), in: RoundedRectangle(cornerRadius: 16))
        .padding(.horizontal, 20).padding(.top, 8).padding(.bottom, 7)
    }
}

private struct DocumentCard: View {
    let entry: DocumentLibrary.Entry
    @State private var hovered = false
    private var doc: TangentKit.Document { entry.document }
    private var paper: some View {
        RoundedRectangle(cornerRadius: 8).fill(Color.cPanelRaised)
            .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: Tokens.hairline))
    }

    var body: some View {
        ZStack(alignment: .bottomTrailing) {
            if entry.childCount > 0 {
                paper.rotationEffect(.degrees(-3)).shadow(color: .black.opacity(0.04), radius: 3)
            }
            paper.shadow(color: .black.opacity(hovered ? 0.13 : 0.07), radius: 6, y: 3)
            VStack(alignment: .leading, spacing: 0) {
                LibraryIcon(document: doc, muted: true)
                Text(doc.title.isEmpty ? "Untitled" : doc.title).font(.inter(13, .medium))
                    .foregroundStyle(Color.cText).lineLimit(2).padding(.top, 8)
                Text(updated).font(.inter(8, .medium)).foregroundStyle(Color.cText3).padding(.top, 5)
                snippet.padding(.top, 12)
            }
            .frame(width: 148, alignment: .leading).fixedSize(horizontal: false, vertical: true)
            .padding(.horizontal, 14).padding(.top, 12)
            .frame(width: 176, height: 220, alignment: .topLeading)
            .mask(LinearGradient(stops: [.init(color: .black, location: 0.48), .init(color: .clear, location: 1)],
                                 startPoint: .top, endPoint: .bottom))
            if entry.childCount > 0 {
                HStack(spacing: 6) {
                    Image(systemName: "doc").font(.system(size: 11, weight: .medium))
                    Text("\(entry.childCount)").font(.inter(12, .medium))
                }
                .foregroundStyle(Color.cText2).padding(.horizontal, 9).frame(height: 24)
                .background(Color.cPanelRaised, in: Capsule())
                .overlay(Capsule().strokeBorder(Color.cBorder, lineWidth: Tokens.hairline)).padding(6)
            }
        }
        .frame(width: 176, height: 220).contentShape(Rectangle()).onHover { hovered = $0 }
        .holdsDetail(.document(doc.id))
    }

    private var updated: String {
        let date = doc.updatedAt
        if abs(date.timeIntervalSinceNow) < 60 { return "Updated just now" }
        let calendar = Calendar.current
        let days = calendar.dateComponents([.day], from: calendar.startOfDay(for: date), to: calendar.startOfDay(for: .now)).day ?? 0
        if (2..<30).contains(days), days % 7 != 0 { return "Updated \(days) days ago" }
        return "Updated " + RelativeDateTimeFormatter().localizedString(for: date, relativeTo: .now)
    }

    private var snippet: some View {
        // Bound preview work even for a long design spec. Render inert text only.
        let lines = doc.body.prefix(1000).split(separator: "\n").prefix(12)
        return VStack(alignment: .leading, spacing: 7) {
            if doc.isTextMissing { DetailPlaceholder(ref: .document(doc.id), lines: 4) }
            ForEach(Array(lines.enumerated()), id: \.offset) { i, line in
                let heading = line.hasPrefix("#")
                let bullet = line.hasPrefix("- ") || line.hasPrefix("* ")
                Text(verbatim: (bullet ? "•  " : "") + MarkdownBlocks.plainLine(String(line)))
                    .font(.inter(heading ? 9 : 7.5, heading ? .semibold : .regular))
                    .foregroundStyle(heading ? Color.cText : Color.cText2)
                    .lineSpacing(2).padding(.top, heading && i > 0 ? 5 : 0)
            }
        }
    }
}

/// Keep document actions available while the editor scrolls.
struct DocumentHeaderActions: View {
    @Environment(AppModel.self) private var app
    let documentId: String

    var body: some View {
        let ws = app.workspace
        let ui = DocumentsUI.shared
        if ws.documents[documentId] != nil {
            HStack(spacing: 6) {
                if !ws.canEditDocument(documentId) {
                    Text("View only").font(.inter(12)).foregroundStyle(Color.cText3)
                }
                if ws.reminder(on: .document(documentId)) == nil {
                    RemindMeMenu(target: .document(documentId))
                }
                Menu { DocumentMenuItems(documentId: documentId) } label: {
                    Glyph(name: "ellipsis", size: 14).foregroundStyle(Color.cText2).frame(width: 26, height: 28)
                }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).accessibilityLabel("Document actions")
                Button { ui.sharing = ui.sharing == documentId ? nil : documentId } label: {
                    HStack(spacing: 6) {
                        Image(systemName: "person.2").font(.system(size: 11, weight: .medium))
                        Text("Share").font(.inter(12.5, .medium))
                    }
                    .foregroundStyle(Color.cText).padding(.horizontal, 10).frame(height: 28)
                    .background(Color.cGroupHeader, in: Capsule()).contentShape(Capsule())
                }
                .buttonStyle(.plain)
                DocumentFollowButton(documentId: documentId, iconOnly: true)
            }.fixedSize()
        }
    }
}

/// Stay inside the content panel even when the window is against the display edge.
struct DocumentSharingOverlay: View {
    let documentId: String
    var body: some View {
        if DocumentsUI.shared.sharing == documentId {
            ZStack(alignment: .topTrailing) {
                Button { DocumentsUI.shared.sharing = nil } label: {
                    Color.clear.contentShape(Rectangle())
                }
                .buttonStyle(.plain).accessibilityLabel("Close sharing")
                DocumentShareSheet(documentId: documentId, popover: true)
                    .background {
                        RoundedRectangle(cornerRadius: 12).fill(Color.cPanelRaised)
                            .shadow(color: .black.opacity(0.16), radius: 12, y: 5)
                    }
                    .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Color.cBorder, lineWidth: 1))
                    .padding(.trailing, 42)
                    .onDisappear {
                        if DocumentsUI.shared.sharing == documentId { DocumentsUI.shared.sharing = nil }
                    }
            }
        }
    }
}
