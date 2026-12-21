import SwiftUI
import TangentKit

// Automations on the Mac: the list (sidebar entry and team tab, AUTO-02), the manual editor
// (AUTO-06) and run history with follow-up questions (AUTO-26). State lives in
// `AutomationsUI` (Shared/AutomationSettings.swift); automation verbs in
// Automation+Automations.swift call the same methods.

// MARK: - List

struct AutomationsPage: View {
    @Environment(AppModel.self) private var app
    let teamId: String?

    var body: some View {
        let ui = AutomationsUI.shared
        let ws = app.workspace
        let places = AutomationRules.places(ws, settings: ui.settings, permissions: app.memberAdmin.permissions)
            .filter { teamId == nil || $0.teamId == teamId }
        let list = AutomationRules.list(ws, team: teamId, tab: ui.tab)
        VStack(spacing: 0) {
            PageBar(tabs: true) {
                ForEach(AutomationsTab.allCases, id: \.self) { tab in
                    Pill(label: tab.title, on: ui.tab == tab) { ui.tab = tab }
                }
            } trailing: {
                NewAutomationButton(places: places)
            }
            if let e = ui.error ?? ws.lastError { AutomationBanner(text: e, error: true) }
            if let place = AutomationAuthoringUI.shared.chooserPlace, teamId == nil || place.teamId == teamId {
                AutomationChooser(place: place)  // AutomationAuthoringViews.swift (AUTO-04, AUTO-05, AUTO-08)
            } else if !ui.settings.enabled && ui.loaded {
                PageEmpty(glyph: "zap", title: "Automations are off",
                          detail: ui.settings.canManageSettings ? "Turn them on in Settings › Automations." : "An admin can turn them on in Settings › Automations.",
                          art: .glyph("zap"), actionTitle: ui.settings.canManageSettings ? "Open settings" : nil) { app.go(.settings(.automations)) }
            } else if list.isEmpty {
                PageEmpty(glyph: "zap", title: emptyTitle(ui.tab),
                          detail: ui.tab == .deleted ? "Deleted automations stay here for \(AutomationRules.purgeDays) days and can be restored."
                              : "Automations run the agent for you: on a schedule, when issues or projects change, when issues land in triage, on a webhook or on pull request activity.",
                          art: .glyph("zap"), actionTitle: ui.tab == .active && !places.isEmpty ? "New automation" : nil) {
                    if let p = places.first { Task { await AutomationAuthoringUI.shared.openChooser(app, place: p) } }
                }
            } else {
                ScrollView {
                    LazyVStack(spacing: 0) {
                        ForEach(list) { a in AutomationRow(automation: a, showPlace: teamId == nil) }
                    }
                }
            }
        }
        .task { await ui.load(app) }
    }

    private func emptyTitle(_ tab: AutomationsTab) -> String {
        switch tab {
        case .active: "No automations yet"
        case .drafts: "No drafts"
        case .deleted: "Nothing recently deleted"
        }
    }
}

/// "New automation": straight into a new draft when there is one place for it, else a menu of
/// the workspace and the teams I may add automations to.
struct NewAutomationButton: View {
    @Environment(AppModel.self) private var app
    let places: [AutomationPlace]

    var body: some View {
        let ui = AutomationsUI.shared
        let authoring = AutomationAuthoringUI.shared
        let _ = ui
        if places.count == 1, let p = places.first {
            BarButton(title: "New automation", glyph: "plus") { Task { await authoring.openChooser(app, place: p) } }
        } else if !places.isEmpty {
            Menu {
                Section("Where should it live?") {
                    ForEach(places) { p in Button(p.title) { Task { await authoring.openChooser(app, place: p) } } }
                }
            } label: {
                HStack(spacing: 6) {
                    Glyph(name: "plus", size: 14)
                    Text("New automation").font(.inter(13, .medium))
                }
                // Outlined, like every create button in a bar (round 2).
                .foregroundStyle(Color.cText2).padding(.horizontal, 10).frame(height: 28)
                .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 7))
                .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
            }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        }
    }
}

struct AutomationBanner: View {
    let text: String
    var error = false
    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: error ? "exclamationmark.circle" : "info.circle").font(.system(size: 12)).foregroundStyle(error ? Color.red : Color.cText3)
            Text(text).font(.inter(12.5)).foregroundStyle(error ? Color.red : Color.cText2).fixedSize(horizontal: false, vertical: true)
            Spacer()
        }
        .padding(.horizontal, Tokens.pageEdge).padding(.vertical, 8)
        .background(Color.cGroupHeader)
    }
}

struct AutomationStatusPill: View {
    let automation: AutomationRecord
    var body: some View {
        let (fg, bg): (Color, Color) = switch automation.status {
        case "On": (Color(hexString: "#2F9E5B"), Color(hexString: "#2F9E5B").opacity(0.12))
        case "Paused": (Color(hexString: "#C27A1A"), Color(hexString: "#C27A1A").opacity(0.14))
        default: (Color.cText2, Color.cPanelRaised)
        }
        Text(automation.status).font(.inter(11.5, .medium)).foregroundStyle(fg)
            .padding(.horizontal, 7).frame(height: 20)
            .background(bg, in: Capsule())
            .overlay(Capsule().strokeBorder(Color.cBorder.opacity(automation.status == "On" || automation.status == "Paused" ? 0 : 1), lineWidth: 1))
    }
}

struct AutomationRow: View {
    @Environment(AppModel.self) private var app
    let automation: AutomationRecord
    var showPlace = true

    var body: some View {
        let ws = app.workspace
        let a = automation
        PageRow(action: { app.go(.automation(a.id)) }) {
            Glyph(name: a.trigger.kind?.glyph ?? "zap", size: 15).foregroundStyle(a.status == "On" ? Color.cAccent : Color.cText3)
                .frame(width: 18)
            VStack(alignment: .leading, spacing: 2) {
                Text(a.name).font(.inter(13.5, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                Text(a.description.isEmpty ? a.trigger.summary : "\(a.trigger.summary) · \(a.description)")
                    .font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
            }
            Spacer(minLength: 12)
            if showPlace {
                if let t = a.teamId.flatMap({ ws.teams[$0] }) {
                    HStack(spacing: 5) { TeamIcon(team: t, size: 14); Text(t.name).font(.inter(12)).foregroundStyle(Color.cText2) }
                } else {
                    Text("Workspace").font(.inter(12)).foregroundStyle(Color.cText3)
                }
            }
            Text(lastLine(a)).font(.inter(12)).foregroundStyle(Color.cText3).frame(width: 110, alignment: .trailing)
            AutomationStatusPill(automation: a).frame(width: 64, alignment: .trailing)
            Avatar(user: a.ownerId.flatMap { ws.users[$0] }, size: 18)
        }
        .contextMenu { AutomationMenuItems(automation: a) }
    }

    private func lastLine(_ a: AutomationRecord) -> String {
        if let d = a.deletedAt { return "Deleted \(DateText.relative(d))" }
        if let next = a.nextRunAt, a.enabled, !a.draft { return "Next \(DateText.relative(next))" }
        if let last = a.lastRunAt { return "Ran \(DateText.relative(last))" }
        return "Never run"
    }
}

/// The list's context menu (and the editor's "…" menu): open, run, dry run, switch, delete.
struct AutomationMenuItems: View {
    @Environment(AppModel.self) private var app
    let automation: AutomationRecord

    var body: some View {
        let ws = app.workspace
        let ui = AutomationsUI.shared
        let a = automation
        let may = AutomationRules.mayManage(ws, team: a.teamId, permissions: app.memberAdmin.permissions)
        Button("Open") { app.go(.automation(a.id)) }
        if a.deletedAt != nil {
            Button("Restore") { ws.restoreAutomation(a.id) }.disabled(!may)
        } else {
            Divider()
            if !a.draft {
                Button("Run now") { Task { _ = await ui.run(app, a.id, dry: false) } }
                    .disabled(!may || !a.enabled || !a.trigger.runsOnDemand || a.trigger.targetKind != nil)
                Button(a.enabled ? "Turn off" : "Turn on") { ws.setAutomationEnabled(a.id, !a.enabled) }.disabled(!may)
            }
            Button("Dry run") { app.go(.automation(a.id)); Task { _ = await ui.run(app, a.id, dry: true) } }.disabled(!may)
            Divider()
            AutomationAuthoringMenuItems(automation: a, may: may)  // Duplicate, Save as template, Move (AutomationAuthoringViews.swift)
            Divider()
            Button("Delete", role: .destructive) { ws.deleteAutomation(a.id) }.disabled(!may)
        }
    }
}

// MARK: - One automation

struct AutomationPage: View {
    @Environment(AppModel.self) private var app
    let automationId: String

    var body: some View {
        let ui = AutomationsUI.shared
        let ws = app.workspace
        if let a = ws.automation(automationId) {
            // Who can edit (AUTO-34): managing automations here, and this automation's own setting.
            let may = AutomationAccessRules.mayEdit(ws, automation: a, permissions: app.memberAdmin.permissions)
            VStack(spacing: 0) {
                PageBar(tabs: true) {
                    ForEach(AutomationPageTab.allCases, id: \.self) { t in
                        Pill(label: t.title, on: ui.pageTab == t) { ui.pageTab = t }
                    }
                    AutomationStatusPill(automation: a).padding(.leading, 6)
                } trailing: {
                    AutomationActions(automation: a, may: may)
                }
                if let d = a.deletedAt {
                    AutomationBanner(text: "Deleted \(DateText.relative(d)). It stops running and is removed for good after \(AutomationRules.purgeDays) days. Restore it from the menu.")
                } else if a.pausedReason != nil {
                    AutomationBanner(text: "Paused: its AI spend limit is reached\(a.pausedUntil.map { " until \(DateText.short($0))" } ?? ""). Runs wait and go once the limit allows.", error: true)
                }
                if a.deletedAt == nil, let moved = AutomationOwnership.transferNote(ws, automation: a, relative: DateText.relative) { AutomationBanner(text: moved) }
                if a.deletedAt == nil, AutomationRules.mayManage(ws, team: a.teamId, permissions: app.memberAdmin.permissions),
                   let why = AutomationAccessRules.editRefusal(ws, automation: a) { AutomationBanner(text: "\(why) You can still see its runs.") }
                if let e = ui.error ?? ws.lastError ?? AutomationAuthoringUI.shared.error { AutomationBanner(text: e, error: true) }
                else if let n = ui.noticeText(ws, a) { AutomationBanner(text: n) }
                AutomationAuthoringBanners(automation: a)  // trigger note, Save as template form (AutomationAuthoringViews.swift)
                HStack(spacing: 0) {
                    switch ui.pageTab {
                    case .editor: AutomationEditor(automation: a, editable: may && a.deletedAt == nil)
                    case .history: AutomationHistory(automation: a, may: may)
                    }
                    if AutomationAuthoringUI.shared.showsVersions(of: a.id) { AutomationVersionsPanel(automation: a, editable: may && a.deletedAt == nil) }
                }
            }
            .onAppear { ui.edit(a.id, ws) }
            .onChange(of: automationId) { _, id in ui.edit(id, ws) }
            // Saving someone else's instructions, trigger or access makes the automation mine.
            .alert("Take over this automation?", isPresented: Binding(get: { ui.ownershipQuestion != nil }, set: { if !$0 { ui.ownershipQuestion = nil } }),
                   presenting: ui.ownershipQuestion) { q in
                Button("Save") { ui.answerOwnership(app, save: true) }
                if let keep = q.keepOwnerLabel { Button(keep) { ui.answerOwnership(app, save: true, keepOwner: true) } }
                Button("Cancel", role: .cancel) { ui.answerOwnership(app, save: false) }
            } message: { q in
                Text(q.message)
            }
        } else {
            PageEmpty(glyph: "zap", title: "Automation not found", detail: "It was deleted for good, or you can no longer see it.")
        }
    }
}

/// Run now, dry run, on/off, and Create (a draft) or Save.
struct AutomationActions: View {
    @Environment(AppModel.self) private var app
    let automation: AutomationRecord
    let may: Bool

    var body: some View {
        let ui = AutomationsUI.shared
        let a = automation
        HStack(spacing: 6) {
            if may && a.deletedAt == nil {
                if let kind = a.trigger.targetKind {
                    TextField(kind == "issue" ? "Issue, e.g. TNG-12" : "\(kind.capitalized) name", text: Binding(get: { ui.target }, set: { ui.target = $0 }))
                        .textFieldStyle(.plain).font(.inter(12.5)).padding(.horizontal, 8).frame(width: 140, height: 28)
                        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 7))
                        .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
                }
                BarButton(title: "Dry run", glyph: "flask-conical") { Task { _ = await ui.run(app, a.id, dry: true) } }
                    .help(AutomationOwnership.dryRunHelp)
                if !a.draft && a.trigger.runsOnDemand {
                    BarButton(title: "Run now", glyph: "play") { Task { _ = await ui.run(app, a.id, dry: false) } }
                }
                if !a.draft {
                    Toggle("Enable automation", isOn: Binding(get: { a.enabled }, set: { app.workspace.setAutomationEnabled(a.id, $0) }))
                        .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small).help(a.enabled ? "On: turn off" : "Off: turn on")
                }
                if !a.draft {
                    BarButton(title: "Versions", glyph: "history") { Task { await AutomationAuthoringUI.shared.toggleVersions(app, a.id) } }
                        .help("Published versions")
                }
                if a.draft {
                    BarButton(title: "Create automation", prominent: true) { ui.requestSave(app, publish: true) }
                } else {
                    BarButton(title: "Save", prominent: ui.dirty(app.workspace)) { ui.requestSave(app) }
                }
            }
            Menu { AutomationMenuItems(automation: a) } label: { RoundFace(glyph: "ellipsis") }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        }
    }
}

// MARK: Editor (AUTO-06)

struct AutomationEditor: View {
    @Environment(AppModel.self) private var app
    let automation: AutomationRecord
    let editable: Bool

    var body: some View {
        let ui = AutomationsUI.shared
        @Bindable var bound = ui
        let ws = app.workspace
        ScrollViewReader { proxy in
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                TextField("Automation name", text: $bound.draft.name)
                    .textFieldStyle(.plain).font(.inter(22, .semibold)).foregroundStyle(Color.cText)
                TextField("Add a short description…", text: $bound.draft.description)
                    .textFieldStyle(.plain).font(.inter(13.5)).foregroundStyle(Color.cText2).padding(.top, 6).padding(.bottom, 8)
                Text("\(AutomationRules.placeTitle(ws, automation)) · owner \(automation.ownerId.flatMap { ws.users[$0]?.name } ?? "nobody")\(automation.nextRunAt.map { " · next run \(DateText.relative($0))" } ?? "")")
                    .font(.inter(12)).foregroundStyle(Color.cText3).padding(.bottom, 24)

                EditorSection(title: "Trigger", detail: "What starts a run.") {
                    TriggerEditor(trigger: $bound.draft.trigger, automation: automation)
                }
                EditorSection(title: "Instructions", detail: "What the agent should do on each run. It acts as the automation's owner and can read and change what they can.") {
                    ZStack(alignment: .topLeading) {
                        TextEditor(text: $bound.draft.instructions)
                            .font(.inter(13)).foregroundStyle(Color.cText).scrollContentBackground(.hidden).frame(minHeight: 150)
                        if ui.draft.instructions.isEmpty {
                            Text("For example: Read new bug reports, add the right labels and a priority, and ask for steps to reproduce when they are missing.")
                                .font(.inter(13)).foregroundStyle(Color.cText3).padding(.top, 1).padding(.leading, 5).allowsHitTesting(false)
                        }
                    }
                    .padding(10)
                }
                EditorSection(title: "Connectors", detail: "Tools the agent may use on a run.") {
                    HStack(spacing: 10) {
                        Glyph(name: "box", size: 15).foregroundStyle(Color.cText2)
                        VStack(alignment: .leading, spacing: 2) {
                            Text("Tangent").font(.inter(13, .medium)).foregroundStyle(Color.cText)
                            Text("Built in: issues, comments, projects, milestones, initiatives, cycles and documents").font(.inter(12)).foregroundStyle(Color.cText3)
                        }
                        Spacer()
                        Text("Always on").font(.inter(12)).foregroundStyle(Color.cText3)
                    }
                    .padding(12)
                    SlackConnectorRow(capabilities: $bound.draft.capabilities, trigger: ui.draft.trigger)
                }
                .id("slack-connector")
                EditorSection(title: "Capabilities & access", detail: "Who can edit it, and what a run may read and change.") {
                    AutomationAccessEditor(automation: automation)  // AutomationAccessViews.swift
                }
                .id("access")
                EditorSection(title: "Capabilities", detail: "What a run may do beyond Tangent's own tools. Each is checked on every step of a run.") {
                    AutomationCapabilitiesEditor(automation: automation)
                }
                .id("capabilities")
                EditorSection(title: "Connectors", detail: "MCP connectors runs may call, which of their tools, and which calls need your approval.") {
                    AutomationConnectorsEditor(automation: automation)  // AutomationConnectorsViews.swift (AUTO-23 to AUTO-25)
                }
                .id("connectors")
            }
            .disabled(!editable)
            .frame(maxWidth: 720, alignment: .leading)
            .padding(.horizontal, 40).padding(.vertical, 28)
            .frame(maxWidth: .infinity)
        }
        .onChange(of: ui.scrollTarget) { _, t in
            guard let t else { return }
            withAnimation(nil) { proxy.scrollTo(t, anchor: .top) }
            ui.scrollTarget = nil
        }
        }
    }
}

/// The Slack connector (AUTO-21): one connected Slack workspace the runs may read and post in.
struct SlackConnectorRow: View {
    @Environment(AppModel.self) private var app
    @Binding var capabilities: AutomationCapabilities
    let trigger: AutomationTrigger

    var body: some View {
        let ui = AutomationsUI.shared
        let spaces = ui.slack.workspaces
        let fromTrigger = trigger.kind == .slack
        // A Slack trigger brings its workspace's connector (the server sets it when saving).
        let effective = capabilities.slack ?? (fromTrigger && !trigger.slackWorkspace.isEmpty ? trigger.slackWorkspace : nil)
        HStack(spacing: 10) {
            Glyph(name: "message-square", size: 15).foregroundStyle(Color.cText2)
            VStack(alignment: .leading, spacing: 2) {
                Text("Slack").font(.inter(13, .medium)).foregroundStyle(Color.cText)
                Text(effective.map { w in "\(spaces.first { $0.workspaceId == w }?.title ?? w): find and read public channels, read linked messages, post, react, send direct messages. No DM history, search, channels, edits, files or canvases." }
                     ?? (spaces.isEmpty ? "Connect Slack in Settings › Integrations first." : "Off: runs can't use Slack."))
                    .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
            }
            Spacer()
            if fromTrigger {
                Text("Uses the trigger's workspace").font(.inter(12)).foregroundStyle(Color.cText3)
            } else {
                Picker("", selection: Binding(get: { capabilities.slack ?? "" }, set: { capabilities.slack = $0.isEmpty ? nil : $0 })) {
                    Text("Off").tag("")
                    ForEach(spaces) { w in Text(w.title).tag(w.workspaceId).disabled(ui.slack.problem(w.workspaceId) != nil) }
                }
                .labelsHidden().pickerStyle(.menu).fixedSize().disabled(spaces.isEmpty)
            }
        }
        .padding(12)
        .overlay(alignment: .top) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
    }
}

struct EditorSection<Content: View>: View {
    let title: String
    var detail: String? = nil
    @ViewBuilder var content: Content
    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text(title).font(.inter(14, .semibold)).foregroundStyle(Color.cText)
            if let detail { Text(detail).font(.inter(12.5)).foregroundStyle(Color.cText3).padding(.top, 3) }
            VStack(alignment: .leading, spacing: 0) { content }
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
                .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
                .padding(.top, 10)
        }
        .padding(.bottom, 26)
    }
}

/// A label on the left, a control on the right, inside an editor section.
struct EditorRow<Control: View>: View {
    let label: String
    var last = false
    @ViewBuilder var control: Control
    var body: some View {
        HStack(spacing: 12) {
            Text(label).font(.inter(13)).foregroundStyle(Color.cText2).frame(width: 110, alignment: .leading)
            control
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 12).frame(minHeight: 40)
        .overlay(alignment: .bottom) { if !last { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) } }
    }
}

struct TriggerEditor: View {
    @Environment(AppModel.self) private var app
    @Binding var trigger: AutomationTrigger
    let automation: AutomationRecord

    var body: some View {
        let kinds: [AutomationTriggerKind] = automation.teamId == nil ? [.schedule, .event, .webhook, .pullRequest, .slack] : AutomationTriggerKind.allCases
        VStack(spacing: 0) {
            EditorRow(label: "Starts on", last: trigger.kind == nil) {
                Picker("", selection: Binding(get: { trigger.kind?.rawValue ?? "" }, set: { v in
                    let kind = AutomationTriggerKind(rawValue: v)
                    var t = AutomationTrigger(kind: kind)
                    if kind == .schedule { t.schedule = AutomationSchedule(startDate: Self.today()) }
                    if kind == .slack {
                        t.event = "message_posted"
                        t.slackWorkspace = AutomationsUI.shared.slack.workspaces.first(where: \.open)?.workspaceId ?? ""
                    }
                    trigger = t
                })) {
                    Text("Choose a trigger…").tag("")
                    ForEach(kinds, id: \.self) { k in Text(k.title).tag(k.rawValue) }
                }
                .labelsHidden().pickerStyle(.menu).fixedSize()
            }
            switch trigger.kind {
            case .schedule?: ScheduleEditor(schedule: Binding(get: { trigger.schedule ?? AutomationSchedule(startDate: Self.today()) }, set: { trigger.schedule = $0 }))
            case .event?:
                EditorRow(label: "When") {
                    Picker("", selection: $trigger.entity) {
                        ForEach(AutomationTrigger.entities.filter { automation.teamId == nil || !AutomationTrigger.workspaceEntities.contains($0) }, id: \.self) { Text(AutomationTrigger.entityTitle($0)).tag($0) }
                    }
                    .labelsHidden().pickerStyle(.menu).fixedSize()
                    .onChange(of: trigger.entity) { _, e in
                        let events = AutomationTrigger.events(of: e, team: automation.teamId)
                        if !events.contains(trigger.event) { trigger.event = events.first ?? "created" }
                        trigger.conditions = []
                    }
                    Picker("", selection: $trigger.event) {
                        ForEach(AutomationTrigger.events(of: trigger.entity, team: automation.teamId), id: \.self) { Text(AutomationTrigger.eventTitle(trigger.entity, $0)).tag($0) }
                    }
                    .labelsHidden().pickerStyle(.menu).fixedSize()
                }
                if AutomationTrigger.unconditional.contains(trigger.entity) {
                    // Customers, documents and teams (AUTO-46, AUTO-47) take no conditions.
                    EditorRow(label: "", last: true) {
                        Text(Self.unconditionalNote(trigger.entity, team: automation.teamId)).font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true).padding(.vertical, 6)
                    }
                } else {
                    ConditionsEditor(conditions: $trigger.conditions, entity: trigger.entity, teamId: automation.teamId)
                }
            case .triage?:
                EditorRow(label: "When") { Text("An issue enters this team's triage and matches").font(.inter(13)).foregroundStyle(Color.cText) }
                ConditionsEditor(conditions: $trigger.conditions, entity: "issues", teamId: automation.teamId)
            case .webhook?: WebhookDetails(automation: automation)
            case .pullRequest?: PullRequestEditor(trigger: $trigger)
            case .slack?: SlackTriggerEditor(trigger: $trigger)
            case nil: EmptyView()
            }
        }
    }

    static func unconditionalNote(_ entity: String, team: String?) -> String {
        switch entity {
        case "customers": "Runs when a customer is added or any of its fields change."
        case "documents": "Runs when a document's content is edited (not its title, icon or place)\(team == nil ? "" : " in this team")."
        default: team == nil ? "Runs for every team the automation can see." : "Runs for this team."
        }
    }

    static func today() -> String {
        let f = DateFormatter()
        f.dateFormat = "yyyy-MM-dd"
        return f.string(from: Date())
    }
}

struct ScheduleEditor: View {
    @Binding var schedule: AutomationSchedule

    var body: some View {
        EditorRow(label: "Repeats") {
            Text("Every").font(.inter(13)).foregroundStyle(Color.cText2)
            TextField("", value: $schedule.interval, format: .number).textFieldStyle(.roundedBorder).frame(width: 44)
            Picker("", selection: $schedule.frequency) {
                ForEach(AutomationSchedule.frequencies, id: \.self) { f in
                    Text(["hourly": "hours", "daily": "days", "weekly": "weeks", "monthly": "months", "yearly": "years"][f] ?? f).tag(f)
                }
            }
            .labelsHidden().pickerStyle(.menu).fixedSize()
        }
        if schedule.frequency == "weekly" {
            EditorRow(label: "On") {
                ForEach(1...7, id: \.self) { d in
                    let on = schedule.weekdays.contains(d)
                    Button {
                        if on { schedule.weekdays.removeAll { $0 == d } } else { schedule.weekdays.append(d); schedule.weekdays.sort() }
                    } label: {
                        Text(String(AutomationSchedule.dayNames[d - 1].prefix(2))).font(.inter(12, .medium))
                            .foregroundStyle(on ? Color.white : Color.cText2)
                            .frame(width: 30, height: 24)
                            .background(on ? Color.cAccent : Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(on ? Color.clear : Color.cBorder, lineWidth: 1))
                    }
                    .buttonStyle(.plain)
                }
            }
        }
        EditorRow(label: "Starts") {
            TextField("YYYY-MM-DD", text: $schedule.startDate).textFieldStyle(.roundedBorder).frame(width: 110)
            Text("at").font(.inter(13)).foregroundStyle(Color.cText2)
            TextField("HH:MM", text: $schedule.time).textFieldStyle(.roundedBorder).frame(width: 64)
        }
        EditorRow(label: "Time zone", last: true) {
            TextField("Time zone", text: $schedule.timezone).textFieldStyle(.roundedBorder).frame(width: 200)
            Text(schedule.summary).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
        }
    }
}

/// Up to eight conditions: field, operator, value.
struct ConditionsEditor: View {
    @Environment(AppModel.self) private var app
    @Binding var conditions: [AutomationCondition]
    let entity: String
    let teamId: String?

    static func fields(_ entity: String) -> [(String, String)] {
        switch entity {
        case "issues": [("label", "Label"), ("status_type", "Status type"), ("priority", "Priority"), ("assignee", "Assignee"), ("creator", "Creator"),
                        ("project", "Project"), ("team", "Team"), ("title", "Title"), ("source", "Source")]
        case "projects": [("status", "Status"), ("priority", "Priority"), ("lead", "Lead"), ("team", "Team"), ("health", "Health"), ("name", "Name")]
        case "initiatives": [("status", "Status"), ("owner", "Owner"), ("name", "Name")]
        case "releases": [("status", "Status"), ("pipeline", "Pipeline"), ("stage", "Stage"), ("name", "Name"), ("version", "Version")]  // Releases.swift
        default: [("team", "Team"), ("name", "Name")]
        }
    }

    static func ops(_ field: String, _ entity: String) -> [(String, String)] {
        switch field {
        case "label", "team" where field == "label" || entity == "projects": [("includes", "includes"), ("excludes", "doesn't include"), ("is_empty", "is empty"), ("is_not_empty", "is set")]
        case "title", "name", "description", "version": [("contains", "contains"), ("is_empty", "is empty"), ("is_not_empty", "is set")]
        default: [("is", "is"), ("is_not", "is not"), ("is_empty", "is empty"), ("is_not_empty", "is set")]
        }
    }

    var body: some View {
        VStack(spacing: 0) {
            ForEach(conditions.indices, id: \.self) { i in
                EditorRow(label: i == 0 ? "Conditions" : "and") {
                    Picker("", selection: Binding(get: { conditions[i].field }, set: { conditions[i] = AutomationCondition(field: $0, op: Self.ops($0, entity)[0].0) })) {
                        ForEach(Self.fields(entity), id: \.0) { Text($0.1).tag($0.0) }
                    }
                    .labelsHidden().pickerStyle(.menu).fixedSize()
                    Picker("", selection: Binding(get: { conditions[i].op }, set: { conditions[i].op = $0 })) {
                        ForEach(Self.ops(conditions[i].field, entity), id: \.0) { Text($0.1).tag($0.0) }
                    }
                    .labelsHidden().pickerStyle(.menu).fixedSize()
                    if !["is_empty", "is_not_empty"].contains(conditions[i].op) {
                        ValuePicker(field: conditions[i].field, entity: entity, teamId: teamId,
                                    value: Binding(get: { conditions[i].values.first ?? "" }, set: { conditions[i].values = $0.isEmpty ? [] : [$0] }))
                    }
                    Spacer()
                    Button { conditions.remove(at: i) } label: { Glyph(name: "x", size: 12).foregroundStyle(Color.cText3) }.buttonStyle(.plain)
                }
            }
            EditorRow(label: conditions.isEmpty ? "Conditions" : "", last: true) {
                Button {
                    let f = Self.fields(entity)[0].0
                    conditions.append(AutomationCondition(field: f, op: Self.ops(f, entity)[0].0))
                } label: {
                    HStack(spacing: 5) { Glyph(name: "plus", size: 12); Text("Add condition").font(.inter(12.5, .medium)) }.foregroundStyle(Color.cAccent)
                }
                .buttonStyle(.plain).disabled(conditions.count >= AutomationRules.maxConditions)
                Text("\(conditions.count) of \(AutomationRules.maxConditions)").font(.inter(12)).foregroundStyle(Color.cText3)
            }
        }
    }
}

/// The value of a condition: a menu of the workspace's labels, statuses, people, projects or
/// teams where the field names one; text otherwise.
struct ValuePicker: View {
    @Environment(AppModel.self) private var app
    let field: String
    let entity: String
    let teamId: String?
    @Binding var value: String

    var body: some View {
        let ws = app.workspace
        let options: [(String, String)]? = switch field {
        case "label": ws.labels.values.filter { !$0.isGroup && (teamId == nil || $0.teamId == nil || $0.teamId == teamId) }.sorted { $0.name < $1.name }.map { ($0.id, $0.name) }
        case "status_type": ["triage", "backlog", "unstarted", "started", "completed", "canceled"].map { ($0, $0.capitalized) }
        case "priority": [("1", "Urgent"), ("2", "High"), ("3", "Medium"), ("4", "Low"), ("0", "No priority")]
        case "assignee", "creator", "lead", "owner": ws.users.values.filter { $0.active }.sorted { $0.name < $1.name }.map { ($0.id, $0.name) }
        case "project": ws.projects.values.sorted { $0.name < $1.name }.map { ($0.id, $0.name) }
        case "team": ws.teams.values.sorted { $0.name < $1.name }.map { ($0.id, $0.name) }
        case "status" where entity == "projects": ["backlog", "planned", "started", "paused", "completed", "canceled"].map { ($0, $0.capitalized) }
        case "status" where entity == "initiatives": ["proposed", "planned", "active", "done", "canceled"].map { ($0, $0.capitalized) }
        case "health": [("on_track", "On track"), ("at_risk", "At risk"), ("off_track", "Off track")]
        case "status" where entity == "releases": ReleaseStageType.allCases.map { ($0.rawValue, $0.title) }
        case "pipeline": ws.activePipelines.map { ($0.id, $0.name) }
        case "stage": ws.activePipelines.flatMap { p in ws.stages(of: p.id).map { ($0.id, "\(p.name) · \($0.name)") } }
        default: nil
        }
        if let options {
            Picker("", selection: $value) {
                Text("Choose…").tag("")
                ForEach(options, id: \.0) { Text($0.1).tag($0.0) }
            }
            .labelsHidden().pickerStyle(.menu).fixedSize()
        } else {
            TextField("Value", text: $value).textFieldStyle(.roundedBorder).frame(width: 160)
        }
    }
}

struct WebhookDetails: View {
    @Environment(AppModel.self) private var app
    let automation: AutomationRecord

    var body: some View {
        let ui = AutomationsUI.shared
        if automation.trigger.kind != .webhook {
            EditorRow(label: "Webhook", last: true) { Text("Save to get the webhook's address and secret.").font(.inter(12.5)).foregroundStyle(Color.cText3) }
        } else if let w = ui.webhook {
            EditorRow(label: "URL") { Text(w.url).font(.system(size: 12, design: .monospaced)).foregroundStyle(Color.cText).textSelection(.enabled).lineLimit(1) }
            EditorRow(label: "Secret") {
                if w.revoked {
                    Text("Revoked. Nothing is accepted until you make a new secret.").font(.inter(12.5)).foregroundStyle(Color.red)
                } else {
                    Text(w.secret).font(.system(size: 12, design: .monospaced)).foregroundStyle(Color.cText).textSelection(.enabled).lineLimit(1)
                }
                Spacer()
                BarButton(title: w.revoked ? "New secret" : "Rotate") { Task { await ui.loadWebhook(app, automation.id, rotate: true) } }
                if !w.revoked { BarButton(title: "Revoke") { Task { await AutomationAuthoringUI.shared.revokeSecret(app, automation.id) } } }
            }
            EditorRow(label: "Send", last: true) {
                Text("POST JSON with Authorization: Bearer <secret>, or sign it the Standard Webhooks way (webhook-id, webhook-timestamp and webhook-signature headers, HMAC-SHA256 with this secret). Give each event its own Webhook-Id and reuse it on retries: an id seen before never runs twice. The body is given to the agent; Tangent answers 202. Rotating or revoking stops the old secret at once.")
                    .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true).padding(.vertical, 8)
            }
        } else {
            EditorRow(label: "Webhook", last: true) {
                BarButton(title: "Show URL and secret") { Task { await ui.loadWebhook(app, automation.id) } }
            }
        }
    }
}

struct PullRequestEditor: View {
    @Environment(AppModel.self) private var app
    @Binding var trigger: AutomationTrigger

    var body: some View {
        let repos = AutomationsUI.shared.settings.prRepos
        EditorRow(label: "Events") {
            Menu {
                ForEach(Array(AutomationTrigger.prEventGroups.enumerated()), id: \.offset) { i, group in
                    if i > 0 { Divider() }
                    ForEach(group, id: \.self) { k in
                        Toggle(AutomationTrigger.prEventTitle(k), isOn: Binding(get: { trigger.prEvents.contains(k) }, set: { on in
                            if on { trigger.prEvents.append(k) } else { trigger.prEvents.removeAll { $0 == k } }
                        }))
                    }
                }
            } label: {
                Text(trigger.prEvents.isEmpty ? "Choose events…" : trigger.prEvents.map(AutomationTrigger.prEventTitle).joined(separator: ", "))
                    .font(.inter(13)).foregroundStyle(Color.cText).lineLimit(1)
            }
            .menuStyle(.button).fixedSize()
        }
        EditorRow(label: "Repositories") {
            TextField(repos.isEmpty ? "No repositories allowed yet" : "Any allowed (\(repos.joined(separator: ", ")))",
                      text: Binding(get: { trigger.repos.joined(separator: ", ") }, set: { trigger.repos = Self.split($0) }))
                .textFieldStyle(.roundedBorder).frame(width: 320)
        }
        if trigger.prEvents.contains(where: { $0.hasPrefix("label_") }) {
            EditorRow(label: "Changed label") {
                TextField("Only these labels being added or removed", text: Binding(get: { trigger.labels.joined(separator: ", ") }, set: { trigger.labels = Self.split($0) }))
                    .textFieldStyle(.roundedBorder).frame(width: 320)
            }
        }
        // Filters (AUTO-15): the pull request as it is after the change.
        ForEach(Array(AutomationTrigger.prFilterKeys.enumerated()), id: \.element.key) { i, f in
            EditorRow(label: i == 0 ? "Filters · \(f.title)" : f.title, last: i == AutomationTrigger.prFilterKeys.count - 1) {
                TextField(f.placeholder, text: Binding(get: { (trigger.prFilters[f.key] ?? []).joined(separator: ", ") }, set: { trigger.prFilters[f.key] = Self.split($0) }))
                    .textFieldStyle(.roundedBorder).frame(width: 320)
            }
        }
    }

    static func split(_ s: String) -> [String] {
        s.split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
    }
}

/// Slack triggers (AUTO-19, AUTO-20): the workspace, the event, its channels and, for
/// reactions, which emoji.
struct SlackTriggerEditor: View {
    @Environment(AppModel.self) private var app
    @Binding var trigger: AutomationTrigger

    var body: some View {
        let ui = AutomationsUI.shared
        let spaces = ui.slack.workspaces
        let channels = ui.slackChannels[trigger.slackWorkspace] ?? []
        EditorRow(label: "Workspace") {
            Picker("", selection: $trigger.slackWorkspace) {
                if trigger.slackWorkspace.isEmpty { Text("Choose a Slack workspace…").tag("") }
                ForEach(spaces) { w in Text(w.title).tag(w.workspaceId) }
            }
            .labelsHidden().pickerStyle(.menu).fixedSize()
            .onChange(of: trigger.slackWorkspace) { _, w in trigger.channels = []; trigger.channelNames = []; Task { await ui.loadSlackChannels(app, workspace: w) } }
            if let p = ui.slack.problem(trigger.slackWorkspace), !trigger.slackWorkspace.isEmpty || spaces.isEmpty {
                Text(spaces.isEmpty ? "Connect Slack in Settings › Integrations first." : p).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(2)
            }
        }
        EditorRow(label: "When") {
            Picker("", selection: $trigger.event) {
                ForEach(AutomationTrigger.slackEvents, id: \.self) { Text(AutomationTrigger.slackEventTitle($0)).tag($0) }
            }
            .labelsHidden().pickerStyle(.menu).fixedSize()
            Text(trigger.event == "reaction_added" ? "on a top-level message, once per message" : "new top-level messages; not replies, edits, DMs or bots")
                .font(.inter(12)).foregroundStyle(Color.cText3)
        }
        EditorRow(label: "Channels", last: trigger.event != "reaction_added") {
            Menu {
                ForEach(channels) { ch in
                    Toggle("#" + ch.name + (ch.private == true ? " (private)" : ""), isOn: Binding(get: { trigger.channels.contains(ch.id) }, set: { on in
                        if on { trigger.channels.append(ch.id); trigger.channelNames.append(ch.name) } else {
                            if let i = trigger.channels.firstIndex(of: ch.id) { trigger.channels.remove(at: i); if i < trigger.channelNames.count { trigger.channelNames.remove(at: i) } }
                        }
                    }))
                }
                if channels.isEmpty { Text("No channels: invite the Tangent app to a channel first") }
            } label: {
                let names = trigger.slackChannelLabels { id in channels.first { $0.id == id }?.name }
                Text(names.isEmpty ? "Choose channels…" : names.joined(separator: ", ")).font(.inter(13)).foregroundStyle(Color.cText).lineLimit(1)
            }
            .menuStyle(.button).fixedSize()
        }
        if trigger.event == "reaction_added" {
            EditorRow(label: "Reactions", last: true) {
                TextField("Emoji names, such as eyes, ticket or a custom one", text: Binding(get: { trigger.reactions.joined(separator: ", ") }, set: {
                    trigger.reactions = PullRequestEditor.split($0).map { $0.trimmingCharacters(in: CharacterSet(charactersIn: ":")) }
                }))
                .textFieldStyle(.roundedBorder).frame(width: 320)
            }
        }
        Color.clear.frame(height: 0).task(id: trigger.slackWorkspace) {
            if ui.slack.workspaces.isEmpty { await ui.load(app) }
            await ui.loadSlackChannels(app, workspace: trigger.slackWorkspace)
        }
    }
}

struct AccessEditor: View {
    @Environment(AppModel.self) private var app
    @Binding var write: Bool
    @Binding var teams: [String]?

    var body: some View {
        let ws = app.workspace
        EditorRow(label: "Access") {
            Picker("", selection: $write) {
                Text("Read & write").tag(true)
                Text("Read only").tag(false)
            }
            .labelsHidden().pickerStyle(.menu).fixedSize()
        }
        EditorRow(label: "Team access", last: teams == nil) {
            Picker("", selection: Binding(get: { teams == nil ? "all" : "some" }, set: { teams = $0 == "all" ? nil : (teams ?? []) })) {
                Text("All teams the owner can access").tag("all")
                Text("Selected teams").tag("some")
            }
            .labelsHidden().pickerStyle(.menu).fixedSize()
        }
        if let chosen = teams {
            let list = ws.allTeamsSorted.filter { $0.deletedAt == nil }
            ForEach(Array(list.enumerated()), id: \.element.id) { i, t in
                EditorRow(label: "", last: i == list.count - 1) {
                    Toggle(isOn: Binding(get: { chosen.contains(t.id) }, set: { on in teams = on ? chosen + [t.id] : chosen.filter { $0 != t.id } })) {
                        HStack(spacing: 6) { TeamIcon(team: t, size: 14); Text(t.name).font(.inter(13)) }
                    }
                    .toggleStyle(.checkbox)
                }
            }
        }
    }
}

// MARK: Run history (AUTO-26, AUTO-48)

struct AutomationHistory: View {
    @Environment(AppModel.self) private var app
    let automation: AutomationRecord
    let may: Bool

    var body: some View {
        let ui = AutomationsUI.shared
        let runs = AutomationRules.runs(app.workspace, of: automation.id)
        if runs.isEmpty {
            PageEmpty(glyph: "history", title: "No runs yet", detail: "Each run shows what started it, every step the agent took, and what it changed and posted.")
        } else {
            HStack(spacing: 0) {
                ScrollView {
                    LazyVStack(spacing: 0) {
                        ForEach(runs) { r in
                            PageRow(selected: (ui.selectedRun ?? runs.first?.id) == r.id, action: { ui.selectedRun = r.id }) {
                                RunStatusDot(status: r.status)
                                VStack(alignment: .leading, spacing: 2) {
                                    HStack(spacing: 6) {
                                        Text(r.triggerLabel).font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                                        if r.dryRun { Text("Dry run").font(.inter(11, .medium)).foregroundStyle(Color.cText2).padding(.horizontal, 5).frame(height: 17).background(Color.cGroupHeader, in: Capsule()) }
                                    }
                                    Text([r.item, r.summaryLine.isEmpty ? nil : r.summaryLine].compactMap { $0 }.joined(separator: " · ")).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
                                }
                                Spacer(minLength: 8)
                                Text(r.createdAt.map(DateText.relative) ?? "").font(.inter(12)).foregroundStyle(Color.cText3)
                            }
                        }
                    }
                }
                .frame(width: 360)
                .overlay(alignment: .trailing) { Rectangle().fill(Color.cSeparator).frame(width: Tokens.hairline) }
                if let r = runs.first(where: { $0.id == (ui.selectedRun ?? runs.first?.id) }) {
                    RunDetail(run: r, may: may, seesDetails: AutomationOwnership.seesRunDetails(app.workspace, automation: automation, run: r))
                }
            }
        }
    }
}

struct RunStatusDot: View {
    let status: String
    var body: some View {
        let color: Color = switch status {
        case "succeeded": Color(hexString: "#2F9E5B")
        case "failed": Color(hexString: "#E5484D")
        case "running", "queued": Color.cAccent
        case "blocked", "needs_approval": Color(hexString: "#C27A1A")
        default: Color.cText3
        }
        Circle().fill(color).frame(width: 8, height: 8).frame(width: 18)
    }
}

struct RunDetail: View {
    @Environment(AppModel.self) private var app
    let run: AutomationRun
    let may: Bool
    /// I own the automation or am an admin: its runs' details are mine to see and ask about.
    var seesDetails = true

    var body: some View {
        let ui = AutomationsUI.shared
        ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                VStack(alignment: .leading, spacing: 4) {
                    HStack(spacing: 8) {
                        RunStatusDot(status: run.status)
                        Text(run.statusTitle).font(.inter(15, .semibold)).foregroundStyle(Color.cText)
                        if run.dryRun { Text("Dry run: nothing was saved or sent").font(.inter(12)).foregroundStyle(Color.cText2) }
                        Spacer()
                        if run.cancellable && may && seesDetails { BarButton(title: "Cancel run") { Task { await ui.cancel(app, run: run.id) } } }
                    }
                    Text(timeLine).font(.inter(12)).foregroundStyle(Color.cText3)
                    Text([run.triggerLabel, run.item].compactMap { $0 }.joined(separator: ": ")).font(.inter(13)).foregroundStyle(Color.cText2)
                }
                // Only the parts this run carries: a run whose details aren't mine shows its header only.
                ForEach(AutomationRunSection.sections(run, seesDetails: seesDetails), id: \.self) { section in
                    switch section {
                    case .steps:
                        block("Steps") {
                            ForEach(Array(run.steps.enumerated()), id: \.offset) { _, s in
                                HStack(alignment: .firstTextBaseline, spacing: 8) {
                                    Image(systemName: s.waitingForApproval ? "hourglass" : s.failed ? "xmark.circle" : "checkmark.circle").font(.system(size: 12))
                                        .foregroundStyle(s.waitingForApproval ? Color(hexString: "#C27A1A") : s.failed ? Color.red : Color.cText3)
                                    Text(s.label).font(.inter(13)).foregroundStyle(Color.cText)
                                    Text(s.detail).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
                                }
                                // A connector call waiting for approval (AUTO-25).
                                if s.waitingForApproval { RunApprovalBar(run: run, step: s) }
                            }
                        }
                    case .changes:
                        block("Changes") {
                            if run.changed.isEmpty { Text("No records changed.").font(.inter(12.5)).foregroundStyle(Color.cText3) }
                            ForEach(Array(run.changed.enumerated()), id: \.offset) { _, c in Text("• \(c.text)").font(.inter(13)).foregroundStyle(Color.cText) }
                        }
                    case .messages:
                        block("Messages") {
                            if run.posted.isEmpty { Text("No messages posted.").font(.inter(12.5)).foregroundStyle(Color.cText3) }
                            ForEach(Array(run.posted.enumerated()), id: \.offset) { _, c in Text("• \(c.text)").font(.inter(13)).foregroundStyle(Color.cText) }
                        }
                    case .answer:
                        block("Answer") { Text(LocalizedStringKey(run.outcome ?? "")).font(.inter(13)).foregroundStyle(Color.cText).textSelection(.enabled) }
                    case .error:
                        block("Error") { Text(run.error ?? "").font(.inter(13)).foregroundStyle(Color.red).fixedSize(horizontal: false, vertical: true) }
                    case .hiddenNote:
                        HStack(spacing: 6) {
                            Image(systemName: "lock").font(.system(size: 11)).foregroundStyle(Color.cText3)
                            Text(AutomationRunSection.hiddenNoteText).font(.inter(12.5)).foregroundStyle(Color.cText3)
                        }
                    case .ask:
                        block("Ask about this run") {
                            HStack(spacing: 8) {
                                TextField("Why did it do that? What should change?", text: Binding(get: { ui.followUp }, set: { ui.followUp = $0 }))
                                    .textFieldStyle(.plain).font(.inter(13)).padding(.horizontal, 9).frame(height: 30)
                                    .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 7))
                                    .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
                                    .onSubmit { Task { _ = await ui.ask(app, run: run.id) } }
                                BarButton(title: "Ask", prominent: true) { Task { _ = await ui.ask(app, run: run.id) } }
                            }
                            Text("Opens a chat with the agent, with this run as context (⌘J).").font(.inter(12)).foregroundStyle(Color.cText3)
                        }
                    }
                }
            }
            .padding(24)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private var timeLine: String {
        var parts: [String] = []
        if let s = run.createdAt { parts.append("Started \(DateText.short(s)) \(s.formatted(date: .omitted, time: .shortened))") }
        if let s = run.startedAt, let f = run.finishedAt { parts.append("took \(max(0, Int(f.timeIntervalSince(s))))s") }
        if run.triggerKind == "manual", let by = run.startedBy.flatMap({ app.workspace.users[$0]?.name }) { parts.append("by \(by)") }
        return parts.joined(separator: " · ")
    }

    private func block<C: View>(_ title: String, @ViewBuilder _ content: () -> C) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(title).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
            content()
        }
    }
}
