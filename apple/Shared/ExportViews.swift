import SwiftUI
import UniformTypeIdentifiers
import TangentKit

/// Exports from the app (IMP-01 … IMP-07, IMP-21): the current issue view, project list or
/// initiative list as CSV (TangentKit/Export.swift writes it, capped by role); issues or a page
/// as Markdown on the clipboard; an issue printed with absolute activity times
/// (macOS/DocumentPrinter.swift); and, for admins, the emailed workspace issue export and the
/// admin tables (server/src/exports.rs).
@MainActor @Observable
final class ExportUI {
    static let shared = ExportUI()

    /// A finished CSV waiting for the save panel.
    var pending: CSVFile?
    var saving = false
    /// The last outcome, shown briefly at the bottom of the window.
    var notice: String?
    /// The last CSV built here, for automation.
    private(set) var last: CSVExport?

    // Settings › Import / Export.
    var includePrivate = false
    var requesting = false
    var result: WorkspaceExportResult?
    var recent: [WorkspaceExportRecord] = []
    var error: String?

    private var noticeTask: Task<Void, Never>?

    func show(_ text: String) {
        notice = text
        noticeTask?.cancel()
        noticeTask = Task { [weak self] in
            try? await Task.sleep(for: .seconds(5))
            if !Task.isCancelled { self?.notice = nil }
        }
    }

    // MARK: CSV from the app

    /// Whether the current page has rows to export, and what they are.
    enum Source { case issues, projects(String?), initiatives, initiative(String) }

    func source(_ app: AppModel) -> Source? {
        switch app.destination {
        case let d where d.isList: .issues
        case .projects(let team): app.projectUI.showDeleted ? nil : .projects(team)
        case .initiatives: InitiativeUI.shared.loaded && !InitiativeUI.shared.settings.enabled ? nil : .initiatives
        case .initiative(let id): .initiative(id)
        default: nil
        }
    }

    /// What the Initiatives page exports: the selected initiatives, else the open view's (or
    /// arranged) list, else the section shown.
    func initiativesToExport(_ app: AppModel) -> [Initiative] {
        let ws = app.workspace
        let vui = InitiativeViewUI.shared
        let ui = InitiativeUI.shared
        let shown: [Initiative]
        if vui.isArranging {
            shown = ws.initiativeGroups(vui.listed(in: ws), by: vui.grouping).flatMap(\.initiatives)
        } else {
            let team = InitiativeTreeUI.shared.teamFilter
            shown = ws.initiativeTree(in: ui.section, matching: team.map { t in { $0.leadTeamId == t } })
                .compactMap { $0.context ? nil : ws.initiatives[$0.initiativeId] }
        }
        return ws.initiativesToExport(section: ui.section, arranged: shown, selection: ui.selection)
    }

    func projectsToExport(_ app: AppModel, team: String?) -> [Project] {
        let ws = app.workspace
        let ui = app.projectUI
        let all = team.map { ws.projects(team: $0) } ?? ws.sortedProjects
        let list = ui.arranged(ui.filtered(all, in: ws, tabs: true), in: ws)
        let shown: [Project]
        if ui.grouping != .none {
            shown = ws.projectGroups(list, by: ui.grouping, labelGroupId: ui.labelGroupId).flatMap(\.projects)
        } else if app.projectLayout == .list {
            shown = list.filter { !$0.status.isClosed } + list.filter { $0.status.isClosed }
        } else {
            shown = list
        }
        return CSV.visibleRows(shown, selection: ui.selection)
    }

    /// The CSV for the current page: the view's issues in view order, the project list (or the
    /// selected projects), or the initiative list.
    func csv(_ app: AppModel) -> Result<CSVExport, ExportRefusal> {
        let ws = app.workspace
        let role = ExportRole(ws.me)
        switch source(app) {
        case .issues:
            return ws.exportIssues(app.sections, title: app.title(for: app.destination), role: role)
        case .projects(let team):
            let list = projectsToExport(app, team: team)
            let title = app.projectUI.viewTab.flatMap { ws.views[$0]?.name }
                ?? team.flatMap { ws.teams[$0]?.name }.map { "\($0) projects" } ?? "Projects"
            return ws.exportProjects(list, title: list.count == 1 ? list[0].name : title, role: role)
        case .initiatives:
            let vui = InitiativeViewUI.shared
            let title = vui.viewId.flatMap { ws.views[$0]?.name } ?? "Initiatives"
            let list = initiativesToExport(app)
            return ws.exportInitiatives(list, title: list.count == 1 ? list[0].name : title, role: role)
        case .initiative(let id):
            return ws.exportInitiative(id, role: role)
        case nil:
            return .failure(.nothingToExport)
        }
    }

    /// Builds the CSV and opens the save panel (or says why not).
    @discardableResult
    func export(_ app: AppModel) -> Result<CSVExport, ExportRefusal> {
        // Issues are exported with their descriptions, which may still be on the server.
        guard case .issues = source(app) else { return save(csv(app)) }
        var seen = Set<String>()
        let refs = app.sections.flatMap { $0.lanes.isEmpty ? $0.issues : $0.lanes.flatMap(\.issues) }.filter { seen.insert($0.id).inserted }.map { DetailRef.issue($0.id) }
        var result: Result<CSVExport, ExportRefusal>?
        app.sync.whenReady(refs) { result = self.save(self.csv(app)) }
        if result == nil { show(ExportRefusal.reading.message) }
        return result ?? .failure(.reading)
    }

    /// An initiative's projects from its page ("Export initiative's projects as CSV…").
    @discardableResult
    func exportInitiativeProjects(_ id: String, _ app: AppModel) -> Result<CSVExport, ExportRefusal> {
        save(app.workspace.exportInitiativeProjects(id, role: ExportRole(app.workspace.me)))
    }

    /// Initiatives picked from the list's context menu (the selection, or the row).
    @discardableResult
    func exportInitiatives(_ list: [Initiative], _ app: AppModel) -> Result<CSVExport, ExportRefusal> {
        save(app.workspace.exportInitiatives(list, title: list.count == 1 ? list[0].name : "Initiatives", role: ExportRole(app.workspace.me)))
    }

    /// A context click outside the selection exports just that row.
    func exportProjectRow(_ project: Project, _ app: AppModel) {
        if app.projectUI.selection.contains(project.id), case .projects = app.destination {
            export(app)
        } else {
            _ = save(app.workspace.exportProjects([project], title: project.name, role: ExportRole(app.workspace.me)))
        }
    }

    private func save(_ r: Result<CSVExport, ExportRefusal>) -> Result<CSVExport, ExportRefusal> {
        switch r {
        case .success(let e):
            last = e
            pending = CSVFile(name: e.fileName, data: e.data)
            if !AppModel.automated { saving = true }
            show(e.summary)
        case .failure(let f):
            show(f.message)
        }
        return r
    }

    // MARK: Markdown

    /// The selected or open issues, or the open page, as Markdown, copied.
    @discardableResult
    func copyMarkdown(_ app: AppModel) -> String? {
        let page: DetailRef? = if case .document(let id) = app.destination, app.openIssueId == nil { .document(id) } else { nil }
        let refs = page.map { [$0] } ?? app.pageIssueIds.map { .issue($0) }
        guard !refs.isEmpty else { return nil }
        var copied: String?
        var ran = false
        app.sync.whenReady(refs) { copied = self.copyLoadedMarkdown(app); ran = true }
        if !ran { show(ExportRefusal.reading.message) }
        return ran ? copied : ""
    }

    private func copyLoadedMarkdown(_ app: AppModel) -> String? {
        let ws = app.workspace
        let md: String?
        let what: String
        if case .document(let id) = app.destination, app.openIssueId == nil {
            md = ws.documentMarkdown(id)
            what = "page"
        } else {
            let ids = app.pageIssueIds
            md = ws.issuesMarkdown(ids)
            what = ids.count == 1 ? "issue" : "\(ids.count) issues"
        }
        guard let md else { return nil }
        app.copy(md)
        show("Copied \(what) as Markdown")
        return md
    }

    // MARK: Admin exports

    func loadRecent(_ app: AppModel) async {
        guard let c = app.sync.config, MemberRules.exportsWorkspace(app.workspace.me) else { return }
        recent = (try? await ExportAPI.recent(c)) ?? recent
    }

    @discardableResult
    func requestWorkspaceExport(_ app: AppModel) async -> WorkspaceExportResult? {
        guard let c = app.sync.config else { return nil }
        requesting = true
        defer { requesting = false }
        do {
            let r = try await ExportAPI.requestIssueExport(c, includePrivate: includePrivate)
            result = r
            error = nil
            await loadRecent(app)
            return r
        } catch {
            self.error = (error as? Membership.Failure)?.message ?? error.localizedDescription
            return nil
        }
    }

    /// The not-emailed download link: copied (never in automated runs; `AppModel.copy` keeps
    /// the text for readback) or opened in the browser.
    func copyLink(_ link: URL, _ app: AppModel) {
        app.copy(link.absoluteString)
        show("Copied the download link")
    }

    /// The URL opened last (automated runs don't open the browser).
    private(set) var lastOpened: URL?

    func openLink(_ link: URL) {
        lastOpened = link
        guard !AppModel.automated else { return }
        #if os(macOS)
        NSWorkspace.shared.open(link)
        #else
        UIApplication.shared.open(link)
        #endif
    }

    /// Downloads an admin table and opens the save panel.
    @discardableResult
    func exportTable(_ table: AdminTable, team: String? = nil, _ app: AppModel) async -> Data? {
        guard let c = app.sync.config else { return nil }
        do {
            let data = try await ExportAPI.adminTable(c, table, team: team)
            pending = CSVFile(name: table.fileName(), data: data)
            if !AppModel.automated { saving = true }
            let rows = max(0, String(decoding: data, as: UTF8.self).components(separatedBy: "\r\n").filter { !$0.isEmpty }.count - 1)
            show("Exported \(table.title) as CSV: \(rows) row\(rows == 1 ? "" : "s")")
            return data
        } catch {
            show((error as? Membership.Failure)?.message ?? error.localizedDescription)
            return nil
        }
    }
}

/// The save panel for exports; hosted once per window. `showsNotice` adds the notice as an
/// overlay (iOS); the Mac window places `ExportNotice` above its panels itself.
struct ExportHost: ViewModifier {
    var showsNotice = true
    @Bindable private var ui = ExportUI.shared

    func body(content: Content) -> some View {
        content
            .fileExporter(isPresented: $ui.saving, document: ui.pending.map { CSVDocument(data: $0.data) }, contentType: .commaSeparatedText,
                          defaultFilename: ui.pending?.name) { _ in ui.pending = nil }
            .overlay(alignment: .bottom) { if showsNotice { ExportNotice().padding(.bottom, 18) } }
    }
}

/// The short notice after an export or a copy ("Exported 13 issues.").
struct ExportNotice: View {
    private var ui: ExportUI { ExportUI.shared }

    var body: some View {
        ZStack {
            if let n = ui.notice {
                Text(n).font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                    .padding(.horizontal, 14).padding(.vertical, 8)
                    .background(Color.cPanelRaised, in: Capsule())
                    .overlay(Capsule().strokeBorder(Color.cBorder, lineWidth: 1))
                    .shadow(color: .black.opacity(0.12), radius: 8, y: 2)
                    .transition(.opacity)
            }
        }
        .animation(.easeOut(duration: 0.15), value: ui.notice)
        .allowsHitTesting(false)
    }
}

extension CommandPalette {
    /// "Export issues as CSV…", "Export projects as CSV…", "Export initiatives as CSV…",
    /// "Copy as Markdown" and "Print issue…". Guests get no exports.
    static func exportCommands(_ app: AppModel) -> [Item] {
        let ws = app.workspace
        func symbol(_ s: String) -> AnyView { AnyView(Image(systemName: s).font(.system(size: 13)).foregroundStyle(Color.cText2).frame(width: 16)) }
        var items: [Item] = []
        let ui = ExportUI.shared
        if ws.me?.isGuest != true, let source = ui.source(app) {
            let title: String
            switch source {
            case .issues: title = "Export issues as CSV…"
            case .projects: title = app.projectUI.selection.count == 1 ? "Export project as CSV…" : "Export projects as CSV…"
            case .initiatives: title = InitiativeUI.shared.selection.count == 1 ? "Export initiative as CSV…" : "Export initiatives as CSV…"
            case .initiative: title = "Export initiative as CSV…"
            }
            items.append(Item(id: "export-csv", title: title, icon: symbol("square.and.arrow.down")) { ui.export(app); return true })
            if case .initiative(let id) = source, !ws.projects(inInitiative: id).isEmpty {
                items.append(Item(id: "export-initiative-projects", title: "Export initiative's projects as CSV…", icon: symbol("square.and.arrow.down")) {
                    ui.exportInitiativeProjects(id, app); return true
                })
            }
        }
        let targets = app.pageIssueIds
        let onPage: Bool = { if case .document = app.destination { return app.openIssueId == nil }; return false }()
        if !targets.isEmpty || onPage {
            let what = onPage ? "page" : targets.count == 1 ? "issue" : "\(targets.count) issues"
            items.append(Item(id: "copy-markdown", title: "Copy \(what) as Markdown", shortcut: "⌥⌘C", icon: symbol("text.quote")) { ui.copyMarkdown(app); return true })
        }
        #if os(macOS)
        if let id = app.printIssueId {
            items.append(Item(id: "print-issue", title: "Print issue…", shortcut: "⌘P", icon: symbol("printer")) { IssuePrinter.print(app, id); return true })
        }
        #endif
        return items
    }
}

// MARK: Settings › Import / Export

/// Admins export every issue as CSV; the link arrives by email and works for 12 hours.
struct WorkspaceExportSection: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        @Bindable var ui = ExportUI.shared
        SettingsSection(title: "Export", detail: "Download every issue in the workspace as a CSV file. We email you a link to it, which works for 12 hours. Each export is recorded in the audit log.") {
            SettingsRow(label: "Include private teams", detail: "Adds the private teams you belong to.") {
                Toggle("Include private teams", isOn: $ui.includePrivate).labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
            }
            let status = WorkspaceExportStatus(result: ui.result, error: ui.error)
            SettingsRow(label: "Workspace issues", detail: status.detail, last: ui.recent.isEmpty && status.link == nil) {
                BarButton(title: ui.requesting ? "Exporting…" : "Export data", glyph: "download") {
                    Task { await ui.requestWorkspaceExport(app) }
                }.fixedSize().disabled(ui.requesting)
            }
            // Not emailed (no email on the server, or no address): the link itself (IMP-01).
            if let link = status.link {
                SettingsRow(label: "Download link", detail: link.absoluteString, last: ui.recent.isEmpty) {
                    HStack(spacing: 6) {
                        BarButton(title: "Copy link", glyph: "copy") { ui.copyLink(link, app) }.fixedSize()
                        BarButton(title: "Open", glyph: "link") { ui.openLink(link) }.fixedSize()
                    }
                }
                .textSelection(.enabled)
            }
            if !ui.recent.isEmpty {
                ForEach(Array(ui.recent.prefix(5).enumerated()), id: \.element.id) { i, r in
                    SettingsRow(label: recentLabel(r), detail: recentDetail(r), last: i == min(ui.recent.count, 5) - 1) { EmptyView() }
                }
            }
        }
        .id("export")
        SettingsSection(title: "Admin tables", detail: "Download workspace listings as CSV. AI usage history exports from Settings › Usage.") {
            ForEach(Array(AdminTable.allCases.enumerated()), id: \.element) { i, t in
                SettingsRow(label: t.title, last: i == AdminTable.allCases.count - 1) {
                    BarButton(title: "Export CSV", glyph: "download") { Task { await ExportUI.shared.exportTable(t, app) } }.fixedSize()
                }
            }
        }
        .task { await ui.loadRecent(app) }
    }

    private func recentLabel(_ r: WorkspaceExportRecord) -> String {
        "\(r.rows) issue\(r.rows == 1 ? "" : "s")\(r.includePrivate ? ", with private teams" : "")"
    }

    private func recentDetail(_ r: WorkspaceExportRecord) -> String {
        var parts: [String] = []
        if let who = r.requester { parts.append(who) }
        if let d = Dates.parse(r.createdAt) { parts.append(Workspace.absoluteTime(d)) }
        parts.append(r.expired ? "link expired" : "link works until \(Dates.parse(r.expiresAt).map { Workspace.absoluteTime($0) } ?? r.expiresAt)")
        parts.append("\(r.downloads) download\(r.downloads == 1 ? "" : "s")")
        return parts.joined(separator: " · ")
    }
}
