import SwiftUI
import AppKit
import TangentKit

// Reviews (REV-01..REV-07, REV-21, REV-23, REV-24, REV-39, REV-40): the sidebar's Reviews page.
// Two tabs (Awaiting review, Authored) in my saved order, grouped and subgrouped, sorted and
// filtered, with the fields I pick; snooze from a row's menu; a pull request's details beside
// the list with reviewer suggestions (working hours first); and my review settings
// (personal reviews, team requests, auto-ready drafts, review notifications).

@MainActor
@Observable
final class ReviewsUI {
    static let shared = ReviewsUI()
    /// The list's options. Changing search, filters or the tab clears the last lookup's notice;
    /// every change is kept for me (not the search text) once my saved options are back.
    var query = ReviewQuery() {
        didSet {
            guard query != oldValue else { return }
            if query.clearsNotice(from: oldValue) { notice = nil }
            if restoredFor != nil { workspace?.setReviewDisplay(query) }
        }
    }
    /// Whose saved options `query` holds (restored once per person), and where to save.
    @ObservationIgnored private var restoredFor: String?
    @ObservationIgnored private weak var workspace: Workspace?
    /// The Filter menu's exact range sheet: which date it sets.
    var rangeField: ReviewDateField?
    /// The pull request whose details show beside the list.
    var selected: String?
    func openReview(_ pr: PullRequest, _ app: AppModel) async {
        let ref = PRRef(repo: pr.repo, number: pr.number, host: pr.host == "github.com" ? nil : pr.host)
        await PRDetailUI.shared.open(ref, app)
    }

    var settingsOpen = false
    var setup: ReviewsAPI.Setup?
    var candidates: [ReviewsAPI.Candidate] = []
    var candidatesFor: String?
    var notice: String?
    var refreshing = false

    /// My saved display options and filters, back on launch (and after switching accounts).
    func restore(_ app: AppModel) {
        let ws = app.workspace
        guard let me = ws.meId, restoredFor != me || workspace !== ws else { return }
        workspace = ws
        restoredFor = nil
        var q = ws.reviewDisplay ?? ReviewQuery()
        q.text = query.text
        query = q
        restoredFor = me
    }

    /// What a fresh launch does: defaults, then my saved options (automation and captures).
    func relaunch(_ app: AppModel) {
        restoredFor = nil
        query = ReviewQuery()
        restore(app)
    }

    func load(_ app: AppModel) async {
        restore(app)
        guard let c = app.sync.config else { return }
        setup = try? await ReviewsAPI.setup(c)
    }

    func refresh(_ app: AppModel) async {
        guard let c = app.sync.config else { return }
        refreshing = true
        defer { refreshing = false }
        do { try await ReviewsAPI.refresh(c); notice = nil } catch { notice = "Couldn't refresh: \(error.localizedDescription)" }
    }

    func loadCandidates(_ app: AppModel, _ id: String) async {
        guard let c = app.sync.config else { return }
        candidatesFor = id
        candidates = (try? await ReviewsAPI.candidates(c, pullRequest: id)) ?? []
    }

    func request(_ app: AppModel, _ id: String, _ login: String) async {
        guard let c = app.sync.config else { return }
        do {
            // As the person's own GitHub account; a 403 says where to connect it, or that only
            // the author or people with write access can ask. Shown as the server says it.
            notice = ReviewsAPI.requestedNotice(try await ReviewsAPI.request(c, pullRequest: id, logins: [login]))
            await loadCandidates(app, id)
        } catch { notice = ReviewsAPI.failureNotice(error) }
    }

    /// Opens a pull request by address (REV-21): selects it in Reviews when it is in my list.
    func open(_ app: AppModel, repo: String, number: Int) {
        app.go(.reviews)
        restore(app)
        guard let pr = app.workspace.pullRequest(repo: repo, number: number) else {
            notice = "\(repo)#\(number) isn't in your reviews."
            selected = nil
            return
        }
        query.tab = app.workspace.reviewTab(pr) ?? query.tab
        if pr.isFinished { query.showClosed = true }
        if pr.isSnoozed() { query.showSnoozed = true }
        selected = pr.id
        notice = nil
    }
}

extension ReviewStatus {
    var color: Color {
        switch self {
        case .changesRequested: Color(hexString: "#EB5757")
        case .reviewRequired, .open: Color(hexString: "#26B5CE")
        case .approved, .queued: Color(hexString: "#4CB782")
        case .draft, .closed: Color(hexString: "#8A8F98")
        case .merged: Color(hexString: "#8E6CEF")
        }
    }
}

struct ReviewsPage: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let ui = ReviewsUI.shared
        @Bindable var bui = ui
        let settings = ws.reviewSettings
        let _ = bui
        VStack(spacing: 0) {
            PageBar(tabs: true) {
                ForEach(settings.tabOrder, id: \.self) { tab in
                    var q = ui.query
                    let _ = q.tab = tab
                    let count = ws.reviewItems(q).count
                    // Drag a pill onto the other to reorder (REV-03); the menu still works.
                    Pill(label: count > 0 ? "\(tab.title)  \(count)" : tab.title, on: ui.query.tab == tab) { ui.query.tab = tab; ui.selected = nil }
                        .draggable(ReviewTabDrag(tab: tab.rawValue)) { Pill(label: tab.title, on: true) {} }
                        .dropDestination(for: ReviewTabDrag.self) { items, _ in
                            guard let t = items.first.flatMap({ ReviewTab(rawValue: $0.tab) }), t != tab else { return false }
                            ws.dropReviewTab(t, onto: tab)
                            return true
                        }
                        .contextMenu {
                            Button("Move to front") { ws.moveReviewTab(tab, toFront: true) }.disabled(settings.tabOrder.first == tab)
                            Button("Move to back") { ws.moveReviewTab(tab, toFront: false) }.disabled(settings.tabOrder.last == tab)
                        }
                }
            } trailing: {
                ReviewSearchField(text: $bui.query.text)
                ReviewFilterMenu()
                ReviewDisplayMenu()
                BarButton(title: ui.refreshing ? "Refreshing…" : "Refresh", glyph: "rotate-ccw") { Task { await ui.refresh(app) } }
                BarButton(title: "Settings", glyph: "settings") { ui.settingsOpen.toggle(); if ui.settingsOpen { Task { await ui.load(app) } } }
            }
            if let n = ui.notice {
                Text(n).font(.inter(12.5)).foregroundStyle(Color.cText2).padding(.horizontal, Tokens.pageEdge).frame(maxWidth: .infinity, minHeight: 30, alignment: .leading)
                    .background(Color.cGroupHeader)
            }
            if ui.query.hasFilters { ReviewFilterChips() }
            HStack(spacing: 0) {
                if !settings.enabled { ReviewsSetupEmpty() } else { ReviewList() }
                // My review settings beside the list (REV-02, REV-03, REV-06, REV-23, REV-24).
                if ui.settingsOpen {
                    Rectangle().fill(Color.cSeparator).frame(width: Tokens.hairline)
                    ReviewSettingsSheet().frame(width: 440)
                } else if settings.enabled, let id = ui.selected, let pr = ws.pullRequests[id] {
                    Rectangle().fill(Color.cSeparator).frame(width: Tokens.hairline)
                    ReviewDetailPane(pr: pr).frame(width: 340)
                }
            }
        }
        .task { await ui.load(app) }
        .sheet(item: $bui.rangeField) { f in ReviewDateRangeSheet(field: f) }
    }
}

/// A review tab being dragged to a new place.
struct ReviewTabDrag: Codable, Transferable {
    var tab: String
    static var transferRepresentation: some TransferRepresentation { CodableRepresentation(contentType: .data) }
}

extension ReviewDateField: @retroactive Identifiable {
    public var id: String { rawValue }
}

/// The Filter menu's exact range (REV-40): from and to, each optional, whole days where the
/// Mac is, both ends included.
struct ReviewDateRangeSheet: View {
    let field: ReviewDateField
    @State private var useFrom = true
    @State private var useTo = true
    @State private var from = Calendar.current.date(byAdding: .day, value: -7, to: Date()) ?? Date()
    @State private var to = Date()

    var body: some View {
        let ui = ReviewsUI.shared
        VStack(alignment: .leading, spacing: 14) {
            Text("\(field.title) between").font(.inter(15, .semibold)).foregroundStyle(Color.cText)
            HStack(spacing: 10) {
                Toggle("From", isOn: $useFrom).toggleStyle(.checkbox).frame(width: 64, alignment: .leading)
                DatePicker("", selection: $from, displayedComponents: .date).labelsHidden().disabled(!useFrom)
                    .accessibilityIdentifier("review-range-from")
            }
            HStack(spacing: 10) {
                Toggle("To", isOn: $useTo).toggleStyle(.checkbox).frame(width: 64, alignment: .leading)
                DatePicker("", selection: $to, displayedComponents: .date).labelsHidden().disabled(!useTo)
                    .accessibilityIdentifier("review-range-to")
            }
            Text("Both days are included.").font(.inter(12)).foregroundStyle(Color.cText3)
            HStack {
                Spacer()
                Button("Cancel") { ui.rangeField = nil }.keyboardShortcut(.cancelAction)
                Button("Apply") {
                    ui.query = ui.query.settingDateRange(field, from: useFrom ? from : nil, to: useTo ? to : nil)
                    ui.rangeField = nil
                }
                .keyboardShortcut(.defaultAction).disabled(!useFrom && !useTo)
            }
        }
        .padding(20).frame(width: 340)
        .onAppear {
            // Start from the range already set, if any.
            if let d = ui.query.dates.first(where: { $0.field == field }), d.withinDays == nil {
                useFrom = d.from != nil; useTo = d.to != nil
                if let f = d.from { from = f }
                if let t = d.to { to = t }
            }
        }
    }
}

/// Before personal reviews are on: what they need, and the switch.
struct ReviewsSetupEmpty: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ui = ReviewsUI.shared
        let linked = ui.setup?.githubLogin != nil
        let missingCode = ui.setup?.missing.contains("code_access") ?? false
        PageEmpty(
            glyph: "git-pull-request", title: "Review pull requests in Tangent",
            detail: linked
                ? (missingCode ? "Your GitHub account @\(ui.setup?.githubLogin ?? "") is connected. An admin still needs to open repositories to code access in Settings › Integrations › GitHub." : "Pull requests you wrote, were asked to review or joined, from repositories open to code access. Only you see your list.")
                : GitHubLinkCopy.turnOnReviews,
            art: .reviews,
            actionTitle: linked ? "Turn on personal reviews" : "Connect GitHub"
        ) {
            if linked { app.workspace.setReviewSettings(["enabled": true]) } else { app.go(.settings(.account)) }
        }
    }
}

struct ReviewSearchField: View {
    @Binding var text: String

    var body: some View {
        HStack(spacing: 5) {
            Glyph(name: "search", size: 13).foregroundStyle(Color.cText3)
            TextField("Search pull requests", text: $text).textFieldStyle(.plain).font(.inter(12.5))
        }
        .padding(.horizontal, 8).frame(width: 200, height: 28)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 7))
        .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
    }
}

struct ReviewFilterMenu: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ui = ReviewsUI.shared
        let values = app.workspace.reviewFilterValues()
        Menu {
            Menu("Status") { ForEach(ReviewStatus.allCases, id: \.self) { s in toggle(s.title, ui.query.statuses.contains(s)) { flip(&ui.query.statuses, s) } } }
            Menu("Author") { ForEach(values.authors, id: \.self) { a in toggle(a, ui.query.authors.contains(a)) { flip(&ui.query.authors, a) } } }
            Menu("Reviewer") { ForEach(values.reviewers, id: \.self) { a in toggle(a, ui.query.reviewers.contains(a)) { flip(&ui.query.reviewers, a) } } }
            Menu("Repository") { ForEach(values.repositories, id: \.self) { a in toggle(a, ui.query.repositories.contains(a)) { flip(&ui.query.repositories, a) } } }
            Menu("GitHub label") { ForEach(values.labels, id: \.self) { a in toggle(a, ui.query.labels.contains(a)) { flip(&ui.query.labels, a) } } }
            Menu("Date") {
                ForEach(ReviewDateField.allCases, id: \.self) { f in
                    Menu(f.title) {
                        Button("In the last day") { setDate(f, days: 1) }
                        Button("In the last week") { setDate(f, days: 7) }
                        Button("In the last month") { setDate(f, days: 30) }
                        Divider()
                        Button("Exact range…") { ReviewsUI.shared.rangeField = f }
                        if ReviewsUI.shared.query.dates.contains(where: { $0.field == f }) {
                            Button("Remove \(f.title.lowercased()) filter") { ReviewsUI.shared.query = ReviewsUI.shared.query.settingDateRange(f, from: nil, to: nil) }
                        }
                    }
                }
            }
            toggle("Failing checks", ui.query.failingChecksOnly) { ui.query.failingChecksOnly.toggle() }
            Divider()
            Button("Clear filters") { clearFilters() }.disabled(!ui.query.hasFilters)
        } label: {
            HStack(spacing: 6) { Glyph(name: "list-filter", size: 14); Text("Filter").font(.inter(13, .medium)) }
                .foregroundStyle(Color.cText2).padding(.horizontal, 10).frame(height: 28)
                .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 7))
                .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
    }

    private func toggle(_ title: String, _ on: Bool, _ action: @escaping () -> Void) -> some View {
        Button { action() } label: { if on { Label(title, systemImage: "checkmark") } else { Text(title) } }
    }

    private func flip<T: Hashable>(_ set: inout Set<T>, _ v: T) { if set.contains(v) { set.remove(v) } else { set.insert(v) } }

    private func setDate(_ f: ReviewDateField, days: Int) {
        let ui = ReviewsUI.shared
        ui.query = ui.query.settingDatePreset(f, days: days)
    }

    private func clearFilters() {
        let ui = ReviewsUI.shared
        let keep = ui.query
        var q = ReviewQuery()
        q.tab = keep.tab; q.grouping = keep.grouping; q.subgrouping = keep.subgrouping; q.sort = keep.sort
        q.finishedLast = keep.finishedLast; q.showDrafts = keep.showDrafts; q.showClosed = keep.showClosed; q.showSnoozed = keep.showSnoozed
        q.showRepository = keep.showRepository; q.showChecks = keep.showChecks; q.showPreview = keep.showPreview; q.showLabels = keep.showLabels; q.showSize = keep.showSize
        ui.query = q
    }
}

/// Active filters as chips, each removable.
struct ReviewFilterChips: View {
    var body: some View {
        let ui = ReviewsUI.shared
        let q = ui.query
        let df = DateFormatter.shortDate
        ScrollView(.horizontal) {
            HStack(spacing: 6) {
                if !q.text.isEmpty { chip("Search: \(q.text)") { ui.query.text = "" } }
                ForEach(Array(q.statuses).map(\.title).sorted(), id: \.self) { t in chip("Status: \(t)") { ui.query.statuses = ui.query.statuses.filter { $0.title != t } } }
                ForEach(q.authors.sorted(), id: \.self) { a in chip("Author: \(a)") { ui.query.authors.remove(a) } }
                ForEach(q.reviewers.sorted(), id: \.self) { a in chip("Reviewer: \(a)") { ui.query.reviewers.remove(a) } }
                ForEach(q.repositories.sorted(), id: \.self) { a in chip("Repository: \(a)") { ui.query.repositories.remove(a) } }
                ForEach(q.labels.sorted(), id: \.self) { a in chip("Label: \(a)") { ui.query.labels.remove(a) } }
                if q.failingChecksOnly { chip("Failing checks") { ui.query.failingChecksOnly = false } }
                ForEach(q.dates, id: \.self) { d in
                    chip("\(d.field.title) \(d.summary { df.string(from: $0) })") { ui.query.dates.removeAll { $0 == d } }
                        .onTapGesture { if d.withinDays == nil { ui.rangeField = d.field } }
                }
            }
            .padding(.horizontal, Tokens.panelInset)
        }
        .scrollIndicators(.never)
        .frame(height: 38)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
    }

    private func chip(_ text: String, remove: @escaping () -> Void) -> some View {
        HStack(spacing: 5) {
            Text(text).font(.inter(12)).foregroundStyle(Color.cText2).lineLimit(1)
            Button(action: remove) { Glyph(name: "x", size: 11).foregroundStyle(Color.cText3) }.buttonStyle(.plain)
        }
        .padding(.horizontal, 8).frame(height: 24)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 6))
        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
    }
}

extension DateFormatter {
    static let shortDate: DateFormatter = {
        let f = DateFormatter()
        f.setLocalizedDateFormatFromTemplate("MMM d")
        return f
    }()
}

/// Display options: grouping, subgrouping, ordering, what shows and which fields (REV-04, REV-05).
struct ReviewDisplayMenu: View {
    var body: some View {
        let ui = ReviewsUI.shared
        Menu {
            Picker("Grouping", selection: Binding(get: { ui.query.grouping }, set: { ui.query.grouping = $0 })) {
                ForEach(ReviewGrouping.allCases, id: \.self) { Text($0.title).tag($0) }
            }
            Picker("Subgrouping", selection: Binding(get: { ui.query.subgrouping }, set: { ui.query.subgrouping = $0 })) {
                ForEach(ReviewGrouping.allCases, id: \.self) { Text($0.title).tag($0) }
            }
            Picker("Ordering", selection: Binding(get: { ui.query.sort }, set: { ui.query.sort = $0 })) {
                ForEach(ReviewSort.allCases, id: \.self) { Text($0.title).tag($0) }
            }
            Divider()
            Toggle("Show drafts", isOn: Binding(get: { ui.query.showDrafts }, set: { ui.query.showDrafts = $0 }))
            Toggle("Show merged and closed", isOn: Binding(get: { ui.query.showClosed }, set: { ui.query.showClosed = $0 }))
            Toggle("Show snoozed", isOn: Binding(get: { ui.query.showSnoozed }, set: { ui.query.showSnoozed = $0 }))
            Toggle("Finished groups last", isOn: Binding(get: { ui.query.finishedLast }, set: { ui.query.finishedLast = $0 }))
            Divider()
            Menu("Display properties") {
                Toggle("Repository", isOn: Binding(get: { ui.query.showRepository }, set: { ui.query.showRepository = $0 }))
                Toggle("Checks", isOn: Binding(get: { ui.query.showChecks }, set: { ui.query.showChecks = $0 }))
                Toggle("Labels", isOn: Binding(get: { ui.query.showLabels }, set: { ui.query.showLabels = $0 }))
                Toggle("Size", isOn: Binding(get: { ui.query.showSize }, set: { ui.query.showSize = $0 }))
                Toggle("Description preview", isOn: Binding(get: { ui.query.showPreview }, set: { ui.query.showPreview = $0 }))
            }
        } label: {
            HStack(spacing: 6) { Glyph(name: "sliders-horizontal", size: 14); Text("Display").font(.inter(13, .medium)) }
                .foregroundStyle(Color.cText2).padding(.horizontal, 10).frame(height: 28)
                .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 7))
                .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
    }
}

struct ReviewList: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let ui = ReviewsUI.shared
        let groups = ws.reviewGroups(ui.query)
        if groups.isEmpty {
            PageEmpty(glyph: "git-pull-request", title: ui.query.tab == .authored ? "No pull requests of yours" : "Nothing waiting on your review",
                      detail: ui.query.hasFilters ? "No pull request matches these filters." : (ui.query.tab == .authored ? "Pull requests you open on GitHub show here." : "Pull requests you're asked to review, or have joined, show here."),
                      art: ui.query.hasFilters ? .filtered : .reviews)
        } else {
            ScrollView {
                LazyVStack(spacing: 0) {
                    ForEach(groups) { g in
                        if !g.title.isEmpty { PageSectionHeader(title: g.title, count: g.items.count) }
                        if g.subgroups.isEmpty {
                            ForEach(g.items) { pr in ReviewRow(pr: pr) }
                        } else {
                            ForEach(g.subgroups) { s in
                                HStack(spacing: 8) {
                                    Text(s.title).font(.inter(12, .medium)).foregroundStyle(Color.cText3)
                                    Text("\(s.items.count)").font(.inter(12)).foregroundStyle(Color.cText3)
                                    Spacer()
                                }
                                .padding(.leading, Tokens.panelInset + 14).frame(height: 28)
                                ForEach(s.items) { pr in ReviewRow(pr: pr) }
                            }
                        }
                    }
                }
            }
        }
    }
}

struct ReviewRow: View {
    @Environment(AppModel.self) private var app
    let pr: PullRequest

    var body: some View {
        let ui = ReviewsUI.shared
        let q = ui.query
        let ws = app.workspace
        let status = pr.status
        PageRow(selected: ui.selected == pr.id, action: { ui.selected = ui.selected == pr.id ? nil : pr.id }) {
            Glyph(name: "git-pull-request", size: 14).foregroundStyle(status.color).help(status.title)
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    if q.showRepository { Text(pr.reference).font(.inter(12.5)).foregroundStyle(Color.cText3).lineLimit(1).fixedSize() }
                    Text(pr.title).font(.inter(13.5, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                    if pr.draft { Tag(text: "Draft") }
                    if pr.teamRequested && !pr.requested, let t = pr.teamRequests.first(where: \.mine) { Tag(text: "Team: \(t.name)") }
                    if pr.isSnoozed() { Tag(text: snoozeText(pr)) }
                }
                if q.showPreview && !pr.preview.isEmpty {
                    Text(pr.preview.replacingOccurrences(of: "\n", with: " ")).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if q.showLabels {
                ForEach(pr.labels.prefix(3), id: \.self) { l in
                    HStack(spacing: 4) {
                        Circle().fill(Color(hexString: "#" + l.color)).frame(width: 7, height: 7)
                        Text(l.name).font(.inter(11.5)).foregroundStyle(Color.cText2)
                    }
                    .padding(.horizontal, 7).frame(height: 20)
                    .overlay(Capsule().strokeBorder(Color.cBorder, lineWidth: 1))
                }
            }
            if q.showChecks, let c = pr.checks {
                HStack(spacing: 3) {
                    Image(systemName: c == "failure" ? "xmark.circle.fill" : c == "pending" ? "circle.dashed" : "checkmark.circle.fill")
                        .font(.system(size: 11)).foregroundStyle(c == "failure" ? Color(hexString: "#EB5757") : c == "pending" ? Color(hexString: "#F2C94C") : Color(hexString: "#4CB782"))
                    if c == "failure" { Text("\(pr.failingChecks.count) failing").font(.inter(11.5)).foregroundStyle(Color(hexString: "#EB5757")) }
                }
                .help(c == "failure" ? "Failing: " + pr.failingChecks.joined(separator: ", ") : "Checks \(c)")
            }
            if q.showSize {
                Text("+\(pr.additions) −\(pr.deletions)").font(.inter(11.5)).foregroundStyle(Color.cText3).monospacedDigit().fixedSize()
                    .help("\(pr.sizeBucket.title) · \(pr.changedFiles) files")
            }
            HStack(spacing: -4) {
                ForEach(pr.reviewers.prefix(3), id: \.login) { r in
                    Group {
                        if let u = r.userId.flatMap({ ws.users[$0] }) { Avatar(user: u, size: 18) } else { initials(r.login) }
                    }
                    .overlay(Circle().strokeBorder(Color.cPanel, lineWidth: 1.5))
                    .help("\(r.login): \(r.state.replacingOccurrences(of: "_", with: " "))")
                }
            }
            HStack(spacing: 5) {
                if let u = pr.authorId.flatMap({ ws.users[$0] }) { Avatar(user: u, size: 18) } else { initials(pr.authorLogin) }
            }
            .help(pr.authorLogin)
            Text(pr.updatedAt.map(DateText.short) ?? "").font(.inter(12)).foregroundStyle(Color.cText3).frame(width: 46, alignment: .trailing)
        }
        .contextMenu { ReviewRowMenu(pr: pr) }
    }

    private func initials(_ login: String) -> some View {
        Circle().fill(Color.cText3.opacity(0.35)).frame(width: 18, height: 18)
            .overlay(Text(String(login.prefix(1)).uppercased()).font(.inter(8.5, .semibold)).foregroundStyle(Color.cText))
    }

    private func snoozeText(_ pr: PullRequest) -> String {
        switch pr.snoozeMode {
        case .time: "Snoozed until \(pr.snoozedUntil.map(DateText.short) ?? "")"
        case .comment: "Snoozed until a comment"
        case .rerequest: "Snoozed until re-requested"
        case .none: ""
        }
    }
}

struct ReviewRowMenu: View {
    @Environment(AppModel.self) private var app
    let pr: PullRequest

    var body: some View {
        Button("Open review") { Task { await ReviewsUI.shared.openReview(pr, app) } }
        Button("Open on GitHub") { if let u = URL(string: pr.url) { NSWorkspace.shared.open(u) } }
        Button("Show details") { ReviewsUI.shared.selected = pr.id }
        Menu("Snooze") {
            ForEach(SnoozeChoice.allCases, id: \.self) { c in Button(c.title) { app.workspace.snoozeReview(pr.id, c) } }
        }
        if pr.isSnoozed() { Button("Unsnooze") { app.workspace.snoozeReview(pr.id, nil) } }
    }
}

/// A pull request's details beside the list: status, people, checks, labels, linked issues, and
/// reviewer suggestions with working hours (REV-39).
struct ReviewDetailPane: View {
    @Environment(AppModel.self) private var app
    let pr: PullRequest

    var body: some View {
        let ws = app.workspace
        let ui = ReviewsUI.shared
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                HStack(spacing: 6) {
                    Glyph(name: "git-pull-request", size: 14).foregroundStyle(pr.status.color)
                    Text(pr.status.title).font(.inter(12.5, .medium)).foregroundStyle(pr.status.color)
                    Spacer()
                    Button { ui.selected = nil } label: { Glyph(name: "x", size: 13).foregroundStyle(Color.cText3) }.buttonStyle(.plain)
                }
                Text(pr.title).font(.inter(16, .semibold)).foregroundStyle(Color.cText).fixedSize(horizontal: false, vertical: true)
                BarButton(title: "Open review", glyph: "git-pull-request") { Task { await ui.openReview(pr, app) } }
                    .pointTarget("review|open|\(pr.number)")
                Text("\(pr.reference) · \(pr.authorLogin)\(pr.isPrivate ? " · private" : "")").font(.inter(12.5)).foregroundStyle(Color.cText3)
                if !pr.preview.isEmpty { Text(pr.preview).font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(6) }
                section("Reviewers") {
                    if pr.reviewers.isEmpty && pr.teamRequests.isEmpty { Text("No reviewers yet").font(.inter(12.5)).foregroundStyle(Color.cText3) }
                    ForEach(pr.reviewers, id: \.login) { r in
                        HStack { Text(r.userId.flatMap { ws.users[$0]?.name } ?? r.login).font(.inter(12.5)); Spacer(); Text(r.state.replacingOccurrences(of: "_", with: " ").capitalized).font(.inter(12)).foregroundStyle(Color.cText3) }
                    }
                    ForEach(pr.teamRequests, id: \.slug) { t in
                        HStack { Text("Team \(t.name)").font(.inter(12.5)); Spacer(); Text(t.mine ? "You're in it" : "Requested").font(.inter(12)).foregroundStyle(Color.cText3) }
                    }
                }
                if let c = pr.checks {
                    section("Checks") {
                        Text(c == "failure" ? "\(pr.failingChecks.count) of \(pr.checkCount) failing: \(pr.failingChecks.joined(separator: ", "))" : c == "pending" ? "Running" : "All \(pr.checkCount) passed")
                            .font(.inter(12.5)).foregroundStyle(Color.cText2)
                    }
                }
                section("Changes") {
                    Text("+\(pr.additions) −\(pr.deletions) in \(pr.changedFiles) files · \(pr.sizeBucket.title)").font(.inter(12.5)).foregroundStyle(Color.cText2)
                }
                if !pr.labels.isEmpty {
                    section("Labels") { Text(pr.labels.map(\.name).joined(separator: ", ")).font(.inter(12.5)).foregroundStyle(Color.cText2) }
                }
                if !pr.issueIds.isEmpty {
                    section("Issues") {
                        ForEach(pr.issueIds, id: \.self) { id in
                            if let i = ws.issues[id] {
                                Button { app.open(i.id) } label: { Text("\(ws.identifier(i)) \(i.title)").font(.inter(12.5)).foregroundStyle(Color.cText).lineLimit(1) }.buttonStyle(.plain)
                            }
                        }
                    }
                }
                if !pr.authored || true {
                    section("Suggested reviewers") {
                        if ui.candidatesFor != pr.id {
                            Button("Show suggestions") { Task { await ui.loadCandidates(app, pr.id) } }.font(.inter(12.5))
                        } else if ui.candidates.isEmpty {
                            Text("Nobody else has a connected GitHub account.").font(.inter(12.5)).foregroundStyle(Color.cText3)
                        } else {
                            ForEach(ui.candidates) { c in
                                HStack(spacing: 6) {
                                    Circle().fill(c.workingNow == true ? Color(hexString: "#4CB782") : Color.cText3.opacity(0.4)).frame(width: 7, height: 7)
                                    VStack(alignment: .leading, spacing: 1) {
                                        Text(c.name).font(.inter(12.5)).foregroundStyle(Color.cText)
                                        Text([c.login, c.hoursNote].compactMap { $0 }.joined(separator: " · ")).font(.inter(11.5)).foregroundStyle(Color.cText3)
                                    }
                                    Spacer()
                                    if c.requested { Text("Requested").font(.inter(11.5)).foregroundStyle(Color.cText3) } else {
                                        Button("Request") { Task { await ui.request(app, pr.id, c.login) } }.font(.inter(12))
                                    }
                                }
                            }
                        }
                    }
                }
                HStack {
                    BarButton(title: "Open on GitHub", glyph: "link") { if let u = URL(string: pr.url) { NSWorkspace.shared.open(u) } }
                    Menu("Snooze") { ForEach(SnoozeChoice.allCases, id: \.self) { c in Button(c.title) { ws.snoozeReview(pr.id, c) } } }.fixedSize()
                }
            }
            .padding(16)
        }
        .background(Color.cPanel)
    }

    private func section<C: View>(_ title: String, @ViewBuilder _ content: () -> C) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(title).font(.inter(12, .medium)).foregroundStyle(Color.cText3)
            content()
        }
    }
}

/// My review settings, in a pane beside the list: personal reviews, tabs, team requests,
/// auto-ready and notifications (REV-02, REV-03, REV-06, REV-23, REV-24).
struct ReviewSettingsSheet: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let s = ws.reviewSettings
        let ui = ReviewsUI.shared
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text("Review settings").font(.inter(16, .semibold))
                Spacer()
                Button { ui.settingsOpen = false } label: { Glyph(name: "x", size: 13).foregroundStyle(Color.cText3) }.buttonStyle(.plain).help("Close")
            }
            .padding(.bottom, 16)
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    SettingsSection(title: "Personal reviews", detail: "Review pull requests in Tangent. Needs your connected GitHub account and repositories open to code access.") {
                        SettingsRow(label: "Personal reviews", detail: ui.setup?.githubLogin.map { "GitHub @\($0)" } ?? GitHubLinkCopy.first) {
                            Toggle("Personal reviews", isOn: Binding(get: { s.enabled }, set: { ws.setReviewSettings(["enabled": .bool($0)]) })).toggleStyle(.tangentSwitch).labelsHidden().controlSize(.small)
                                .disabled(ui.setup?.githubLogin == nil && !s.enabled)
                        }
                        SettingsRow(label: "First tab", detail: "Which tab Reviews opens on") {
                            Picker("", selection: Binding(get: { s.tabOrder.first ?? .awaiting }, set: { ws.moveReviewTab($0, toFront: true) })) {
                                ForEach(ReviewTab.allCases, id: \.self) { Text($0.title).tag($0) }
                            }.labelsHidden().fixedSize()
                        }
                        SettingsRow(label: "Team review requests", detail: "Show requests to your GitHub teams and count them in the sidebar") {
                            Toggle("Team review requests", isOn: Binding(get: { s.teamRequests }, set: { ws.setReviewSettings(["team_requests": .bool($0)]) })).toggleStyle(.tangentSwitch).labelsHidden().controlSize(.small)
                        }
                        SettingsRow(label: "Mark my drafts ready", detail: "When review is requested or an approval lands", last: true) {
                            Toggle("Mark my drafts ready", isOn: Binding(get: { s.autoReady }, set: { ws.setReviewSettings(["auto_ready": .bool($0)]) })).toggleStyle(.tangentSwitch).labelsHidden().controlSize(.small)
                        }
                    }
                    SettingsSection(title: "Review notifications", detail: "In your inbox, and on your phone when mobile notifications are on.") {
                        SettingsRow(label: "Comments") {
                            Picker("", selection: Binding(get: { s.notifyComments }, set: { ws.setReviewSettings(["notify_comments": .string($0)]) })) {
                                Text("All").tag("all"); Text("All but bots").tag("no_bots"); Text("None").tag("none")
                            }.labelsHidden().fixedSize()
                        }
                        SettingsRow(label: "Review requests to me") {
                            Toggle("Review requests to me", isOn: Binding(get: { s.notifyRequests }, set: { ws.setReviewSettings(["notify_requests": .bool($0)]) })).toggleStyle(.tangentSwitch).labelsHidden().controlSize(.small)
                        }
                        SettingsRow(label: "Review requests to my teams") {
                            Toggle("Review requests to my teams", isOn: Binding(get: { s.notifyTeamRequests }, set: { ws.setReviewSettings(["notify_team_requests": .bool($0)]) })).toggleStyle(.tangentSwitch).labelsHidden().controlSize(.small)
                        }
                        SettingsRow(label: "Failing checks") {
                            Toggle("Failing checks", isOn: Binding(get: { s.notifyChecks }, set: { ws.setReviewSettings(["notify_checks": .bool($0)]) })).toggleStyle(.tangentSwitch).labelsHidden().controlSize(.small)
                        }
                        SettingsRow(label: "Merge queue", last: true) {
                            Toggle("Merge queue", isOn: Binding(get: { s.notifyQueue }, set: { ws.setReviewSettings(["notify_queue": .bool($0)]) })).toggleStyle(.tangentSwitch).labelsHidden().controlSize(.small)
                        }
                    }
                }
            }
        }
        .padding(20)
        .frame(maxHeight: .infinity, alignment: .top)
        .background(Color.cPanel)
    }
}

