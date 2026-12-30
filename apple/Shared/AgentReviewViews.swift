import SwiftUI
import TangentKit

/// Guided reviews and agent coding-session review (wave 31 `agent-review`, server
/// `agent_review.rs`):
/// - the pull request view's **Guide** tab (REV-15): the change split into explained sections,
///   core changes first, each with its files' diffs; Display options (REV-16) minimize tests,
///   show test files as a preview or source, hide generated files and hide files I marked
///   reviewed (the Reviewed check on each file, here and in the Changes tab);
/// - Settings › Integrations › GitHub › Pull requests: "Generate pull request guides" and the
///   model guides use; Coding sessions: "Require signed commits" (REV-27);
/// - Settings › Code & reviews › Commit signing: my signing key (REV-27);
/// - the agent session card's live diff (REV-36), polled while the agent works;
/// - "Resolve conflicts" in the pull request header (REV-38): an agent chat draft.
@Observable @MainActor
final class AgentReviewUI {
    static let shared = AgentReviewUI()

    // Workspace settings
    var settings: CodeReviewSettings?
    var models: [AIModel] = []
    var settingsStatus: String?

    // The Guide tab
    var guideRef: PRRef?
    var guide: PRGuide?
    var guideLoading = false
    var guideStatus: String?
    var display = GuideDisplay()
    var displayOpen = false
    var reviewed: Set<String> = []
    var reviewedRef: PRRef?
    var expanded: Set<String> = []
    var collapsed: Set<String> = []
    /// Test files shown as code although Test files is Preview.
    var sourceShown: Set<String> = []
    var scrollTarget: String?
    var currentSection: String?

    // Signing key
    var key: SigningKey?
    var keyLoaded = false
    var keyStatus: String?

    // Live diffs, by session
    var live: [String: LiveDiffState] = [:]
    var liveOpen: Set<String> = []
    var liveStatus: [String: String] = [:]
    /// Polls the session cards made themselves (not automation reads), by session.
    var cardPolls: [String: Int] = [:]

    // Conflicts
    var conflictStatus: String?
    var lastDraft: String?

    // MARK: Settings

    /// The PR view's tab as drawn: the Guide falls back to Overview while guides are off.
    func visibleTab(_ tab: String) -> String {
        tab == "guide" && !(settings?.guidesEnabled ?? true) ? "overview" : tab
    }

    func loadSettings(_ app: AppModel) async {
        guard let c = app.sync.config else { return }
        do {
            settings = try await AgentReviewAPI.settings(c)
            if app.workspace.me?.isAdmin == true, let s = try? await AIGatewayAPI.settings(c) { models = AIRules.selectableModels(s) }
            settingsStatus = nil
        } catch {
            settingsStatus = (error as? Membership.Failure)?.message ?? "Couldn't load the review settings."
        }
    }

    @discardableResult
    func updateSettings(_ app: AppModel, _ change: CodeReviewSettingsChange) async -> String? {
        guard let c = app.sync.config else { return "not connected" }
        do {
            let before = settings
            settings = try await AgentReviewAPI.updateSettings(c, change)
            // Guides switched on or off: the Guide tab asks again.
            if before?.guidesEnabled != settings?.guidesEnabled { guide = nil; guideRef = nil }
            settingsStatus = nil
            return nil
        } catch {
            let m = (error as? Membership.Failure)?.message ?? "Couldn't save."
            settingsStatus = m
            return m
        }
    }

    // MARK: Guide

    func loadGuide(_ ref: PRRef, _ app: AppModel, refresh: Bool = false) async {
        guard let c = app.sync.config else { return }
        if guideRef != ref {
            guideRef = ref; guide = nil; expanded = []; collapsed = []; sourceShown = []; currentSection = nil; displayOpen = false
        }
        guideLoading = true
        defer { guideLoading = false }
        do {
            let g = try await AgentReviewAPI.guide(c, ref, refresh: refresh)
            guide = g
            reviewed = Set(g.reviewed); reviewedRef = ref
            guideStatus = nil
        } catch {
            guideStatus = (error as? Membership.Failure)?.message ?? "Couldn't make the guide."
        }
    }

    var layout: [GuideSectionLayout] {
        guard let g = guide else { return [] }
        return GuideLayout.sections(g, attributes: DiffViewerUI.shared.attributes, display: display, reviewed: reviewed, expanded: expanded, collapsed: collapsed)
    }

    /// "Go to guide section" (⌥⌘G, REV-37): the same as clicking the section in the outline.
    func jump(toSection id: String) {
        currentSection = id
        scrollTarget = "section:\(id)"
    }

    func toggleFold(_ row: GuideRow) {
        if row.collapsed { collapsed.remove(row.path); expanded.insert(row.path) } else { expanded.remove(row.path); collapsed.insert(row.path) }
    }

    func loadReviewed(_ ref: PRRef, _ app: AppModel) async {
        guard let c = app.sync.config, let r = try? await AgentReviewAPI.reviewed(c, ref) else { return }
        reviewed = Set(r); reviewedRef = ref
    }

    /// The Reviewed check (Guide and Changes tabs).
    @discardableResult
    func setReviewed(_ app: AppModel, ref: PRRef, path: String, _ on: Bool) async -> String? {
        guard let c = app.sync.config else { return "not connected" }
        do {
            reviewed = Set(try await AgentReviewAPI.setReviewed(c, ref, path: path, reviewed: on)); reviewedRef = ref
            // Marking a file reviewed folds it; unmarking opens it again.
            if on { expanded.remove(path) } else { collapsed.remove(path) }
            return nil
        } catch {
            let m = (error as? Membership.Failure)?.message ?? "Couldn't mark the file."
            guideStatus = m
            return m
        }
    }

    // MARK: Signing key

    func loadKey(_ app: AppModel) async {
        guard let c = app.sync.config else { return }
        do { key = try await AgentReviewAPI.signingKey(c); keyLoaded = true; keyStatus = nil } catch { keyStatus = (error as? Membership.Failure)?.message ?? "Couldn't load your key." }
    }

    func createKey(_ app: AppModel) async {
        guard let c = app.sync.config else { return }
        do { key = try await AgentReviewAPI.createSigningKey(c); keyLoaded = true; keyStatus = "New key made. Add it to GitHub as a signing key." } catch { keyStatus = (error as? Membership.Failure)?.message ?? "Couldn't make a key." }
    }

    func removeKey(_ app: AppModel) async {
        guard let c = app.sync.config else { return }
        do { try await AgentReviewAPI.removeSigningKey(c); key = nil; keyStatus = "Key removed." } catch { keyStatus = (error as? Membership.Failure)?.message ?? "Couldn't remove the key." }
    }

    // MARK: Live diff

    /// One poll of a session's diff. Returns whether it changed.
    @discardableResult
    func pollLive(_ app: AppModel, session: String) async -> Bool {
        guard let c = app.sync.config else { return false }
        var state = live[session] ?? LiveDiffState()
        do {
            let d = try await AgentReviewAPI.liveDiff(c, session: session, since: state.revision >= 0 ? state.revision : nil)
            let changed = state.apply(d)
            live[session] = state
            liveStatus[session] = nil
            return changed
        } catch {
            liveStatus[session] = (error as? Membership.Failure)?.message ?? "Couldn't read the agent's changes."
            return false
        }
    }

    // MARK: Conflicts

    /// "Resolve conflicts": the agent chat opens on a new chat with a draft about the conflict.
    @discardableResult
    func resolveConflicts(_ app: AppModel) async -> String? {
        guard let ref = PRDetailUI.shared.ref, let c = app.sync.config else { return nil }
        do {
            let conflicts = try await AgentReviewAPI.conflicts(c, ref)
            let text = ConflictDraft.text(conflicts)
            let chat = AgentChatModel.shared
            chat.newChat()
            chat.draft = text
            if !chat.open {
                chat.open = true
                chat.showHistory = false
                chat.state.ensureTab()
                Task { await chat.prepare(app) }
            }
            chat.focusRequest += 1
            lastDraft = text
            conflictStatus = nil
            return text
        } catch {
            conflictStatus = (error as? Membership.Failure)?.message ?? "Couldn't read the conflicts."
            return nil
        }
    }
}

// MARK: - Guide tab

struct PRGuideView: View {
    @Environment(AppModel.self) private var app
    @Environment(\.colorScheme) private var scheme
    let d: PullRequestDetail

    var body: some View {
        let ui = AgentReviewUI.shared
        let style = CodeStyle(app.workspace.mySettings, dark: scheme == .dark)
        HStack(spacing: 0) {
            if let g = ui.guide, g.enabled, !g.sections.isEmpty {
                GuideOutline(guide: g).frame(width: 248)
                Rectangle().fill(Color.cBorder).frame(width: 1)
            }
            VStack(spacing: 0) {
                GuideToolbar()
                if let s = ui.guideStatus { Text(s).font(.inter(12)).foregroundStyle(Color.cText2).padding(.horizontal, 16).padding(.vertical, 6).frame(maxWidth: .infinity, alignment: .leading).accessibilityIdentifier("guide-status") }
                ZStack(alignment: .topTrailing) {
                    content(style)
                    if ui.displayOpen { GuideDisplayPanel().padding(.trailing, 12).padding(.top, 4) }
                }
            }
        }
        .background(style.background)
        .task(id: "\(PRDetailUI.shared.ref?.description ?? "-")|\(ui.settings?.guidesEnabled ?? true)") {
            guard let r = PRDetailUI.shared.ref else { return }
            await DiffViewerUI.shared.open(r, app)
            if PRDetailUI.shared.diffRows.isEmpty { await PRDetailUI.shared.loadDiff(app) }
            if ui.guideRef != r || ui.guide == nil { await ui.loadGuide(r, app) }
        }
        .accessibilityIdentifier("pr-guide")
    }

    @ViewBuilder private func content(_ style: CodeStyle) -> some View {
        let ui = AgentReviewUI.shared
        if let g = ui.guide, !g.enabled {
            VStack(spacing: 8) {
                Text("Guides are off").font(.inter(14, .semibold)).foregroundStyle(Color.cText)
                Text("An admin can turn on pull request guides in Settings › Advanced › Other services.").font(.inter(12.5)).foregroundStyle(Color.cText3)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else if let g = ui.guide {
            ScrollViewReader { proxy in
                ScrollView {
                    // A plain stack (a guide is a handful of sections), so the outline can scroll to any of them.
                    VStack(alignment: .leading, spacing: 0) {
                        Color.clear.frame(height: 0).id("guide-top")
                        if let h = GuideLayout.hiddenText(ui.layout) {
                            Text(h).font(.inter(12)).foregroundStyle(Color.cText3).padding(.horizontal, 16).padding(.top, 12)
                        }
                        ForEach(Array(ui.layout.enumerated()), id: \.element.id) { i, s in
                            Color.clear.frame(height: 1).id("section:\(s.id)")
                            GuideSectionView(index: i + 1, layout: s, d: d, style: style)
                        }
                        Color.clear.frame(height: 80)
                    }
                    .padding(.horizontal, 16)
                    .frame(maxWidth: 1100, alignment: .leading)
                    .frame(maxWidth: .infinity)
                }
                .onChange(of: ui.scrollTarget) { _, t in
                    guard let t else { return }
                    DispatchQueue.main.async {
                        proxy.scrollTo(t, anchor: .top)
                        ui.scrollTarget = nil
                    }
                }
            }
            .onAppear { _ = g }
        } else {
            VStack(spacing: 10) {
                if ui.guideLoading { ProgressView().controlSize(.small) }
                Text(ui.guideLoading ? "Writing the guide…" : (ui.guideStatus ?? "No guide yet.")).font(.inter(13)).foregroundStyle(Color.cText2)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }
}

/// The sections in order, with their file counts; click to scroll there.
private struct GuideOutline: View {
    let guide: PRGuide

    var body: some View {
        let ui = AgentReviewUI.shared
        ScrollView {
            VStack(alignment: .leading, spacing: 2) {
                Text("Guide").font(.inter(12, .semibold)).foregroundStyle(Color.cText3).padding(.horizontal, 10).padding(.bottom, 6)
                ForEach(Array(guide.sections.enumerated()), id: \.element.id) { i, s in
                    Button {
                        ui.jump(toSection: s.id)
                    } label: {
                        HStack(alignment: .top, spacing: 8) {
                            Text("\(i + 1)").font(.inter(11, .semibold)).foregroundStyle(s.isCore ? Color.cAccent : Color.cText3)
                                .frame(width: 18, height: 18).background(Circle().fill((s.isCore ? Color.cAccent : Color.cText3).opacity(0.12)))
                            VStack(alignment: .leading, spacing: 2) {
                                Text(s.title).font(.inter(12.5, .medium)).foregroundStyle(Color.cText).lineLimit(2).multilineTextAlignment(.leading)
                                let done = s.files.filter { ui.reviewed.contains($0) }.count
                                Text("\(s.files.count) \(s.files.count == 1 ? "file" : "files")\(done > 0 ? " · \(done) reviewed" : "")").font(.inter(11)).foregroundStyle(Color.cText3)
                            }
                            Spacer(minLength: 0)
                        }
                        .padding(.horizontal, 10).padding(.vertical, 7)
                        .background(RoundedRectangle(cornerRadius: 6).fill(ui.currentSection == s.id ? Color.cSelected : Color.clear))
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                }
                Text(GuideLayout.progress(guide, reviewed: ui.reviewed)).font(.inter(11.5)).foregroundStyle(Color.cText3).padding(.horizontal, 10).padding(.top, 10)
            }
            .padding(.vertical, 14).padding(.horizontal, 8)
        }
        .background(Color.cPanel)
    }
}

private struct GuideToolbar: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ui = AgentReviewUI.shared
        HStack(spacing: 10) {
            Image(systemName: "text.book.closed").font(.system(size: 12)).foregroundStyle(Color.cText2)
            if let g = ui.guide, g.enabled {
                Text("\(g.sections.count) \(g.sections.count == 1 ? "section" : "sections")").font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                if let m = g.model { Text("Written by \(m)").font(.inter(12)).foregroundStyle(Color.cText3) }
            } else if ui.guideLoading {
                ProgressView().controlSize(.mini)
            }
            Spacer()
            if ui.guide?.enabled == true {
                Button {
                    if let r = PRDetailUI.shared.ref { Task { await ui.loadGuide(r, app, refresh: true) } }
                } label: {
                    Label("Rewrite", systemImage: "arrow.clockwise").font(.inter(12, .medium)).foregroundStyle(Color.cText2)
                }
                .buttonStyle(.plain).disabled(ui.guideLoading).help("Ask the model for a new guide")
                Button { ui.displayOpen.toggle() } label: {
                    HStack(spacing: 5) {
                        Image(systemName: "slider.horizontal.3").font(.system(size: 11))
                        Text("Display").font(.inter(12, .medium))
                        Image(systemName: "chevron.down").font(.system(size: 8, weight: .semibold))
                    }
                    .foregroundStyle(ui.displayOpen ? Color.cText : Color.cText2)
                    .padding(.horizontal, 9).frame(height: 26)
                    .background(RoundedRectangle(cornerRadius: 6).fill(ui.displayOpen ? Color.cSelected : Color.clear))
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                }
                .buttonStyle(.plain).accessibilityIdentifier("guide-display")
            }
        }
        .padding(.horizontal, 12).frame(height: 40)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
    }
}

/// Display options inside the Guide tab (REV-16).
struct GuideDisplayPanel: View {
    var body: some View {
        let ui = AgentReviewUI.shared
        VStack(alignment: .leading, spacing: 12) {
            row("Minimize tests", detail: "Test diffs stay folded until you open them") { DiffSwitch(on: ui.display.minimizeTests) { ui.display.minimizeTests.toggle() } }
            row("Test files", detail: "Preview lists the test cases") {
                HStack(spacing: 2) {
                    ForEach(GuideTestFiles.allCases, id: \.rawValue) { m in
                        Button { ui.display.testFiles = m } label: {
                            Text(m.title).font(.inter(11.5, .medium)).foregroundStyle(ui.display.testFiles == m ? Color.cText : Color.cText2)
                                .padding(.horizontal, 8).frame(height: 22)
                                .background(RoundedRectangle(cornerRadius: 5).fill(ui.display.testFiles == m ? Color.cPanelRaised : Color.clear))
                        }
                        .buttonStyle(.plain)
                    }
                }
                .padding(2).background(RoundedRectangle(cornerRadius: 6).fill(Color.cHover))
            }
            Divider()
            row("Hide generated", detail: nil) { DiffSwitch(on: ui.display.hideGenerated) { ui.display.hideGenerated.toggle() } }
            row("Hide reviewed", detail: "Files you marked reviewed") { DiffSwitch(on: ui.display.hideReviewed) { ui.display.hideReviewed.toggle() } }
        }
        .padding(14).frame(width: 300)
        .background(RoundedRectangle(cornerRadius: 10).fill(Color.cPanelRaised).shadow(color: .black.opacity(0.14), radius: 14, y: 6))
        .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Color.cBorder, lineWidth: 1))
        .accessibilityIdentifier("guide-display-panel")
    }

    private func row<C: View>(_ title: String, detail: String?, @ViewBuilder _ control: () -> C) -> some View {
        HStack(alignment: .center) {
            VStack(alignment: .leading, spacing: 2) {
                Text(title).font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                if let detail { Text(detail).font(.inter(11)).foregroundStyle(Color.cText3) }
            }
            Spacer()
            control()
        }
    }
}

private struct GuideSectionView: View {
    let index: Int
    let layout: GuideSectionLayout
    let d: PullRequestDetail
    let style: CodeStyle

    var body: some View {
        let s = layout.section
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 10) {
                Text("\(index)").font(.inter(12, .semibold)).foregroundStyle(s.isCore ? Color.cAccent : Color.cText2)
                    .frame(width: 22, height: 22).background(Circle().fill((s.isCore ? Color.cAccent : Color.cText3).opacity(0.13)))
                Text(s.title).font(.inter(16, .semibold)).foregroundStyle(Color.cText)
                Text(PRGuide.kindTitle(s)).font(.inter(10.5, .medium)).foregroundStyle(s.isCore ? Color.cAccent : Color.cText2)
                    .padding(.horizontal, 6).frame(height: 18).background(RoundedRectangle(cornerRadius: 4).fill((s.isCore ? Color.cAccent : Color.cText3).opacity(0.12)))
                Spacer()
            }
            if !s.explanation.isEmpty { PRMarkdown(text: s.explanation, size: 13.5).padding(.leading, 32) }
            VStack(alignment: .leading, spacing: 0) {
                ForEach(layout.rows) { row in GuideFile(row: row, d: d, style: style) }
                if layout.hidden > 0 {
                    Text("\(layout.hidden) more hidden by display options").font(.inter(11.5)).foregroundStyle(Color.cText3).padding(.top, 8)
                }
            }
        }
        .padding(.top, 26)
    }
}

/// One file of a section: its header with the Reviewed check, then its diff, the list of its
/// test cases, or nothing when folded.
private struct GuideFile: View {
    @Environment(AppModel.self) private var app
    let row: GuideRow
    let d: PullRequestDetail
    let style: CodeStyle

    var body: some View {
        let ui = AgentReviewUI.shared
        let file = DiffViewerUI.shared.files.first { $0.path == row.path }
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Button { ui.toggleFold(row) } label: {
                    Image(systemName: row.collapsed ? "chevron.right" : "chevron.down").font(.system(size: 9, weight: .semibold)).foregroundStyle(Color.cText3).frame(width: 14)
                }
                .buttonStyle(.plain)
                if let file { DiffStatusIcon(file: file, style: style) }
                Text(row.path).font(.system(size: 12, design: .monospaced)).foregroundStyle(Color.cText).lineLimit(1).truncationMode(.head)
                if row.category != .implementation { pill(row.category.title) }
                Spacer(minLength: 8)
                if let file, file.additions + file.deletions > 0 {
                    Text("+\(file.additions)").font(.system(size: 11, design: .monospaced)).foregroundStyle(style.colors.added.color)
                    Text("−\(file.deletions)").font(.system(size: 11, design: .monospaced)).foregroundStyle(style.colors.removed.color)
                }
                ReviewedCheck(path: row.path)
            }
            .padding(.horizontal, 12).frame(height: 36)
            .background(RoundedRectangle(cornerRadius: 8).fill(Color.cPanelRaised))
            .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
            .padding(.top, 10)
            if !row.collapsed, let file {
                if row.testPreview && !ui.sourceShown.contains(row.path) {
                    testPreview(file)
                } else {
                    DiffFileBody(file: file, d: d, style: style)
                }
            }
        }
    }

    private func testPreview(_ file: DiffFile) -> some View {
        let cases = TestPreview.cases(in: file)
        return VStack(alignment: .leading, spacing: 6) {
            Text(cases.isEmpty ? "No test cases found in this diff." : "\(cases.count) test \(cases.count == 1 ? "case" : "cases")").font(.inter(12, .medium)).foregroundStyle(Color.cText2)
            ForEach(cases, id: \.self) { c in
                Label(c, systemImage: "checkmark.diamond").font(.system(size: 12, design: .monospaced)).foregroundStyle(Color.cText)
            }
            Button("Show source") { AgentReviewUI.shared.sourceShown.insert(row.path) }.buttonStyle(.plain).font(.inter(12, .medium)).foregroundStyle(Color.cAccent)
        }
        .padding(14).frame(maxWidth: .infinity, alignment: .leading)
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1).padding(.top, -1))
    }

    private func pill(_ s: String) -> some View {
        Text(s).font(.inter(10.5, .medium)).foregroundStyle(Color.cText2).padding(.horizontal, 6).frame(height: 18).background(RoundedRectangle(cornerRadius: 4).fill(Color.cHover))
    }
}

/// "Reviewed": a check on a file's header (Guide and Changes tabs).
struct ReviewedCheck: View {
    @Environment(AppModel.self) private var app
    let path: String

    var body: some View {
        let ui = AgentReviewUI.shared
        let on = ui.reviewed.contains(path) && ui.reviewedRef == PRDetailUI.shared.ref
        Button {
            guard let r = PRDetailUI.shared.ref else { return }
            Task { await ui.setReviewed(app, ref: r, path: path, !on) }
        } label: {
            HStack(spacing: 5) {
                Image(systemName: on ? "checkmark.square.fill" : "square").font(.system(size: 12)).foregroundStyle(on ? Color.cAccent : Color.cText3)
                Text("Reviewed").font(.inter(11.5, .medium)).foregroundStyle(on ? Color.cText : Color.cText3)
            }
        }
        .buttonStyle(.plain).help(on ? "Mark as not reviewed" : "Mark as reviewed")
        .accessibilityIdentifier("reviewed-\(path)")
    }
}

// MARK: - Settings

/// Settings › Integrations › GitHub: pull request guides (REV-15) and the coding sessions'
/// signed-commits rule (REV-27). Admins change them; everyone sees them.
struct PullRequestReviewSettingsSection: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ui = AgentReviewUI.shared
        let s = ui.settings ?? CodeReviewSettings()
        let admin = app.workspace.me?.isAdmin == true
        SettingsSection(title: "Pull requests", detail: admin ? nil : "Set by workspace admins.") {
            SettingsRow(label: "Generate pull request guides", detail: "A Guide tab beside the diff splits each pull request into explained sections, core changes first.") {
                toggle("Generate pull request guides", s.guidesEnabled, enabled: admin) { await ui.updateSettings(app, CodeReviewSettingsChange(guidesEnabled: $0)) }
            }
            SettingsRow(label: "Guide model", detail: "Guides use the workspace's AI provider (Settings › Tangent Agent).", last: true) {
                Picker("", selection: Binding(get: { s.guideModel ?? "" }, set: { v in Task { await ui.updateSettings(app, CodeReviewSettingsChange(guideModel: .some(v.isEmpty ? nil : v))) } })) {
                    Text("Workspace coding model").tag("")
                    ForEach(ui.models) { m in Text(m.label).tag(m.id) }
                    if let m = s.guideModel, !ui.models.contains(where: { $0.id == m }) { Text(m).tag(m) }
                }
                .labelsHidden().fixedSize().disabled(!admin || !s.guidesEnabled)
            }
        }
        .id("github-pull-requests")
        SettingsSection(title: "Coding sessions", detail: ui.settingsStatus) {
            SettingsRow(label: "Require signed commits", detail: "Commits coding sessions make must be signed with the key of the person they work for (Signing settings in the session). Without a key, a session can't commit for that person.", last: true) {
                toggle("Require signed commits", s.requireSignedCommits, enabled: admin) { await ui.updateSettings(app, CodeReviewSettingsChange(requireSignedCommits: $0)) }
            }
        }
        .id("github-coding-sessions")
        .task(id: app.workspace.meId) { await ui.loadSettings(app) }
    }

    private func toggle(_ label: String, _ value: Bool, enabled: Bool, _ set: @escaping (Bool) async -> String?) -> some View {
        Toggle(label, isOn: Binding(get: { value }, set: { v in Task { _ = await set(v) } }))
            .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small).disabled(!enabled)
    }
}

/// Settings › Code & reviews › Commit signing: my key for coding sessions (REV-27).
struct CommitSigningSection: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ui = AgentReviewUI.shared
        let required = AgentReviewUI.shared.settings?.requireSignedCommits ?? false
        SettingsSection(title: "Commit signing", detail: SigningKeyText.required(required)) {
            if let k = ui.key {
                SettingsRow(label: "Commit signing key", detail: "\(k.fingerprint) · \(SigningKeyText.instructions)") {
                    HStack(spacing: 8) {
                        Button("Copy") { app.copy(k.publicKey) }.font(.inter(12, .medium))
                        Button("Remove") { Task { await ui.removeKey(app) } }.font(.inter(12, .medium))
                    }
                }
                Text(k.publicKey).font(.system(size: 11, design: .monospaced)).foregroundStyle(Color.cText2).textSelection(.enabled)
                    .lineLimit(3).padding(10).frame(maxWidth: .infinity, alignment: .leading)
                    .background(RoundedRectangle(cornerRadius: 6).fill(Color.cHover))
                    .padding(.vertical, 10)
                    .accessibilityIdentifier("signing-public-key")
                SettingsRow(label: "Replace the key", detail: "Makes a new key; add the new one to GitHub too.", last: true) {
                    Button("Generate new key") { Task { await ui.createKey(app) } }.font(.inter(12, .medium))
                }
            } else {
                SettingsRow(label: "Commit signing key", detail: ui.keyLoaded ? SigningKeyText.none : "Loading…", last: true) {
                    Button("Generate key") { Task { await ui.createKey(app) } }.font(.inter(12, .medium)).disabled(!ui.keyLoaded)
                }
            }
            if let s = ui.keyStatus { Text(s).font(.inter(12)).foregroundStyle(Color.cText2).padding(.bottom, 8) }
        }
        .task(id: app.workspace.meId) {
            await ui.loadKey(app)
            if ui.settings == nil { await ui.loadSettings(app) }
        }
    }
}

// MARK: - Live agent diff (REV-36)

/// In the agent session card: what the coding run has changed so far, committed or not,
/// refreshed while the agent works.
struct AgentLiveDiffBlock: View {
    @Environment(AppModel.self) private var app
    @Environment(\.colorScheme) private var scheme
    let session: AgentSession

    var body: some View {
        let ui = AgentReviewUI.shared
        let state = ui.live[session.id]
        let open = ui.liveOpen.contains(session.id)
        VStack(alignment: .leading, spacing: 8) {
            if let state, !(state.isEmpty && state.refusal == nil && state.commits.isEmpty) {
                Button { if open { ui.liveOpen.remove(session.id) } else { ui.liveOpen.insert(session.id) } } label: {
                    HStack(spacing: 6) {
                        Image(systemName: open ? "chevron.down" : "chevron.right").font(.system(size: 9, weight: .semibold)).foregroundStyle(Color.cText3)
                        Image(systemName: "plusminus").font(.system(size: 11)).foregroundStyle(Color.cText2)
                        Text("Changes").font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                        Text(state.summary).font(.inter(12)).foregroundStyle(Color.cText2)
                        if state.working {
                            HStack(spacing: 4) { Circle().fill(Color(hexString: "#2F9E6E")).frame(width: 6, height: 6); Text("Live").font(.inter(11, .medium)) }
                                .foregroundStyle(Color(hexString: "#2F9E6E")).padding(.horizontal, 6).frame(height: 18)
                                .background(Capsule().fill(Color(hexString: "#2F9E6E").opacity(0.12)))
                        }
                        if let b = state.branch { Text(b).font(.system(size: 11, design: .monospaced)).foregroundStyle(Color.cText3).lineLimit(1) }
                        Spacer(minLength: 0)
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain).accessibilityIdentifier("live-diff-\(session.id)")
                if open { details(state) }
            }
            if let e = ui.liveStatus[session.id] { Text(e).font(.inter(11.5)).foregroundStyle(Color.cText3) }
        }
        // Keyed on whether the session works: a follow-up prompt that puts a finished session
        // back to work (synced status) starts the polling again.
        .task(id: LiveDiffPoll.key(session: session.id, working: session.status.isWorking)) {
            let id = session.id
            // Poll while the agent works; once it stopped, one last read.
            while !Task.isCancelled {
                await ui.pollLive(app, session: id)
                ui.cardPolls[id, default: 0] += 1
                let synced = app.workspace.agentSessions.first { $0.id == id }?.status.isWorking ?? false
                guard let secs = LiveDiffPoll.next(serverWorking: ui.live[id]?.working, sessionWorking: synced) else { break }
                try? await Task.sleep(for: .seconds(secs))
            }
        }
    }

    static func date(_ s: String) -> Date? {
        let f = ISO8601DateFormatter()
        f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        if let d = f.date(from: s) { return d }
        f.formatOptions = [.withInternetDateTime]
        return f.date(from: s)
    }

    @ViewBuilder private func details(_ state: LiveDiffState) -> some View {
        let style = CodeStyle(app.workspace.mySettings, dark: scheme == .dark)
        VStack(alignment: .leading, spacing: 8) {
            if let sig = state.signing {
                if let r = sig.reason {
                    Label(r, systemImage: sig.canCommit ? "info.circle" : "exclamationmark.triangle.fill").font(.inter(12)).foregroundStyle(sig.canCommit ? Color.cText2 : Color(hexString: "#D9822B"))
                } else if let p = sig.person {
                    Label("Commits are signed with \(p)'s key\(sig.fingerprint.map { " (\($0))" } ?? "")", systemImage: "signature").font(.inter(12)).foregroundStyle(Color.cText2).lineLimit(1)
                }
            }
            if let r = state.refusal {
                Label(r, systemImage: "xmark.octagon.fill").font(.inter(12)).foregroundStyle(Color(hexString: "#E5484D")).fixedSize(horizontal: false, vertical: true)
            }
            ForEach(state.commits, id: \.sha) { c in
                HStack(spacing: 6) {
                    Text(c.short).font(.system(size: 11.5, design: .monospaced)).foregroundStyle(Color.cText2)
                    Text(c.message).font(.inter(12)).foregroundStyle(Color.cText).lineLimit(1)
                    if c.verified {
                        Label("Verified", systemImage: "checkmark.seal.fill").font(.inter(11, .medium)).foregroundStyle(Color(hexString: "#2F9E6E"))
                    } else {
                        Text("Unsigned").font(.inter(11, .medium)).foregroundStyle(Color.cText3)
                    }
                }
            }
            ForEach(state.files) { f in
                VStack(alignment: .leading, spacing: 0) {
                    HStack(spacing: 8) {
                        DiffStatusIcon(file: f, style: style)
                        Text(f.path).font(.system(size: 12, design: .monospaced)).foregroundStyle(Color.cText).lineLimit(1).truncationMode(.head)
                        if state.uncommitted.contains(f.path) {
                            Text("Uncommitted").font(.inter(10.5, .medium)).foregroundStyle(Color(hexString: "#D9822B"))
                                .padding(.horizontal, 6).frame(height: 18).background(RoundedRectangle(cornerRadius: 4).fill(Color(hexString: "#D9822B").opacity(0.12)))
                        }
                        Spacer(minLength: 6)
                        Text("+\(f.additions)").font(.system(size: 11, design: .monospaced)).foregroundStyle(style.colors.added.color)
                        Text("−\(f.deletions)").font(.system(size: 11, design: .monospaced)).foregroundStyle(style.colors.removed.color)
                    }
                    .padding(.horizontal, 10).frame(height: 30)
                    .background(Color.cPanel)
                    ForEach(f.hunks) { h in
                        Text(h.header).font(.system(size: 11, design: .monospaced)).foregroundStyle(Color.cText3).padding(.horizontal, 10).padding(.vertical, 3)
                            .frame(maxWidth: .infinity, alignment: .leading).background(Color.cHover)
                        ForEach(h.lines) { l in
                            HStack(spacing: 0) {
                                Text(l.kind == .added ? "+" : l.kind == .removed ? "−" : " ").frame(width: 16)
                                Text(l.text.isEmpty ? " " : l.text).lineLimit(1)
                                Spacer(minLength: 0)
                            }
                            .font(.system(size: 11.5, design: .monospaced)).foregroundStyle(Color.cText)
                            .padding(.horizontal, 8).frame(height: 18)
                            .background(style.lineTint(l.kind == .context ? nil : l.kind))
                        }
                    }
                }
                .clipShape(RoundedRectangle(cornerRadius: 7))
                .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
            }
            if let u = state.updatedAt.flatMap(Self.date) { Text("Updated \(DateText.relative(u))\(state.refreshes > 0 ? " · refreshed \(state.refreshes)×" : "")").font(.inter(11)).foregroundStyle(Color.cText3) }
        }
    }
}

// MARK: - Resolve conflicts (REV-38)

/// The pull request header's "Resolve conflicts", shown while GitHub reports conflicts.
struct ResolveConflictsButton: View {
    @Environment(AppModel.self) private var app
    let d: PullRequestDetail

    var body: some View {
        if ConflictDraft.shows(d) {
            Button { Task { await AgentReviewUI.shared.resolveConflicts(app) } } label: {
                HStack(spacing: 5) {
                    Image(systemName: "sparkles").font(.system(size: 11))
                    Text("Resolve conflicts").font(.inter(12.5, .medium))
                }
                .foregroundStyle(Color.cText).padding(.horizontal, 9).frame(height: 26)
                .background(RoundedRectangle(cornerRadius: 6).fill(Color.cPanelRaised))
                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
            }
            .buttonStyle(.plain).help("Open an agent chat drafted to fix the merge conflicts")
            .accessibilityIdentifier("pr-resolve-conflicts")
        }
    }
}
