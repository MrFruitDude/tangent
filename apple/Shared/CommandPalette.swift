import SwiftUI
import TangentKit

/// One palette for everything: commands, navigation, issue search, and the
/// status / priority / assignee / label pickers behind S, P, A and L.
struct CommandPalette: View {
    @Environment(AppModel.self) var app
    let mode: PaletteMode
    /// In an iPhone sheet: full width, no card.
    var compact = false
    @State private var query = ""
    @State private var highlighted = 0
    @FocusState private var focused: Bool

    struct Item: Identifiable {
        let id: String
        let title: String
        var subtitle: String?
        var checked = false
        var shortcut: String?
        var icon: AnyView
        let run: () -> Bool // return true to close the palette
    }

    private var ws: Workspace { app.workspace }
    /// What is typed, for pickers in other files (`CommandPalette+Labels.swift`).
    var pickerQuery: String { query }

    private var placeholder: String {
        switch mode {
        case .commands: "Type a command or search issues…"
        case .status: "Change status…"
        case .priority: "Set priority…"
        case .assignee: "Assign to…"
        case .labels: "Add labels…"
        case .project: "Move to project…"
        case .milestone: "Move to milestone…"
        case .cycle: "Move to cycle…"
        case .parent: "Set parent issue…"
        case .estimate: "Set estimate…"
        case .dueDate: "Try 24h, 7 days, Feb 9"
        case .relate(let kind, _): kind.command
        case .attachments: "Remove attachment…"
        case .newIssueTeam: "Create issue in team…"
        case .openIssue: "Open issue by ID or title…"
        case .attachChildren: "Add existing issues as sub-issues…"
        case .mergeInto: "Mark as duplicate of… (merges into it)"
        case .snooze: "Snooze until…"
        case .moveTeam: "Move to team…"
        case .openView: "Open view by name or team…"
        case .workspaces: "Switch workspace…"
        case .scope(let scope): scope.placeholder
        }
    }

    private var contextLine: String? {
        let ids: [String]
        switch mode {
        case .status(let i), .priority(let i), .assignee(let i), .labels(let i), .project(let i), .milestone(let i), .cycle(let i), .parent(let i), .estimate(let i), .dueDate(let i): ids = i
        case .attachments(let id), .relate(_, let id), .attachChildren(let id): ids = [id]
        case .mergeInto(let i), .snooze(let i), .moveTeam(let i): ids = i
        case .scope(let scope): return scope.title
        case .commands:
            // "p " and the like: say which kind of thing the menu now lists (KEY-03).
            if let (scope, _) = PaletteScope.parse(query) { return scope.title }
            // Commands act on the selection (or the focused issue): say which.
            ids = app.targetIssueIds
            if ids.isEmpty { return nil }
        default: return nil
        }
        if ids.count == 1, let issue = ws.issues[ids[0]] { return "\(ws.identifier(issue))  \(issue.title)" }
        return "\(ids.count) issues"
    }

    /// An entry's icon: the Lucide icon that matches the SF Symbol asked for (`lucide`), or the
    /// symbol itself where the app's Lucide set has no match.
    func icon(_ system: String) -> AnyView { Self.icon(system) }

    /// The same for the menu's static item lists (triage, agent and initiative commands).
    static func icon(_ system: String) -> AnyView {
        if let name = lucide[system] {
            return AnyView(Glyph(name: name, size: 14).foregroundStyle(Color.cText2).frame(width: 16))
        }
        return AnyView(Image(systemName: system).font(.system(size: 13)).foregroundStyle(Color.cText2).frame(width: 16))
    }

    /// SF Symbols the menu's entries name, and the Lucide icon (Icons.xcassets) drawn instead.
    static let lucide: [String: String] = [
        "square.and.pencil": "square-pen", "archivebox": "archive", "trash": "trash-2", "tag": "tag",
        "link": "link", "link.badge.plus": "link", "magnifyingglass": "search", "gearshape": "settings",
        "person": "user-round", "person.crop.circle": "user-round", "person.fill.checkmark": "user-round",
        "person.2": "users", "person.crop.circle.badge.plus": "users", "person.badge.key": "shield",
        "building.2": "building-2", "plus": "plus", "plus.square.on.square": "corner-down-right",
        "calendar.badge.clock": "calendar-clock", "clock.arrow.circlepath": "history",
        "arrow.counterclockwise": "rotate-ccw", "arrow.uturn.backward": "rotate-ccw", "arrow.triangle.2.circlepath": "rotate-ccw",
        "tray": "inbox", "tray.and.arrow.down": "inbox", "arrow.triangle.branch": "git-branch", "shippingbox": "box",
        "square.stack": "layers", "square.stack.3d.up": "layers", "square.stack.3d.down.right": "layers",
        "diamond": "diamond", "circle.dashed": "circle-dot-dashed", "checkmark.square": "square-check", "checkmark": "check",
        "slider.horizontal.3": "sliders-horizontal", "line.3.horizontal.decrease": "list-filter",
        "chart.bar.xaxis": "chart-no-axes-column", "chart.bar.fill": "chart-no-axes-column", "xmark.circle": "x",
        "bubble.left.and.bubble.right": "message-square", "square.grid.3x1.below.line.grid.1x2": "list",
        "star": "star", "star.slash": "star", "list.bullet": "list", "rectangle.split.3x1": "kanban",
        "doc": "file-text", "number": "copy", "flag": "flag", "zap": "zap", "bolt": "zap",
        // Round 4: the last entries that still drew SF Symbols.
        "sparkles": "sparkles", "sparkle": "sparkle", "wand.and.stars": "wand-sparkles", "exclamationmark.circle": "circle-alert",
        "arrow.up.arrow.down": "arrow-up-down", "arrow.turn.left.up": "corner-left-up", "arrow.right.square": "arrow-right-left",
        "folder.badge.plus": "folder-plus", "keyboard": "keyboard", "questionmark.circle": "circle-help", "doc.on.doc": "copy",
        "arrow.triangle.pull": "git-pull-request", "square.and.arrow.down": "download", "text.bubble": "message-square-text",
        "bubble.left.and.text.bubble.right": "messages-square", "xmark": "x", "square.on.square": "copy", "bell": "bell",
        "moon.zzz": "moon", "arrow.up.right": "arrow-up-right", "arrow.uturn.left": "undo-2", "arrow.down.right": "arrow-down-right",
    ]

    private var allItems: [Item] {
        #if os(macOS)
        if let property = mode.property, mode == property.mode([]), let draft = app.newIssue {
            return draftItems(property, draft)
        }
        #endif
        // Scoped: "i ", "p ", "u ", "t ", "l ", "f ", "d " typed, or an O-picker (KeyboardNav.swift).
        if let (scope, rest) = scoped { return scopedItems(scope, rest) }
        switch mode {
        case .commands:
            var items: [Item] = [
                Item(id: "new", title: "Create new issue", shortcut: Shortcuts.label("create"), icon: icon("square.and.pencil")) { app.startNewIssue(); return true },
            ]
            let targets = app.editableIssueIds
            let archived = app.targetIssueIds.filter { ws.issues[$0]?.archivedAt != nil }
            if IssueSharingRules.mayRestructure(ws, archived) {
                items.append(Item(id: "unarchive", title: archived.count == 1 ? "Unarchive issue" : "Unarchive \(archived.count) issues", icon: icon("archivebox")) {
                    ws.unarchiveIssues(archived)
                    return true
                })
            }
            if archived.count == 1 && targets.isEmpty {
                items.append(Item(id: "copy-id", title: "Copy issue ID", shortcut: Shortcuts.label("copy-id"), icon: icon("number")) {
                    app.copyIdentifier()
                    return true
                })
                items.append(Item(id: "description-history", title: "Show description history", icon: icon("clock.arrow.circlepath")) {
                    LifecycleUI.shared.openVersions(archived[0])
                    return true
                })
            }
            // Issues that reached me only through a share: their fields, not where they sit or
            // what hangs off them (TEAM-17; the server refuses the rest).
            let owns = IssueSharingRules.mayRestructure(ws, targets)
            if !targets.isEmpty {
                items += [
                    Item(id: "status", title: "Change status…", shortcut: Shortcuts.label("status"), icon: icon("circle.dashed")) { app.palette = .status(targets); return false },
                    Item(id: "priority", title: "Set priority…", shortcut: Shortcuts.label("priority"), icon: icon("chart.bar.fill")) { app.palette = .priority(targets); return false },
                    Item(id: "assignee", title: "Assign to…", shortcut: Shortcuts.label("assignee"), icon: icon("person")) { app.palette = .assignee(targets); return false },
                    Item(id: "labels", title: "Add labels…", shortcut: Shortcuts.label("labels"), icon: icon("tag")) { app.palette = .labels(targets); return false },
                ]
                if owns { items += [
                    Item(id: "project", title: "Move to project…", shortcut: Shortcuts.label("project"), icon: icon("shippingbox")) { app.palette = .project(targets); return false },
                    Item(id: "milestone", title: "Move to milestone…", shortcut: Shortcuts.label("milestone"), icon: icon("diamond")) { app.palette = .milestone(targets); return false },
                    Item(id: "cycle", title: "Move to cycle…", shortcut: Shortcuts.label("cycle"), icon: icon("arrow.counterclockwise")) { app.palette = .cycle(targets); return false },
                    Item(id: "parent", title: "Set parent issue…", shortcut: Shortcuts.label("parent"), icon: icon("arrow.turn.left.up")) { app.palette = .parent(targets); return false },
                ] }
                items += Self.workflowCommands(app, targets)
                items += Self.triageCommands(app, targets)
                items += Self.triageSuggestionCommands(app, targets)  // Find suggestions (TriageSuggestionViews.swift, AI-49)
                items += Self.automationSelectionCommands(app, targets)  // AUTO-50 (AutomationAuthoring.swift)
                if owns, targets.contains(where: { ws.issues[$0]?.parentId != nil }) {
                    items.append(Item(id: "remove-parent", title: "Remove parent issue", icon: icon("arrow.turn.left.up")) { ws.setParent(targets, nil); return true })
                }
                if targets.count == 1, !ws.attachments(for: targets[0]).isEmpty {
                    let prs = ws.attachments(for: targets[0]).allSatisfy { $0.kind == .pullRequest }
                    items.append(Item(id: "remove-attachment", title: prs ? "Remove pull request…" : "Remove attachment…", icon: icon("link.badge.plus")) {
                        app.palette = .attachments(targets[0]); return false
                    })
                }
                if targets.count == 1, owns {
                    for kind in RelationPick.allCases {
                        items.append(Item(id: "relate-\(kind.rawValue)", title: kind.command, icon: AnyView(Glyph(name: kind.glyph, size: 13).foregroundStyle(Color.cText2).frame(width: 16))) {
                            app.palette = .relate(kind, targets[0]); return false
                        })
                    }
                    items.append(Item(id: "sub-issue", title: "Add sub-issue", shortcut: Shortcuts.label("sub-issue"), icon: icon("plus.square.on.square")) { app.startSubIssue(of: targets[0]); return true })
                    items += Self.hierarchyCommands(app, targets[0])
                }
                items.append(Item(id: "assign-me", title: "Assign to me", shortcut: Shortcuts.label("assign-me"), icon: icon("person.fill.checkmark")) { ws.setAssignee(targets, ws.meId); return true })
                if owns { items += [
                    Item(id: "move-team", title: "Move to team…", shortcut: "⌘⇧M", icon: icon("arrow.right.square")) { app.palette = .moveTeam(targets); return false },
                    Item(id: "archive", title: targets.count == 1 ? "Archive issue" : "Archive \(targets.count) issues", icon: icon("archivebox")) {
                        app.archive(targets); return true
                    },
                    Item(id: "delete", title: targets.count == 1 ? "Delete issue" : "Delete \(targets.count) issues", icon: icon("trash")) {
                        app.trash(targets); return true
                    },
                ] }
                if targets.count == 1, owns {
                    items.append(Item(id: "make-recurring", title: "Make recurring…", icon: icon("calendar.badge.clock")) { app.startRecurring(issueId: targets[0]); return true })
                }
                if targets.count == 1 {
                    items.append(Item(id: "share-issue", title: "Share issue…", icon: icon("person.crop.circle.badge.plus")) { IssueSharingUI.shared.open(targets[0], app: app); return true })
                    items.append(Item(id: "link-discord", title: "Link Discord message…", icon: icon("bubble.left.and.bubble.right")) { ChatConnectorsUI.shared.discordLinkIssue = targets[0]; return true })
                    items.append(Item(id: "description-history", title: "Show description history", icon: icon("clock.arrow.circlepath")) {
                        LifecycleUI.shared.openVersions(targets[0]); return true
                    })
                }
                if targets.count == 1 {
                    items += [
                        Item(id: "copy-branch", title: "Copy git branch name", shortcut: Shortcuts.label("copy-branch"), icon: icon("arrow.triangle.branch")) { app.copyBranchName(); return true },
                        Item(id: "copy-id", title: "Copy issue ID", shortcut: Shortcuts.label("copy-id"), icon: icon("number")) { app.copyIdentifier(); return true },
                    ]
                    items += WorkOnIssueMenu.paletteItems(app).map { t in Item(id: t.id, title: t.title, icon: icon(t.icon)) { t.run(); return true } }
                }
            }
            if let (kind, id) = app.favoriteHere ?? targets.first.map({ (FavoriteKind.issue, $0) }), targets.count <= 1 {
                let on = ws.favorite(kind, id) != nil
                items.append(Item(id: "favorite", title: on ? "Remove from favorites" : "Add to favorites", icon: icon(on ? "star.slash" : "star")) {
                    ws.toggleFavorite(kind, id); return true
                })
            }
            if let undo = ws.undoTitle {
                items.append(Item(id: "undo", title: undo, shortcut: "⌘Z", icon: icon("arrow.uturn.backward")) { app.undoLastAction(); return true })
            }
            // Navigation.
            items += [
                Item(id: "go-inbox", title: "Go to Inbox", shortcut: Shortcuts.chord(.goInbox)?.label, icon: icon("tray")) { app.go(.inbox); return true },
                Item(id: "mine", title: "Go to My issues", shortcut: Shortcuts.chord(.goMyIssues)?.label, icon: icon("person.crop.circle")) { app.go(.myIssues); return true },
                Item(id: "go-search", title: "Search issues", shortcut: Shortcuts.label("search"), icon: icon("magnifyingglass")) { app.go(.search); return true },
                Item(id: "open-issue", title: "Open issue…", shortcut: Shortcuts.chord(.openRecent)?.label, icon: icon("clock.arrow.circlepath")) { app.palette = .openIssue; return false },
                Item(id: "go-projects", title: "Go to Projects", shortcut: Shortcuts.chord(.goProjects)?.label, icon: icon("shippingbox")) { app.go(.projects(nil)); return true },
                Item(id: "go-views", title: "Go to Views", shortcut: Shortcuts.chord(.goViews)?.label, icon: icon("square.stack")) { app.go(.views(nil)); return true },
                Item(id: "open-view", title: "Open view…", shortcut: Shortcuts.chord(.openView)?.label, icon: icon("square.stack.3d.down.right")) { app.palette = .openView; return false },
                Item(id: "switch-workspace", title: "Switch workspace…", shortcut: Shortcuts.chord(.openWorkspace)?.label, icon: icon("building.2")) { app.palette = .workspaces; return false },
                Item(id: "settings", title: "Open settings", shortcut: Shortcuts.label("settings"), icon: icon("gearshape")) { app.go(.settings(SettingsPage.home(app.workspace.me))); return true },
                Item(id: "integrations", title: "Open connectors", icon: icon("link")) { app.go(.settings(.integrations)); return true },
                Item(id: "who-admins", title: "Who are the admins?", icon: icon("person.badge.key")) { app.memberAdmin.showAdmins(); app.go(.settings(.members)); return true },
                Item(id: "new-team", title: "Create new team…", icon: icon("person.2")) { app.settingsCommand = .newTeam; app.go(.settings(.teams)); return true },
            ]
            items += CommandPalette.composerCommands(app)  // drafts, templates, new-issue links (ComposerViews.swift)
            items += CommandPalette.projectTemplateCommands(app)  // new project from template (ProjectTemplateViews.swift)
            items += CommandPalette.exportCommands(app)  // CSV, Markdown and print exports (ExportViews.swift)
            items += CommandPalette.dataExportCommands(app)  // Update Google Sheets (DataExportViews.swift)
            items += keyboardNavCommands  // help, shortcuts, pickers, archive, folders, rolling cycles (KeyboardNav.swift)
            items += CommandPalette.agentCommands(app, query: query)  // agent chats, skills, past-chat search (AgentChatTabs.swift)
            items += CommandPalette.initiativeTreeCommands(app)  // parents and sub-initiatives (InitiativeTreeViews.swift)
            // Guests: no workspace-wide pages; team creation follows workspace permissions (`MemberAdmin.swift`).
            items.removeAll { ($0.id == "integrations" || $0.id == "go-views") && !MemberRules.seesWorkspaceWide(ws.me)
                || $0.id == "new-team" && !MemberRules.may("create_teams", me: ws.me, permissions: app.memberAdmin.permissions) }
            for team in ws.sortedTeams {
                items += [
                    Item(id: "team-\(team.id)", title: "Go to \(team.name)", subtitle: team.key, icon: icon("square.stack.3d.up")) { app.go(.team(team.id)); return true },
                    Item(id: "triage-\(team.id)", title: "Go to \(team.name) triage", subtitle: team.key, icon: icon("tray.and.arrow.down")) { app.go(.triage(team.id)); return true },
                    Item(id: "cycles-\(team.id)", title: "Go to \(team.name) cycles", subtitle: team.key, icon: icon("arrow.triangle.2.circlepath")) { app.go(.cycles(team.id)); return true },
                    Item(id: "team-settings-\(team.id)", title: "Open \(team.name) settings", subtitle: team.key, icon: icon("gearshape")) { app.go(.settings(.team(team.id))); return true },
                    Item(id: "archive-\(team.id)", title: "Go to \(team.name) archive", subtitle: team.key, icon: icon("archivebox")) { app.openArchive(team.id); return true },
                ]
                // Team pages follow the team's features (NAV-08).
                if !ws.triageEnabled(team.id) { items.removeAll { $0.id == "triage-\(team.id)" } }
                if !team.showsCycles { items.removeAll { $0.id == "cycles-\(team.id)" } }
            }
            // View options, on list pages.
            if app.destination.isList, app.openIssueId == nil {
                let board = app.display.layout == .board
                items.append(Item(id: "layout", title: board ? "Switch to list layout" : "Switch to board layout", shortcut: Shortcuts.label("layout"), icon: icon(board ? "list.bullet" : "rectangle.split.3x1")) {
                    app.setLayout(board ? .list : .board); return true
                })
                items.append(Item(id: "find", title: "Find in view", shortcut: Shortcuts.label("find"), icon: icon("magnifyingglass")) { app.openFind() })
                items.append(Item(id: "filter", title: "Filter…", shortcut: Shortcuts.label("filter"), icon: icon("line.3.horizontal.decrease")) { app.filterPanelOpen = true; return true })
                items.append(Item(id: "ai-filter", title: "Filter with AI…", icon: icon("sparkles")) { AIFilterUI.shared.show(app); return true })  // VIEW-38
                // Links that reopen this list with its filters, or exactly these issues (VIEW-12, VIEW-13).
                if app.currentListLink != nil {
                    items.append(Item(id: "copy-list-link", title: "Copy link to this list", icon: icon("link")) { app.copyListLink(); return true })
                }
                if app.selection.count > 1 {
                    items.append(Item(id: "copy-issues-link", title: "Copy link to these \(app.selection.count) issues", icon: icon("link")) { app.copyIssueListLink(app.selection); return true })
                }
                if !app.viewFilter.isEmpty {
                    items.append(Item(id: "clear-filters", title: "Clear filters", icon: icon("xmark.circle")) { app.viewFilter = ViewFilter(); return true })
                }
                items.append(Item(id: "display", title: "Display options…", shortcut: Shortcuts.label("display"), icon: icon("slider.horizontal.3")) { app.displayPanelOpen = true; return true })
                if InsightsUI.supports(app) {
                    items.append(Item(id: "insights", title: InsightsUI.shared.open ? "Hide insights" : "Show insights", shortcut: Shortcuts.label("insights"),
                                      icon: icon("chart.bar.xaxis")) { InsightsUI.shared.toggle(app); return true })
                }
                for g in IssueGrouping.available where g != app.display.grouping && (g != .customer || app.workspace.customersEnabled) {
                    items.append(Item(id: "group-\(g.rawValue)", title: g == .none ? "Remove grouping" : "Group by \(MenuText.inSentence(g.title))", icon: icon("square.grid.3x1.below.line.grid.1x2")) {
                        app.display.grouping = g; return true
                    })
                }
                for o in IssueSort.allCases where o != app.display.ordering && (!o.isCustomer || app.workspace.customersEnabled) {
                    items.append(Item(id: "order-\(o.rawValue)", title: "Order by \(MenuText.inSentence(o.title))", icon: icon("arrow.up.arrow.down")) {
                        app.display.ordering = o; return true
                    })
                }
                items.append(Item(id: "select-all", title: "Select all issues", shortcut: Shortcuts.label("select-all"), icon: icon("checkmark.square")) { app.selectAll(); return true })
            }
            if !query.isEmpty {
                for issue in ws.search(query, limit: 30) {
                    let state = ws.states[issue.stateId]
                    items.append(Item(id: "issue-\(issue.id)", title: issue.title, subtitle: ws.identifier(issue), icon: AnyView(StatusIcon(state: state))) {
                        app.open(issue.id); return true
                    })
                }
            }
            return items
        case .status(let ids) where Set(ids.compactMap { ws.issues[$0]?.teamId }).count > 1:
            // Issues from several teams: offer states by name; each issue gets its own team's state.
            var seen = Set<String>()
            let teams = Set(ids.compactMap { ws.issues[$0]?.teamId })
            let merged = ws.states.values.filter { teams.contains($0.teamId) }.sorted { ($0.type.order, $0.position, $0.id) < ($1.type.order, $1.position, $1.id) }.filter { seen.insert($0.name).inserted }
            return merged.enumerated().map { i, state in
                Item(id: state.id, title: state.name, shortcut: i < 9 ? String(i + 1) : nil, icon: AnyView(StatusIcon(state: state))) {
                    // A keyboard status change lands on top of the new column (KEY-12).
                    ws.moveToTop(ids, to: .state(type: state.type, name: state.name)); return true
                }
            }
        case .status(let ids):
            guard let teamId = ws.issues[ids.first ?? ""]?.teamId else { return [] }
            let current = Set(ids.compactMap { ws.issues[$0]?.stateId })
            return ws.workflowStates(teamId).enumerated().map { i, state in
                Item(id: state.id, title: state.name, checked: current == [state.id], shortcut: i < 9 ? String(i + 1) : nil, icon: AnyView(StatusIcon(state: state))) {
                    guard current != [state.id] else { return true }
                    #if os(macOS)
                    if app.propertyAnchor != nil {
                        ws.setState(ids, state.id)
                        return true
                    }
                    #endif
                    ws.setStateAtTop(ids, state.id); return true
                }
            }
        case .priority(let ids):
            let current = Set(ids.compactMap { ws.issues[$0]?.priority })
            return Priority.menuOrder.enumerated().map { i, p in
                Item(id: "p\(p.rawValue)", title: p.title, checked: current == [p], shortcut: String(i), icon: AnyView(PriorityIcon(priority: p))) {
                    ws.setPriority(ids, p); return true
                }
            }
        case .assignee(let ids):
            let current = Set(ids.map { ws.issues[$0]?.assigneeId ?? "" })
            var items = [Item(id: "none", title: "No assignee", checked: current == [""], icon: AnyView(Avatar(user: nil))) { ws.setAssignee(ids, nil); return true }]
            for user in ws.assignablePeople(issues: ids) {
                items.append(Item(id: user.id, title: user.name, subtitle: user.id == ws.meId ? "You" : nil, checked: current == [user.id], icon: AnyView(Avatar(user: user))) {
                    ws.setAssignee(ids, user.id); return true
                })
            }
            // Agents after people: picking one delegates the issues, their assignees stay.
            let delegates = Set(ids.map { ws.issues[$0]?.delegate ?? "" })
            for agent in ws.assignableAgents(issues: ids) {
                items.append(Item(id: "agent-" + agent.id, title: agent.name, subtitle: "Agent · delegate", checked: delegates == [agent.id], icon: AnyView(Avatar(user: agent))) {
                    ws.pickAssignee(ids, agent.id); return true
                })
            }
            let teams = Set(ids.compactMap { ws.issues[$0]?.teamId })
            for agent in ws.ownAgentChoices(team: teams.count == 1 ? teams.first : nil, current: delegates.count == 1 ? delegates.first : nil) {
                guard let id = agent.agentId else { continue }
                items.append(Item(id: "agent-" + id, title: agent.name, subtitle: "Your agent · delegate", checked: delegates == [id], icon: AnyView(AgentFace(agent: agent))) {
                    ws.setDelegate(ids, to: id); return true
                })
            }
            if delegates != [""] {
                items.append(Item(id: "no-delegate", title: "Remove delegate", icon: AnyView(Avatar(user: nil))) { ws.setDelegate(ids, to: nil); return true })
            }
            #if os(macOS)
            if app.propertyAnchor != nil, ids.count == 1, app.openIssueId == ids.first, InviteAssignUI.mayInvite(app) {
                items.append(Item(id: "invite", title: "Invite and assign…", icon: icon("plus")) {
                    InviteAssignUI.shared.start(.issues(ids)); return true
                })
            }
            let suggestions = ids.count == 1 && TriageSuggestionsUI.available(ws, issue: ids[0])
                ? TriageSuggestionsModel.shared.issueHints(ids[0], "assignee") : []
            return orderedAssignees(items, suggested: suggestions)
            #else
            return items
            #endif
        case .labels(let ids):
            var list = labelItems(ids)
            if ids.count == 1, TriageSuggestionsUI.available(ws, issue: ids[0]) {
                let hints = TriageSuggestionsModel.shared.issueHints(ids[0], "label")
                list.sort { (hints.firstIndex(of: $0.id) ?? Int.max) < (hints.firstIndex(of: $1.id) ?? Int.max) }
            }
            return list
        case .project(let ids):
            let current = Set(ids.map { ws.issues[$0]?.projectId ?? "" })
            var items = [Item(id: "none", title: "No project", checked: current == [""], icon: icon("shippingbox")) { ws.setProject(ids, nil); return true }]
            // Ranked like the issue's project menu: projects I lead, join or just created first.
            for p in ws.rankedProjects(team: ids.first.flatMap { ws.issues[$0]?.teamId }) {
                items.append(Item(id: p.id, title: p.name, subtitle: p.status.title, checked: current == [p.id], icon: AnyView(ProjectStatusIcon(status: p.status).frame(width: 16))) {
                    ws.setProject(ids, p.id); return true
                })
            }
            return items
        case .milestone(let ids):
            return milestoneItems(ids)
        case .cycle(let ids):
            // Cycles belong to a team: offer the ones of the issues' team (all must share it).
            let teams = Set(ids.compactMap { ws.issues[$0]?.teamId })
            let current = Set(ids.map { ws.issues[$0]?.cycleId ?? "" })
            var items = [Item(id: "none", title: "No cycle", checked: current == [""], icon: icon("arrow.counterclockwise")) { ws.setCycle(ids, nil); return true }]
            if teams.count == 1, let team = teams.first {
                let now = Date()
                for c in ws.cycles(team: team) where !c.isPast(at: now) || current.contains(c.id) {
                    items.append(Item(id: c.id, title: c.displayName, subtitle: c.isActive(at: now) ? "Current · \(c.dateRange)" : c.dateRange,
                                      checked: current == [c.id], icon: icon("arrow.counterclockwise")) {
                        ws.setCycle(ids, c.id); return true
                    })
                }
            }
            return items
        case .parent(let ids):
            let current = Set(ids.map { ws.issues[$0]?.parentId ?? "" })
            return ws.parentCandidates(for: ids).map { p in
                Item(id: p.id, title: p.title, subtitle: ws.identifier(p), checked: current == [p.id],
                     icon: AnyView(StatusIcon(state: ws.states[p.stateId], size: 13).frame(width: 16))) {
                    ws.setParent(ids, p.id); return true
                }
            }
        case .estimate(let ids): return Self.estimateItems(app, ids)
        case .dueDate(let ids): return Self.dueDateItems(app, ids, query: query)
        case .relate(let kind, let issueId):
            let linked = Set(ws.relations.values.filter { $0.issueId == issueId || $0.relatedIssueId == issueId }
                .map { $0.issueId == issueId ? $0.relatedIssueId : $0.issueId })
            return ws.issues.values.filter { $0.id != issueId && !linked.contains($0.id) && $0.archivedAt == nil }
                .sorted { $0.teamId != $1.teamId ? $0.teamId < $1.teamId : ($0.number ?? 0) > ($1.number ?? 0) }
                .map { other in
                    Item(id: other.id, title: other.title, subtitle: ws.identifier(other),
                         icon: AnyView(StatusIcon(state: ws.states[other.stateId], size: 13).frame(width: 16))) {
                        kind.add(ws, issue: issueId, other: other.id); return true
                    }
                }
        case .attachments(let issueId):
            return ws.attachments(for: issueId).map { a in
                let sub = a.kind == .pullRequest ? [a.subtitle, PRState.title(a.prState)].compactMap { $0 }.joined(separator: " · ") : a.subtitle
                return Item(id: a.id, title: a.title ?? a.url ?? "Attachment", subtitle: sub,
                            icon: icon(a.kind == .pullRequest ? PRState.symbol(a.prState) : a.kind == .link ? "link" : "doc")) {
                    ws.deleteAttachment(a.id); return true
                }
            }
        case .attachChildren(let parentId):
            return Self.attachItems(app, parentId)
        case .mergeInto(let ids): return Self.mergeItems(app, ids)
        case .snooze(let ids): return Self.snoozeItems(app, ids)
        case .moveTeam(let ids):
            return ws.moveTargets(for: ids).map { team in
                Item(id: "move-\(team.id)", title: team.name, subtitle: team.key, icon: icon("square.stack.3d.up")) { app.moveToTeam(ids, team.id); return true }
            }
        case .workspaces:
            return app.switcherItems(query).map { a in
                Item(id: "workspace-\(a.id)", title: a.title, subtitle: a.active ? "Open · \(a.subtitle)" : a.subtitle, icon: icon(a.id == "add" ? "plus" : a.active ? "checkmark" : "building.2")) { a.run(); return true }
            }
        case .openView:
            return app.viewPickerItems(query).map { v in
                Item(id: "view-\(v.id)", title: v.name, subtitle: ws.scopeName(v), icon: icon("square.stack.3d.down.right")) { app.go(.view(v.id)); return true }
            }
        case .openIssue:
            // Quick switcher: recently viewed issues, then the key or title words as typed (Workspace+Search.swift).
            return ws.switcherIssues(query, limit: 50).map { issue in
                Item(id: "issue-\(issue.id)", title: issue.title, subtitle: ws.identifier(issue),
                     icon: AnyView(StatusIcon(state: ws.states[issue.stateId], size: 13).frame(width: 16))) { app.open(issue.id); return true }
            }
        case .scope: return []
        case .newIssueTeam:
            return ws.sortedTeams.map { team in
                Item(id: team.id, title: team.name, subtitle: team.key, icon: icon("square.stack.3d.up")) { app.startNewIssue(teamId: team.id); return true }
            }
        }
    }

    /// The scope the menu is narrowed to, and what is typed after it.
    private var scoped: (PaletteScope, String)? {
        if case .scope(let s) = mode { return (s, query.trimmingCharacters(in: .whitespaces)) }
        if case .commands = mode { return PaletteScope.parse(query) }
        return nil
    }

    private var items: [Item] {
        let q = query.trimmingCharacters(in: .whitespaces).lowercased()
        let all = allItems
        guard !q.isEmpty else { return all }
        if case .openIssue = mode { return all }
        if case .openView = mode { return all }
        if case .workspaces = mode { return all }
        if scoped != nil { return all }
        // Rank: a word starting with the query, then the query anywhere, then a fuzzy match.
        // Issue search results (commands mode) keep their own ranking after the commands.
        func rank(_ item: Item) -> Int? {
            let t = item.title.lowercased()
            if t.hasPrefix(q) || t.contains(" " + q) { return 0 }
            if let sub = item.subtitle?.lowercased(), sub.hasPrefix(q) { return 0 }
            if t.contains(q) { return 1 }
            if Fuzzy.matches(q, t) { return 2 }
            return nil
        }
        var ranked: [(Int, Int, Item)] = []
        for (i, item) in all.enumerated() {
            if case .commands = mode, item.id.hasPrefix("issue-") || item.id.hasPrefix("agent-chat-") { ranked.append((3, i, item)); continue }
            if let r = rank(item) { ranked.append((r, i, item)) }
        }
        // An exact issue key ("TNG-12", "tng12") puts that issue first, so Enter opens it.
        if case .commands = mode, let exact = ws.issue(forKey: q), let i = ranked.firstIndex(where: { $0.2.id == "issue-\(exact.id)" }) {
            ranked[i].0 = -1
        }
        return ranked.sorted { ($0.0, $0.1) < ($1.0, $1.1) }.map(\.2)
    }

    /// What the open menu lists, for automation checks (titles, in order).
    @MainActor static var shownTitles: [String] = []

    var body: some View {
        #if os(macOS)
        if let property = mode.property {
            let list = items
            let _ = { Self.shownTitles = list.map(\.title) }()
            IssuePickerList(property: property, placeholder: placeholder, items: list, query: $query)
        } else {
            commandBody
        }
        #else
        commandBody
        #endif
    }

    @ViewBuilder private var commandBody: some View {
        let list = items
        let _ = { Self.shownTitles = list.map(\.title) }()
        VStack(spacing: 0) {
            if let contextLine {
                Text(contextLine)
                    .font(.inter(12, .medium)).foregroundStyle(Color.cText2).lineLimit(1)
                    .padding(.horizontal, 10).padding(.vertical, 4)
                    .background(Color.cKeycapFill, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cKeycapBorder, lineWidth: 1))
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 16).padding(.top, 14)
            }
            TextField(placeholder, text: $query)
                .textFieldStyle(.plain)
                .font(.inter(16))
                .foregroundStyle(Color.cText)
                .focused($focused)
                .padding(.horizontal, 20).padding(.vertical, 16)
                .onSubmit { activate(list) }
                #if os(macOS)
                .onKeyPress(.downArrow) { move(1, list.count); return .handled }
                .onKeyPress(.upArrow) { move(-1, list.count); return .handled }
                .onKeyPress(.escape) { app.palette = nil; return .handled }
                .onKeyPress(characters: .decimalDigits, phases: .down) { press in
                    guard query.isEmpty, let first = list.first(where: { $0.shortcut == press.characters }) else { return .ignored }
                    if first.run() { app.palette = nil }
                    return .handled
                }
                #endif
            Divider().overlay(Color.cBorder)
            ScrollViewReader { proxy in
                ScrollView {
                    LazyVStack(spacing: 0) {
                        ForEach(Array(list.enumerated()), id: \.element.id) { index, item in
                            row(item, active: index == highlighted)
                                .id(item.id)
                                .onTapGesture { highlighted = index; activate(list) }
                                .onHover { if $0 { highlighted = index } }
                        }
                    }
                    .padding(6)
                }
                .frame(height: min(CGFloat(list.count) * 38 + 12, compact ? 560 : 380))
                .onChange(of: highlighted) { _, new in if list.indices.contains(new) { proxy.scrollTo(list[new].id) } }
            }
            if list.isEmpty {
                Text("No results").font(.inter(13)).foregroundStyle(Color.cText3).padding(.bottom, 18)
            }
        }
        .frame(width: compact ? nil : 620)
        .frame(maxWidth: compact ? .infinity : nil, maxHeight: compact ? .infinity : nil, alignment: .top)
        .background {
            // Shadow on the shape only, never on the text above it.
            if !compact { RoundedRectangle(cornerRadius: 12).fill(Color.cPanelRaised).shadow(color: .black.opacity(0.2), radius: 28, y: 14) }
        }
        .overlay { if !compact { RoundedRectangle(cornerRadius: 12).strokeBorder(Color.cBorderStrong.opacity(0.7), lineWidth: 1) } }
        .onAppear { DispatchQueue.main.async { focused = true } }
        .onChange(of: query) { highlighted = 0 }
        .task(id: query) { if case .commands = mode { await AgentChatModel.shared.searchChats(query, app) } }  // AI-61
        .onChange(of: app.paletteCommand) { _, command in
            guard let command else { return }
            app.paletteCommand = nil
            switch command {
            case .type(let text):
                query = text
            case .move(let delta): move(delta, items.count)
            case .enter:
                activate(items)
            case .pick(let key):
                let k = key.lowercased()
                if let item = items.first(where: { $0.shortcut?.lowercased() == k || $0.title.lowercased() == k }), item.run() {
                    app.palette = nil
                }
            }
        }
        .onChange(of: mode) { query = ""; highlighted = 0; focused = true }
    }

    private func row(_ item: Item, active: Bool) -> some View {
        HStack(spacing: 12) {
            // Status, priority and issue icons are narrower than the 16 pt glyphs: one column for all.
            item.icon.frame(minWidth: 16)
            Text(item.title).font(.inter(13.5)).foregroundStyle(Color.cText).lineLimit(1)
            if let s = item.subtitle { Text(s).font(.inter(12.5)).foregroundStyle(Color.cText3).lineLimit(1) }
            Spacer(minLength: 8)
            if item.checked { Image(systemName: "checkmark").font(.system(size: 12, weight: .semibold)).foregroundStyle(Color.cText2) }
            if let k = item.shortcut {
                // Key caps stay visible on the active row and in dark (round 2): a fill and an edge.
                Text(k).font(.inter(11.5, .medium)).foregroundStyle(Color.cText2)
                    .padding(.horizontal, 4).frame(minWidth: 18, minHeight: 18)
                    .background(Color.cKeycapFill, in: RoundedRectangle(cornerRadius: 4))
                    .overlay(RoundedRectangle(cornerRadius: 4).strokeBorder(Color.cKeycapBorder, lineWidth: 1))
            }
        }
        .padding(.horizontal, 12)
        .frame(height: 38)
        .background(active ? Color.cMenuActive : .clear, in: RoundedRectangle(cornerRadius: 7))
        .contentShape(Rectangle())
    }

    private func move(_ d: Int, _ count: Int) {
        guard count > 0 else { return }
        highlighted = (highlighted + d + count) % count
    }

    private func activate(_ list: [Item]) {
        guard list.indices.contains(highlighted) else { return }
        if list[highlighted].run() { app.palette = nil }
    }
}
