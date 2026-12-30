import SwiftUI
import TangentKit

// An issue's lifecycle in the app (`Workspace+Lifecycle.swift`): the team's Archive page
// (archived and deleted issues, past cycles, closed and deleted projects), the issue's "…"
// menu (move to team, make recurring, description history, archive, delete), the trash
// banner, the description history and recurring dialogs, the team settings for auto-close,
// auto-archive and recurring issues, and the toast that offers ⌘Z after a delete or a move.

/// A repeat chosen in the composer.
struct ComposerRepeat: Equatable {
    var every: Int
    var unit: RecurrenceUnit
}

@MainActor @Observable
final class LifecycleUI {
    static let shared = LifecycleUI()

    enum ArchiveTab: String, CaseIterable, Identifiable {
        case issues, cycles, projects, initiatives, deleted
        var id: String { rawValue }
        var title: String {
            switch self {
            case .issues: "Issues"
            case .cycles: "Cycles"
            case .projects: "Projects"
            case .initiatives: "Initiatives"
            case .deleted: "Recently deleted"
            }
        }
    }

    /// The Make recurring dialog: for an issue, or a new series in a team.
    struct RecurringDialog: Identifiable, Equatable {
        /// Editing an existing series (team settings), else making a new one.
        var seriesId: String?
        var issueId: String?
        var teamId: String
        var title = ""
        var every = 1
        var unit: RecurrenceUnit = .week
        var startsOn = Date()
        var due: Int?
        var id: String { (seriesId ?? issueId ?? "new") + teamId }
    }

    var archiveTab: ArchiveTab = .issues
    /// The description history dialog, for this issue, with this version picked.
    var versionsIssueId: String?
    var versions: [DescriptionVersion] = []
    var versionIndex = 0
    var recurring: RecurringDialog?
    /// A one-line note for a few seconds; `toastUndo` offers ⌘Z (after a delete, move or archive).
    var toast: String?
    var toastUndo = false

    func show(_ text: String, undo: Bool = false) {
        toastUndo = undo
        toast = text
    }

    func openVersions(_ issueId: String) {
        versions = []
        versionIndex = 0
        versionsIssueId = issueId
    }

    var isDialogOpen: Bool { versionsIssueId != nil || recurring != nil }
}

extension AppModel {
    /// ⌘Z outside text: takes back the last delete, move, archive or property edit.
    @discardableResult
    func undoLastAction() -> Bool {
        guard let title = workspace.undo() else { return false }
        LifecycleUI.shared.show(title.replacingOccurrences(of: "Undo ", with: "Undid "))
        return true
    }

    func moveToTeam(_ ids: [String], _ teamId: String) {
        workspace.moveIssues(ids, toTeam: teamId)
        let key = workspace.teams[teamId]?.key ?? ""
        LifecycleUI.shared.show(ids.count == 1 ? "Moved to \(key)" : "Moved \(ids.count) issues to \(key)", undo: true)
    }

    func trash(_ ids: [String]) {
        workspace.trashIssues(ids)
        if openIssueId.map(ids.contains) == true { closeIssue() }
        selection = []
        LifecycleUI.shared.show(ids.count == 1 ? "Issue deleted" : "\(ids.count) issues deleted", undo: true)
    }

    /// ⌘⌫ on the Projects timeline: deletes the selected milestones (⌘Z brings them back).
    @discardableResult
    func deleteSelectedMilestones() -> Bool {
        guard case .projects = destination, projectLayout == .timeline, openIssueId == nil else { return false }
        let ids = Array(TimelineInteraction.shared.selectedMilestones)
        guard !ids.isEmpty else { return false }
        TimelineActions.milestonesDeleted(workspace, ids: ids)
        return true
    }

    func archive(_ ids: [String]) {
        workspace.archiveIssues(ids)
        LifecycleUI.shared.show(ids.count == 1 ? "Issue archived" : "\(ids.count) issues archived", undo: true)
    }

    func openArchive(_ teamId: String, tab: LifecycleUI.ArchiveTab = .issues) {
        LifecycleUI.shared.archiveTab = tab
        go(.archive(teamId))
    }

    func startRecurring(issueId: String) {
        guard let issue = workspace.issues[issueId] else { return }
        LifecycleUI.shared.recurring = .init(issueId: issueId, teamId: issue.teamId, title: issue.title,
                                             startsOn: Workspace.nextDate(after: Date(), every: 1, unit: .week))
    }

    func startRecurring(teamId: String) {
        LifecycleUI.shared.recurring = .init(issueId: nil, teamId: teamId, startsOn: Date())
    }

    func editRecurring(_ id: String) {
        guard let r = workspace.recurringIssues[id] else { return }
        let start = Dates.parse(r.startsOn + "T12:00:00Z") ?? Date()
        LifecycleUI.shared.recurring = .init(seriesId: id, issueId: nil, teamId: r.teamId, title: r.title, every: r.every, unit: r.unit,
                                             startsOn: start, due: r.dueInDays)
    }

    /// Creates (or, for a series, updates) what the recurring dialog describes, and closes it.
    func saveRecurring(_ draft: LifecycleUI.RecurringDialog) {
        let ws = workspace
        if let seriesId = draft.seriesId {
            ws.updateRecurring(seriesId, ["title": .string(draft.title.trimmingCharacters(in: .whitespaces)), "every": .number(Double(draft.every)),
                                          "unit": .string(draft.unit.rawValue), "due_in_days": draft.due.map { .number(Double($0)) } ?? .null,
                                          "starts_on": .string(Workspace.day(draft.startsOn, calendar: ws.teamCalendar(draft.teamId)))])
            LifecycleUI.shared.show("Recurring issue updated")
        } else if let issueId = draft.issueId, ws.issues[issueId]?.isTextMissing == true {
            withFullText(issueId) { [self] in if ws.issues[issueId]?.isTextMissing == false { saveRecurring(draft) } }
        } else if let issueId = draft.issueId, let issue = ws.issues[issueId] {
            let id = ws.createRecurring(teamId: issue.teamId, title: issue.title, description: issue.description, every: draft.every, unit: draft.unit,
                                        startsOn: Workspace.day(draft.startsOn, calendar: ws.teamCalendar(draft.teamId)), dueInDays: draft.due, priority: issue.priority, assigneeId: issue.assigneeId,
                                        labelIds: issue.labelIds, stateId: issue.stateId, projectId: issue.projectId, sourceIssueId: issue.id)
            LifecycleUI.shared.show("Repeats \(ws.recurringIssues[id]?.cadence.lowercased() ?? "")")
        } else {
            ws.createRecurring(teamId: draft.teamId, title: draft.title.trimmingCharacters(in: .whitespaces), every: draft.every, unit: draft.unit,
                               startsOn: Workspace.day(draft.startsOn, calendar: ws.teamCalendar(draft.teamId)), dueInDays: draft.due)
            LifecycleUI.shared.show("Recurring issue created")
        }
        LifecycleUI.shared.recurring = nil
    }

    /// Restores the version picked in the description history as the issue's description.
    func restorePickedVersion() {
        let ui = LifecycleUI.shared
        guard let issueId = ui.versionsIssueId, ui.versions.indices.contains(ui.versionIndex) else { return }
        workspace.updateIssues([issueId], ["description": .string(ui.versions[ui.versionIndex].description)])
        ui.versionsIssueId = nil
        ui.show("Description restored")
    }
}

// MARK: - Archive page (ISS-22, NAV-10)

/// A reader holds full issue text only for the lifetime of its view. The index
/// still supplies titles, counts, status and direct links during an offline read.
struct ArchiveReadStatus: View {
    enum Request: Hashable {
        case issues([String])
        case search(String)
    }

    private struct Key: Equatable {
        let request: Request
        let revision: Int
        let online: Bool
        let retry: Int
    }

    @Environment(AppModel.self) private var app
    let request: Request
    @State private var reader = UUID()
    @State private var retry = 0
    @State private var loading = false
    @State private var failure: String?

    var body: some View {
        let ws = app.workspace
        let key = Key(request: request, revision: ws.archiveRevision, online: app.sync.status == .live, retry: retry)
        VStack(spacing: 0) {
            if loading {
                ProgressView("Loading archived issues…").controlSize(.small).padding(.vertical, 6)
            } else if let failure {
                HStack {
                    Text(failure).font(.inter(12.5)).foregroundStyle(Color.cText2)
                    Button("Retry") { retry += 1 }.controlSize(.small)
                }
                .padding(.vertical, 6)
            }
        }
        .task(id: key) {
            loading = false
            failure = nil
            do {
                switch request {
                case .issues(let ids):
                    loading = ids.contains { ws.issues[$0]?.isArchiveReference == true }
                    try await app.sync.loadArchivedIssues(ids, reader: reader)
                case .search(let text):
                    ws.releaseArchive(reader: reader)
                    guard !text.isEmpty else { return }
                    try await Task.sleep(for: .milliseconds(230))
                    loading = true
                    try await app.sync.searchArchive(text, reader: reader)
                }
            } catch {
                if Task.isCancelled { return }
                failure = "Couldn’t load archived issues. \(error.localizedDescription)"
            }
            if !Task.isCancelled { loading = false }
        }
        .onDisappear { ws.releaseArchive(reader: reader) }
    }
}

struct ArchivePage: View {
    @Environment(AppModel.self) private var app
    let teamId: String
    @State private var issueLimit = 50
    @State private var pageTeam: String?
    @State private var pages: [DeletedTeamPage] = []
    @State private var loadingPages = true
    @State private var pageError: String?
    @State private var retry = 0
    @State private var restoring: String?
    @State private var awaitingSync = false

    private var deletedPages: [DeletedTeamPage] { pageTeam == teamId ? pages : [] }

    var body: some View {
        let ws = app.workspace
        @Bindable var ui = LifecycleUI.shared
        let archived = ws.archivedIssues(team: teamId)
        let visible = archived.prefix(issueLimit)
        VStack(spacing: 0) {
            PageBar(tabs: true) {
                ViewThatFits(in: .horizontal) {
                    tabs(archived: archived.count).fixedSize()
                    ScrollView(.horizontal) { tabs(archived: archived.count) }.scrollIndicators(.hidden)
                }
            } trailing: {
                Text(note).font(.inter(12.5)).foregroundStyle(Color.cText3).lineLimit(1)
            }
            if ui.archiveTab == .issues {
                ArchiveReadStatus(request: .issues(visible.map(\.id)))
            }
            ScrollView {
                LazyVStack(spacing: 0) {
                    switch ui.archiveTab {
                    case .issues:
                        if archived.isEmpty { empty("No archived issues", "Closed issues are archived here by the team's auto-archive, or by hand.") }
                        ForEach(visible) { issue in
                            issueRow(issue, detail: "Archived \(DateText.relative(issue.archivedAt ?? issue.updatedAt))") {
                                small("Unarchive") { ws.unarchiveIssues([issue.id]) }
                            }
                        }
                        if issueLimit < archived.count {
                            Button("Load more issues") { issueLimit += 50 }
                                .controlSize(.small).padding(.vertical, 12)
                        }
                    case .cycles:
                        let list = ws.archivedCycles(team: teamId)
                        if list.isEmpty { empty("No archived cycles", "Finished cycles stay in Past until their issues are archived and the team’s archive period has passed.") }
                        if !list.isEmpty {
                            let counts = ws.issues.values.reduce(into: [String: Int]()) { counts, issue in
                                if let id = issue.cycleId { counts[id, default: 0] += 1 }
                            }
                            ForEach(list) { c in cycleRow(c, count: counts[c.id, default: 0]) }
                        }
                    case .projects:
                        let list = ws.archivedProjects(team: teamId)
                        if list.isEmpty { empty("No archived projects", "Completed and canceled projects are archived here after the lead team's auto-archive period.") }
                        ForEach(list) { p in projectRow(p, deleted: false) }
                    case .initiatives:
                        let list = ws.inactiveInitiatives(team: teamId, deleted: false)
                        if list.isEmpty { empty("No archived initiatives", "Choose Archive initiative from an initiative’s menu to move it here.") }
                        ForEach(list) { initiativeRow($0) }
                    case .deleted:
                        let initiatives = ws.inactiveInitiatives(team: teamId, deleted: true)
                        let issues = ws.trashed(team: teamId)
                        let projects = ws.deletedProjects(team: teamId)
                        if issues.isEmpty && projects.isEmpty && initiatives.isEmpty && deletedPages.isEmpty && !loadingPages && pageError == nil {
                            empty("Nothing deleted", "You can restore deleted issues, projects, initiatives and team documents here for 30 days.")
                        }
                        ForEach(issues) { issue in
                            let left = ws.daysLeftInTrash(issue)
                            issueRow(issue, detail: "Deleted \(DateText.relative(issue.trashedAt ?? Date())) · \(left) day\(left == 1 ? "" : "s") left") {
                                small("Restore") { ws.restoreIssues([issue.id]) }
                                small("Delete permanently", destructive: true) { ws.deleteIssuesPermanently([issue.id]) }
                            }
                        }
                        ForEach(projects) { p in projectRow(p, deleted: true) }
                        ForEach(initiatives) { initiativeRow($0) }
                        ForEach(deletedPages) { page in deletedPageRow(page) }
                        if loadingPages {
                            ProgressView("Loading deleted documents…").controlSize(.small).padding()
                        } else if let pageError {
                            HStack {
                                Text(pageError).font(.inter(12.5)).foregroundStyle(Color.cText2)
                                small("Retry") { retry += 1 }
                            }.padding()
                        }
                    }
                }
                .padding(.vertical, 6)
            }
            .onScrollGeometryChange(for: Bool.self) { geometry in
                geometry.visibleRect.minY > 0 && geometry.visibleRect.maxY >= geometry.contentSize.height - 160
            } action: { _, nearEnd in
                if nearEnd && ui.archiveTab == .issues && issueLimit < archived.count { issueLimit += 50 }
            }
            // A shorter archive can otherwise inherit a scroll offset past its last row.
            .id("\(teamId)|\(ui.archiveTab.rawValue)")
        }
        .onChange(of: teamId) { _, _ in issueLimit = 50 }
        .onChange(of: ws.revision) { _, _ in
            if awaitingSync && ws.pendingCount == 0 {
                awaitingSync = false
                retry += 1
            }
        }
        .task(id: "\(teamId)|\(ui.archiveTab.rawValue)|\(ws.documents.count)|\(retry)|\(app.sync.status == .live)") {
            guard ui.archiveTab == .deleted else { return }
            loadingPages = true
            pageError = nil
            do {
                // A local delete removes the page before the server has its recovery ticket.
                // Refresh again once the pending writes reach the server.
                awaitingSync = ws.pendingCount > 0
                let fetched = try await app.sync.deletedTeamPages(team: teamId)
                guard !Task.isCancelled else { return }
                pages = fetched
                pageTeam = teamId
            } catch {
                guard !Task.isCancelled else { return }
                pages = []
                pageError = "Couldn’t load deleted documents. \(error.localizedDescription)"
            }
            loadingPages = false
        }
    }

    private func deletedPageRow(_ page: DeletedTeamPage) -> some View {
        let left = page.daysLeft()
        return HStack(spacing: 10) {
            Image(systemName: "doc.text").foregroundStyle(Color.cText3)
            Text(page.title).font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(1)
            if page.pageCount > 1 {
                Text("\(page.pageCount - 1) subpage\(page.pageCount == 2 ? "" : "s")")
            }
            Text("\(left) day\(left == 1 ? "" : "s") left")
            Spacer()
            small(restoring == page.id ? "Restoring…" : "Restore") {
                restoring = page.id
                Task {
                    defer { restoring = nil }
                    do {
                        try await app.sync.restoreTeamPage(team: teamId, ticket: page.id)
                        pages.removeAll { $0.id == page.id }
                        LifecycleUI.shared.show("Restored \(page.title)")
                    } catch {
                        LifecycleUI.shared.show(error.localizedDescription)
                        retry += 1
                    }
                }
            }
            .disabled(restoring != nil)
            .help("Restore this document and its subpages. Previous shares and comments won’t be restored.")
        }
        .font(.inter(12.5)).foregroundStyle(Color.cText3)
        .padding(.horizontal, Tokens.panelInset + 4).frame(height: 40)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline).padding(.leading, Tokens.panelInset) }
    }

    private var note: String {
        switch LifecycleUI.shared.archiveTab {
        case .initiatives: return "Restore an initiative to edit it"
        case .deleted: return "Removed for good after \(Workspace.trashDays) days"
        case .issues:
            let m = app.workspace.teams[teamId]?.autoArchiveMonths ?? Workspace.defaultAutoArchiveMonths
            return "Closed issues archive after \(Workspace.monthsTitle(m))"
        case .projects:
            let m = app.workspace.teams[teamId]?.autoArchiveMonths ?? Workspace.defaultAutoArchiveMonths
            return "Closed projects led by this team archive after \(Workspace.monthsTitle(m))"
        case .cycles:
            let m = app.workspace.teams[teamId]?.autoArchiveMonths ?? Workspace.defaultAutoArchiveMonths
            return "Completed cycles archive after \(Workspace.monthsTitle(m))"
        }
    }

    private func tabs(archived: Int) -> some View {
        let ws = app.workspace
        let ui = LifecycleUI.shared
        return HStack(spacing: 6) {
            ForEach(LifecycleUI.ArchiveTab.allCases) { tab in
                if tab != .initiatives || (ws.me?.isGuest != true && (ws.initiativesEnabled || !ws.inactiveInitiatives.isEmpty || ui.archiveTab == tab)) {
                    pill(tab.title, count: count(tab, archived: archived), on: ui.archiveTab == tab) { ui.archiveTab = tab }
                }
            }
        }
    }

    private func count(_ tab: LifecycleUI.ArchiveTab, archived: Int) -> Int {
        let ws = app.workspace
        return switch tab {
        case .issues: archived
        case .cycles: ws.archivedCycles(team: teamId).count
        case .projects: ws.archivedProjects(team: teamId).count
        case .initiatives: ws.inactiveInitiatives(team: teamId, deleted: false).count
        case .deleted: ws.trashed(team: teamId).count + ws.deletedProjects(team: teamId).count
            + ws.inactiveInitiatives(team: teamId, deleted: true).count + deletedPages.count
        }
    }

    private func pill(_ title: String, count: Int, on: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 5) {
                Text(title).font(.inter(12.5, on ? .medium : .regular)).foregroundStyle(on ? Color.cText : Color.cText2)
                if count > 0 { Text("\(count)").font(.inter(11.5)).foregroundStyle(Color.cText3).monospacedDigit() }
            }
            .padding(.horizontal, 10).frame(height: 26)
            .background(on ? Color.cSidebarSelected : Color.clear, in: Capsule())
            .overlay(Capsule().strokeBorder(Color.cBorder, lineWidth: 1))
            .contentShape(Capsule())
        }
        .buttonStyle(.plain)
    }

    private func empty(_ title: String, _ detail: String) -> some View {
        VStack(spacing: 8) {
            Glyph(name: "archive", size: 26).foregroundStyle(Color.cText3)
            Text(title).font(.inter(14, .medium)).foregroundStyle(Color.cText)
            Text(detail).font(.inter(13)).foregroundStyle(Color.cText3).multilineTextAlignment(.center).frame(maxWidth: 360)
        }
        .frame(maxWidth: .infinity).padding(.top, 120)
    }

    private func row<Lead: View, Trail: View>(open: @escaping () -> Void, @ViewBuilder lead: () -> Lead, @ViewBuilder trail: () -> Trail) -> some View {
        HStack(spacing: 10) {
            Button(action: open) {
                HStack(spacing: 10) { lead(); Spacer(minLength: 8) }.contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            trail()
        }
        .padding(.horizontal, Tokens.panelInset + 4).frame(height: 40)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline).padding(.leading, Tokens.panelInset) }
    }

    private func issueRow<Trail: View>(_ issue: Issue, detail: String, @ViewBuilder actions: () -> Trail) -> some View {
        let ws = app.workspace
        return row(open: { if ws.issues[issue.id] != nil { app.open(issue.id) } }) {
            StatusIcon(state: ws.states[issue.stateId], size: 14)
            Text(ws.identifier(issue)).font(.inter(12.5, .medium)).foregroundStyle(Color.cText3).monospacedDigit().frame(minWidth: 58, alignment: .leading)
            Text(issue.title).font(.inter(13)).foregroundStyle(Color.cText).lineLimit(1)
            Text(detail).font(.inter(12.5)).foregroundStyle(Color.cText3).lineLimit(1)
        } trail: { actions() }
    }

    private func cycleRow(_ c: Cycle, count n: Int) -> some View {
        let ws = app.workspace
        return row(open: { app.go(.cycle(c.id)) }) {
            Glyph(name: "rotate-ccw", size: 14).foregroundStyle(Color.cText3)
            Text(c.displayName).font(.inter(13, .medium)).foregroundStyle(Color.cText)
            Text(CycleText.range(c, ws)).font(.inter(12.5)).foregroundStyle(Color.cText3)
            Text("\(n) issue\(n == 1 ? "" : "s")").font(.inter(12.5)).foregroundStyle(Color.cText3)
        } trail: {
            if TeamRules.manages(ws, team: c.teamId) {
                small("Restore") { ws.restoreCycle(c.id) }
            }
        }
    }

    private func initiativeRow(_ i: Initiative) -> some View {
        let ws = app.workspace
        let days = ws.daysUntilPurge(i)
        return HStack(spacing: 10) {
            Glyph(name: "target", size: 14).foregroundStyle(Color(hexString: i.color))
            if let identifier = i.identifier { Text(identifier).font(.inter(12.5)).foregroundStyle(Color.cText3) }
            Text(i.name).font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(1)
            Group {
                if let at = i.deletedAt {
                    Text("Deleted \(DateText.relative(at)) · \(days) day\(days == 1 ? "" : "s") left")
                } else if let at = i.archivedAt {
                    Text("\(i.status.title) · archived \(DateText.relative(at))")
                }
            }.font(.inter(12.5)).foregroundStyle(Color.cText3).lineLimit(1)
            Spacer(minLength: 8)
            small("Restore") { ws.restoreInitiative(i.id) }
                .disabled(days == 0).accessibilityLabel("Restore \(i.name)")
        }
        .padding(.horizontal, Tokens.panelInset + 4).frame(height: 40)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline).padding(.leading, Tokens.panelInset) }
    }

    private func projectRow(_ p: Project, deleted: Bool) -> some View {
        let ws = app.workspace
        let detail = deleted ? "Deleted \(DateText.relative(p.deletedAt ?? Date())) · \(ws.daysUntilPurge(p)) days left"
            : "\(p.status.rawValue.capitalized) · archived \(DateText.relative(p.archivedAt ?? p.updatedAt))"
        return row(open: { if !deleted { app.go(.project(p.id)) } }) {
            Glyph(name: "box", size: 14).foregroundStyle(Color(hexString: p.color))
            Text(p.name).font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(1)
            Text(detail).font(.inter(12.5)).foregroundStyle(Color.cText3).lineLimit(1)
        } trail: {
            if deleted {
                small("Restore") { ws.restoreProject(p.id) }
                small("Delete permanently", destructive: true) { ws.deleteProjectForever(p.id) }
            } else {
                small("Restore") { ws.unarchiveProject(p.id) }
            }
        }
    }

    private func small(_ title: String, destructive: Bool = false, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(title).font(.inter(12.5, .medium)).foregroundStyle(destructive ? Color.red.opacity(0.85) : Color.cText2)
                .padding(.horizontal, 9).frame(height: 26)
                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}

// MARK: - Issue menu, trash banner

/// The open issue's "…" menu: the lifecycle actions the command menu also offers.
struct IssueLifecycleMenu: View {
    @Environment(AppModel.self) private var app
    let issueId: String

    var body: some View {
        let ws = app.workspace
        Menu {
            if let issue = ws.issues[issueId] {
                // A share recipient views and comments; moving, recurring, archiving and
                // deleting stay with the team (TEAM-17).
                let owns = IssueSharingRules.mayRestructure(ws, [issueId])
                if owns && issue.archivedAt == nil {
                    Menu("Move to team") {
                        ForEach(ws.moveTargets(for: [issueId])) { t in Button("\(t.name) (\(t.key))") { app.moveToTeam([issueId], t.id) } }
                    }
                    Button(issue.recurringId.flatMap { ws.recurringIssues[$0] } == nil ? "Make recurring…" : "Recurring: \(issue.recurringId.flatMap { ws.recurringIssues[$0]?.cadence } ?? "")") {
                        if issue.recurringId.flatMap({ ws.recurringIssues[$0] }) == nil { app.startRecurring(issueId: issueId) }
                    }
                }
                Button("Description history") { LifecycleUI.shared.openVersions(issueId) }
                if issue.archivedAt == nil {
                    Button("Share…") { IssueSharingUI.shared.open(issueId) }
                    Button("New page from issue") {
                        if let id = ws.createDocument(title: issue.title, place: .issue(issueId)) { app.closeIssue(); app.go(.document(id)) }
                    }
                }
                if owns {
                    Divider()
                    if issue.archivedAt == nil { Button("Archive") { app.archive([issueId]) } } else { Button("Unarchive") { ws.unarchiveIssues([issueId]) } }
                    Button("Delete", role: .destructive) { app.trash([issueId]) }
                }
            }
        } label: {
            Glyph(name: "ellipsis", size: 15).foregroundStyle(Color.cText2).frame(width: 28, height: 28).contentShape(Rectangle())
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("Issue actions")
    }
}

/// Above an archived issue: it left lists and boards; unarchive to bring it back.
struct ArchivedIssueBanner: View {
    @Environment(AppModel.self) private var app
    let issue: Issue

    var body: some View {
        if let at = issue.archivedAt {
            HStack(spacing: 10) {
                Glyph(name: "archive", size: 14).foregroundStyle(Color.cText2)
                Text("Archived \(DateText.relative(at)). Unarchive to edit this issue and return it to lists and boards.")
                    .font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
                Spacer()
                if IssueSharingRules.mayRestructure(app.workspace, [issue.id]) {
                    Button("Unarchive") { app.workspace.unarchiveIssues([issue.id]) }.controlSize(.small)
                }
            }
            .padding(.horizontal, 12).padding(.vertical, 9)
            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
            .padding(.bottom, 14)
        }
    }
}

/// An open issue that sits in the trash: restore it, or remove it for good.
struct TrashedIssueView: View {
    @Environment(AppModel.self) private var app
    let issue: Issue

    var body: some View {
        let ws = app.workspace
        let left = ws.daysLeftInTrash(issue)
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 10) {
                Glyph(name: "trash-2", size: 15).foregroundStyle(Color.cText2)
                Text("This issue is in the trash. It will be deleted permanently in \(left) day\(left == 1 ? "" : "s").")
                    .font(.inter(13)).foregroundStyle(Color.cText2)
                Spacer()
                Button("Restore") { ws.restoreIssues([issue.id]) }.controlSize(.small)
                Button("Delete permanently") { ws.deleteIssuesPermanently([issue.id]); app.closeIssue() }.controlSize(.small)
            }
            .padding(.horizontal, 14).frame(height: 44)
            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
            Text(issue.title).font(.inter(24, .semibold)).foregroundStyle(Color.cText3).padding(.top, 28)
            if issue.isTextMissing, issue.archivedAt == nil {
                DetailPlaceholder(ref: .issue(issue.id)).padding(.top, 18)
            } else {
                Text(issue.description.isEmpty ? "No description" : issue.description).font(.inter(14.5)).foregroundStyle(Color.cText3).padding(.top, 14)
            }
            Spacer()
        }
        .holdsDetail(.issue(issue.id))
        .padding(.horizontal, 56).padding(.vertical, 36)
        .frame(maxWidth: 820, alignment: .leading).frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
    }
}

/// A one-line note after a delete, move, archive or undo, with ⌘Z on offer.
struct UndoToast: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ui = LifecycleUI.shared
        if let text = ui.toast {
            HStack(spacing: 12) {
                Text(text).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                if ui.toastUndo, app.workspace.canUndo {
                    Button { app.undoLastAction() } label: {
                        HStack(spacing: 6) {
                            Text("Undo").font(.inter(13, .medium)).foregroundStyle(Color.cAccent)
                            Text("⌘Z").font(.inter(12)).foregroundStyle(Color.cText3)
                        }
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(.horizontal, 14).frame(height: 38)
            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
            .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
            .shadow(color: .black.opacity(0.12), radius: 12, y: 5)
            .task(id: text) {
                try? await Task.sleep(for: .seconds(5))
                if LifecycleUI.shared.toast == text { LifecycleUI.shared.toast = nil }
            }
        }
    }
}

// MARK: - Description history (ISS-12)

struct DescriptionHistoryDialog: View {
    @Environment(AppModel.self) private var app
    let issueId: String
    @State private var failed: String?
    @State private var loaded = false

    var body: some View {
        let ws = app.workspace
        @Bindable var ui = LifecycleUI.shared
        let versions = ui.versions
        let pick = versions.indices.contains(ui.versionIndex) ? versions[ui.versionIndex] : nil
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                Glyph(name: "history", size: 15).foregroundStyle(Color.cText2)
                Text("Description history").font(.inter(14, .semibold)).foregroundStyle(Color.cText)
                if let issue = ws.issues[issueId] {
                    Text("\(ws.identifier(issue))  \(issue.title)").font(.inter(13)).foregroundStyle(Color.cText3).lineLimit(1)
                }
                Spacer()
                Button { ui.versionsIssueId = nil } label: { Glyph(name: "x", size: 14).foregroundStyle(Color.cText3).frame(width: 24, height: 24) }
                    .buttonStyle(.plain).help("Close (Esc)")
            }
            .padding(.horizontal, 16).frame(height: 48)
            .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
            HStack(spacing: 0) {
                ScrollView {
                    VStack(spacing: 2) {
                        if !loaded { Text("Loading…").font(.inter(12.5)).foregroundStyle(Color.cText3).padding(.top, 16) }
                        if let failed { Text(failed).font(.inter(12.5)).foregroundStyle(Color.cText3).padding(16) }
                        ForEach(Array(versions.enumerated()), id: \.element.id) { i, v in
                            Button { ui.versionIndex = i } label: { versionRow(v, on: i == ui.versionIndex) }.buttonStyle(.plain)
                        }
                    }
                    .padding(8)
                }
                .frame(width: 250)
                Rectangle().fill(Color.cSeparator).frame(width: Tokens.hairline)
                VStack(alignment: .leading, spacing: 0) {
                    ScrollView {
                        Text(markdown(pick?.description ?? ""))
                            .font(.inter(14)).foregroundStyle(pick?.description.isEmpty == false ? Color.cText : Color.cText3)
                            .frame(maxWidth: .infinity, alignment: .topLeading).padding(20)
                            .textSelection(.enabled)
                    }
                    HStack {
                        if let pick { Text(pick.current ? "This is the current description" : "Restoring keeps every version; it becomes the newest")
                            .font(.inter(12)).foregroundStyle(Color.cText3) }
                        Spacer()
                        Button("Restore this version") { app.restorePickedVersion() }
                            .disabled(pick == nil || pick?.current == true || ws.issues[issueId]?.archivedAt != nil)
                            .keyboardShortcut(.defaultAction)
                    }
                    .padding(.horizontal, 16).frame(height: 48)
                    .overlay(alignment: .top) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
                }
            }
        }
        .frame(width: 780, height: 480)
        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Color.cBorder, lineWidth: 1))
        .shadow(color: .black.opacity(0.18), radius: 24, y: 10)
        .task(id: issueId) { await load() }
    }

    private func versionRow(_ v: DescriptionVersion, on: Bool) -> some View {
        HStack(alignment: .top, spacing: 8) {
            AuthorAvatar(userId: v.actorId, agentId: v.agentId, size: 18)
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text(app.workspace.author(v.actorId, agent: v.agentId)?.name ?? "Someone").font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                    if v.current {
                        Text("Current").font(.inter(11, .medium)).foregroundStyle(Color.cAccent)
                            .padding(.horizontal, 5).padding(.vertical, 1).background(Color.cAccent.opacity(0.12), in: Capsule())
                    }
                }
                Text(DateText.relative(v.date)).font(.inter(12)).foregroundStyle(Color.cText3)
                Text(v.description.isEmpty ? "Empty" : v.description.replacingOccurrences(of: "\n", with: " "))
                    .font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
            }
            Spacer(minLength: 0)
        }
        .padding(8)
        .background(on ? Color.cSelected : Color.clear, in: RoundedRectangle(cornerRadius: 7))
        .contentShape(Rectangle())
    }

    private func markdown(_ text: String) -> AttributedString {
        if text.isEmpty { return AttributedString("Empty description") }
        return (try? AttributedString(markdown: text, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace))) ?? AttributedString(text)
    }

    private func load() async {
        do {
            let v = try await app.sync.descriptionVersions(issueId)
            LifecycleUI.shared.versions = v
            LifecycleUI.shared.versionIndex = v.count > 1 ? 1 : 0
            failed = v.isEmpty ? "No versions recorded yet." : nil
        } catch {
            failed = "Couldn't load the history: \(error.localizedDescription)"
        }
        loaded = true
    }

}

// MARK: - Recurring (ISS-06)

struct RecurringDialogView: View {
    @Environment(AppModel.self) private var app
    @State var draft: LifecycleUI.RecurringDialog

    var body: some View {
        let ws = app.workspace
        VStack(alignment: .leading, spacing: 16) {
            HStack(spacing: 8) {
                Glyph(name: "calendar-clock", size: 15).foregroundStyle(Color.cText2)
                Text(draft.seriesId != nil ? "Edit recurring issue" : draft.issueId == nil ? "New recurring issue" : "Make recurring").font(.inter(14, .semibold)).foregroundStyle(Color.cText)
                Spacer()
                if let t = ws.teams[draft.teamId] { Text(t.name).font(.inter(12.5)).foregroundStyle(Color.cText3) }
            }
            if draft.issueId == nil {
                TextField("Issue title", text: $draft.title).textFieldStyle(.plain).font(.inter(16, .medium))
            } else {
                Text(draft.title).font(.inter(15, .medium)).foregroundStyle(Color.cText).lineLimit(2)
            }
            HStack(spacing: 10) {
                Text("Repeat every").font(.inter(13)).foregroundStyle(Color.cText2)
                Stepper("\(draft.every)", value: $draft.every, in: 1...365).fixedSize()
                Picker("", selection: $draft.unit) {
                    ForEach(RecurrenceUnit.allCases, id: \.self) { u in Text(u.title(draft.every)).tag(u) }
                }
                .labelsHidden().fixedSize()
            }
            HStack(spacing: 10) {
                Text(draft.seriesId != nil ? "Starting on" : draft.issueId == nil ? "First issue on" : "Next issue on").font(.inter(13)).foregroundStyle(Color.cText2)
                DatePicker("", selection: $draft.startsOn, displayedComponents: .date).labelsHidden().fixedSize()
            }
            HStack(spacing: 10) {
                Toggle("Due", isOn: Binding(get: { draft.due != nil }, set: { draft.due = $0 ? (draft.due ?? 7) : nil })).fixedSize()
                if let due = draft.due {
                    Stepper("\(due) day\(due == 1 ? "" : "s") after it is filed", value: Binding(get: { due }, set: { draft.due = $0 }), in: 0...365).fixedSize()
                }
            }
            Text("A new issue is filed on each date, joins the cycle that covers its due date, and keeps the title, description and properties.")
                .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
            HStack {
                Spacer()
                Button("Cancel") { LifecycleUI.shared.recurring = nil }.keyboardShortcut(.cancelAction)
                Button(draft.seriesId != nil ? "Save" : draft.issueId == nil ? "Create" : "Make recurring") { app.saveRecurring(draft) }
                    .keyboardShortcut(.defaultAction)
                    .disabled(draft.issueId == nil && draft.title.trimmingCharacters(in: .whitespaces).isEmpty)
            }
        }
        .padding(20)
        .frame(width: 460)
        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Color.cBorder, lineWidth: 1))
        .shadow(color: .black.opacity(0.18), radius: 24, y: 10)
        .onChange(of: LifecycleUI.shared.recurring) { _, new in if let new, new.id == draft.id { draft = new } }
    }

}

/// The composer's Repeat chip: the new issue becomes the first of a recurring series.
struct RepeatMenu: View {
    let value: ComposerRepeat?
    let onPick: (ComposerRepeat?) -> Void

    var body: some View {
        Menu {
            Button("Doesn't repeat") { onPick(nil) }
            Divider()
            Button("Every day") { onPick(.init(every: 1, unit: .day)) }
            Button("Every week") { onPick(.init(every: 1, unit: .week)) }
            Button("Every 2 weeks") { onPick(.init(every: 2, unit: .week)) }
            Button("Every month") { onPick(.init(every: 1, unit: .month)) }
            Button("Every 3 months") { onPick(.init(every: 3, unit: .month)) }
            Button("Every year") { onPick(.init(every: 1, unit: .year)) }
        } label: {
            Chip {
                Glyph(name: "calendar-clock", size: 13)
                Text(value.map { $0.every == 1 ? "Every \($0.unit.rawValue)" : "Every \($0.every) \($0.unit.title($0.every))" } ?? "Repeat")
            }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
    }
}

// MARK: - Team settings (ISS-20, ISS-21, ISS-06)

struct IssueAutomationSection: View {
    @Environment(AppModel.self) private var app
    let teamId: String

    var body: some View {
        let ws = app.workspace
        let team = ws.teams[teamId]
        let closeMonths = team?.autoCloseMonths ?? 0
        SettingsSection(title: "Auto-close and auto-archive", detail: "Keep the backlog current: close issues nobody touched for a while, and archive finished ones. Archived issues stay searchable and open from the team's Archive.") {
            SettingsRow(label: "Auto-close issues", detail: "Open issues without changes or comments for this long are closed. Issues in the running cycle, in an open project, or due later are left alone; subscribers are told.") {
                Picker("", selection: Binding(get: { closeMonths }, set: { ws.setAutoClose(team: teamId, months: $0) })) {
                    ForEach(Workspace.autoCloseMonths, id: \.self) { Text(Workspace.monthsTitle($0)).tag($0) }
                }
                .labelsHidden().fixedSize()
            }
            if closeMonths > 0 {
                SettingsRow(label: "Close into", detail: "The closed status auto-close moves issues to.") {
                    Picker("", selection: Binding(get: { ws.autoCloseState(team: teamId)?.id ?? "" }, set: { ws.setAutoClose(team: teamId, stateId: .some($0)) })) {
                        ForEach(ws.teamStates(teamId).filter { $0.type.isClosed }) { s in Text(s.name).tag(s.id) }
                    }
                    .labelsHidden().fixedSize()
                }
            }
            SettingsRow(label: "Auto-archive closed issues", detail: "Finished issues archive after this much inactivity, even in active projects. Related parent and sub-issues must be ready, and the cycle must have ended at least this long ago.", last: true) {
                Picker("", selection: Binding(get: { team?.autoArchiveMonths ?? Workspace.defaultAutoArchiveMonths }, set: { ws.setAutoArchive(team: teamId, months: $0) })) {
                    ForEach(Workspace.autoArchiveMonths, id: \.self) { Text(Workspace.monthsTitle($0)).tag($0) }
                }
                .labelsHidden().fixedSize()
            }
        }
    }
}

struct RecurringIssuesSection: View {
    @Environment(AppModel.self) private var app
    let teamId: String

    var body: some View {
        let ws = app.workspace
        let list = ws.recurring(team: teamId)
        SettingsSection(title: "Recurring issues", detail: "Issues this team files again on a schedule. Make one from the composer's Repeat chip, from an issue's … menu, or here.") {
            ForEach(list) { r in
                SettingsRow(label: r.title, detail: detail(r)) {
                    HStack(spacing: 8) {
                        Button("Edit") { app.editRecurring(r.id) }.controlSize(.small)
                        Toggle(r.title, isOn: Binding(get: { !r.paused }, set: { ws.setRecurringPaused(r.id, !$0) }))
                            .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small).help(r.paused ? "Paused" : "Active")
                        Button { ws.deleteRecurring(r.id) } label: { Glyph(name: "trash-2", size: 13).foregroundStyle(Color.cText3) }
                            .buttonStyle(.plain).help("Stop repeating (issues already filed stay)")
                    }
                }
            }
            SettingsRow(label: list.isEmpty ? "No recurring issues yet" : "Add another", last: true) {
                Button("New recurring issue…") { app.startRecurring(teamId: teamId) }
            }
        }
    }

    private func detail(_ r: RecurringIssue) -> String {
        var parts = [r.cadence]
        if r.paused { parts.append("paused") } else if let next = r.nextOn { parts.append("next on \(next)") }
        if let d = r.dueInDays { parts.append("due \(d) day\(d == 1 ? "" : "s") later") }
        if r.spawnedCount > 0 { parts.append("\(r.spawnedCount) filed") }
        return parts.joined(separator: " · ")
    }
}
