import SwiftUI
import AppKit
import TangentKit

@main
struct TangentMacApp: App {
    @NSApplicationDelegateAdaptor(LinkDelegate.self) private var linkDelegate
    @State private var app: AppModel

    init() {
        // Before AppKit starts: quit from the menu bar with no window open, macOS would bring back
        // exactly that, nothing. A launch always opens a window (BackgroundMode.swift for login).
        UserDefaults.standard.set(true, forKey: "ApplePersistenceIgnoreState")
        let started = CFAbsoluteTimeGetCurrent()
        // Render text like a browser's antialiased mode (no stem darkening), so Inter keeps
        // its designed weight. Scoped to this app's own defaults domain.
        UserDefaults.standard.register(defaults: ["AppleFontSmoothing": 0])
        Typeface.register()
        let model = AppModel()
        // My theme and font size before anything draws (fonts are cached once made).
        AccountRuntime.sync(model.workspace.mySettings)
        DesktopAlerts.shared.attach(model)
        SyncBacklogWatch.shared.start(model)  // Device-local sync alerts in Inbox
        LinkDelegate.model = model
        _app = State(initialValue: model)
        if Perf.enabled { Perf.log("launch: fonts + replica load", since: started) }
    }

    var body: some Scene {
        WindowGroup("Tangent", id: "main") {
            MainWindow()
                .environment(app)
                .frame(minWidth: 900, minHeight: 560)
                .modifier(BackgroundModeHost())
        }
        .windowStyle(.hiddenTitleBar)
        .defaultSize(width: 1320, height: 840)
        .restorationBehavior(.disabled)
        .defaultLaunchBehavior(.presented)
        .commands {
            CommandGroup(replacing: .newItem) {
                Button("New Issue") { app.startNewIssue() }.keyboardShortcut("n", modifiers: [.command])
            }
            CommandMenu("Go") {
                Button("Command Menu…") { app.palette = .commands }.keyboardShortcut("k", modifiers: [.command])
                Button("My Issues") { app.go(.myIssues) }
                Button("Inbox") { app.go(.inbox) }
                Button("Ask Tangent") { KeyMonitor.toggleAgent(app) }.keyboardShortcut("j", modifiers: [.command])
                Divider()
                Button("Toggle Sidebar") { app.sidebarVisible.toggle() }
            }
            CommandGroup(replacing: .appSettings) {
                Button("Settings…") { app.go(.settings(SettingsPage.home(app.workspace.me))) }
                    .keyboardShortcut(",", modifiers: [.command])
            }
            CommandGroup(after: .appSettings) {
                Button("Disconnect from Server") { app.signOut() }
            }
            CommandGroup(after: .appInfo) {
                Button("Check for Updates…") { AppUpdates.shared.checkNow() }  // MOB-06 (AppUpdates.swift)
            }
        }
    }
}

struct MainWindow: View {
    @Environment(AppModel.self) private var app
    @State private var keys = KeyMonitor()

    var body: some View {
        ZStack {
            // The connect-link alert hangs off the backdrop: at the window root it stops the window from opening.
            // So does the favorites folder sheet (FavoriteFolders.swift): the backdrop always exists.
            Color.cWindow.ignoresSafeArea().handlesConnectLinks().modifier(FavoriteFolderPromptHost()).modifier(ExportHost(showsNotice: false)).modifier(DesktopShellHost())
            if app.needsConnection {
                ConnectView()
            } else {
                VStack(spacing: 0) {
                    TopStrip()
                    HStack(spacing: 0) {
                        if app.sidebarVisible {
                            AppSidebar().frame(width: app.panes.navigation)
                                .overlay(alignment: .trailing) {
                                    PaneGrip(pane: .navigation, panes: app.panes).frame(width: 8).offset(x: 3)
                                }
                                .zIndex(2)
                                .transition(.move(edge: .leading).combined(with: .opacity))
                        }
                        // The shadow belongs to the panel's shape only. Applied to the whole view it would
                        // shadow every glyph inside and make all text look soft.
                        ContentPanel()
                            .background {
                                RoundedRectangle(cornerRadius: Tokens.panelRadius).fill(Color.cPanel)
                                    .shadow(color: .black.opacity(0.05), radius: 1, y: 0.5)
                            }
                            .overlay(RoundedRectangle(cornerRadius: Tokens.panelRadius).strokeBorder(Color.cSeparator, lineWidth: Tokens.hairline))
                            .padding(.leading, app.sidebarVisible ? 0 : Tokens.panelInset)
                            .padding(.trailing, Tokens.panelInset)
                            .modifier(CustomerRequestSheetHost())  // ⌃R and "Add request" (CustomerViews.swift)
                    }
                    if MemberRules.seesWorkspaceWide(app.workspace.me) { AgentBar() }
                    else { Color.clear.frame(height: Tokens.panelInset) }
                }
                .ignoresSafeArea()
                .background(TrafficLights())
                .onChange(of: app.accounts.activeId, initial: true) { _, id in app.panes.load(id) }
            }
            if let dialog = TriageUI.shared.dialog, app.palette == nil, app.newIssue == nil {
                Color.cScrim.ignoresSafeArea().onTapGesture { TriageUI.shared.dialog = nil }
                VStack { TriageCommentDialog(dialog: dialog).id(dialog.id); Spacer() }.padding(.top, 140)
            }
            if let id = LifecycleUI.shared.versionsIssueId, app.palette == nil, app.newIssue == nil {
                Color.cScrim.ignoresSafeArea().onTapGesture { LifecycleUI.shared.versionsIssueId = nil }
                VStack { DescriptionHistoryDialog(issueId: id).id(id); Spacer() }.padding(.top, 90)
            }
            if let r = LifecycleUI.shared.recurring, app.palette == nil, app.newIssue == nil {
                Color.cScrim.ignoresSafeArea().onTapGesture { LifecycleUI.shared.recurring = nil }
                VStack { RecurringDialogView(draft: r).id(r.id); Spacer() }.padding(.top, 120)
            }
            if !app.needsConnection {
                VStack { Spacer(); UndoToast().padding(.bottom, 52) }.allowsHitTesting(LifecycleUI.shared.toast != nil)
                VStack { Spacer(); ExportNotice().padding(.bottom, 28) }.allowsHitTesting(false)  // ExportViews.swift
            }
            if (app.palette != nil && app.palette?.property == nil) || app.newIssue != nil {
                Color.cScrim.ignoresSafeArea()
                    .onTapGesture { app.palette = nil; app.newIssue = nil }
                VStack {
                    if let mode = app.palette, mode.property == nil { CommandPalette(mode: mode) }
                    else if app.newIssue != nil { NewIssueView().padding(.horizontal, 40) }
                    Spacer()
                }
                .padding(.top, 110)
            }
            // "?" and ⌘/: the shortcut reference; a new member's welcome (KeyboardNav.swift).
            // ⌘J: the agent (AgentPanel.swift), in the bottom right corner or over the content at full size.
            if AgentChatModel.shared.open, !app.needsConnection { AgentPanelLayer() }
            if KeyboardUI.shared.helpOpen, app.palette == nil, app.newIssue == nil {
                Color.cScrim.ignoresSafeArea().onTapGesture { KeyboardUI.shared.helpOpen = false }
                HStack { Spacer(); ShortcutHelpPanel().padding(.top, 58).padding(.bottom, 48).padding(.trailing, 20) }
            }
            if let w = KeyboardUI.shared.welcome, app.palette == nil, app.newIssue == nil, !KeyboardUI.shared.helpOpen {
                VStack { Spacer(); HStack { Spacer(); WelcomeCard(welcome: w).padding(.trailing, 24).padding(.bottom, 52) } }
            }
            if let mode = app.palette, let property = mode.property {
                if case .dueDate(let ids) = mode, app.customDueDate {
                    IssueDateDialog(ids: ids).ignoresSafeArea()
                } else {
                    CommandPalette(mode: mode).id(property.rawValue).ignoresSafeArea()
                }
            }
        }
        #if DEBUG
        .overlay(alignment: .topLeading) { R7GalleryHost() }  // `r7 gallery` (Automation+LookRound7.swift)
        #endif
        .overlay { RecentlyViewedOverlay().ignoresSafeArea() }  // RecentlyViewed.swift
        .modifier(InAppPanelsHost())  // menus, pickers and popovers (DesktopContextMenu.swift, PanelPopover.swift)
        .font(.inter(13))
        .accountPreferences(fallbackScheme: Self.forcedScheme)  // theme, font size, week start, home (AccountRuntime.swift)
        .onAppear {
            keys.install(app)
            #if DEBUG
            Automation.start(app)
            #endif
        }
        .task(id: "\(app.needsConnection)|\(app.workspace.meId ?? "")") { if !app.needsConnection, app.workspace.meId != nil { await app.loadHome() } }
        .onChange(of: app.palette) { _, mode in if mode != nil { NSApp.keyWindow?.makeFirstResponder(nil) } }
        .onChange(of: app.newIssue == nil) { _, closed in if !closed { NSApp.keyWindow?.makeFirstResponder(nil) } }
    }
}

extension MainWindow {
    /// `TANGENT_APPEARANCE=dark|light` pins the appearance (screenshots and tests); otherwise the system decides.
    static let forcedScheme: ColorScheme? = switch ProcessInfo.processInfo.environment["TANGENT_APPEARANCE"] {
    case "dark": .dark
    case "light": .light
    default: nil
    }
}

/// Single-key shortcuts, active whenever no text field has focus.
@MainActor
final class KeyMonitor {
    /// One pair for the app's life: every window shares it, and windows come and go.
    private static var token: Any?
    private static var upToken: Any?

    func install(_ app: AppModel) {
        guard Self.token == nil else { return }
        Self.token = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { event in
            Self.handle(event, app) ? nil : event
        }
        Self.upToken = NSEvent.addLocalMonitorForEvents(matching: .keyUp) { event in BoardKeys.keyUp(event, app); return event }
    }

    private static func handle(_ event: NSEvent, _ app: AppModel) -> Bool {
        // A held Space repeats; the peek it opened stays until the key comes up.
        if event.isARepeat, event.keyCode == 49, app.boardUI.peekOpen { return true }
        return handle(key: event.charactersIgnoringModifiers?.lowercased() ?? "", keyCode: event.keyCode,
               modifiers: event.modifierFlags, app)
    }

    /// The shortcut handler proper, without an `NSEvent`, so the debug automation channel
    /// drives exactly the same code path as the keyboard.

    static func handle(key: String, keyCode: UInt16, modifiers: NSEvent.ModifierFlags, _ app: AppModel) -> Bool {
        if RecentlyViewedUI.shared.open, RecentlyViewedUI.shared.key(keyCode, app) { return true }
        if let menu = DesktopContextMenu.active { return menu.key(key, code: keyCode, modifiers: modifiers) }
        if keyCode == 53, (NSApp.keyWindow?.firstResponder as? NSTextView)?.hasMarkedText() != true, PanelPopover.closeFront() { return true }
        let mods = modifiers.intersection([.command, .control, .option])
        if app.palette?.property != nil {
            let editor = NSApp.keyWindow?.firstResponder as? NSTextView
            guard editor?.hasMarkedText() != true else { return false }
            if keyCode == 53 { app.palette = nil; return true }
            if mods.isEmpty, !modifiers.contains(.shift), !app.customDueDate {
                switch keyCode {
                case 125: app.paletteCommand = .move(1); return true
                case 126: app.paletteCommand = .move(-1); return true
                case 36, 76: app.paletteCommand = .enter; return true
                default: break
                }
            }
            return false
        }
        let typing = NSApp.keyWindow?.firstResponder is NSTextView
        let markdown = NSApp.keyWindow?.firstResponder as? MarkdownNSTextView
        // The pull request view covers the page: the hidden list's and issue's shortcuts must
        // not act under it (PROverlayKeys in TangentKit decides).
        // ⌘B, ⌘P and ⇧⌘E in the pull request's diff (DiffViewerViews.swift, REV-17 / REV-37).
        if PRDetailUI.shared.ref != nil, !typing, app.palette == nil,
           let cmd = DiffKeys.command(key: key, command: mods.contains(.command), shift: modifiers.contains(.shift), option: mods.contains(.option), control: mods.contains(.control)),
           DiffViewerUI.shared.run(cmd, app) { return true }
        if PRDetailUI.shared.ref != nil {
            switch PROverlayKeys.route(key: key, keyCode: keyCode, command: mods.contains(.command), shift: modifiers.contains(.shift),
                                       option: mods.contains(.option), control: mods.contains(.control), typing: typing) {
            case .passToSystem: return false
            case .swallow: return true
            case .handle: break
            }
        }
        // The second key of a G, O or M sequence wins over every page's own keys (KeyboardNav.swift).
        let kb = KeyboardUI.shared
        if mods.isEmpty, !typing, app.palette == nil, app.newIssue == nil, kb.parser.waiting(at: Date()) {
            if case .action(let a) = kb.parser.feed(key) { app.runChord(a) }
            return true
        }
        // Peek, find in view, keyboard reordering and board navigation (BoardKeys.swift).
        if let r = BoardKeys.handle(key: key, keyCode: keyCode, modifiers: modifiers, typing: typing, slashOpen: markdown?.controller?.slash != nil, app) { return r }

        if keyCode == 53 { // Esc
            if case .document(let id) = app.destination, DocumentsUI.shared.sharing == id {
                DocumentsUI.shared.sharing = nil
                return true
            }
            if let c = markdown?.controller, c.slash != nil { c.closeSlash(); return true }
            // The agent composer's `/` skills menu closes first, keeping the text (AI-10).
            if typing, AgentChatModel.shared.open, AgentChatModel.shared.state.slashKey(.escape) == .handled { return true }
            if AgentChatModel.shared.open, AgentChatModel.shared.menu != nil { AgentChatModel.shared.menu = nil; return true }
            if TriageUI.shared.dialog != nil { TriageUI.shared.dialog = nil; return true }
            if LifecycleUI.shared.versionsIssueId != nil { LifecycleUI.shared.versionsIssueId = nil; return true }
            if LifecycleUI.shared.recurring != nil { LifecycleUI.shared.recurring = nil; return true }
            if kb.helpOpen, app.palette == nil { kb.helpOpen = false; return true }
            if AgentChatModel.shared.open, !typing, app.palette == nil { AgentChatModel.shared.close(); return true }
            if app.palette != nil { app.palette = nil; return true }
            if app.newIssue != nil { app.newIssue = nil; return true }
            if typing { NSApp.keyWindow?.makeFirstResponder(nil); return true }
            if PRDetailUI.shared.ref != nil { PRDetailUI.shared.close(); return true }
            if app.openIssueId != nil { app.closeIssue(); return true }
            if !app.selection.isEmpty { app.clearSelection(); return true }
            if !TimelineInteraction.shared.selectedMilestones.isEmpty { TimelineInteraction.shared.selectedMilestones = []; return true }
            if InsightsUI.shared.open, InsightsUI.shared.fullScreen { InsightsUI.shared.fullScreen = false; return true }
            if InsightsUI.shared.activePick(app) != nil { InsightsUI.shared.clearPick(); return true }
            return false
        }
        // ⌃R: add a customer request to the open issue, project or customer (CustomerViews.swift).
        if mods == .control, key == "r", !typing, app.palette == nil, app.newIssue == nil, app.startCustomerRequest() { return true }
        // ⌘J: the agent chat; with text selected anywhere, the selection goes along as context (AI-62).
        if mods == .command, key == "j", app.newIssue == nil { toggleAgent(app); return true }
        // The Markdown editor owns ⌘K (link) and the formatting shortcuts while it has focus.
        if markdown != nil, mods == .command, ["k", "b", "i", "e", "x"].contains(key) { return false }
        if mods == .command, key == "k" { app.palette = app.palette == nil ? .commands : nil; return true }
        // ⌘/: the full shortcut reference.
        if mods == .command, key == "/", !typing, app.newIssue == nil { app.palette = nil; kb.toggleHelp(shortcutsOnly: true); return true }
        let shift = modifiers.contains(.shift)
        // ⇧⌘. copies the branch name (GIT-07); with ⌥ held too it leaves the status alone (GIT-30).
        if mods == .command || mods == [.command, .option], shift, key == "." || key == ">", !typing { return app.copyBranchName(skipStart: mods.contains(.option)) != nil }
        if mods == .command, !shift, key == ".", !typing { return app.copyIdentifier() != nil }
        // ⌘⌥.: open the issue in the last coding tool used (ISS-39, AIAgentsViews.swift).
        if mods == [.command, .option], !shift, key == "." || key == "≥", !typing, app.palette == nil, app.targetIssueIds.count == 1 { app.openLastCodingTool(); return true }
        // ⌥⌘C: the selected or open issues, or the open page, as Markdown; ⌘P prints the issue (ExportViews.swift).
        if mods == [.command, .option], key == "c" || key == "ç", !typing, app.palette == nil { return ExportUI.shared.copyMarkdown(app) != nil }
        if mods == .command, !shift, key == "p", !typing, app.palette == nil, app.newIssue == nil, let id = app.printIssueId {
            IssuePrinter.print(app, id); return true
        }
        // ⇧⌘I: Insights on a custom view, a team's issues, a project's issues or a cycle (InsightsPanel.swift).
        if mods == .command, shift, key == "i", !typing, app.palette == nil, app.newIssue == nil, InsightsUI.supports(app) {
            InsightsUI.shared.toggle(app); return true
        }
        if mods == .command, !shift, key == "i", !typing, app.openIssueId == nil, app.palette == nil, case .cycle = app.destination {
            CycleUI.shared.sidebar.toggle(); return true
        }
        if mods == .command, !shift, key == "i", !typing, app.openIssueId == nil, app.palette == nil, case .view = app.destination {
            app.viewSummaryOpen.toggle(); return true
        }
        if mods == .command, !shift, key == "i", !typing, app.openIssueId == nil, app.palette == nil, ProjectSummaryUI.supports(app) {
            ProjectSummaryUI.shared.open.toggle(); return true
        }
        if mods == .command, !shift, key == "i", !typing, app.openIssueId == nil, app.palette == nil, case .project = app.destination, app.projectTab != .updates {
            ProjectPageUI.shared.sidebar.toggle(); return true
        }
        if mods == .command, !shift, key == "i", !typing, app.openIssueId == nil, app.palette == nil, case .initiative = app.destination, InitiativeUI.shared.tab == .overview {
            ProjectPageUI.shared.sidebar.toggle(); return true
        }
        if mods == .command, shift, !typing, app.palette == nil, app.newIssue == nil {
            let targets = app.editableIssueIds
            // Parent, sub-issue and team moves aren't offered on issues shared with me (TEAM-17).
            let owns = IssueSharingRules.mayRestructure(app.workspace, targets)
            if key == "p", owns { app.palette = .parent(targets); return true }
            if key == "o", targets.count == 1, owns { app.startSubIssue(of: targets[0]); return true }
            if key == "m", owns { app.palette = .moveTeam(targets); return true }
        }
        // ⌘Z outside text fields: app-wide undo of deletes, moves, archives and edits. With
        // nothing to undo the key passes on to the Edit menu.
        // ⌘⌫ on the Projects timeline: delete the selected milestones (PROJ-45).
        if mods == .command, keyCode == 51, !typing, app.palette == nil, app.newIssue == nil, app.deleteSelectedMilestones() { return true }
        // Closed tabs come back too, when closing them was the last undoable thing (MOB-26).
        if mods == .command, !shift, key == "z", !typing, app.palette == nil, app.newIssue == nil, !LifecycleUI.shared.isDialogOpen {
            return app.undoOrReopenTabs()
        }
        // ⇧⌘T: reopen closed tabs, outside text fields and only when one can reopen (else the key passes on).
        if mods == .command, shift, key == "t", app.palette == nil, app.newIssue == nil {
            guard TabKeys.reopenHandles(typing: typing, canReopen: app.canReopenTabs) else { return false }
            app.reopenClosedTabs(); return true
        }
        if mods == .command, app.palette == nil, app.newIssue == nil, !typing {
            switch key {
            case "b" where app.destination.isList && app.openIssueId == nil:
                app.setLayout(app.display.layout == .board ? .list : .board); return true
            case "a" where app.destination.isList && app.openIssueId == nil:
                app.selectAll(); return true
            default: break
            }
        }
        if mods == .command, app.palette == nil, app.newIssue == nil {
            switch key {
            case "t": app.newTab(); return true
            case "w" where app.tabs.count > 1: app.closeTab(app.activeTab); return true
            case "[": app.goBack(); return true
            case "]": app.goForward(); return true
            case "1", "2", "3", "4", "5", "6", "7", "8", "9":
                let i = Int(key)! - 1
                if app.tabs.indices.contains(i) { app.selectTab(i); return true }
            default: break
            }
        }
        if mods == .option, !typing, app.palette == nil, app.newIssue == nil, !app.needsConnection {
            if key == "f", app.favoriteHere != nil { app.toggleFavoriteHere(); return true }
            if key == "c" { app.palette = .scope(.templates); return true }
        }
        if let handled = InboxKeys.handle(key: key, keyCode: keyCode, modifiers: modifiers, typing: typing, app) { return handled }
        guard mods.isEmpty, !typing, app.palette == nil, app.newIssue == nil, TriageUI.shared.dialog == nil, !app.needsConnection else { return false }
        let targets = app.editableIssueIds
        let onList = app.destination.isList && app.openIssueId == nil
        // "?": help. G, O and M start two-key sequences (G I inbox, O P projects, M B blocked
        // by…); the registry in TangentKit's Shortcuts.swift lists them all.
        if key == "?" { kb.toggleHelp(); return true }
        if key == "[" && !shift {
            withAnimation(.easeOut(duration: 0.15)) { app.sidebarVisible.toggle() }
            return true
        }
        if !shift, case .pending = kb.parser.feed(key, allowedPrefixes: targets.count == 1 ? ["g", "o", "m", "w"] : ["g", "o"]) { return true }
        if shift {
            switch (key, keyCode) {
            case (_, 125): if onList { app.extendSelection(1); return true }
            case (_, 126): if onList { app.extendSelection(-1); return true }
            case ("v", _) where onList: app.displayPanelOpen.toggle(); return true
            case ("p", _) where !targets.isEmpty: app.palette = .project(targets); return true
            case ("c", _) where !targets.isEmpty: app.palette = .cycle(targets); return true
            case ("d", _) where !targets.isEmpty: app.palette = .dueDate(targets); return true
            case ("m", _) where !targets.isEmpty: app.palette = .milestone(targets); return true
            case ("s", _) where !targets.isEmpty: app.toggleSubscription(targets); return true
            default: break
            }
            return false
        }
        // Triage actions on issues in triage: 1 accept, 2 decline, 3 duplicate, H snooze.
        let triage = app.triageTargets
        if !triage.isEmpty, triage.count == targets.count {
            switch key {
            case "1": if app.acceptTriage(triage) != nil { TriageUI.shared.open(.accept, triage) }; return true
            case "2": TriageUI.shared.open(.decline, triage); return true
            case "3" where triage.count == 1: app.palette = .mergeInto(triage); return true
            case "h": app.palette = .snooze(triage); return true
            default: break
            }
        }
        switch key {
        case "c": app.startNewIssue(); return true
        case "j": move(app, 1); return true
        case "k": move(app, -1); return true
        case "s" where !targets.isEmpty: app.palette = .status(targets); return true
        case "p" where !targets.isEmpty: app.palette = .priority(targets); return true
        case "a" where !targets.isEmpty: app.palette = .assignee(targets); return true
        case "l" where !targets.isEmpty: app.palette = .labels(targets); return true
        case "e" where !targets.isEmpty: app.palette = .estimate(targets); return true
        case "i" where !targets.isEmpty: app.workspace.setAssignee(targets, app.workspace.meId); return true
        case "x":
            guard let f = app.focusedIssueId, app.openIssueId == nil else { return false }
            app.select(f, extend: false, toggle: true)
            return true
        case "f" where onList: app.filterPanelOpen.toggle(); return true
        // T on the initiatives overview: the tree on or off (INIT-21, InitiativeTreeViews.swift).
        case "t" where app.destination == .initiatives && app.openIssueId == nil && !InitiativeViewUI.shared.isArranging:
            app.toggleInitiativeTree(); return true
        case "/": app.go(.search); return true
        default: break
        }
        switch keyCode {
        case 125: move(app, 1); return true        // down
        case 126: move(app, -1); return true       // up
        case 36, 76:                                // return
            if app.openIssueId == nil, let f = app.focusedIssueId { app.open(f); return true }
        default: break
        }
        return false
    }


    /// Open or close the agent chat. Text selected in a text view (an editor, a comment, the
    /// composer of another chat) is sent along as context; the chat's own composer is not.
    static func toggleAgent(_ app: AppModel) {
        var selected: String?
        // The key window, or (driven in the background) the visible window holding a text view.
        let window = NSApp.keyWindow ?? NSApp.windows.first { $0.isVisible && $0.firstResponder is NSTextView }
        if let tv = window?.firstResponder as? NSTextView, tv.selectedRange().length > 0, !(tv.isFieldEditor && AgentChatModel.shared.open) {
            selected = (tv.string as NSString).substring(with: tv.selectedRange())
        }
        withAnimation(.easeOut(duration: 0.16)) { AgentChatModel.shared.toggle(app, selection: selected) }
    }

    private static func move(_ app: AppModel, _ delta: Int) {
        let started = Perf.enabled ? CFAbsoluteTimeGetCurrent() : 0
        defer { if Perf.enabled { Perf.log("j/k move (model)", since: started) } }
        let ids = app.visibleIssueIds
        guard !ids.isEmpty else { return }
        let current = app.openIssueId ?? app.focusedIssueId
        let index = current.flatMap { ids.firstIndex(of: $0) }.map { min(max($0 + delta, 0), ids.count - 1) } ?? 0
        if app.openIssueId != nil { app.open(ids[index]) } else { app.focusedIssueId = ids[index] }
    }
}
