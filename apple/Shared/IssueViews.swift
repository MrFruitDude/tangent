import SwiftUI
import TangentKit
#if os(macOS)
import AppKit
#endif

/// Drop keyboard focus so single-key shortcuts work (macOS focuses the first field on appear).
@MainActor func resignTextFocus() {
    #if os(macOS)
    DispatchQueue.main.async { NSApp.keyWindow?.makeFirstResponder(nil) }
    #endif
}

// MARK: Property chips (used by the new-issue dialog and the detail panel)

struct StatusMenu: View {
    @Environment(AppModel.self) private var app
    let teamId: String
    let stateId: String?
    let onPick: (String) -> Void

    var body: some View {
        let ws = app.workspace
        IssuePropertyMenu(.status) {
            ForEach(ws.teamStates(teamId)) { s in
                Button { onPick(s.id) } label: { Text(s.name) }
            }
        } label: {
            Chip { StatusIcon(state: stateId.flatMap { ws.states[$0] }, size: 13); Text(stateId.flatMap { ws.states[$0]?.name } ?? "Status") }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
    }
}

struct PriorityMenu: View {
    let priority: Priority
    let onPick: (Priority) -> Void

    var body: some View {
        IssuePropertyMenu(.priority) {
            ForEach(Priority.menuOrder, id: \.self) { p in Button(p.title) { onPick(p) } }
        } label: {
            Chip { PriorityIcon(priority: priority, size: 14); Text(priority == .none ? "Priority" : priority.title).placeholderInk(priority == .none) }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
    }
}

struct AssigneeMenu: View {
    @Environment(AppModel.self) private var app
    let assigneeId: String?
    let teamId: String?
    /// Someone invited who has not joined yet (MEM-21, InviteAssignViews.swift).
    var pendingEmail: String? = nil
    /// The issues "Invite and assign…" names; nil hides it (the composer).
    var inviteTarget: InviteAssignUI.Target? = nil
    /// Agents after people: picking one delegates the issue and the person
    /// assigned stays (`Workspace.assignableAgents`, `AssigneePick`). Empty hides them.
    var agents: [User] = []
    var delegateId: String? = nil
    var onDelegate: ((String?) -> Void)? = nil
    /// The issue has its own Delegate row (the detail view): the chip never shows the agent.
    var delegateShownElsewhere = false
    /// Quick suggestions listed first (AI-50, TriageSuggestionViews.swift).
    var suggested: [String] = []
    let onPick: (String?) -> Void

    private func assignees(_ ws: Workspace) -> [User] {
        if case .issues(let ids) = inviteTarget { return ws.assignablePeople(issues: ids) }
        return ws.assignablePeople(teams: teamId.map { [$0] } ?? [])
    }

    var body: some View {
        let ws = app.workspace
        let chip = AssigneeChip.content(assigneeId: assigneeId, pendingEmail: pendingEmail, delegateId: delegateId, delegateShownElsewhere: delegateShownElsewhere)
        let user = assigneeId.flatMap { ws.users[$0] }
        IssuePropertyMenu(.assignee) {
            let people = assignees(ws)
            let picks = suggested.compactMap { id in people.first { $0.id == id && id != assigneeId } }
            if !picks.isEmpty { Section("Suggestions") { ForEach(picks) { u in Button(u.name) { onPick(u.id) } } } }
            Button("No assignee") { onPick(nil) }
            Divider()
            ForEach(people) { u in Button(u.name) { onPick(u.id) } }
            if let onDelegate, !agents.isEmpty {
                Section("Agents") {
                    ForEach(agents) { a in
                        Button { onDelegate(a.id) } label: {
                            if a.id == delegateId { Label("\(a.name) · delegate", systemImage: "checkmark") } else { Text(a.name) }
                        }
                    }
                    if delegateId != nil { Button("Remove delegate") { onDelegate(nil) } }
                }
            }
            if let inviteTarget, InviteAssignUI.mayInvite(app) {
                Divider()
                Button("Invite and assign…") { InviteAssignUI.shared.start(inviteTarget) }
            }
        } label: {
            Chip {
                switch chip {
                case .invited(let email): InvitedChipLabel(email: email)
                case .agent(let id): let agent = ws.users[id]; Avatar(user: agent, size: 16); Text(agent?.name ?? "Agent").help(agent?.name ?? "Agent")
                case .person, .none: Avatar(user: user, size: 16); Text(user?.name ?? "Assignee").placeholderInk(user == nil).help(user?.name ?? "Assignee")
                }
            }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .modifier(InviteAssignPresenter(target: inviteTarget))
    }
}

struct LabelsMenu: View {
    @Environment(AppModel.self) private var app
    let labelIds: [String]
    /// The issue's team: only the workspace's and this team's labels are offered.
    var teamId: String? = nil
    /// The issue the menu edits; "New label…" opens the picker for it (none in the composer).
    var issueId: String? = nil
    /// Quick suggestions listed first (AI-50, TriageSuggestionViews.swift).
    var suggested: [String] = []
    /// PROP-13: one chip per label (the issue sidebar), each with its own hover help, instead of
    /// one chip summing them up. Any chip opens the same menu.
    var chipPerLabel = false
    let onToggle: (String) -> Void

    var body: some View {
        let ws = app.workspace
        let chosen = labelIds.compactMap { ws.labels[$0] }
        Group {
            if chipPerLabel && !chosen.isEmpty {
                FlowLayout(spacing: 4) {
                    ForEach(chosen) { l in
                        IssuePropertyMenu(.labels) { items } label: {
                            Chip { LabelDot(color: l.color); Text(ws.labelPath(l)).lineLimit(1) }
                                .help(ws.labelTooltip(l.id) ?? ws.labelPath(l))
                        }
                        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                        .accessibilityIdentifier("issue-label-chip")
                    }
                }
            } else {
                IssuePropertyMenu(.labels) { items } label: {
                    Chip {
                        if chosen.isEmpty {
                            Image(systemName: "tag").font(.system(size: 11)); Text("Labels")
                        } else {
                            HStack(spacing: -3) { ForEach(chosen) { LabelDot(color: $0.color) } }
                            Text(chosen.count == 1 ? chosen[0].name : "\(chosen.count) labels")
                        }
                    }
                    .help(chosen.compactMap { ws.labelTooltip($0.id) }.joined(separator: "\n"))
                }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            }
        }
        .modifier(LabelCreatePrompt(teamId: teamId, issueId: issueId, labelIds: labelIds, onToggle: onToggle))
    }

    @ViewBuilder private var items: some View {
        let ws = app.workspace
        Group {
            let picks = suggested.compactMap { ws.labels[$0] }.filter { !labelIds.contains($0.id) }
            if !picks.isEmpty { Section("Suggestions") { ForEach(picks) { l in Button(l.name) { onToggle(l.id) } } } }
            LabelMenuItems(labelIds: labelIds, teamId: teamId, onToggle: onToggle)
            Divider()
            #if os(macOS)
            // On the Mac an issue's labels are created in the command menu's picker.
            if let issueId {
                Button("New label…") { app.palette = .labels([issueId]) }
            } else {
                Button("New label…") { app.labelUI.promptFor = LabelCreatePrompt.composer }
            }
            #else
            Button("New label…") { app.labelUI.promptFor = issueId ?? LabelCreatePrompt.composer }
            #endif
        }
    }
}

/// How a `Chip` draws: outlined (the default, in bars, forms and lists), or plain in the issue
/// sidebar, where each property is a bare icon and value with a hover fill.
enum ChipLook { case outlined, plain }

extension View {
    /// An unset property's placeholder ("Priority", "Cycle") in ink 3
    /// values; a set value keeps the chip's ink.
    @ViewBuilder func placeholderInk(_ unset: Bool) -> some View {
        if unset { foregroundStyle(Color.cText3) } else { self }
    }
}

private struct ChipLookKey: EnvironmentKey { static let defaultValue = ChipLook.outlined }

extension EnvironmentValues {
    // Menus and flowing labels measure their chips at ideal size. Bound that
    // measurement before a long value can expand the entire property column.
    @Entry var issueChipWidth: CGFloat? = nil

    var chipLook: ChipLook {
        get { self[ChipLookKey.self] }
        set { self[ChipLookKey.self] = newValue }
    }
}

struct Chip<Content: View>: View {
    @ViewBuilder var content: Content
    @Environment(\.chipLook) private var look
    @Environment(\.issueChipWidth) private var width
    @State private var hovered = false
    var body: some View {
        switch look {
        case .outlined:
            HStack(spacing: 6) { content }
                .font(.inter(12.5, .medium))
                .foregroundStyle(Color.cText2)
                .padding(.horizontal, 9).frame(maxWidth: width, alignment: .leading).frame(height: 26)
                .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
        case .plain:
            HStack(spacing: 9) { content }
                .font(.inter(13, .medium))
                .foregroundStyle(Color.cText)
                .padding(.horizontal, 6).frame(maxWidth: width, alignment: .leading).frame(height: 28)
                .background(hovered ? Color.cHover : .clear, in: RoundedRectangle(cornerRadius: 6))
                .contentShape(Rectangle())
                .onHover { hovered = $0 }
        }
    }
}


// MARK: New issue dialog

struct NewIssueView: View {
    @Environment(AppModel.self) private var app
    @FocusState private var titleFocused: Bool
    /// On a phone the composer fills its sheet: no card, no shadow.
    var compact = false

    var body: some View {
        @Bindable var app = app
        if let draft = app.newIssue {
            let ws = app.workspace
            VStack(alignment: .leading, spacing: 0) {
                HStack(spacing: 6) {
                    Menu {
                        ForEach(ws.sortedTeams) { t in
                            Button(t.name) {
                                // Keeps what the new team allows (labels by name, estimate on its
                                // scale); drops its status and cycle for the new team's.
                                if let d = app.newIssue { app.newIssue?.take(ws.move(d.fields, toTeam: t.id)) }
                            }
                        }
                    } label: {
                        Text(ws.teams[draft.teamId]?.key ?? "Team").font(.inter(12, .medium)).foregroundStyle(Color.cText2)
                            .padding(.horizontal, 7).frame(height: 22)
                            .background(Color.cHover, in: RoundedRectangle(cornerRadius: 5))
                    }
                    .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                    Image(systemName: "chevron.right").font(.system(size: 9, weight: .semibold)).foregroundStyle(Color.cText3)
                    if let other = draft.relatedTo.flatMap({ ws.issues[$0] }), draft.parentId == nil {
                        Text("New issue related to").font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                        Text(ws.identifier(other)).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                        Button { app.newIssue?.relatedTo = nil } label: {
                            Image(systemName: "xmark.circle.fill").font(.system(size: 11)).foregroundStyle(Color.cText3)
                        }.buttonStyle(.plain).help("Not related")
                    } else if let parent = draft.parentId.flatMap({ ws.issues[$0] }) {
                        Text("New sub-issue of").font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                        Text(ws.identifier(parent)).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                        Button { app.newIssue?.parentId = nil } label: {
                            Image(systemName: "xmark.circle.fill").font(.system(size: 11)).foregroundStyle(Color.cText3)
                        }.buttonStyle(.plain).help("Not a sub-issue")
                    } else {
                        Text("New issue").font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                    }
                    ComposerTemplateMenu(draft: draft).padding(.leading, 6)
                    Spacer()
                    Button { app.newIssue = nil } label: { Image(systemName: "xmark").font(.system(size: 12, weight: .medium)).foregroundStyle(Color.cText3) }
                        .buttonStyle(.plain).keyboardShortcut(.cancelAction)
                }
                .padding(.horizontal, 18).padding(.top, 16)
                ComposerNotices(draft: draft)

                // A form template asks its own questions in place of the title and description.
                if let form = app.composerTemplate, form.isForm {
                    ScrollView { ComposerFormFields(draft: draft, template: form).padding(.bottom, 4) }
                        .frame(maxHeight: compact ? .infinity : 420).fixedSize(horizontal: false, vertical: !compact)
                } else {
                // Vertical, so a paste keeps its lines: several lines create several issues.
                // A Return still submits (`Workspace.composerTitleChange`, HierarchyViews.swift).
                TextField("Issue title", text: app.composerTitleBinding, axis: .vertical)
                    .lineLimit(1...8)
                    .textFieldStyle(.plain).font(.inter(19, .semibold)).foregroundStyle(Color.cText)
                    .focused($titleFocused)
                    .padding(.horizontal, 18).padding(.top, 16)
                    .onSubmit { app.submitNewIssue() }
                let editor = MarkdownEditor(text: Binding(get: { app.newIssue?.description ?? "" }, set: { app.newIssue?.description = $0 }),
                                            placeholder: "Add description…", size: 14, onSubmit: { app.submitNewIssue() }, name: "new-description", prompts: true)
                if compact {
                    // The editor reports its whole height (photos included); the phone sheet
                    // scrolls it instead of letting it spill over the bars below.
                    ScrollView { editor.padding(.horizontal, 18).padding(.top, 10).padding(.bottom, 12) }
                        .scrollDismissesKeyboard(.interactively)
                        .frame(maxHeight: .infinity)
                } else {
                    // Grows with the text from a few lines' room up to 320 pt (the card
                    // measures its content, below), instead of always opening 320 pt tall.
                    // Past 320 pt it scrolls inside the card: the editor always reports its
                    // whole height, which used to run out over the chips and the footer.
                    ComposerDescriptionScroll(editor: editor)
                        .padding(.horizontal, 18).padding(.top, 10)
                }
                #if os(iOS)
                ComposerFormatBar(editor: "new-description").padding(.top, 10)
                #endif
                }

                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        StatusMenu(teamId: draft.teamId, stateId: draft.stateId) { app.newIssue?.stateId = $0 }
                        PriorityMenu(priority: draft.priority) { app.newIssue?.priority = $0 }
                        AssigneeMenu(assigneeId: draft.assigneeId, teamId: draft.teamId, agents: ws.assignableAgents(teams: [draft.teamId]), delegateId: draft.delegateId,
                                     onDelegate: { app.newIssue?.delegateId = $0 }, suggested: QuickHintRules.suggested(TriageSuggestionsModel.shared.hints, property: "assignee")) { app.newIssue?.assigneeId = $0 }
                        LabelsMenu(labelIds: draft.labelIds, teamId: draft.teamId, suggested: QuickHintRules.suggested(TriageSuggestionsModel.shared.hints, property: "label")) { id in
                            if let current = app.newIssue?.labelIds { app.newIssue?.labelIds = ws.labelsAfterToggle(current, id) }
                        }
                        ProjectMenu(teamId: draft.teamId, projectId: draft.projectId) {
                            app.newIssue?.projectId = $0
                            if let m = draft.milestoneId, ws.milestones[m]?.projectId != $0 { app.newIssue?.milestoneId = nil }
                        }
                        ComposerMilestonePicker(draft: draft)
                        if app.workspace.teams[draft.teamId]?.cyclesEnabled == true {
                            CycleMenu(teamId: draft.teamId, cycleId: draft.cycleId) { app.newIssue?.cycleId = $0 }
                        }
                        RepeatMenu(value: draft.repeats) { app.newIssue?.repeats = $0 }
                    }
                    .padding(.horizontal, 18)
                }
                .environment(\.issuePickerTarget, .draft)
                .padding(.top, 18)
                ComposerMilestoneSuggestions(draft: draft)
                ComposerQuickSuggestions(draft: draft)  // TriageSuggestionViews.swift (AI-50)

                Divider().overlay(Color.cBorder).padding(.top, 16)
                HStack {
                    ComposerCreateMore(draft: draft)
                    Spacer()
                    ComposerDraftButton(draft: draft)
                    // A form submits to mark what is missing; a plain issue needs a title first.
                    let blocked = !app.composerIsForm && draft.title.trimmingCharacters(in: .whitespaces).isEmpty
                    // The sheet's confirm: the shared filled style and its one disabled look.
                    Button { app.submitNewIssue() } label: {
                        Text(app.composerIsForm ? "Submit" : ComposerCreateMore.buttonTitle(draft)).font(.inter(13, .medium))
                            .padding(.horizontal, 4)
                    }
                    .buttonStyle(BarButtonStyle(prominent: true, height: 30))
                    .keyboardShortcut(.return, modifiers: .command)
                    .disabled(blocked)
                }
                .padding(.horizontal, 18).padding(.vertical, 12)
            }
            // The card is as tall as what it holds (flexible parts at their ideal height), so an
            // empty composer opens compact.
            .fixedSize(horizontal: false, vertical: !compact)
            .frame(maxWidth: compact ? .infinity : 720, maxHeight: compact ? .infinity : nil, alignment: .top)
            .background {
                // Shadow on the shape only, never on the text above it.
                if !compact {
                    RoundedRectangle(cornerRadius: 12).fill(Color.cPanelRaised).shadow(color: .black.opacity(0.2), radius: 28, y: 14)
                }
            }
            .overlay { if !compact { RoundedRectangle(cornerRadius: 12).strokeBorder(Color.cBorderStrong.opacity(0.7), lineWidth: 1) } }
            .onAppear { DispatchQueue.main.async { titleFocused = true } }
        }
    }
}

/// The desktop composer's description: as tall as its text between 80 and 320 pt, and
/// scrolling inside the card past that, so a long description never runs over the property
/// chips and the footer.
struct ComposerDescriptionScroll<Editor: View>: View {
    let editor: Editor
    @State private var height: CGFloat = 80
    /// How far the description is from its end, for the fade that shows it continues.
    @State private var below: CGFloat = 0
    static var minHeight: CGFloat { 80 }
    static var maxHeight: CGFloat { 320 }

    var body: some View {
        ScrollView(.vertical) {
            editor.frame(maxWidth: .infinity, alignment: .topLeading)
                .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { height = $0 }
        }
        .scrollDisabled(height <= Self.maxHeight)
        .scrollIndicators(height > Self.maxHeight ? .visible : .hidden)
        .onScrollGeometryChange(for: CGFloat.self) { g in g.contentSize.height - g.contentOffset.y - g.containerSize.height } action: { _, b in below = b }
        // Text past the bottom of the card's description fades out, so the cut line reads as
        // "more below" (the overlay scroll bar only shows while scrolling, round 3).
        .overlay(alignment: .bottom) {
            if height > Self.maxHeight, below > 2 {
                LinearGradient(colors: [Color.cPanelRaised.opacity(0), Color.cPanelRaised], startPoint: .top, endPoint: .bottom)
                    .frame(height: 36).allowsHitTesting(false)
            }
        }
        .frame(height: min(max(height, Self.minHeight), Self.maxHeight), alignment: .top)
    }
}

// MARK: Issue detail

struct IssueDetailView: View {
    @Environment(AppModel.self) private var app
    let issueId: String
    @State private var title = ""
    @State private var description = ""
    @State private var comment = ""
    @FocusState private var editing: Field?
    @State private var editingDescription = false
    /// The issue's text as last put into the editor; nil while it isn't here. Only a difference
    /// from it is an edit, so an issue closed before its text arrived is never saved empty.
    @State private var shownText: String?
    @State private var followersOpen = false
    var compact = false

    enum Field { case title }

    var body: some View {
        let ws = app.workspace
        if let issue = ws.issues[issueId] {
            let target = AgentSessionsUI.shared.scrollTarget.flatMap { id in
                ws.agentSessions(issue: issueId).contains { $0.id == id } ? id : nil
            }
            let content = ScrollViewReader { proxy in ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    ArchivedIssueBanner(issue: issue)
                    DuplicateBanner(issueId: issue.id)
                    JiraSyncBanner(kind: "issues", id: issue.id, revision: "\(issue.updatedAt.timeIntervalSince1970)")  // JiraViews.swift (INT-37)
                    GitHubIssueSyncBanner(issueId: issue.id, revision: "\(issue.updatedAt.timeIntervalSince1970)")  // GitHubIssueSyncViews.swift (GIT-38)
                    if issue.archivedAt == nil { TriageActionBar(issueId: issue.id) }
                    ReminderBanner(target: .issue(issue.id))
                    IssueSharingBar(issueId: issue.id)  // IssueSharingViews.swift (TEAM-17, MEM-15)
                    if let parent = issue.parentId.flatMap({ ws.issues[$0] }) {
                        Button { app.open(parent.id) } label: {
                            HStack(spacing: 6) {
                                Text("Sub-issue of").foregroundStyle(Color.cText3)
                                StatusIcon(state: ws.states[parent.stateId], size: 12)
                                Text(ws.identifier(parent)).foregroundStyle(Color.cText3)
                                Text(parent.title).foregroundStyle(Color.cText2).lineLimit(1)
                            }
                            .font(.inter(12.5, .medium)).contentShape(Rectangle())
                        }
                        .buttonStyle(.plain).padding(.bottom, 10)
                    }
                    if issue.archivedAt != nil {
                        ArchiveReadStatus(request: .issues([issue.id]))
                        Text(issue.title).font(.inter(compact ? 20 : 24, .semibold)).foregroundStyle(Color.cText)
                            .textSelection(.enabled)
                        if !issue.description.isEmpty {
                            MarkdownEditor(text: .constant(issue.description), placeholder: "", size: 14.5, editable: false)
                                .padding(.top, 14)
                        }
                    } else {
                        TextField("Issue title", text: $title, axis: .vertical)
                            .textFieldStyle(.plain).font(.inter(compact ? 20 : 24, .semibold)).foregroundStyle(Color.cText)
                            .focused($editing, equals: .title)
                            .onSubmit { saveTitle(issue) }
                        if TriageSuggestionsUI.available(ws, issue: issue.id) {
                            TriageSuggestionsPane(issueId: issue.id)
                        }
                        let anchors = ws.inlineAnchors(issueId: issue.id).filter { !$0.comment.isResolved && $0.range != nil }
                        if issue.isTextMissing, !editingDescription {
                            DetailPlaceholder(ref: .issue(issue.id)).padding(.top, 18).padding(.bottom, 8)
                        } else {
                            MarkdownEditor(text: $description, placeholder: "Add description…", size: 14.5,
                                           onBeginEditing: { editingDescription = true },
                                           onEndEditing: { editingDescription = false; saveDescription(issue) }, name: "description",
                                           highlights: description == issue.description ? anchors.compactMap(\.range) : [],
                                           onHighlightClick: { i in if anchors.indices.contains(i) { app.focusedCommentId = anchors[i].comment.id } })
                                .padding(.top, 14)
                        }
                        // Reactions on the issue itself, and "Comment" on selected description text.
                        HStack(spacing: 6) {
                            ReactionsRow(target: .issue(issue.id))
                            Spacer(minLength: 8)
                            InlineCommentButton(issueId: issue.id)
                        }
                        .padding(.top, 10)
                    }
                    if compact { properties(issue, sidebar: false).disabled(issue.archivedAt != nil).padding(.top, 20) }
                    AskRequestCard(issueId: issue.id)  // AsksSettings.swift
                    AttachmentsSection(issueId: issue.id)
                    if !ws.isSharedWithMe(issue.id) { CustomerRequestsSection(issueId: issue.id) }  // CustomerViews.swift; never for a shared issue (TEAM-17)
                    SubIssueListSection(issueId: issue.id)
                    IssueRelationsSection(issueId: issue.id)
                    // Pages created from this issue (DOC-02); shown once there is one, or from the menu.
                    if !ws.documents(at: .issue(issue.id)).isEmpty { DocumentsSection(place: .issue(issue.id), title: "Pages").padding(.top, 22) }
                    AgentSessionsSection(issueId: issue.id).padding(.top, 22)  // AgentSessionViews.swift
                    activity(issue).padding(.top, 28)
                }
                .padding(.horizontal, compact ? 18 : 56).padding(.vertical, compact ? 16 : 36)
                .frame(maxWidth: 820, alignment: .leading)
                .frame(maxWidth: .infinity)
            }
            // A notification about a comment: bring its thread into view.
            .task(id: "\(issueId)|\(app.focusedCommentId ?? "")|\(InboxDetailUI.shared.jumped)|\(ws.hasDetail(.issue(issueId)))") {
                guard let c = app.focusedCommentId.flatMap({ ws.comments[$0] }), c.issueId == issueId else { return }
                // The inbox opens the issue at its top under a header naming it; its "Go to
                // comment" scrolls (InboxDetailHeader, PlanningViews.swift).
                if app.destination == .inbox, InboxDetailUI.shared.holdsTop(c.id) { return }
                // Comment bodies settle their height after the first layout, so scroll again once they have.
                for delay in [150, 350, 600] {
                    try? await Task.sleep(for: .milliseconds(delay))
                    if Task.isCancelled { return }
                    proxy.scrollTo(CommentThreadCard.anchor(c.parentId ?? c.id), anchor: .top)
                }
            }
            // An agent session to bring into view (AgentSessionViews.swift).
            .task(id: target) {
                guard let target else { return }
                // Wait for sheet dismissal and the expanded timeline to settle.
                for delay in [150, 350] {
                    try? await Task.sleep(for: .milliseconds(delay))
                    guard !Task.isCancelled, AgentSessionsUI.shared.scrollTarget == target else { return }
                    proxy.scrollTo(target, anchor: .top)
                }
                AgentSessionsUI.shared.scrollTarget = nil
            }
            }
            Group {
                if compact {
                    content
                } else {
                    HStack(spacing: 0) {
                        content
                        Rectangle().fill(Color.cBorder).frame(width: 1)
                        ScrollView {
                            properties(issue, sidebar: true)
                                .disabled(issue.archivedAt != nil)
                                .environment(\.issueChipWidth, Self.sidebarWidth - 2 * Self.sidebarInset)
                                .padding(Self.sidebarInset)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }
                        .frame(width: Self.sidebarWidth).background(Color.cPanel).clipped()
                    }
                }
            }
            .overlay { IssueShareDialog(issueId: issue.id) }  // IssueSharingViews.swift
            .holdsDetail(.issue(issueId))
            .onAppear { title = issue.title; showText(issue); editing = nil; resignTextFocus() }
            .onChange(of: issueId) { title = ws.issues[issueId]?.title ?? ""; showText(ws.issues[issueId]); editing = nil; resignTextFocus() }
            .onChange(of: issue.archivedAt) { _, _ in
                editing = nil
                editingDescription = false
                title = issue.title
                showText(issue)
            }
            .onChange(of: issue.title) { if editing != .title { title = issue.title } }
            .onChange(of: issue.description) { if !editingDescription { showText(issue) } }
            .onChange(of: issue.isTextMissing) { if !editingDescription { showText(issue) } }
            .onChange(of: editing) { old, _ in
                if old == .title { saveTitle(issue) }
            }
            .onDisappear { saveDescription(issue) }
        } else if let trashed = ws.trashedIssues[issueId] {
            TrashedIssueView(issue: trashed)
        } else {
            ContentUnavailableView("This issue was deleted", systemImage: "trash", description: Text("Someone removed it, or it never synced."))
        }
    }

    private func showText(_ issue: Issue?) {
        description = issue?.description ?? ""
        shownText = issue?.isTextMissing == false ? description : nil
    }

    private func saveDescription(_ issue: Issue) {
        guard let shownText, issue.archivedAt == nil, let live = app.workspace.issues[issue.id], live.archivedAt == nil,
              description != (live.isTextMissing ? shownText : live.description) else { return }
        app.workspace.updateIssues([issue.id], ["description": .string(description)])
    }

    private func saveTitle(_ issue: Issue) {
        guard issue.archivedAt == nil else { return }
        let t = title.trimmingCharacters(in: .whitespacesAndNewlines)
        if !t.isEmpty, t != issue.title { app.workspace.updateIssues([issue.id], ["title": .string(t)]) } else if t.isEmpty { title = issue.title }
    }

    private static let sidebarWidth: CGFloat = 272
    private static let sidebarInset: CGFloat = 16

    /// The issue's properties. In the sidebar, sections (Properties,
    /// Labels, Project) of bare icon-and-value rows with no label column (side-by-side check,
    /// 2026-12-18). Inline (a narrow detail), each row keeps its label.
    @ViewBuilder private func properties(_ issue: Issue, sidebar: Bool) -> some View {
        let ws = app.workspace
        // Shared with me from a team I'm not in: its project, milestone and cycle stay hidden (TEAM-17).
        let shared = ws.isSharedWithMe(issue.id)
        let status = propertyRow("Status", sidebar) { StatusMenu(teamId: issue.teamId, stateId: issue.stateId) { ws.setState([issue.id], $0) } }
        let priority = propertyRow("Priority", sidebar) { PriorityMenu(priority: issue.priority) { ws.setPriority([issue.id], $0) } }
        let assignee = propertyRow("Assignee", sidebar) { AssigneeMenu(assigneeId: issue.assigneeId, teamId: issue.teamId, pendingEmail: issue.pendingAssigneeEmail, inviteTarget: .issues([issue.id]),
                                                     agents: ws.assignableAgents(issues: [issue.id]), delegateId: issue.delegateId,  // own agents: the Delegate row
                                                     onDelegate: { ws.setDelegate([issue.id], to: $0) },
                                                     delegateShownElsewhere: DelegateMenu.shows(ws, issue),
                                                     suggested: TriageSuggestionsUI.available(ws, issue: issue.id) ? TriageSuggestionsModel.shared.issueHints(issue.id, "assignee") : []) { ws.setAssignee([issue.id], $0) } }
        let labels = propertyRow("Labels", sidebar) { LabelsMenu(labelIds: issue.labelIds, teamId: issue.teamId, issueId: issue.id, suggested: TriageSuggestionsUI.available(ws, issue: issue.id) ? TriageSuggestionsModel.shared.issueHints(issue.id, "label") : [], chipPerLabel: true) { ws.toggleLabel([issue.id], $0) } }
        let showsMilestone = !shared && issue.projectId.map { !ws.milestones(of: $0).isEmpty || issue.milestoneId != nil } == true
        let showsCycle = !shared && (ws.teams[issue.teamId]?.cyclesEnabled == true || issue.cycleId != nil)
        let showsEstimate = ws.estimateSettings(team: issue.teamId).enabled || issue.estimate != nil
        let showsRelease = !ws.activePipelines.isEmpty || !ws.releases(ofIssue: issue.id).isEmpty
        let showsSLA = issue.slaBreachesAt != nil || ws.teams[issue.teamId]?.slaEnabled == true
        VStack(alignment: .leading, spacing: sidebar ? 22 : 14) {
            WorkOnIssueMenu(issueId: issue.id)  // WorkOnIssueMenu.swift (REV-28 to REV-30)
            if sidebar {
                sidebarSection("Properties") {
                    status; priority; assignee
                    if DelegateMenu.shows(ws, issue) { propertyRow("Delegate", true) { DelegateMenu(issue: issue) } }  // AgentSessionViews.swift
                    if showsEstimate { propertyRow("Estimate", true) { EstimateMenu(issue: issue) } }
                    if showsCycle { propertyRow("Cycle", true) { CycleMenu(teamId: issue.teamId, cycleId: issue.cycleId) { ws.setCycle([issue.id], $0) } } }
                    if showsRelease { propertyRow("Release", true) { ReleaseMenu(issueId: issue.id) } }  // ReleaseViews.swift
                    propertyRow("Due date", true) { DueDateChip(issue: issue) }
                    if showsSLA { propertyRow("SLA", true) { SLAChip(issue: issue) } }
                }
                VStack(alignment: .leading, spacing: 8) {
                    sidebarHeading("Labels")
                    labels
                }
                if !shared {
                    sidebarSection("Project") {
                        propertyRow("Project", true) { ProjectMenu(teamId: issue.teamId, projectId: issue.projectId) { ws.setProject([issue.id], $0) } }
                        if showsMilestone, let pid = issue.projectId {
                            propertyRow("Milestone", true) { MilestoneMenu(projectId: pid, milestoneId: issue.milestoneId) { ws.setMilestone([issue.id], $0) } }
                        }
                    }
                }
            } else {
                status; priority; assignee
                if DelegateMenu.shows(ws, issue) { propertyRow("Delegate", false) { DelegateMenu(issue: issue) } }  // AgentSessionViews.swift
                labels
                if !shared { propertyRow("Project", false) { ProjectMenu(teamId: issue.teamId, projectId: issue.projectId) { ws.setProject([issue.id], $0) } } }
                if showsMilestone, let pid = issue.projectId {
                    propertyRow("Milestone", false) { MilestoneMenu(projectId: pid, milestoneId: issue.milestoneId) { ws.setMilestone([issue.id], $0) } }
                }
                if showsCycle { propertyRow("Cycle", false) { CycleMenu(teamId: issue.teamId, cycleId: issue.cycleId) { ws.setCycle([issue.id], $0) } } }
                if showsEstimate { propertyRow("Estimate", false) { EstimateMenu(issue: issue) } }
                if showsRelease { propertyRow("Release", false) { ReleaseMenu(issueId: issue.id) } }  // ReleaseViews.swift
                propertyRow("Due date", false) { DueDateChip(issue: issue) }
                if showsSLA { propertyRow("SLA", false) { SLAChip(issue: issue) } }
            }
            RelationFlagRow(issueId: issue.id)
            VStack(alignment: .leading, spacing: 0) {
                if let config = app.sync.config, ws.me?.isGuest == false {
                    IssueTimer(issue: issue)
                    IssueAppActions(issue: issue.id, config: config).id(issue.id)
                }
                Divider().overlay(Color.cBorder)
            }
            RemindMeMenu(target: .issue(issue.id))
            let following = ws.isSubscribed(issue.id)
            Button { following ? ws.unsubscribe(issue.id) : ws.subscribe(issue.id) } label: {
                HStack(spacing: 6) {
                    Glyph(name: "bell", size: 13)
                    Text(following ? "Unsubscribe" : "Subscribe").font(.inter(12.5, .medium))
                    Spacer()
                }
                .foregroundStyle(following ? Color.cText2 : Color.cAccent)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .overlay(alignment: .trailing) {
                // Who follows: add or remove anyone who can see the issue.
                let n = ws.subscribers(of: issue.id).count
                Button { followersOpen = true } label: {
                    Text(n > 0 ? "\(n) following" : "Add followers").font(.inter(12)).foregroundStyle(Color.cText3).contentShape(Rectangle())
                }
                .buttonStyle(.plain).help("Edit who follows this issue")
                .panelPopover(isPresented: $followersOpen, edge: .leading) { FollowersEditor(issueIds: [issue.id]) }
            }
            Divider().overlay(Color.cBorder)
            VStack(alignment: .leading, spacing: 6) {
                Text(ws.identifier(issue)).font(.inter(12, .medium)).foregroundStyle(Color.cText2)
                Text("Created \(DateText.relative(issue.createdAt))").font(.inter(12)).foregroundStyle(Color.cText3)
                Text("Updated \(DateText.relative(issue.updatedAt))").font(.inter(12)).foregroundStyle(Color.cText3)
            }
        }
        .environment(\.issuePickerTarget, .issue(issue.id))
    }

    /// One property. Inline: its label in a 64 pt column, then the value. In the sidebar: the
    /// value alone, its label in the tooltip.
    private func propertyRow<C: View>(_ label: String, _ sidebar: Bool, @ViewBuilder content: () -> C) -> some View {
        HStack(spacing: sidebar ? 0 : 10) {
            if !sidebar { Text(label).font(.inter(12.5)).foregroundStyle(Color.cText3).frame(width: 64, alignment: .leading) }
            content()
            Spacer(minLength: 0)
        }
        .lineLimit(1)
        .help(sidebar ? label : "")
        .modifier(SidebarRowName(name: sidebar ? label : nil))
    }

    private func sidebarHeading(_ title: String) -> some View {
        Text(title).font(.inter(12.5, .medium)).foregroundStyle(Color.cText3)
    }

    /// A sidebar section: its heading, then plain rows whose values line up with the heading
    /// (the plain chip's 6 pt inset hangs out to the left).
    private func sidebarSection<C: View>(_ title: String, @ViewBuilder rows: () -> C) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            sidebarHeading(title)
            VStack(alignment: .leading, spacing: 4) { rows() }
                .environment(\.chipLook, .plain)
                .padding(.leading, -6)
        }
    }

    private func postComment(_ issue: Issue) {
        let body = comment.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !body.isEmpty else { return }
        app.postComment(issueId: issue.id, body: body)
        comment = ""
        app.workspace.saveCommentDraft(issueId: issue.id, body: "")  // sent: no unsent draft left
    }

    @ViewBuilder private func activity(_ issue: Issue) -> some View {
        VStack(alignment: .leading, spacing: 14) {
            IssueActivityFeed(issue: issue).id(issue.id)
            if issue.archivedAt == nil {
                VStack(alignment: .leading, spacing: 10) {
                if let d = app.inlineDraft, d.issueId == issue.id { InlineDraftBanner(draft: d) }
                HStack(alignment: .bottom) {
                    MarkdownEditor(text: $comment, placeholder: "Leave a comment…", size: 13.5, onSubmit: { postComment(issue) }, name: "comment")
                        .frame(maxHeight: 240)
                    InsertEmojiButton(editor: "comment")
                    AttachFilesButton(editor: "comment")
                    Button { postComment(issue) } label: {
                        Image(systemName: "arrow.up").font(.system(size: 12, weight: .bold)).foregroundStyle(.white)
                            .frame(width: 26, height: 26).background(Color.cAccent.opacity(comment.isEmpty ? 0.4 : 1), in: Circle())
                    }
                    .buttonStyle(.plain)
                }
                }
                .padding(12)
                .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
                .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
                .modifier(CommentDraftSync(issueId: issue.id, comment: $comment))
            }
        }
    }
}

/// The load, expansion and filter all belong to one issue. A different
/// issue starts with its own activity, even before the first request returns.
private struct IssueActivityFeed: View {
    @Environment(AppModel.self) private var app
    let issue: Issue
    @State private var history: [HistoryEntry] = []
    @State private var imported: [ImportsAPI.HistoryEntry] = []
    @State private var visible = 3
    @State private var commentsOnly = false
    @State private var failed = false
    @State private var attempt = 0

    var body: some View {
        let ws = app.workspace
        let comments = ws.topLevelComments(issue.id)
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text("Activity").font(.inter(14, .semibold)).foregroundStyle(Color.cText)
                Spacer()
                if issue.source == "import" {
                    Button(commentsOnly ? "Show all activity" : "Comments only") { commentsOnly.toggle() }
                        .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                        .pointTarget("issue-action|history|comments-\(ws.identifier(issue))")
                }
            }
            if !commentsOnly {
                HStack(spacing: 8) {
                    AuthorAvatar(userId: issue.creatorId, agentId: issue.agentId, outside: issue.createdAs, size: 16)
                    let author = ws.author(issue.creatorId, agent: issue.agentId)
                    if author?.isAgent == true, issue.createdAs == nil {
                        AuthorName(userId: issue.creatorId, agentId: issue.agentId, size: 12.5, color: .cText2)
                        Text("created the issue · \(DateText.relative(issue.createdAt))").font(.inter(12.5)).foregroundStyle(Color.cText3)
                    } else {
                        Text("\(APIAccessRules.createdLine(author?.name, createdAs: issue.createdAs, createdVia: issue.createdVia)) · \(DateText.relative(issue.createdAt))")
                            .font(.inter(12.5)).foregroundStyle(Color.cText3)
                    }
                }
                if issue.source == "import" { importControls }
            } else if comments.isEmpty, ws.hasDetail(.issue(issue.id)) {
                Text("No comments yet.").font(.inter(12.5)).foregroundStyle(Color.cText3)
            }
            ForEach(timeline(comments)) { item in
                switch item {
                case .change(let e, let text): changeRow(e, text)
                case .comment(let c): CommentThreadCard(root: c)
                case .imported(_, let entry, let date): importedRow(entry, date)
                }
            }
            if !ws.hasDetail(.issue(issue.id)) { DetailPlaceholder(ref: .issue(issue.id), lines: 2) }
        }
        .task(id: attempt) {
            guard issue.source == "import", let config = app.sync.config else { return }
            failed = false
            do {
                let loaded = try await ImportsAPI.history(config, issueId: issue.id)
                if !Task.isCancelled { imported = loaded }
            } catch {
                if !Task.isCancelled { failed = true }
            }
        }
        // Reload whenever the issue changes (here or from elsewhere), when the team's history
        // setting does, and once the server has accepted my own change to it: a status change made
        // here (starting it on branch copy or from a coding tool) waits in the outbox until then,
        // and its history entry exists only after that. A load that was superseded never lands.
        .task(id: "\(issue.id)|\(issue.updatedAt.timeIntervalSince1970)|\(ws.teams[issue.teamId]?.verboseHistory == true)|\(ws.isPending(Issue.entity, issue.id))") {
            guard !ws.isPending(Issue.entity, issue.id) else { return }
            ActivityProbe.started(issue.id, key: "\(issue.updatedAt.timeIntervalSince1970)")
            if let h = try? await app.sync.issueHistory(issue.id), !Task.isCancelled { history = h; ActivityProbe.loaded(issue.id, h.count) }
        }
    }

    @ViewBuilder private var importControls: some View {
        if failed {
            HStack {
                Text("Couldn’t load activity from before the import.").foregroundStyle(Color.cText3)
                Button("Retry") { attempt += 1 }
                    .pointTarget("issue-action|history|retry")
            }.font(.inter(12.5))
        } else if !imported.isEmpty {
            HStack(spacing: 8) {
                Glyph(name: "history", size: 13).foregroundStyle(Color.cText3)
                Text("Before import").foregroundStyle(Color.cText2)
                if imported.count > visible {
                    let more = min(25, imported.count - visible)
                    Button(more == 1 ? "Show 1 earlier change" : "Show \(more) earlier changes") { visible += more }
                        .pointTarget("issue-action|history|more")
                } else if imported.count > 3 {
                    Button("Show less") { visible = 3 }.pointTarget("issue-action|history|less")
                }
            }.font(.inter(12.5, .medium)).buttonStyle(.plain).foregroundStyle(Color.accentColor)
        }
    }

    private func timeline(_ comments: [Comment]) -> [IssueActivityItem] {
        let ws = app.workspace
        let changes: [IssueActivityItem] = commentsOnly ? [] : history.compactMap { e in
            ws.describe(e, team: issue.teamId).map { .change(e, $0) }
        }
        return IssueActivityItem.timeline(changes: changes, comments: comments, imported: imported, visible: visible, commentsOnly: commentsOnly)
    }

    private func importedRow(_ entry: ImportsAPI.HistoryEntry, _ date: Date) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Glyph(name: "history", size: 12).frame(width: 16).foregroundStyle(Color.cText3)
                .accessibilityLabel("Before import")
            (Text(entry.actor ?? "Someone").foregroundStyle(Color.cText2).fontWeight(.medium)
             + Text(" · " + entry.text))
                .font(.inter(12.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
            if date != .distantPast {
                Text(DateText.short(date)).font(.inter(12)).foregroundStyle(Color.cText3).fixedSize().help(date.formatted())
            }
        }
    }

    private func changeRow(_ e: HistoryEntry, _ text: String) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            AuthorAvatar(userId: e.actorId, agentId: e.agentId, size: 16).alignmentGuide(.firstTextBaseline) { $0[.bottom] - 3.5 }
            (Text(app.workspace.author(e.actorId, agent: e.agentId)?.name ?? "Someone").foregroundStyle(Color.cText2).fontWeight(.medium)
             + Text(" \(text) · \(DateText.relative(e.date))"))
                .font(.inter(12.5)).foregroundStyle(Color.cText3)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}

/// The Ribbon T used by the app and the default workspace.
struct TangentMark: View {
    var body: some View {
        Image("TangentMark")
            .resizable()
            .clipShape(.rect(cornerRadius: 5, style: .continuous))
            .accessibilityHidden(true)
    }
}

/// Each Activity load the issue detail makes: the reload key it started for, and how many
/// entries it received. Debug builds keep the last few for automation (`devprefs state`), so
/// evidence can show the reload after a start; release builds record nothing.
@MainActor enum ActivityProbe {
    static var log: [String] = []
    static func started(_ id: String, key: String) {
        #if DEBUG
        log = Array((log + ["start \(key)"]).suffix(12))
        #endif
    }
    static func loaded(_ id: String, _ n: Int) {
        #if DEBUG
        log = Array((log + ["loaded \(n)"]).suffix(12))
        #endif
    }
}

/// Show only actions available on this issue. Old servers and offline replicas have none.
private struct IssueAppActions: View {
    let issue: String
    let config: ServerConfig
    @State private var actions: [IssueAppAction] = []
    @State private var sending: String?
    @State private var notice: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if !actions.isEmpty {
                Divider().overlay(Color.cBorder)
                ForEach(actions) { action in
                    Button {
                        guard sending == nil else { return }
                        sending = action.id
                        notice = nil
                        Task {
                            defer { sending = nil }
                            do {
                                try await APIAccessAPI.trigger(config, issue: issue, action: action)
                                notice = "Queued for \(action.app)"
                            } catch let failure as Membership.Failure where failure.status == 404 {
                                actions.removeAll { $0.id == action.id }
                                notice = "This action is no longer available."
                            } catch {
                                notice = "Couldn’t confirm delivery to \(action.app)."
                            }
                        }
                    } label: {
                        HStack(spacing: 7) {
                            Glyph(name: "box", size: 14).foregroundStyle(Color.cText2)
                            VStack(alignment: .leading, spacing: 2) {
                                Text(action.label).font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                                Text(action.app).font(.inter(11.5)).foregroundStyle(Color.cText3)
                            }
                            Spacer(minLength: 0)
                            if sending == action.id { ProgressView().controlSize(.small) }
                        }
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain).disabled(sending != nil)
                    .help(action.description ?? action.label)
                    .pointTarget("issue-action|\(action.app)|\(action.key)")
                }
            }
            if let notice { Text(notice).font(.inter(12)).foregroundStyle(Color.cText2) }
        }
        .padding(.bottom, actions.isEmpty && notice == nil ? 0 : 14)
        .task(id: config) {
            actions = []
            notice = nil
            let offered = try? await APIAccessAPI.issueActions(config, issue: issue)
            if !Task.isCancelled { actions = offered ?? [] }
        }
    }
}

/// In the issue sidebar the property names aren't shown, so each row becomes a named group for
/// VoiceOver ("Status", "Priority", …); the control inside keeps its own value.
private struct SidebarRowName: ViewModifier {
    let name: String?
    func body(content: Content) -> some View {
        if let name {
            content.accessibilityElement(children: .contain).accessibilityLabel(name)
        } else {
            content
        }
    }
}
