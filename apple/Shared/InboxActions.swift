import SwiftUI
import TangentKit

// The inbox list (INBOX-03/06/07/08/09/28): All and Priority tabs, the quick filter, the actor
// filter, display options, the row menu that mixes notification actions with issue edits, and
// snoozing. Plus "Remind me" and the reminder banner on issues and projects (INBOX-10/11).

/// What the inbox list shows right now (per window session, not synced).
@MainActor @Observable final class InboxUI {
    static let shared = InboxUI()

    var tab: InboxTab = .all
    /// The quick filter (⌘F).
    var query = ""
    var searchOpen = false
    /// ⌘F asked for the filter field's focus; the field takes it once it is on screen.
    var wantsSearchFocus = false
    /// Only notifications from this person (`InboxActor.id`).
    var actor: String?
    var displayOpen = false
    /// A "Custom…" time being typed for a snooze or a reminder.
    var timePrompt: TimePrompt?
    var timeText = ""
    /// Automation: draws the row menu of this notification in the window (native menus can't be
    /// captured), with `menuPath` naming the open submenu.
    var menuPreview: String?
    var menuPath: String?
    /// Automation: draws the Priority tab's menu in the window.
    var priorityMenuPreview = false

    enum TimePrompt: Identifiable, Equatable {
        case snooze([String])
        case remind(ReminderTarget)
        var id: String {
            switch self {
            case .snooze(let ids): "snooze:" + ids.joined(separator: ",")
            case .remind(.issue(let id)): "remind:i:" + id
            case .remind(.project(let id)): "remind:p:" + id
            case .remind(.document(let id)): "remind:d:" + id
            case .remind(.initiative(let id)): "remind:n:" + id
            }
        }
        var title: String {
            switch self {
            case .snooze(let ids): ids.count == 1 ? "Snooze notification until…" : "Snooze \(ids.count) notifications until…"
            case .remind: "Remind me…"
            }
        }
    }

    /// The notifications on screen, in list order (what keyboard moves and actions run over).
    func visible(_ ws: Workspace) -> [InboxEntry] {
        ws.inboxSections(tab: effectiveTab(ws), query: query, actor: actor).flatMap(\.entries)
    }

    func effectiveTab(_ ws: Workspace) -> InboxTab { ws.inboxOptions.priorityTab ? tab : .all }

    /// ⌘F: opens the filter and focuses it, so typed letters go to the field.
    func openSearch() {
        searchOpen = true
        wantsSearchFocus = true
    }

    func apply(_ prompt: TimePrompt, date: Date, _ app: AppModel) {
        switch prompt {
        case .snooze(let ids): app.changeInbox { app.workspace.snoozeNotifications(ids, until: date) }
        case .remind(let target): app.workspace.setReminder(on: target, at: date)
        }
    }
}

// MARK: Menu model

/// One item of the row menu. The same tree feeds the native context menu and, under automation,
/// an in-window drawing of it.
struct InboxMenuNode: Identifiable {
    var id: String
    var title: String = ""
    var shortcut: String? = nil
    var checked = false
    var destructive = false
    var children: [InboxMenuNode]? = nil
    var action: (() -> Void)? = nil

    static func divider(_ id: String) -> InboxMenuNode { InboxMenuNode(id: "---" + id) }
    var isDivider: Bool { id.hasPrefix("---") }

    /// Runs the item at a path of titles, such as `Priority/Urgent`.
    func find(_ path: [String]) -> InboxMenuNode? {
        guard let first = path.first else { return self }
        return children?.first { $0.title.lowercased() == first.lowercased() }?.find(Array(path.dropFirst()))
    }

    /// How the item reads in a native menu (and in the in-window preview, which matches it).
    var label: MenuItemLabel { MenuItemLabel(title: title, shortcut: shortcut, submenu: children != nil) }

    /// The tree as text, for automation: `Title [⌘X]` with submenus in braces.
    var outline: String {
        if isDivider { return "—" }
        var s = (checked ? "✓" : "") + title + (shortcut.map { " [\($0)]" } ?? "")
        if let children { s += " {" + children.map(\.outline).joined(separator: ", ") + "}" }
        return s
    }
}

extension AppModel {
    /// The row menu of an inbox notification: its actions, then edits to its issue.
    func inboxMenu(_ entry: InboxEntry) -> InboxMenuNode {
        let ws = workspace
        let n = entry.notification
        let ids = entry.ids
        var items: [InboxMenuNode] = []
        items.append(InboxMenuNode(id: "read", title: n.isUnread ? "Mark as read" : "Mark as unread", shortcut: "U") {
            n.isUnread ? ws.markRead(ids) : ws.markUnread(ids)
        })
        var snooze = NaturalTime.presets().map { p in
            InboxMenuNode(id: "snooze-" + p.title, title: p.title, shortcut: DateText.moment(p.date)) { self.changeInbox { ws.snoozeNotifications(ids, until: p.date) } }
        }
        snooze.append(.divider("snooze"))
        snooze.append(InboxMenuNode(id: "snooze-custom", title: "Custom…") {
            InboxUI.shared.timeText = ""
            InboxUI.shared.timePrompt = .snooze(ids)
        })
        items.append(InboxMenuNode(id: "snooze", title: "Snooze", shortcut: "H", children: snooze))
        if n.isSnoozed() || n.snoozedUntil != nil {
            items.append(InboxMenuNode(id: "unsnooze", title: "Unsnooze") { ws.snoozeNotifications(ids, until: nil) })
        }
        if n.kind == .pulseDigest {
            // How often update summaries arrive (PulseViews.swift, INBOX-23).
            let mine = ws.pulsePrefs.schedule
            var schedules = [InboxMenuNode(id: "summaries-default", title: "Workspace default", checked: mine == nil) { ws.updatePulsePrefs { $0.schedule = nil } }]
            schedules += PulseSchedule.allCases.map { s in
                InboxMenuNode(id: "summaries-" + s.rawValue, title: s.title, checked: mine == s) { ws.updatePulsePrefs { $0.schedule = s } }
            }
            items.append(InboxMenuNode(id: "summaries", title: "Summaries", children: schedules))
        }
        if let issue = n.issueId.flatMap({ ws.issues[$0] }) {
            let target = [issue.id]
            items.append(.divider("issue"))
            items.append(InboxMenuNode(id: "status", title: "Status", shortcut: InboxIssueKey.status.hint, children: ws.teamStates(issue.teamId).map { s in
                InboxMenuNode(id: "status-" + s.id, title: s.name, checked: s.id == issue.stateId) { ws.setState(target, s.id) }
            }))
            items.append(InboxMenuNode(id: "priority", title: "Priority", shortcut: InboxIssueKey.priority.hint, children: Priority.menuOrder.map { p in
                InboxMenuNode(id: "priority-\(p.rawValue)", title: p.title, checked: p == issue.priority) { ws.setPriority(target, p) }
            }))
            var people = [InboxMenuNode(id: "assignee-none", title: "No assignee", checked: issue.assigneeId == nil) { ws.setAssignee(target, nil) }]
            people += ws.sortedUsers.map { u in
                InboxMenuNode(id: "assignee-" + u.id, title: u.name, checked: u.id == issue.assigneeId) { ws.setAssignee(target, u.id) }
            }
            items.append(InboxMenuNode(id: "assignee", title: "Assignee", shortcut: InboxIssueKey.assignee.hint, children: people))
            let labels = ws.labels.values.filter { !$0.isGroup && ($0.teamId == nil || $0.teamId == issue.teamId) }.sorted { $0.name < $1.name }
            if !labels.isEmpty {
                items.append(InboxMenuNode(id: "labels", title: "Labels", shortcut: InboxIssueKey.labels.hint, children: labels.map { l in
                    InboxMenuNode(id: "label-" + l.id, title: l.name, checked: issue.labelIds.contains(l.id)) { ws.toggleLabel(target, l.id) }
                }))
            }
            var remind = NaturalTime.presets().map { p in
                InboxMenuNode(id: "remind-" + p.title, title: p.title, shortcut: DateText.moment(p.date)) { ws.setReminder(on: .issue(issue.id), at: p.date) }
            }
            remind.append(.divider("remind"))
            remind.append(InboxMenuNode(id: "remind-custom", title: "Custom…") {
                InboxUI.shared.timeText = ""
                InboxUI.shared.timePrompt = .remind(.issue(issue.id))
            })
            items.append(InboxMenuNode(id: "remind", title: "Remind me", children: remind))
            let following = ws.isSubscribed(issue.id)
            items.append(InboxMenuNode(id: "subscribe", title: following ? "Unsubscribe from issue" : "Subscribe to issue", shortcut: InboxIssueKey.subscription.hint) {
                following ? ws.unsubscribe(issue.id) : ws.subscribe(issue.id)
            })
        }
        items.append(.divider("actor"))
        let actorKey = n.actorKey
        let actorName = ws.author(n.actorId, agent: n.agentId)?.name ?? "Tangent"
        items.append(InboxMenuNode(id: "only-actor", title: "Show only from \(actorName)") { InboxUI.shared.actor = actorKey })
        items.append(InboxMenuNode(id: "clear-actor", title: "Delete all from \(actorName)", destructive: true) { ws.clearInbox(from: actorKey) })
        items.append(.divider("delete"))
        items.append(InboxMenuNode(id: "delete", title: ids.count > 1 ? "Delete \(ids.count) notifications" : "Delete notification", shortcut: "⌫", destructive: true) {
            ws.deleteNotifications(ids)
            if ids.contains(self.inboxSelection ?? "") { self.inboxSelection = nil }
        })
        return InboxMenuNode(id: "root", children: items)
    }

    /// Runs a change that can take notifications off the list (snooze) and keeps a row
    /// selected: the same one while it is listed, else the one that took its place, so the
    /// right pane never keeps showing a notification that left the list.
    func changeInbox(_ change: () -> Void) {
        let ui = InboxUI.shared
        let before = ui.visible(workspace)
        change()
        let next = Workspace.inboxSelection(before: before, after: ui.visible(workspace), selection: inboxSelection)
        guard next != inboxSelection else { return }
        if let next {
            openNotification(next)
        } else {
            inboxSelection = nil
            focusedCommentId = nil
            focusedUpdateId = nil
        }
    }

    /// S, P, A, L and ⇧S on the inbox: act on the selected notification's issue, as the row
    /// menu's hints say. False when no notification with an issue is selected.
    func inboxIssueKey(_ k: InboxIssueKey) -> Bool {
        guard let issue = workspace.inboxIssue(selected: inboxSelection) else { return false }
        switch k {
        case .status: palette = .status([issue])
        case .priority: palette = .priority([issue])
        case .assignee: palette = .assignee([issue])
        case .labels: palette = .labels([issue])
        case .subscription: workspace.isSubscribed(issue) ? workspace.unsubscribe(issue) : workspace.subscribe(issue)
        }
        return true
    }

    /// The Priority tab's menu: which notification types count as priority.
    func priorityTabMenu() -> InboxMenuNode {
        let ws = workspace
        let chosen = ws.inboxOptions.priorityKinds
        var items = InboxOptions.choosableKinds.map { k in
            InboxMenuNode(id: "kind-" + k.rawValue, title: k.title, checked: chosen.contains(k)) {
                ws.updateInboxOptions { o in if o.priorityKinds.contains(k) { o.priorityKinds.remove(k) } else { o.priorityKinds.insert(k) } }
            }
        }
        items.append(.divider("reset"))
        items.append(InboxMenuNode(id: "kind-reset", title: "Reset to default") { ws.updateInboxOptions { $0.priorityKinds = InboxOptions.defaultPriorityKinds } })
        items.append(InboxMenuNode(id: "hide-tab", title: "Hide Priority tab") { ws.updateInboxOptions { $0.priorityTab = false } })
        return InboxMenuNode(id: "root", children: items)
    }
}

extension DateText {
    /// "Today 18:00", "Tomorrow 09:00", "Mon 09:00", "Jan 1 09:00".
    static func moment(_ d: Date, now: Date = Date()) -> String {
        let cal = Calendar.current
        let time = d.formatted(date: .omitted, time: .shortened)
        if cal.isDate(d, inSameDayAs: now) { return "Today \(time)" }
        if let t = cal.date(byAdding: .day, value: 1, to: now), cal.isDate(d, inSameDayAs: t) { return "Tomorrow \(time)" }
        if d.timeIntervalSince(now) < 6 * 86_400 { return d.formatted(.dateTime.weekday(.abbreviated)) + " " + time }
        return short(d) + " " + time
    }
}

/// The native menu items for a node's children.
struct InboxMenuItems: View {
    let nodes: [InboxMenuNode]

    var body: some View {
        ForEach(nodes) { node in
            if node.isDivider {
                Divider()
            } else if let children = node.children {
                // A submenu can't carry a key equivalent: its key goes in the title.
                Menu(node.label.title) { AnyView(InboxMenuItems(nodes: children)) }
            } else {
                let label = node.label
                Button(role: node.destructive ? .destructive : nil) { node.action?() } label: {
                    if node.checked { Label(label.title, systemImage: "checkmark") } else { Text(label.title) }
                }
                .modifier(MenuKeyHint(label: label))
            }
        }
    }
}

/// A menu button's key equivalent, as `MenuItemLabel` names it (shown at the right edge of a
/// native menu; a closed context menu doesn't fire it).
private struct MenuKeyHint: ViewModifier {
    let label: MenuItemLabel

    func body(content: Content) -> some View {
        switch label.key {
        case .character(let c)?: content.keyboardShortcut(KeyEquivalent(c), modifiers: label.shift ? .shift : [])
        case .delete?: content.keyboardShortcut(.delete, modifiers: [])
        case nil: content
        }
    }
}

/// The same menu drawn inside the window, for automated captures: one column per open level.
struct InboxMenuPreview: View {
    let root: InboxMenuNode
    var path: [String] = []

    var body: some View {
        HStack(alignment: .top, spacing: 2) {
            column(root.children ?? [], open: path.first)
            if let first = path.first, let sub = root.find([first]), let kids = sub.children {
                column(kids, open: nil).padding(.top, offset(of: first))
            }
        }
    }

    private func offset(of title: String) -> CGFloat {
        var y: CGFloat = 5
        for n in root.children ?? [] {
            if n.title == title { return y }
            y += n.isDivider ? 11 : 24
        }
        return y
    }

    private func column(_ nodes: [InboxMenuNode], open: String?) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            ForEach(nodes) { n in
                if n.isDivider {
                    Rectangle().fill(Color.cSeparator).frame(height: 1).padding(.vertical, 5).padding(.horizontal, 10)
                } else {
                    let label = n.label
                    HStack(spacing: 8) {
                        Image(systemName: "checkmark").font(.system(size: 10, weight: .semibold)).opacity(n.checked ? 1 : 0).frame(width: 12)
                        Text(label.title).foregroundStyle(n.destructive ? Color.red : Color.cText)
                        Spacer(minLength: 18)
                        // Only what the native menu can show at its right edge: a key equivalent.
                        if let s = label.hint { Text(s).foregroundStyle(Color.cText3) }
                        if n.children != nil { Image(systemName: "chevron.right").font(.system(size: 9, weight: .semibold)).foregroundStyle(Color.cText3) }
                    }
                    .font(.inter(13))
                    .padding(.horizontal, 8).frame(height: 24)
                    .background(RoundedRectangle(cornerRadius: 5).fill(n.title == open ? Color.cSelected : Color.clear))
                    .padding(.horizontal, 5)
                }
            }
        }
        .padding(.vertical, 5)
        .frame(width: 262)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
        .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
        .shadow(color: .black.opacity(0.14), radius: 14, y: 6)
    }
}

// MARK: The list column

#if os(macOS)
private struct SyncInboxRow: View {
    @Environment(AppModel.self) private var app
    let notice: SyncInboxState.Notice

    var body: some View {
        HStack(spacing: 10) {
            Image(systemName: "exclamationmark.circle.fill").foregroundStyle(.orange)
            VStack(alignment: .leading, spacing: 3) {
                Text(notice.title).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                Text(notice.detail(pending: SyncBacklogWatch.shared.pending))
                    .font(.inter(12)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: 0)
            Button(notice == .signIn ? "Sign in" : "Retry") {
                if notice == .signIn, let account = app.accounts.active { app.promptSignInAgain(account) }
                else if notice == .stalled { app.sync.flush() }
                else if let config = app.sync.config { app.sync.connect(config) }
            }
            .buttonStyle(.plain).foregroundStyle(Color.cAccent).font(.inter(12, .medium))
            .disabled(app.sync.status == .connecting)
        }
        .padding(.horizontal, 16).padding(.vertical, 12)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
        .accessibilityIdentifier("inbox-sync-warning")
    }
}
#endif

struct InboxListColumn: View {
    @Environment(AppModel.self) private var app
    @FocusState private var searchFocused: Bool

    var body: some View {
        let ws = app.workspace
        @Bindable var ui = InboxUI.shared
        let options = ws.inboxOptions
        let tab = ui.effectiveTab(ws)
        let sections = ws.inboxSections(tab: tab, query: ui.query, actor: ui.actor, options: options)
        let empty = sections.allSatisfy { $0.entries.isEmpty }
        #if os(macOS)
        let hasSyncNotice = SyncBacklogWatch.shared.notice != nil
        #else
        let hasSyncNotice = false
        #endif
        VStack(spacing: 0) {
            #if os(macOS)
            HStack(spacing: 6) {
                Text("Inbox").font(.inter(13.5, .medium)).foregroundStyle(Color.cText)
                Menu {
                    Button("Mark all as read") { ws.markAllRead() }
                    Button("Delete all read notifications", role: .destructive) { ws.deleteAllRead() }
                } label: { inboxControl("ellipsis") }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                .accessibilityLabel("Inbox actions")
                Spacer(minLength: 0)
                Button { ui.openSearch() } label: { inboxControl("search", on: !ui.query.isEmpty) }
                    .buttonStyle(.plain).help("Filter notifications (⌘F)")
                actorMenu(ws)
                Button { ui.displayOpen.toggle() } label: { inboxControl("sliders-horizontal", on: ui.displayOpen) }
                    .buttonStyle(.plain).help("Display options")
                    .popover(isPresented: $ui.displayOpen, arrowEdge: .bottom) { InboxDisplayPanel().environment(app) }
            }
            .padding(.leading, 18).padding(.trailing, 10).frame(height: Tokens.headerHeight)
            .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
            if options.priorityTab {
                HStack(spacing: 6) {
                    ForEach(InboxTab.allCases, id: \.self) { t in
                        InboxTabPill(label: t.title, count: ws.unreadCount(tab: t), on: tab == t) { ui.tab = t }
                            .contextMenu { if t == .priority { InboxMenuItems(nodes: app.priorityTabMenu().children ?? []) } }
                    }
                    Spacer(minLength: 0)
                }.padding(.horizontal, 8).padding(.top, 8)
            } else { Color.clear.frame(height: 8) }
            #else
            PageBar(tabs: options.priorityTab) {
                if options.priorityTab {
                    HStack(spacing: 5) {
                        ForEach(InboxTab.allCases, id: \.self) { t in
                            let unread = ws.unreadCount(tab: t)
                            InboxTabPill(label: t.title, count: unread, on: tab == t) { ui.tab = t }
                                .contextMenu { if t == .priority { InboxMenuItems(nodes: app.priorityTabMenu().children ?? []) } }
                        }
                    }
                } else {
                    Text(ws.unreadCount() == 0 ? (hasSyncNotice ? "Inbox" : "All caught up") : "\(ws.unreadCount()) unread").font(.inter(13)).foregroundStyle(Color.cText3)
                }
            } trailing: {
                Button { ui.openSearch() } label: { RoundFace(glyph: "search", on: !ui.query.isEmpty) }
                    .buttonStyle(.plain).help("Filter notifications (⌘F)")
                actorMenu(ws)
                Button { ui.displayOpen.toggle() } label: { RoundFace(glyph: "sliders-horizontal", on: options != InboxOptions()) }
                    .buttonStyle(.plain).help("Display options")
                    .popover(isPresented: $ui.displayOpen, arrowEdge: .bottom) { InboxDisplayPanel().environment(app) }
                Menu {
                    Button("Mark all as read") { ws.markAllRead() }
                    Button("Delete all read notifications", role: .destructive) { ws.deleteAllRead() }
                } label: { RoundFace(glyph: "ellipsis") }
                    .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            }
            #endif
            if ui.searchOpen || !ui.query.isEmpty {
                HStack(spacing: 8) {
                    Glyph(name: "search", size: 13).foregroundStyle(Color.cText3)
                    TextField("Filter by title, ID, type, assignee, team, project or priority", text: $ui.query)
                        .textFieldStyle(.plain).font(.inter(13)).focused($searchFocused)
                        .modifier(EscapeClears { ui.query = ""; ui.searchOpen = false })
                        // ⌘F or the search button: focus the field once it is on screen.
                        .task(id: ui.wantsSearchFocus) {
                            guard ui.wantsSearchFocus else { return }
                            searchFocused = true
                            ui.wantsSearchFocus = false
                        }
                    if !ui.query.isEmpty || ui.searchOpen {
                        Button { ui.query = ""; ui.searchOpen = false } label: { Glyph(name: "x", size: 13).foregroundStyle(Color.cText3) }
                            .buttonStyle(.plain).help("Clear (Esc)")
                    }
                }
                .padding(.horizontal, Tokens.panelInset + 4).frame(height: 36)
                .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
            }
            if let actor = ui.actor {
                let from = ws.inboxActors().first { $0.id == actor }
                let agent = from?.agentId ?? (ws.agentIdentities[actor] == nil ? nil : actor)
                let name = from?.name ?? ws.author(actor, agent: agent)?.name ?? "Tangent"
                HStack(spacing: 8) {
                    HStack(spacing: 6) {
                        AuthorAvatar(userId: from?.userId ?? actor, agentId: agent, size: 16)
                        Text("From \(name)").font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                        Button { ui.actor = nil } label: { Glyph(name: "x", size: 12).foregroundStyle(Color.cText3) }
                            .buttonStyle(.plain).help("Show everyone")
                    }
                    .padding(.horizontal, 8).frame(height: 24)
                    .background(Color.cSelected, in: Capsule())
                    Spacer()
                    Button("Delete all from \(name.split(separator: " ").first.map(String.init) ?? name)") {
                        ws.clearInbox(from: actor); ui.actor = nil
                    }
                    .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.red.opacity(0.85))
                }
                .padding(.horizontal, Tokens.panelInset + 4).frame(height: 36)
                .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
            }
            #if os(macOS)
            if let notice = SyncBacklogWatch.shared.notice {
                SyncInboxRow(notice: notice)
            }
            #endif
            if empty && hasSyncNotice {
                Spacer(minLength: 0)
            } else if empty {
                if !ui.query.isEmpty || ui.actor != nil {
                    PageEmpty(glyph: "search", title: "No matching notifications", detail: "Nothing in this tab matches the filter.", art: .filtered)
                } else if tab == .priority {
                    PageEmpty(glyph: "inbox", title: "Nothing important right now",
                              detail: "Notifications of the types you mark as priority collect here. Right-click the tab to choose them.", art: .inbox)
                } else {
                    PageEmpty(glyph: "inbox", title: "No notifications",
                              detail: "Assignments, mentions, comments and changes on issues and projects you follow show up here.", art: .inbox)
                }
            } else {
                ScrollView {
                    LazyVStack(spacing: 0) {
                        ForEach(sections) { section in
                            if let title = section.title { PageSectionHeader(title: title, count: section.entries.count) }
                            ForEach(section.entries) { InboxRow(entry: $0) }
                        }
                    }
                }
            }
        }
        .overlay(alignment: .topTrailing) {
            if let id = ui.menuPreview, let entry = ui.visible(ws).first(where: { $0.ids.contains(id) }) {
                InboxMenuPreview(root: app.inboxMenu(entry), path: ui.menuPath.map { [$0] } ?? [])
                    .padding(.top, 80).padding(.trailing, ui.menuPath == nil ? 16 : -250)
                    .zIndex(10)
            } else if ui.priorityMenuPreview {
                InboxMenuPreview(root: app.priorityTabMenu()).padding(.top, 40).padding(.trailing, 100)
            }
        }
        .sheet(item: $ui.timePrompt) { prompt in
            NaturalTimeSheet(prompt: prompt).environment(app)
        }
    }

    @ViewBuilder private func inboxControl(_ name: String, on: Bool = false) -> some View {
        #if os(macOS)
        Glyph(name: name, size: 14).foregroundStyle(on ? Color.cAccent : Color.cText2)
            .frame(width: 28, height: 28).contentShape(Rectangle())
        #else
        RoundFace(glyph: name, on: on)
        #endif
    }

    private func actorMenu(_ ws: Workspace) -> some View {
        let ui = InboxUI.shared
        return Menu {
            Button { ui.actor = nil } label: { if ui.actor == nil { Label("Everyone", systemImage: "checkmark") } else { Text("Everyone") } }
            Divider()
            ForEach(ws.inboxActors()) { a in
                Button { ui.actor = a.id } label: {
                    let t = "\(a.name)  \(a.count)"
                    if ui.actor == a.id { Label(t, systemImage: "checkmark") } else { Text(t) }
                }
            }
            if let actor = ui.actor {
                Divider()
                Button("Delete all from this person", role: .destructive) { ws.clearInbox(from: actor); ui.actor = nil }
            }
        } label: { inboxControl("user-round", on: ui.actor != nil) }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            .help("Filter by who sent them")
    }
}

/// A tab pill with an unread count.
struct InboxTabPill: View {
    let label: String
    let count: Int
    let on: Bool
    let action: () -> Void
    @State private var hover = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 6) {
                Text(label).foregroundStyle(on ? Color.cText : Color.cText2)
                if count > 0 { Text("\(count)").foregroundStyle(Color.cText3).monospacedDigit() }
            }
            .font(.inter(13))
            .padding(.horizontal, 10).frame(height: 28)
            .background(on ? Color.cSidebarSelected : (hover ? Color.cHover : Color.cPanelRaised), in: Capsule())
            .overlay(Capsule().strokeBorder(on ? Color.clear : Color.cBorder, lineWidth: 1))
            .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .onHover { hover = $0 }
    }
}

/// One notification row, showing the properties the display options choose.
struct InboxRow: View {
    @Environment(AppModel.self) private var app
    let entry: InboxEntry

    var body: some View {
        let ws = app.workspace
        // Read here (not passed in) so a change to the display options redraws every row.
        let fields = ws.inboxOptions.fields
        let n = entry.notification
        let issue = n.issueId.flatMap { ws.issues[$0] }
        // The inbox row: 56 pt, a 32 pt avatar with the
        // notification's type in a badge, the unread dot inline before the title, read rows in
        // muted ink rather than unread rows in bold, and the status above the time on the right.
        let title = Self.title(n, issue: issue, in: ws)
        let ink = n.isUnread ? Color.cText : Color.cText3
        PageRow(selected: entry.ids.contains(app.inboxSelection ?? ""), height: 56, action: { app.openNotification(n.id) }) {
            Group {
                if n.kind == .pulseDigest {
                    Glyph(name: "activity", size: 18).foregroundStyle(Color.cAccent).frame(width: 32, height: 32)  // an update summary (PulseViews.swift)
                } else {
                    AuthorAvatar(userId: n.actorId, agentId: n.agentId, size: 32)
                }
            }
            .overlay(alignment: .bottomTrailing) { InboxKindBadge(kind: n.kind).offset(x: 4, y: 3) }
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    if n.isUnread { Circle().fill(Color.cAccent).frame(width: 6, height: 6).accessibilityLabel("Unread") }
                    Group {
                        if let issue, fields.contains(.identifier) {
                            Text(ws.identifier(issue)) + Text(" ") + Text(title)
                        } else {
                            Text(title)
                        }
                    }
                    .font(.inter(13, .medium)).foregroundStyle(ink).lineLimit(1)
                    if !entry.folded.isEmpty {
                        Text("+\(entry.folded.count)").font(.inter(11.5, .medium)).foregroundStyle(Color.cText3)
                            .padding(.horizontal, 5).frame(height: 16).background(Color.cSelected, in: Capsule())
                    }
                }
                HStack(spacing: 6) {
                    if let until = n.snoozedUntil, until > Date() {
                        Glyph(name: "calendar-clock", size: 11).foregroundStyle(Color.cText3)
                        Text("Snoozed until \(DateText.moment(until))").font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
                    } else {
                        Text(n.sentence(in: ws)).font(.inter(12.5)).foregroundStyle(Color.cText3).lineLimit(1)
                    }
                    if let issue {
                        if fields.contains(.priority), issue.priority != .none { PriorityIcon(priority: issue.priority, size: 12) }
                        if fields.contains(.project), let p = issue.projectId.flatMap({ ws.projects[$0] }) {
                            Text(p.name).font(.inter(11.5)).foregroundStyle(Color.cText3).lineLimit(1)
                        }
                    }
                }
            }
            Spacer(minLength: 6)
            VStack(alignment: .trailing, spacing: 5) {
                HStack(spacing: 6) {
                    if fields.contains(.assignee), let issue { Avatar(user: issue.assigneeId.flatMap { ws.users[$0] }, size: 14) }
                    if let issue, fields.contains(.status) { StatusIcon(state: ws.states[issue.stateId], size: 14) }
                }
                .frame(height: 16)
                if fields.contains(.time) { Text(DateText.relative(n.listedAt)).font(.inter(11.5)).foregroundStyle(Color.cText3) }
            }
        }
        .contextMenu { InboxMenuItems(nodes: app.inboxMenu(entry).children ?? []) }
    }

    /// What the row is about: the issue, pull request, app, announcement, project, initiative or
    /// page; a summary of updates names its schedule (PulseViews.swift).
    static func title(_ n: InboxNotification, issue: Issue?, in ws: Workspace) -> String {
        if n.kind == .pulseDigest { return PulseDigest(n)?.title ?? n.kind.title }
        if let t = issue?.title ?? n.pullRequestTitle { return t }
        if n.isAppRequest, let t = n.data["app_name"]?.string { return t }
        if n.kind == .announcement, let t = n.data["title"]?.string { return t }
        if let t = n.projectId.flatMap({ ws.projects[$0]?.name }) { return t }
        if let t = n.initiativeId.flatMap({ ws.initiatives[$0]?.name }) { return t }
        if let t = n.documentId.flatMap({ ws.documents[$0]?.title }) { return t }
        return n.kind.title
    }
}

/// The notification's type in a small badge on the avatar's corner.
struct InboxKindBadge: View {
    let kind: NotificationKind
    var body: some View {
        Glyph(name: glyph, size: 9).foregroundStyle(Color.cText2)
            .frame(width: 15, height: 15)
            .background(Color.cPanelRaised, in: Circle())
            .overlay(Circle().strokeBorder(Color.cPanel, lineWidth: 1.5))
    }
    private var glyph: String {
        switch kind {
        case .comment: "message-square"
        case .mention: "message-square-text"
        case .assigned: "user-round"
        case .status: "circle-dot"
        case .priority: "flag"
        default: kind.isPullRequestKind ? "git-pull-request" : "bell"
        }
    }
}

// MARK: Display options

struct InboxDisplayPanel: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let o = ws.inboxOptions
        VStack(alignment: .leading, spacing: 14) {
            VStack(spacing: 8) {
                HStack {
                    Text("Grouping").font(.inter(13)).foregroundStyle(Color.cText2)
                    Spacer()
                    Picker("Grouping", selection: Binding(get: { o.grouping }, set: { g in ws.updateInboxOptions { $0.grouping = g } })) {
                        ForEach(InboxGrouping.allCases, id: \.self) { Text($0.title).tag($0) }
                    }
                    .labelsHidden().pickerStyle(.menu).fixedSize()
                }
                .frame(height: 28)
                toggle("Show unread first", o.unreadFirst) { v in ws.updateInboxOptions { $0.unreadFirst = v } }
                toggle("Show snoozed", o.showSnoozed) { v in ws.updateInboxOptions { $0.showSnoozed = v } }
                toggle("Priority tab", o.priorityTab) { v in ws.updateInboxOptions { $0.priorityTab = v } }
                HStack {
                    Text("Badge counts").font(.inter(13)).foregroundStyle(Color.cText2)
                    Spacer()
                    Picker("Badge counts", selection: Binding(get: { o.badge }, set: { b in ws.updateInboxOptions { $0.badge = b } })) {
                        ForEach(InboxBadge.allCases, id: \.self) { Text($0.title).tag($0) }
                    }
                    .labelsHidden().pickerStyle(.menu).fixedSize()
                }
                .frame(height: 28)
                HStack {
                    Text("Priority types").font(.inter(13)).foregroundStyle(Color.cText2)
                    Spacer()
                    Menu("\(o.priorityKinds.count) chosen") { InboxMenuItems(nodes: app.priorityTabMenu().children ?? []) }
                        .menuStyle(.button).fixedSize()
                }
                .frame(height: 28)
            }
            Divider()
            VStack(alignment: .leading, spacing: 8) {
                Text("Display properties").font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                FlowLayout(spacing: 6) {
                    ForEach(InboxField.allCases, id: \.self) { field in
                        let on = o.fields.contains(field)
                        Button {
                            ws.updateInboxOptions { if on { $0.fields.remove(field) } else { $0.fields.insert(field) } }
                        } label: {
                            Text(field.title).font(.inter(12.5)).foregroundStyle(on ? Color.cText : Color.cText3)
                                .padding(.horizontal, 9).frame(height: 24)
                                .background(Capsule().fill(on ? Color.cSelected : Color.clear))
                                .overlay(Capsule().strokeBorder(Color.cBorder, lineWidth: 1))
                                .contentShape(Capsule())
                        }
                        .buttonStyle(.plain)
                    }
                }
            }
            if o != InboxOptions() {
                HStack {
                    Spacer()
                    Button("Reset to default") { ws.setInboxOptions(InboxOptions()) }
                        .buttonStyle(.plain).font(.inter(12.5)).foregroundStyle(Color.cText2)
                }
            }
        }
        .padding(14)
        .frame(width: 300)
        .background(Color.cPanelRaised)
    }

    private func toggle(_ title: String, _ value: Bool, _ set: @escaping (Bool) -> Void) -> some View {
        HStack {
            // The switch reads the title; the text is for the eye only (round 7: read twice).
            Text(title).font(.inter(13)).foregroundStyle(Color.cText2).accessibilityHidden(true)
            Spacer()
            Toggle(title, isOn: Binding(get: { value }, set: set)).labelsHidden().toggleStyle(.tangentSwitch).controlSize(.mini)
        }
        .frame(height: 24)
    }
}

// MARK: Natural-language time

/// A typed time ("next quarter", "in 2 weeks", "Jan 3 10am") with a live reading, plus presets.
struct NaturalTimeField: View {
    @Binding var text: String
    let onPick: (Date) -> Void
    @FocusState private var focused: Bool

    var body: some View {
        let parsed = NaturalTime.parse(text)
        VStack(alignment: .leading, spacing: 10) {
            TextField("Try “next quarter”, “for 2 weeks” or “Jan 3 10am”", text: $text)
                .textFieldStyle(.plain).font(.inter(14))
                .padding(.horizontal, 10).frame(height: 34)
                .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 7))
                .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
                .focused($focused)
                .onSubmit { if let parsed { onPick(parsed) } }
            HStack(spacing: 6) {
                Glyph(name: "calendar-clock", size: 13)
                if text.trimmingCharacters(in: .whitespaces).isEmpty {
                    Text("Type a time, or pick one below")
                } else if let parsed {
                    Text(parsed.formatted(date: .complete, time: .shortened)).foregroundStyle(Color.cText)
                } else {
                    Text("Not understood yet: write the phrase out in full")
                }
            }
            .font(.inter(12.5)).foregroundStyle(Color.cText3)
            VStack(spacing: 0) {
                ForEach(NaturalTime.presets(), id: \.self) { p in
                    Button { onPick(p.date) } label: {
                        HStack {
                            Text(p.title).foregroundStyle(Color.cText)
                            Spacer()
                            Text(DateText.moment(p.date)).foregroundStyle(Color.cText3)
                        }
                        .font(.inter(13)).padding(.horizontal, 8).frame(height: 28).contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                }
            }
        }
        .onAppear { if !AppModel.automated { focused = true } }
    }
}

struct NaturalTimeSheet: View {
    @Environment(AppModel.self) private var app
    @Environment(\.dismiss) private var dismiss
    let prompt: InboxUI.TimePrompt

    var body: some View {
        @Bindable var ui = InboxUI.shared
        VStack(alignment: .leading, spacing: 14) {
            Text(prompt.title).font(.inter(15, .semibold)).foregroundStyle(Color.cText)
            NaturalTimeField(text: $ui.timeText) { date in
                ui.apply(prompt, date: date, app)
                ui.timePrompt = nil
                dismiss()
            }
            HStack {
                Spacer()
                Button("Cancel") { ui.timePrompt = nil; dismiss() }.keyboardShortcut(.cancelAction)
            }
        }
        .padding(20)
        .frame(width: 400)
    }
}

// MARK: Reminders on issues and projects

/// "Remind me" with presets and a custom time; reschedules when a reminder exists.
struct RemindMeMenu: View {
    @Environment(AppModel.self) private var app
    let target: ReminderTarget
    var compactLabel = false
    @State private var custom = false
    @State private var text = ""

    var body: some View {
        let ws = app.workspace
        let existing = ws.reminder(on: target)
        Menu {
            ForEach(NaturalTime.presets(), id: \.self) { p in
                Button("\(p.title)  \(DateText.moment(p.date))") { ws.setReminder(on: target, at: p.date) }
            }
            Divider()
            Button("Custom…") { text = ""; custom = true }
            if existing != nil {
                Divider()
                Button("Cancel reminder", role: .destructive) { ws.cancelReminder(on: target) }
            }
        } label: {
            HStack(spacing: 6) {
                Glyph(name: "calendar-clock", size: 13)
                Text(existing == nil ? "Remind me" : (compactLabel ? "Reschedule" : "Reminder \(DateText.moment(existing!.remindAt))")).font(.inter(12.5, .medium))
            }
            .foregroundStyle(Color.cText2)
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .popover(isPresented: $custom, arrowEdge: .bottom) {
            VStack(alignment: .leading, spacing: 12) {
                Text(existing == nil ? "Remind me…" : "Reschedule reminder…").font(.inter(14, .semibold)).foregroundStyle(Color.cText)
                NaturalTimeField(text: $text) { ws.setReminder(on: target, at: $0); custom = false }
            }
            .padding(16).frame(width: 360)
        }
    }
}

/// The banner on top of an issue or project with a reminder: when, plus reschedule and cancel.
struct ReminderBanner: View {
    @Environment(AppModel.self) private var app
    let target: ReminderTarget

    var body: some View {
        let ws = app.workspace
        if let r = ws.reminder(on: target) {
            HStack(spacing: 8) {
                Glyph(name: "bell", size: 13).foregroundStyle(Color.cAccent)
                Text("Reminder set for \(r.remindAt.formatted(date: .abbreviated, time: .shortened))").foregroundStyle(Color.cText)
                Spacer(minLength: 8)
                RemindMeMenu(target: target, compactLabel: true)
                Button("Cancel") { ws.cancelReminder(on: target) }
                    .buttonStyle(.plain).foregroundStyle(Color.cText2)
            }
            .font(.inter(12.5, .medium))
            .padding(.horizontal, 12).frame(height: 34)
            .background(Color.cHover, in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
            .padding(.bottom, 14)
            .accessibilityElement(children: .contain)
            .accessibilityLabel("Reminder set for \(r.remindAt.formatted(date: .abbreviated, time: .shortened))")
        }
    }
}

/// Esc in the quick filter clears it (macOS; iOS has no Esc key).
private struct EscapeClears: ViewModifier {
    let action: () -> Void
    func body(content: Content) -> some View {
        #if os(macOS)
        content.onExitCommand(perform: action)
        #else
        content
        #endif
    }
}
