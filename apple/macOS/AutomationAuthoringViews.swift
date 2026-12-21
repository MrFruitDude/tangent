import SwiftUI
import TangentKit

// The Mac's authoring views (state in Shared/AutomationAuthoring.swift): the New automation
// chooser with a prompt box (AUTO-04), workspace and built-in templates (AUTO-05, AUTO-08) with
// setup questions and Edit details (AUTO-09); the Duplicate / Save as template / Move menu items
// (AUTO-07, AUTO-08); published versions beside the editor (AUTO-28).

// MARK: - New automation chooser

struct AutomationChooser: View {
    @Environment(AppModel.self) private var app
    let place: AutomationPlace

    var body: some View {
        let ui = AutomationAuthoringUI.shared
        @Bindable var bound = ui
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                HStack(alignment: .firstTextBaseline) {
                    VStack(alignment: .leading, spacing: 4) {
                        Text("New automation").font(.inter(22, .semibold)).foregroundStyle(Color.cText)
                        Text("In \(place.title)").font(.inter(13)).foregroundStyle(Color.cText3)
                    }
                    Spacer()
                    Button { ui.chooserPlace = nil } label: { RoundFace(glyph: "x") }.buttonStyle(.plain).help("Close")
                }
                .padding(.bottom, 22)

                // Describe it (AUTO-04).
                VStack(alignment: .leading, spacing: 0) {
                    ZStack(alignment: .topLeading) {
                        TextEditor(text: $bound.prompt)
                            .font(.inter(14)).foregroundStyle(Color.cText).scrollContentBackground(.hidden).frame(minHeight: 84)
                        if ui.prompt.isEmpty {
                            Text("Describe what this automation should do, and when. For example: every Monday, sum up the issues my team finished last week.")
                                .font(.inter(14)).foregroundStyle(Color.cText3).padding(.top, 1).padding(.leading, 5).allowsHitTesting(false)
                        }
                    }
                    .padding(12)
                    HStack {
                        Text("Tangent drafts the instructions and suggests a trigger. Nothing runs until you create it.").font(.inter(12)).foregroundStyle(Color.cText3)
                        Spacer()
                        if ui.drafting { ProgressView().controlSize(.small) }
                        BarButton(title: ui.drafting ? "Drafting…" : "Draft automation", glyph: "zap", prominent: true) { Task { await ui.draftFromPrompt(app) } }
                            .disabled(ui.drafting || ui.prompt.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    }
                    .padding(.horizontal, 12).padding(.bottom, 10)
                }
                .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 10))
                .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Color.cBorder, lineWidth: 1))
                .padding(.bottom, 26)

                if let e = ui.error { Text(e).font(.inter(12.5)).foregroundStyle(Color.red).padding(.bottom, 14) }

                if let s = ui.setupStarter {
                    StarterSetup(starter: s)
                } else if ui.editingTemplate != nil {
                    TemplateDetailsForm(title: "Edit template details", saveTitle: "Save details",
                                        onSave: { Task { await ui.saveTemplateDetails(app) } },
                                        onDelete: { if let t = ui.editingTemplate { Task { await ui.deleteTemplate(app, t.id) } } },
                                        onCancel: { ui.editingTemplate = nil })
                } else {
                    Text("Start from a template").font(.inter(14, .semibold)).foregroundStyle(Color.cText).padding(.bottom, 10)
                    LazyVGrid(columns: [GridItem(.flexible(), spacing: 12), GridItem(.flexible(), spacing: 12)], spacing: 12) {
                        // Workspace templates come first, marked as such (AUTO-08).
                        ForEach(ui.templates.workspace) { t in
                            TemplateCard(icon: .emoji(t.icon), title: t.name, detail: t.subtitle, badge: "Workspace", enabled: true,
                                         menu: ui.templates.canManage ? t : nil) { Task { await ui.useTemplate(app, key: t.id) } }
                        }
                        ForEach(ui.templates.builtin) { s in
                            TemplateCard(icon: .glyph(s.icon), title: s.name, detail: s.available ? s.description : (s.unavailableReason ?? s.description),
                                         badge: s.teamOnly && place.teamId == nil ? "Teams only" : nil, enabled: s.available && !(s.teamOnly && place.teamId == nil), menu: nil) {
                                Task { await ui.pick(app, starter: s) }
                            }
                        }
                        TemplateCard(icon: .glyph("plus"), title: "Start from scratch", detail: "Set the trigger, instructions and access yourself.", badge: nil, enabled: true, menu: nil) {
                            ui.startFromScratch(app)
                        }
                    }
                }
            }
            .frame(maxWidth: 760, alignment: .leading)
            .padding(.horizontal, 40).padding(.vertical, 28)
            .frame(maxWidth: .infinity)
        }
    }
}

enum TemplateIcon { case glyph(String), emoji(String?) }

struct TemplateCard: View {
    @Environment(AppModel.self) private var app
    let icon: TemplateIcon
    let title: String
    let detail: String
    let badge: String?
    let enabled: Bool
    /// A workspace template I may manage: its "…" menu (Edit details, Delete).
    let menu: AutomationWorkspaceTemplate?
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(alignment: .top, spacing: 10) {
                Group {
                    switch icon {
                    case .glyph(let g): Glyph(name: g, size: 15).foregroundStyle(Color.cText2)
                    case .emoji(let e?) where !e.isEmpty: Text(e).font(.system(size: 15))
                    case .emoji: Glyph(name: "zap", size: 15).foregroundStyle(Color.cText2)
                    }
                }
                .frame(width: 28, height: 28).background(Color.cPanel, in: RoundedRectangle(cornerRadius: 7))
                VStack(alignment: .leading, spacing: 3) {
                    HStack(spacing: 6) {
                        Text(title).font(.inter(13.5, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                        if let badge {
                            Text(badge).font(.inter(10.5, .medium)).foregroundStyle(Color.cText2)
                                .padding(.horizontal, 6).frame(height: 17).background(Color.cPanel, in: Capsule())
                                .overlay(Capsule().strokeBorder(Color.cBorder, lineWidth: 1))
                        }
                    }
                    Text(detail).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(2).multilineTextAlignment(.leading)
                }
                Spacer(minLength: 0)
                if let t = menu {
                    Menu {
                        Button("Edit details…") { AutomationAuthoringUI.shared.beginEdit(t) }
                        Button("Delete", role: .destructive) { Task { await AutomationAuthoringUI.shared.deleteTemplate(app, t.id) } }
                    } label: { Glyph(name: "ellipsis", size: 14).foregroundStyle(Color.cText3) }
                        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                }
            }
            .padding(12).frame(maxWidth: .infinity, minHeight: 74, alignment: .topLeading)
            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
            .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
            .opacity(enabled ? 1 : 0.55)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain).disabled(!enabled)
    }
}

/// A starter's setup questions (AUTO-05).
struct StarterSetup: View {
    @Environment(AppModel.self) private var app
    let starter: AutomationStarter
    @State private var creating = false

    var body: some View {
        let ui = AutomationAuthoringUI.shared
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Glyph(name: starter.icon, size: 15).foregroundStyle(Color.cText2)
                Text(starter.name).font(.inter(15, .semibold)).foregroundStyle(Color.cText)
            }
            Text(starter.description).font(.inter(12.5)).foregroundStyle(Color.cText3).padding(.top, 4).padding(.bottom, 16)
            EditorSection(title: "A few questions", detail: "Your answers shape the instructions and the trigger. You can change everything afterwards.") {
                if starter.key == "answer_questions" { StarterSlackDestination() }
                if starter.key == "fix_bugs" { BugFixerSetup() }
                ForEach(Array(starter.questions.enumerated()), id: \.element.id) { i, q in
                    VStack(alignment: .leading, spacing: 8) {
                        Text(q.prompt).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                        ForEach(q.choices, id: \.value) { c in
                            let on = ui.answers[q.key] == c.value
                            Button { ui.answers[q.key] = c.value } label: {
                                HStack(spacing: 8) {
                                    Circle().strokeBorder(on ? Color.cAccent : Color.cBorder, lineWidth: on ? 5 : 1).frame(width: 15, height: 15)
                                    Text(c.label).font(.inter(13)).foregroundStyle(Color.cText)
                                }
                                .contentShape(Rectangle())
                            }
                            .buttonStyle(.plain)
                            .pointTarget("automation|\(q.key)|\(c.value)")
                        }
                    }
                    .padding(12).frame(maxWidth: .infinity, alignment: .leading)
                    .overlay(alignment: .bottom) { if i < starter.questions.count - 1 { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) } }
                }
            }
            HStack {
                Spacer()
                BarButton(title: "Back") { ui.setupStarter = nil; ui.error = nil }
                BarButton(title: creating ? "Creating…" : "Create draft", prominent: true) {
                    creating = true
                    Task {
                        await ui.useTemplate(app, key: starter.key, answers: ui.answers)
                        creating = false
                    }
                }
                .pointTarget("automation|starter|create")
                .disabled(starter.key == "answer_questions" && (ui.answers["channel"] ?? "").isEmpty)
                .disabled(starter.key == "fix_bugs" && (ui.answers["label", default: ""].isEmpty ||
                    (ui.answers["action"] == "draft" && !(AutomationsUI.shared.settings.codingRepos ?? []).contains(ui.answers["repository"] ?? ""))))
            }
        }
        .disabled(creating)
    }
}

private struct BugFixerSetup: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ui = AutomationAuthoringUI.shared
        let labels = ui.bugLabels(app.workspace)
        let repos = AutomationsUI.shared.settings.codingRepos ?? []
        VStack(alignment: .leading, spacing: 10) {
            Picker("Bug label", selection: Binding(get: { ui.answers["label"] ?? "" }, set: { ui.answers["label"] = $0 })) {
                Text("Choose a label").tag("")
                ForEach(labels, id: \.id) { label in
                    Text(label.name + (label.teamId.flatMap { app.workspace.teams[$0]?.key }.map { " · " + $0 } ?? "")).tag(label.id)
                }
            }
            .disabled(labels.isEmpty)
            if labels.isEmpty {
                Text("Create a label in team or workspace settings to identify bug reports.").foregroundStyle(Color.cText3)
            }
            if ui.answers["action"] == "draft" {
                if repos.isEmpty {
                    Text("No repositories ready").font(.inter(13, .medium))
                    Text("Allow the repository in Settings → Automations. In Settings → AI, enable cloud coding and refresh its environment.")
                        .foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                    Button("Reload repositories") { Task { await AutomationsUI.shared.load(app) } }
                } else {
                    Picker("Repository", selection: Binding(get: { ui.answers["repository"] ?? "" }, set: { ui.answers["repository"] = $0 })) {
                        Text("Choose a repository").tag("")
                        ForEach(repos, id: \.self) { Text($0).tag($0) }
                    }
                    Text("Tangent Code sends selected files to your configured model. Passing changes open as drafts under the automation owner’s GitHub account.")
                        .foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                }
            }
        }
        .font(.inter(12.5)).foregroundStyle(Color.cText).padding(12).frame(maxWidth: .infinity, alignment: .leading)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
    }
}

/// Fetch only for this starter. Use the new draft's team even when another editor was open.
private struct StarterSlackDestination: View {
    @Environment(AppModel.self) private var app
    @State private var settings: AutomationSlackSettings?
    @State private var channels: [AutomationSlackChannel]?
    @State private var failure: String?
    @State private var retry = 0

    var body: some View {
        let ui = AutomationAuthoringUI.shared
        let workspace = ui.answers["workspace_id"] ?? ""
        VStack(alignment: .leading, spacing: 8) {
            Text("Where should it answer?").font(.inter(13, .medium)).foregroundStyle(Color.cText)
            if let settings, !settings.workspaces.isEmpty {
                Picker("Workspace", selection: Binding(get: { workspace }, set: {
                    ui.answers["workspace_id"] = $0
                    ui.answers["channel"] = nil
                    channels = nil
                    failure = nil
                })) {
                    ForEach(settings.workspaces) { Text($0.title).tag($0.id) }
                }
                if let problem = settings.problem(workspace) {
                    Text(problem)
                } else if let channels {
                    if channels.isEmpty {
                        Text("No channels are available. Invite Tangent to a channel in Slack.")
                    } else {
                        Picker("Channel", selection: Binding(get: { ui.answers["channel"] ?? "" }, set: { ui.answers["channel"] = $0 })) {
                            Text("Choose a channel…").tag("")
                            ForEach(channels) { channel in
                                Text("#\(channel.name)\(channel.private == true ? " · Private" : "")").tag(channel.id)
                            }
                        }
                    }
                } else if failure == nil {
                    ProgressView().controlSize(.small)
                }
            } else if settings != nil {
                Text("Connect Slack in Settings › Integrations to choose a channel.")
            } else if failure == nil {
                ProgressView().controlSize(.small)
            }
            if let failure { Text(failure).foregroundStyle(Color.red) }
            if failure != nil || settings?.workspaces.isEmpty == true || channels?.isEmpty == true {
                Button("Refresh") { retry += 1 }
            }
        }
        .font(.inter(12.5)).foregroundStyle(Color.cText2)
        .padding(12).frame(maxWidth: .infinity, alignment: .leading)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
        .task(id: retry) {
            settings = nil
            channels = nil
            failure = nil
            ui.answers["channel"] = nil
            ui.answers["workspace_id"] = nil
            guard let config = app.sync.config else { failure = "Connect to Tangent first."; return }
            do {
                let list = try await AutomationsAPI.slack(config)
                guard !Task.isCancelled else { return }
                settings = list
                ui.answers["workspace_id"] = (list.workspaces.first { $0.open && $0.linked } ?? list.workspaces.first)?.id
            } catch { if !Task.isCancelled { failure = "Couldn’t load Slack workspaces." } }
        }
        .task(id: workspace) {
            guard !workspace.isEmpty, let settings, settings.problem(workspace) == nil, let config = app.sync.config else { return }
            do {
                let list = try await AutomationsAPI.slackChannels(config, workspace: workspace, team: ui.chooserPlace?.teamId)
                if !Task.isCancelled { channels = list }
            } catch { if !Task.isCancelled { failure = "Couldn’t load Slack channels." } }
        }
    }
}

/// Name, icon and description: for Save as template (AUTO-08) and Edit details (AUTO-09).
struct TemplateDetailsForm: View {
    let title: String
    let saveTitle: String
    let onSave: () -> Void
    var onDelete: (() -> Void)? = nil
    let onCancel: () -> Void

    var body: some View {
        let ui = AutomationAuthoringUI.shared
        @Bindable var bound = ui
        VStack(alignment: .leading, spacing: 0) {
            Text(title).font(.inter(14, .semibold)).foregroundStyle(Color.cText)
            Text("Templates keep the instructions, trigger and schedule. The owner, on/off state, team access and connector sign-ins are not saved; whoever uses it sets those again.")
                .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true).padding(.top, 3).padding(.bottom, 10)
            VStack(spacing: 0) {
                EditorRow(label: "Name") { TextField("Template name", text: $bound.templateName).textFieldStyle(.roundedBorder).frame(width: 280) }
                EditorRow(label: "Icon") { TextField("An emoji", text: $bound.templateIcon).textFieldStyle(.roundedBorder).frame(width: 80) }
                EditorRow(label: "Description", last: true) { TextField("Optional", text: $bound.templateDescription).textFieldStyle(.roundedBorder).frame(width: 380) }
            }
            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
            .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
            HStack {
                if let onDelete { BarButton(title: "Delete template", glyph: "trash-2", action: onDelete) }
                Spacer()
                BarButton(title: "Cancel", action: onCancel)
                BarButton(title: saveTitle, prominent: true, action: onSave)
            }
            .padding(.top, 10)
        }
    }
}

// MARK: - Menu items and banners on an automation

/// Duplicate, Save as template… and Move to (AUTO-07, AUTO-08), in the list's context menu and
/// the editor's "…" menu.
struct AutomationAuthoringMenuItems: View {
    @Environment(AppModel.self) private var app
    let automation: AutomationRecord
    let may: Bool

    var body: some View {
        let ws = app.workspace
        let a = automation
        let authoring = AutomationAuthoringUI.shared
        let places = AutomationRules.places(ws, settings: AutomationsUI.shared.settings, permissions: app.memberAdmin.permissions)
        Button("Duplicate") { Task { await authoring.duplicate(app, a.id) } }.disabled(!may || !places.contains { $0.teamId == a.teamId })
        if AutomationAuthoringRules.templateEligible(a) {
            Button("Save as template…") { app.go(.automation(a.id)); authoring.beginSaveAsTemplate(a) }
                .disabled(!may || !AutomationAuthoringRules.mayManageTemplates(ws, permissions: app.memberAdmin.permissions))
        }
        let targets = AutomationAuthoringRules.moveTargets(ws, automation: a, places: places)
        Menu("Move to") {
            ForEach(targets) { p in Button(p.title) { Task { await authoring.move(app, a.id, to: p.teamId) } } }
        }
        .disabled(!may || targets.isEmpty)
    }
}

/// Above the editor: why a drafted trigger was left out, and the Save as template form.
struct AutomationAuthoringBanners: View {
    @Environment(AppModel.self) private var app
    let automation: AutomationRecord

    var body: some View {
        let authoring = AutomationAuthoringUI.shared
        if let note = authoring.triggerNote, AutomationsUI.shared.editingId == automation.id {
            AutomationBanner(text: "The suggested trigger was left out: \(note). Choose a trigger below.", error: true)
        }
        if authoring.savingTemplateFrom == automation.id {
            TemplateDetailsForm(title: "Save as workspace template", saveTitle: "Save template",
                                onSave: { Task { await authoring.saveAsTemplate(app) } },
                                onCancel: { authoring.savingTemplateFrom = nil })
                .padding(.horizontal, 40).padding(.vertical, 16)
                .background(Color.cGroupHeader)
        }
    }
}

// MARK: - Published versions (AUTO-28)

struct AutomationVersionsPanel: View {
    @Environment(AppModel.self) private var app
    let automation: AutomationRecord
    let editable: Bool

    var body: some View {
        let ui = AutomationAuthoringUI.shared
        let ws = app.workspace
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text("Published versions").font(.inter(14, .semibold)).foregroundStyle(Color.cText)
                Spacer()
                Button { ui.versionsOpen = false } label: { Glyph(name: "x", size: 13).foregroundStyle(Color.cText3) }.buttonStyle(.plain)
            }
            .padding(.horizontal, 16).padding(.top, 16).padding(.bottom, 4)
            Text("Restoring puts a version in the editor and replaces unsaved changes. Save to apply it.")
                .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true).padding(.horizontal, 16).padding(.bottom, 12)
            ScrollView {
                VStack(spacing: 0) {
                    // Only the latest version is current, even when an older one has the same content.
                    let latest = AutomationVersion.current(in: ui.versions)
                    ForEach(ui.versions) { v in
                        let current = v.number == latest
                        VStack(alignment: .leading, spacing: 4) {
                            HStack(spacing: 6) {
                                Text("Version \(v.number)").font(.inter(13, .medium)).foregroundStyle(Color.cText)
                                if current {
                                    Text("Current").font(.inter(10.5, .medium)).foregroundStyle(Color(hexString: "#2F9E5B"))
                                        .padding(.horizontal, 6).frame(height: 17).background(Color(hexString: "#2F9E5B").opacity(0.12), in: Capsule())
                                }
                                Spacer()
                            }
                            Text("\(v.publishedBy.flatMap { ws.users[$0]?.name } ?? "Someone") · \(v.publishedAt.map { DateText.relative($0) } ?? "")")
                                .font(.inter(12)).foregroundStyle(Color.cText3)
                            Text(v.trigger.summary).font(.inter(12)).foregroundStyle(Color.cText2).lineLimit(1)
                            Text(v.instructions).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(3)
                            if editable && !current {
                                BarButton(title: "Restore version", glyph: "rotate-ccw") { ui.restore(v) }.padding(.top, 4)
                            }
                        }
                        .padding(.horizontal, 16).padding(.vertical, 12)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
                    }
                    if ui.versions.isEmpty {
                        Text("No published versions yet. Each save of a live automation keeps one.").font(.inter(12.5)).foregroundStyle(Color.cText3).padding(16)
                    }
                }
            }
        }
        .frame(width: 300)
        .frame(maxHeight: .infinity, alignment: .top)
        .background(Color.cPanel)
        .overlay(alignment: .leading) { Rectangle().fill(Color.cBorder).frame(width: 1) }
    }
}
