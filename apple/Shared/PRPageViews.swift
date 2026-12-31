import SwiftUI
import TangentKit

// The pull request page's layout: where it is and what I can do, the title, branches and size, the
// tabs with the checks beside them, then Summary (reviewers, labels, description, checks,
// comments), Timeline, Guide and Code. The arrangement and rhythm follow T3 Code's
// `PullRequestDetailPanel.tsx`, `PullRequestSummaryTab.tsx` and `PullRequestTimelineTab.tsx` (MIT
// License, Copyright (c) 2026 T3 Tools Inc., Resources/LICENSE-t3code.txt).

enum PRLook {
    static let good = Color(hexString: "#2F9E6E"), bad = Color(hexString: "#E5484D"), waiting = Color(hexString: "#C98A1B")
    static let mono = Font.system(size: 12, design: .monospaced)
    /// The page's edge, and the widest its text runs.
    static let edge: CGFloat = 20, column: CGFloat = 920
}

struct PRDetailPage: View {
    @Environment(AppModel.self) private var app
    let ref: PRRef

    var body: some View {
        let ui = PRDetailUI.shared
        VStack(spacing: 0) {
            PRHeader(ref: ref)
            HStack(spacing: 0) {
                content(ui).frame(maxWidth: .infinity, maxHeight: .infinity)
                #if os(macOS)
                if ui.evidenceOpen, let d = ui.detail {
                    Divider()
                    ReviewEvidencePanel(detail: d, sessions: ReviewEvidence.sessions(app.workspace.agentSessions, for: d.ref))
                        .id(d.ref).frame(width: 320)
                }
                #endif
            }
        }
        .background(Color.cPanel)
    }

    @ViewBuilder private func content(_ ui: PRDetailUI) -> some View {
        if let d = ui.detail {
            switch AgentReviewUI.shared.visibleTab(ui.tab) {
            case "guide": PRGuideView(d: d)  // AgentReviewViews.swift, REV-15 / REV-16
            case "changes": DiffViewer(d: d)  // DiffViewerViews.swift
            case "timeline": PRScroll { PRTimeline(d: d).padding(.vertical, 20) }
            default: PRScroll { PRSummary(d: d) }
            }
        } else if ui.status == nil {
            PRScroll { PRGhost().padding(.top, 18) }
        } else {
            PRUnavailable(ref: ref)
        }
    }
}

/// Why it didn't open, and what to do about it.
private struct PRUnavailable: View {
    @Environment(AppModel.self) private var app
    @Environment(\.openURL) private var openURL
    let ref: PRRef

    var body: some View {
        let ui = PRDetailUI.shared
        VStack(spacing: 14) {
            Text(ui.status ?? "").font(.inter(13)).foregroundStyle(Color.cText2)
                .multilineTextAlignment(.center).frame(maxWidth: 420).accessibilityIdentifier("pr-status")
            if ui.needsGitHub {
                GitHubConnectionCard(stacked: true).frame(width: 340)
            } else if !ui.loading {
                HStack(spacing: 8) {
                    BarButton(title: "Try again") { Task { await ui.reload(app) } }
                    if let u = URL(string: "https://\(ref.host ?? "github.com")/\(ref.repo)/pull/\(ref.number)") {
                        BarButton(title: "Open on GitHub") { openURL(u) }
                    }
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

/// A tab's scroll: folds the header away once the text moves under it.
private struct PRScroll<Content: View>: View {
    @ViewBuilder let content: () -> Content

    var body: some View {
        let ui = PRDetailUI.shared
        ScrollViewReader { proxy in
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    Color.clear.frame(height: 0).id("pr-top")
                    content()
                }
                .frame(maxWidth: PRLook.column, alignment: .leading).padding(.horizontal, PRLook.edge)
                .frame(maxWidth: .infinity, alignment: .leading).padding(.bottom, 40)
            }
            .onScrollGeometryChange(for: CGPoint.self) { g in CGPoint(x: g.contentSize.height - g.containerSize.height, y: g.contentOffset.y) } action: { _, p in
                // Only when there is enough below to stay scrolled once the header is smaller.
                let fold = ui.folded ? p.y > 4 : p.y > 48 && p.x > 220
                if fold != ui.folded { withAnimation(.easeOut(duration: 0.16)) { ui.folded = fold } }
            }
            .onChange(of: ui.scrollTarget) { _, t in
                guard let t else { return }
                withAnimation(nil) { proxy.scrollTo(t, anchor: .top) }
                ui.scrollTarget = nil
            }
        }
        .onDisappear { ui.folded = false }
    }
}

/// Grey shapes where the text will be, while GitHub answers.
private struct PRGhost: View {
    var body: some View {
        VStack(alignment: .leading, spacing: 11) {
            ForEach(Array([0.32, 0.9, 0.84, 0.6, 0.26, 0.88, 0.72].enumerated()), id: \.offset) { i, w in
                RoundedRectangle(cornerRadius: 4).fill(Color.cSelected).frame(height: i % 4 == 0 ? 15 : 11).padding(.top, i == 4 ? 14 : 0)
                    .containerRelativeFrame(.horizontal, alignment: .leading) { width, _ in min(width, PRLook.column) * w }
            }
        }
        .accessibilityElement(children: .ignore).accessibilityLabel("Reading the pull request")
    }
}

// MARK: - Header

/// What the header shows, from GitHub's answer or, until it comes, from my list's row.
private struct PRHeadline {
    var title: String?
    var author: PRPerson?
    var updated: String?
    var state = "open"
    var base: String?, head: String?
    var files: Int?, added: Int?, removed: Int?
    var isPrivate = false

    init(_ d: PullRequestDetail?, row: PullRequest?) {
        if let d {
            title = d.title; author = d.author; state = d.draft && d.state == "open" ? "draft" : d.state
            updated = d.updatedAt.flatMap(PRTime.ago); base = d.base.ref; head = d.head.ref
            files = d.changedFiles; added = d.additions; removed = d.deletions; isPrivate = d.private ?? false
        } else if let row {
            title = row.title; author = PRPerson(login: row.authorLogin); state = row.draft && row.state == "open" ? "draft" : row.state
            updated = row.updatedAt.map(DateText.relative)
            files = row.changedFiles; added = row.additions; removed = row.deletions; isPrivate = row.isPrivate
        }
    }
}

private struct PRHeader: View {
    @Environment(AppModel.self) private var app
    let ref: PRRef

    var body: some View {
        let ui = PRDetailUI.shared
        let h = PRHeadline(ui.detail, row: app.workspace.pullRequest(repo: ref.repo, number: ref.number))
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                crumbs(h, folded: ui.folded)
                Spacer(minLength: 12)
                PRHeaderActions(ref: ref, isPrivate: h.isPrivate)
            }
            .padding(.leading, 14).padding(.trailing, 14).frame(height: Tokens.headerHeight)
            VStack(alignment: .leading, spacing: 0) {
                if ui.folded {
                    HStack(spacing: 10) {
                        byline(h)
                        Rectangle().fill(Color.cBorder).frame(width: 1, height: 12)
                        branches(h)
                        Spacer(minLength: 12)
                        size(h)
                    }
                    .frame(height: 20).padding(.bottom, 9)
                } else {
                    Text(h.title ?? " ").font(.inter(20, .semibold)).foregroundStyle(Color.cText).textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
                    HStack(spacing: 8) {
                        byline(h)
                        Spacer(minLength: 12)
                        PRCopyText(text: "gh pr checkout \(ref.number)", help: "Copy the checkout command")
                    }
                    .frame(height: 20).padding(.top, 9)
                    HStack(spacing: 8) {
                        branches(h)
                        Spacer(minLength: 12)
                        size(h)
                    }
                    .frame(height: 20).padding(.top, 11).padding(.bottom, 14)
                }
                if let status = ui.status, ui.detail != nil {
                    Text(status).font(.inter(12)).foregroundStyle(Color.cText2).padding(.bottom, 10).accessibilityIdentifier("pr-status")
                }
            }
            .padding(.horizontal, PRLook.edge)
            Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline)
            PRTabBar()
            Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline)
        }
        .task(id: app.workspace.meId) { if AgentReviewUI.shared.settings == nil { await AgentReviewUI.shared.loadSettings(app) } }
    }

    private func crumbs(_ h: PRHeadline, folded: Bool) -> some View {
        HStack(spacing: 7) {
            Button { Task { await PRDetailUI.shared.back(app) } } label: {
                Glyph(name: "arrow-left", size: 15).frame(width: 26, height: 26).contentShape(Rectangle())
            }
            .buttonStyle(.plain).foregroundStyle(Color.cText2).help("Back").accessibilityLabel("Back")
            if !folded { Text(ref.repo).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2).lineLimit(1) }
            HStack(spacing: 4) {
                Image(systemName: PRState.symbol(h.state)).font(.system(size: 11.5, weight: .medium))
                Text("#\(String(ref.number))").font(.inter(12.5, .semibold)).monospacedDigit()
            }
            .foregroundStyle(PRState.color(h.state)).fixedSize().help(PRState.title(h.state))
            if folded, let t = h.title { Text(t).font(.inter(12.5, .semibold)).foregroundStyle(Color.cText).lineLimit(1) }
            if PRDetailUI.shared.loading { ProgressView().controlSize(.mini).accessibilityLabel("Refreshing") }
        }
    }

    private func byline(_ h: PRHeadline) -> some View {
        HStack(spacing: 6) {
            if let a = h.author {
                PRAvatar(login: a.login, size: 16, url: a.avatarUrl)
                Text(a.name).font(.inter(12, .medium)).foregroundStyle(Color.cText2)
            }
            if let u = h.updated {
                Text("·").foregroundStyle(Color.cText3)
                Text("updated \(u)").foregroundStyle(Color.cText3)
            }
        }
        .font(.inter(12)).lineLimit(1).fixedSize()
    }

    private func branches(_ h: PRHeadline) -> some View {
        HStack(spacing: 7) {
            if let b = h.base, let head = h.head {
                PRCopyText(text: b, help: "Copy the branch it goes into").layoutPriority(1)
                Glyph(name: "arrow-left", size: 12).foregroundStyle(Color.cText3).accessibilityLabel("receives changes from")
                PRCopyText(text: head, help: "Copy the branch name")
            }
        }
    }

    @ViewBuilder private func size(_ h: PRHeadline) -> some View {
        HStack(spacing: 8) {
            if let f = h.files {
                HStack(spacing: 5) {
                    Glyph(name: "file-text", size: 13)
                    Text("\(f.formatted()) file\(f == 1 ? "" : "s")").font(.inter(12)).monospacedDigit()
                }
                .foregroundStyle(Color.cText2)
            }
            if let a = h.added, let r = h.removed {
                Text("+\(a.formatted())").font(PRLook.mono).foregroundStyle(PRLook.good)
                Text("−\(r.formatted())").font(PRLook.mono).foregroundStyle(PRLook.bad)
            }
        }
        .fixedSize()
    }
}

/// Monospaced text that a click copies: a branch, a command.
private struct PRCopyText: View {
    @Environment(AppModel.self) private var app
    let text: String
    let help: String
    @State private var hover = false
    @State private var copied = false

    var body: some View {
        Button {
            app.copy(text); copied = true
            Task { try? await Task.sleep(for: .seconds(1.5)); copied = false }
        } label: {
            Text(text).font(PRLook.mono).lineLimit(1).truncationMode(.middle)
                .overlay(alignment: .trailing) {
                    // On the text's end, so nothing keeps an empty place for it.
                    if hover || copied { Glyph(name: copied ? "check" : "copy", size: 11).padding(.leading, 8).padding(.trailing, 1).background(Color.cPanel) }
                }
            .foregroundStyle(hover ? Color.cText2 : Color.cText3).contentShape(Rectangle())
        }
        .buttonStyle(.plain).onHover { hover = $0 }.help("\(help): \(text)").accessibilityLabel("\(help): \(text)")
    }
}

/// The header's right side: verification, delegating, the stack, reviewing, merging and the rest.
private struct PRHeaderActions: View {
    @Environment(AppModel.self) private var app
    @Environment(\.openURL) private var openURL
    let ref: PRRef
    let isPrivate: Bool
    @State private var showingTask = false
    @State private var showingMerge = false
    @State private var showingStack = false

    var body: some View {
        @Bindable var ui = PRDetailUI.shared
        HStack(spacing: 6) {
            if isPrivate {
                HStack(spacing: 4) { Glyph(name: "lock", size: 12); Text("Private").font(.inter(12)) }.foregroundStyle(Color.cText3).padding(.trailing, 4)
            }
            if let d = ui.detail {
                #if os(macOS)
                let sessions = ReviewEvidence.sessions(app.workspace.agentSessions, for: d.ref)
                if ui.evidenceOpen || !sessions.isEmpty || !ui.reviewFiles(d, sessions, app).isEmpty {
                    small("Verification", symbol: "photo.on.rectangle", on: ui.evidenceOpen) { ui.evidenceOpen.toggle() }
                        .accessibilityIdentifier("pr-verification").pointTarget("review|panel|toggle")
                }
                if d.state == "open", d.ref.host == nil {
                    small("Delegate", symbol: "chevron.left.forwardslash.chevron.right") { showingTask = true }
                        .pointTarget("review|task|open")
                        .disabled(d.head.sha?.count != 40 || d.head.ref == nil || d.isPartial)
                        .help("Ask Tangent Code to update this pull request")
                        .sheet(isPresented: $showingTask) { PullRequestTaskSheet(detail: d) }
                }
                #endif
                if let s = d.stack {
                    small("Stack \(s.position + 1) of \(s.items.count)", symbol: "square.stack.3d.up", on: showingStack) { showingStack.toggle() }
                        .accessibilityIdentifier("pr-stack")
                        .panelPopover(isPresented: $showingStack) { PRStackList(stack: s) { showingStack = false } }
                }
                ResolveConflictsButton(d: d)  // REV-38 (AgentReviewViews.swift)
                if d.state == "open" {
                    PanelMenu {
                        PanelMenuItem.row("Approve", icon: .symbol("checkmark.circle")) { ui.reviewEvent = "approve" }
                        PanelMenuItem.row("Request changes", icon: .symbol("exclamationmark.circle")) { ui.reviewEvent = "request_changes" }
                        PanelMenuItem.row("Comment", icon: .symbol("text.bubble")) { ui.reviewEvent = "comment" }
                    } label: {
                        face("Review", symbol: nil, on: ui.reviewEvent != nil, menu: true)
                    }
                    .disabled(!d.can.review || d.isPartial)
                    .help(d.can.review ? "Approve, request changes or comment" : "Connect your GitHub account to review")
                    .panelPopover(isPresented: Binding(get: { ui.reviewEvent != nil }, set: { if !$0 { ui.reviewEvent = nil } })) { PRReviewComposer() }
                    merge(d)
                }
            }
            PanelMenu {
                #if os(macOS)
                if let d = ui.detail, !d.isPartial, let fix = PullRequestFix(d), T3CodeLink.isInstalled {
                    PanelMenuItem.row("Send to T3 Code", icon: .symbol("paperplane")) { T3CodeLink.send(fix) }
                    PanelMenuItem.separator
                }
                #endif
                if let d = ui.detail {
                    PanelMenuItem.submenu("Labels", glyph: "tag", enabled: d.can.labels && !d.repoLabels.isEmpty) {
                        d.repoLabels.map { l in
                            PanelMenuItem.row(l.name, icon: .view(AnyView(Circle().fill(Color(hexString: "#" + (l.color ?? "8A8F98"))).frame(width: 9, height: 9))),
                                              checked: d.labels.contains { $0.name == l.name }) { Task { await ui.toggleLabel(app, l.name) } }
                        }
                    }
                    if let b = d.head.ref { PanelMenuItem.row("Copy branch name", glyph: "git-branch") { app.copy(b) } }
                }
                PanelMenuItem.row("Copy checkout command", glyph: "copy") { app.copy("gh pr checkout \(ref.number)") }
                if let u = ui.detail?.url.flatMap(URL.init(string:)) {
                    PanelMenuItem.row("Copy link", icon: .symbol("link")) { app.copy(u.absoluteString) }
                    PanelMenuItem.separator
                    PanelMenuItem.row("Open on GitHub", icon: .symbol("arrow.up.right")) { openURL(u) }
                }
                PanelMenuItem.row("Refresh", icon: .symbol("arrow.clockwise")) { Task { await ui.reload(app) } }
            } label: {
                Image(systemName: "ellipsis").font(.system(size: 13, weight: .semibold)).foregroundStyle(Color.cText2).frame(width: 28, height: 26)
            }
            .help("More").accessibilityLabel("More")
        }
        .fixedSize()
    }

    private func merge(_ d: PullRequestDetail) -> some View {
        let ui = PRDetailUI.shared
        let ready = d.merge.ready && !d.isPartial
        let busy = ui.merging.contains(ref)
        return Button { showingMerge.toggle() } label: {
            HStack(spacing: 5) {
                if busy { ProgressView().controlSize(.mini) } else { Image(systemName: "arrow.triangle.merge").font(.system(size: 11, weight: .medium)) }
                Text(d.stack?.mergeSummary == nil ? "Merge" : "Merge stack").font(.inter(12.5, .semibold))
            }
            .foregroundStyle(ready ? Color.white : Color.cText2).padding(.horizontal, 11).frame(height: 26)
            .background(ready ? PRLook.good : Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 7))
            .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(ready ? Color.clear : Color.cBorder, lineWidth: 1))
        }
        .buttonStyle(.plain).disabled(d.isPartial || busy)
        .help(d.isPartial ? "Reading whether it can merge" : ready ? "Merge this pull request" : d.merge.unmet.first ?? "See what it still needs")
        .panelPopover(isPresented: $showingMerge) { PRMergeBox(d: ui.detail ?? d).frame(width: 340) }
    }

    private func small(_ title: String, symbol: String, on: Bool = false, _ action: @escaping () -> Void) -> some View {
        Button(action: action) { face(title, symbol: symbol, on: on) }.buttonStyle(.plain)
    }

    private func face(_ title: String, symbol: String?, on: Bool, menu: Bool = false) -> some View {
        HStack(spacing: 5) {
            if let symbol { Image(systemName: symbol).font(.system(size: 11)) }
            Text(title).font(.inter(12.5, .medium))
            if menu { Image(systemName: "chevron.down").font(.system(size: 8.5, weight: .semibold)).foregroundStyle(Color.cText3) }
        }
        .foregroundStyle(on ? Color.cText : Color.cText2).padding(.horizontal, 9).frame(height: 26)
        .background(on ? Color.cSelected : Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 7))
        .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1)).contentShape(Rectangle())
    }
}

/// The review I'm writing: its verdict and a note.
private struct PRReviewComposer: View {
    @Environment(AppModel.self) private var app
    @State private var sending = false

    var body: some View {
        @Bindable var ui = PRDetailUI.shared
        let event = ui.reviewEvent ?? "comment"
        VStack(alignment: .leading, spacing: 10) {
            Text(event == "approve" ? "Approve" : event == "request_changes" ? "Request changes" : "Comment").font(.inter(13, .semibold)).foregroundStyle(Color.cText)
            TextField(event == "approve" ? "Add a note (optional)" : event == "comment" ? "What do you think?" : "What should change?", text: $ui.reviewBody, axis: .vertical)
                .textFieldStyle(.plain).font(.inter(13)).lineLimit(4...10)
                .padding(9).overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
            HStack {
                Spacer()
                BarButton(title: "Cancel") { ui.reviewEvent = nil }
                BarButton(title: "Submit review", prominent: true) {
                    sending = true
                    Task { await ui.submitReview(app, event: event, body: ui.reviewBody); sending = false }
                }
                .disabled(sending || (event != "approve" && ui.reviewBody.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty))
            }
        }
        .padding(14).frame(width: 380).accessibilityIdentifier("pr-review-composer")
    }
}

/// The stack this pull request sits in, top first: each one's state, review and checks (REV-18).
private struct PRStackList: View {
    @Environment(AppModel.self) private var app
    let stack: PRStack
    let close: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 1) {
            ForEach(stack.items.reversed()) { item in
                Button { close(); if item.current != true { Task { await PRDetailUI.shared.openStackMember(item.number, app) } } } label: {
                    HStack(spacing: 8) {
                        Image(systemName: PRState.symbol(item.state)).font(.system(size: 11)).foregroundStyle(PRState.color(item.state)).frame(width: 14)
                        Text(item.title).font(.inter(12.5, item.current == true ? .semibold : .regular)).foregroundStyle(Color.cText).lineLimit(1)
                        Text("#\(String(item.number))").font(.inter(12)).foregroundStyle(Color.cText3).fixedSize()
                        Spacer(minLength: 8)
                        if let r = item.review { Text(PRReviewText.decision(r)).font(.inter(11.5)).foregroundStyle(Color.cText3).fixedSize() }
                        if let c = item.checks { PRCheckGlyph(state: c).font(.system(size: 11)) }
                    }
                    .padding(.horizontal, 8).frame(height: 30)
                    .background(item.current == true ? Color.cSelected : Color.clear, in: RoundedRectangle(cornerRadius: 6)).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
            Text(stack.kind == "native" ? "Merging includes the open pull requests below." : "Read from the branches. Each merges on its own.")
                .font(.inter(11.5)).foregroundStyle(Color.cText3).padding(.horizontal, 8).padding(.top, 6).padding(.bottom, 3)
        }
        .padding(6).frame(width: 430)
    }
}

// MARK: - Tabs

private struct PRTabBar: View {
    @Environment(AppModel.self) private var app
    @State private var showingChecks = false

    var body: some View {
        let ui = PRDetailUI.shared
        let on = AgentReviewUI.shared.visibleTab(ui.tab)
        HStack(spacing: 10) {
            HStack(spacing: 2) {
                tab("Summary", "overview", on)
                tab("Timeline", "timeline", on)
                if AgentReviewUI.shared.settings?.guidesEnabled ?? true { tab("Guide", "guide", on) }
                tab("Code", "changes", on)
            }
            .padding(2).background(Color.cSelected.opacity(0.8), in: RoundedRectangle(cornerRadius: 8))
            Spacer(minLength: 12)
            if let d = ui.detail {
                if on == "timeline", !d.isPartial { counts(d) } else { checks(d) }
            }
        }
        .padding(.horizontal, PRLook.edge).frame(height: 44)
    }

    private func tab(_ title: String, _ value: String, _ current: String) -> some View {
        PRTab(title: title, on: current == value) { rest in
            // A pointer that rests on Code is about to click it: read the diff now.
            if value == "changes" { Task { await PRDetailUI.shared.prefetchDiff(app) } }
            if !rest { PRDetailUI.shared.tab = value; PRDetailUI.shared.folded = false }
        }
        .disabled(PRDetailUI.shared.detail == nil)
    }

    private func checks(_ d: PullRequestDetail) -> some View {
        Button { showingChecks.toggle() } label: {
            HStack(spacing: 6) {
                if d.isPartial { ProgressView().controlSize(.mini) } else { PRCheckGlyph(state: d.checks.state).font(.system(size: 12)) }
                Text(d.isPartial ? "Reading checks" : d.checks.summary).font(.inter(12)).foregroundStyle(Color.cText2)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain).disabled(d.isPartial || d.checks.items.isEmpty).accessibilityIdentifier("pr-checks")
        .panelPopover(isPresented: $showingChecks) {
            ScrollView { PRCheckList(checks: d.checks).padding(6) }.frame(width: 400).frame(maxHeight: 420).fixedSize(horizontal: false, vertical: true)
        }
    }

    private func counts(_ d: PullRequestDetail) -> some View {
        HStack(spacing: 12) {
            count("message-square", d.commentCount, "comment")
            if let h = d.history { count("git-branch", h.count, "commit") }
            if let r = d.merge.reviewDecision { Text(PRReviewText.decision(r)).foregroundStyle(PRReviewText.color(r)) }
        }
        .font(.inter(12)).foregroundStyle(Color.cText2)
    }

    private func count(_ glyph: String, _ n: Int, _ noun: String) -> some View {
        HStack(spacing: 5) { Glyph(name: glyph, size: 13).foregroundStyle(Color.cText3); Text("\(n) \(noun)\(n == 1 ? "" : "s")").monospacedDigit() }
    }
}

private struct PRTab: View {
    let title: String
    let on: Bool
    /// Called with true when the pointer has rested here, false on a click.
    let act: (Bool) -> Void
    @State private var hover = false

    var body: some View {
        Button { act(false) } label: {
            Text(title).font(.inter(12.5, .medium)).foregroundStyle(on ? Color.cText : hover ? Color.cText : Color.cText2)
                .padding(.horizontal, 11).frame(height: 25)
                .background { if on { RoundedRectangle(cornerRadius: 6).fill(Color.cRoundFaceFill).overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cRoundFaceBorder, lineWidth: Tokens.hairline)).shadow(color: .black.opacity(0.08), radius: 1, y: 0.5) } }
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain).onHover { hover = $0 }.accessibilityAddTraits(on ? .isSelected : [])
        .task(id: hover) {
            guard hover, !on, (try? await Task.sleep(for: .milliseconds(150))) != nil else { return }
            act(true)
        }
    }
}

/// Every check, failing ones first; one with a page opens it.
private struct PRCheckList: View {
    @Environment(\.openURL) private var openURL
    let checks: PRChecks

    var body: some View {
        let rank = ["failure": 0, "pending": 1, "success": 2]
        VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(checks.items.enumerated()).sorted { (rank[$0.element.state] ?? 3, $0.offset) < (rank[$1.element.state] ?? 3, $1.offset) }, id: \.offset) { _, c in
                PRHoverRow {
                    if let u = c.url.flatMap(URL.init(string:)), ["http", "https"].contains(u.scheme) { openURL(u) }
                } label: {
                    PRCheckGlyph(state: c.state).font(.system(size: 12))
                    Text(c.name).font(.inter(12.5)).foregroundStyle(Color.cText).lineLimit(1).truncationMode(.middle)
                    Spacer(minLength: 8)
                    if c.required { Text("Required").font(.inter(11.5)).foregroundStyle(Color.cText3).fixedSize() }
                    Text(["success": "Passed", "failure": "Failed", "pending": "Running", "skipped": "Skipped"][c.state] ?? c.state.capitalized).font(.inter(12)).foregroundStyle(Color.cText3).fixedSize()
                }
            }
        }
    }
}

private struct PRHoverRow<Label: View>: View {
    let action: () -> Void
    @ViewBuilder let label: () -> Label
    @State private var hover = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 8) { label() }.padding(.horizontal, 8).frame(height: 30)
                .background(hover ? Color.cHover : Color.clear, in: RoundedRectangle(cornerRadius: 6)).contentShape(Rectangle())
        }
        .buttonStyle(.plain).onHover { hover = $0 }
    }
}

// MARK: - Summary

private struct PRSummary: View {
    @Environment(AppModel.self) private var app
    let d: PullRequestDetail

    var body: some View {
        let ui = PRDetailUI.shared
        VStack(alignment: .leading, spacing: 0) {
            VStack(alignment: .leading, spacing: 5) {
                metaRow("Reviewers", "users") { PRReviewers(d: d) }
                metaRow("Labels", "tag") {
                    PRFlow(spacing: 5) {
                        ForEach(d.labels) { PRLabelChip(label: $0) }
                        if d.labels.isEmpty { Text("None").font(.inter(12.5)).foregroundStyle(Color.cText3).frame(height: 22) }
                        if d.can.labels, !d.isPartial {
                            Button { ui.labelsOpen.toggle() } label: { Image(systemName: "plus").font(.system(size: 10.5, weight: .semibold)).foregroundStyle(Color.cText3).frame(width: 22, height: 22).contentShape(Rectangle()) }
                                .buttonStyle(.plain).help("Edit labels").accessibilityLabel("Edit labels")
                                .panelPopover(isPresented: Binding(get: { ui.labelsOpen }, set: { ui.labelsOpen = $0 })) { PRLabelEditor(d: ui.detail ?? d).frame(width: 260) }
                        }
                    }
                }
            }
            .padding(.top, 14).padding(.bottom, 4)
            PRSection("Description") {
                let p = PRExtension.parse(d.body ?? "")
                VStack(alignment: .leading, spacing: 10) {
                    if let a = p.onBehalfOf { PRAgentChip(agent: a, person: d.author.login) }
                    if p.text.isEmpty { Text("No description provided.").font(.inter(13.5)).foregroundStyle(Color.cText3) } else { PRMarkdown(text: p.text) }
                }
            }
            if let r = d.risk { PRSection("Risk") { PRRiskView(risk: r) } }
            PRSection("Checks", open: false) {
                if d.isPartial { PRReading("Reading checks") } else if d.checks.items.isEmpty { Text("No checks reported.").font(.inter(12.5)).foregroundStyle(Color.cText3) } else { PRCheckList(checks: d.checks).padding(.horizontal, -8) }
            }
            PRComments(d: d).id("pr-activity")
        }
        .accessibilityIdentifier("pr-summary")
    }

    private func metaRow<C: View>(_ title: String, _ glyph: String, @ViewBuilder _ value: () -> C) -> some View {
        HStack(alignment: .top, spacing: 8) {
            HStack(spacing: 6) { Glyph(name: glyph, size: 13); Text(title).font(.inter(12.5)) }.foregroundStyle(Color.cText3).frame(width: 96, height: 24, alignment: .leading)
            value().frame(minHeight: 24)
        }
    }
}

private struct PRReading: View {
    let text: String
    init(_ text: String) { self.text = text }
    var body: some View {
        HStack(spacing: 7) { ProgressView().controlSize(.mini); Text(text).font(.inter(12.5)).foregroundStyle(Color.cText3) }
    }
}

/// A titled part of the summary that folds; it stays as I left it while the page is open.
private struct PRSection<Content: View, Actions: View>: View {
    let title: String
    let startsOpen: Bool
    let content: () -> Content
    let actions: () -> Actions

    init(_ title: String, open: Bool = true, @ViewBuilder content: @escaping () -> Content, @ViewBuilder actions: @escaping () -> Actions = { EmptyView() }) {
        self.title = title; startsOpen = open; self.content = content; self.actions = actions
    }

    var body: some View {
        let key = title.prefix { $0 != " " }.lowercased()
        let open = PRDetailUI.shared.sections[key] ?? startsOpen
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Button { PRDetailUI.shared.sections[key] = !open } label: {
                    HStack(spacing: 6) {
                        Text(title).font(.inter(12.5, .medium))
                        Image(systemName: "chevron.right").font(.system(size: 9, weight: .semibold)).rotationEffect(.degrees(open ? 90 : 0))
                    }
                    .foregroundStyle(Color.cText2).frame(height: 40).contentShape(Rectangle())
                }
                .buttonStyle(.plain).accessibilityValue(open ? "Open" : "Closed").accessibilityAddTraits(.isHeader)
                Spacer(minLength: 8)
                if open { actions() }
            }
            if open { content().padding(.bottom, 14).frame(maxWidth: .infinity, alignment: .leading) }
        }
    }
}

/// Who reviews it: their picture with what they decided, and what that comes to.
private struct PRReviewers: View {
    let d: PullRequestDetail

    var body: some View {
        let done = latest
        let asked = d.requestedReviewers.filter { r in !done.contains { $0.0.login == r.login } }
        HStack(spacing: 9) {
            if done.isEmpty && asked.isEmpty {
                Text(d.isPartial ? "…" : "None").font(.inter(12.5)).foregroundStyle(Color.cText3)
            }
            HStack(spacing: 5) {
                ForEach(done, id: \.0.login) { person, state in
                    PRAvatar(login: person.login, size: 22, url: person.avatarUrl)
                        .overlay(alignment: .bottomTrailing) { badge(state) }
                        .help("\(person.name): \(word(state))").accessibilityElement(children: .ignore).accessibilityLabel("\(person.name): \(word(state))")
                }
                ForEach(asked, id: \.login) { r in
                    PRAvatar(login: r.login, size: 22, url: r.avatarUrl).opacity(0.7)
                        .help("\(r.name): asked").accessibilityElement(children: .ignore).accessibilityLabel("\(r.name): asked")
                }
            }
            if let decision = d.merge.reviewDecision, !d.isPartial {
                Text(PRReviewText.decision(decision)).font(.inter(12.5)).foregroundStyle(PRReviewText.color(decision))
            }
        }
    }

    /// Each reviewer's latest verdict, in the order they last reviewed.
    private var latest: [(PRPerson, String)] {
        var out: [(PRPerson, String)] = []
        for e in d.activity where e.kind == "review" && e.author.login != d.author.login {
            // A later comment doesn't take back an approval or a request for changes.
            let state = e.state ?? "COMMENTED"
            let before = out.first { $0.0.login == e.author.login }?.1
            out.removeAll { $0.0.login == e.author.login }
            out.append((e.author, state == "COMMENTED" ? before ?? state : state))
        }
        return out
    }

    private func word(_ s: String) -> String { ["APPROVED": "approved", "CHANGES_REQUESTED": "requested changes", "DISMISSED": "dismissed"][s] ?? "commented" }

    @ViewBuilder private func badge(_ s: String) -> some View {
        if s == "APPROVED" || s == "CHANGES_REQUESTED" {
            Image(systemName: s == "APPROVED" ? "checkmark.circle.fill" : "exclamationmark.circle.fill").font(.system(size: 10))
                .foregroundStyle(.white, s == "APPROVED" ? PRLook.good : PRLook.bad).background(Circle().fill(Color.cPanel).padding(-1)).offset(x: 3, y: 2)
        }
    }
}

// MARK: - Comments

private struct PRComments: View {
    private enum Item: Identifiable {
        case entry(PRActivity), thread(PRThread)
        var id: String { switch self { case .entry(let e): "\(e.kind)\(e.id)"; case .thread(let t): "t\(t.id)" } }
        var at: String { switch self { case .entry(let e): e.createdAt ?? ""; case .thread(let t): t.comments.first?.createdAt ?? "" } }
    }
    static let page = 10
    let d: PullRequestDetail

    var body: some View {
        let ui = PRDetailUI.shared
        let all = d.visibleActivity.map(Item.entry) + d.looseThreads.map(Item.thread)
        let kept = all.filter { shows($0, ui) }.sorted { $0.at < $1.at }
        let recent = Array(kept.suffix(ui.allComments ? kept.count : Self.page))
        PRSection("Comments (\(d.isPartial ? "…" : String(d.commentCount)))") {
            if d.isPartial { PRReading("Reading comments") } else {
                VStack(alignment: .leading, spacing: 12) {
                    if ui.newestFirst { PRCommentComposer().id("pr-bottom") }
                    if all.isEmpty { Text("No comments yet.").font(.inter(12.5)).foregroundStyle(Color.cText3) }
                    if !all.isEmpty, kept.isEmpty { Text("The filter hides every comment.").font(.inter(12.5)).foregroundStyle(Color.cText3) }
                    if !ui.newestFirst { older(kept.count) }
                    ForEach(ui.newestFirst ? recent.reversed() : recent) { item in
                        switch item {
                        case .entry(let e): PRCommentCard(entry: e, d: d)
                        case .thread(let t): PRThreadCard(thread: t, canReact: d.can.react)
                        }
                    }
                    if ui.newestFirst { older(kept.count) } else { PRCommentComposer().id("pr-bottom") }
                }
            }
        } actions: {
            if !d.isPartial, !all.isEmpty {
                HStack(spacing: 4) {
                    PanelMenu {
                        PanelMenuItem.title("Show")
                        PanelMenuItem.row("Bot comments", checked: ui.showBots) { ui.showBots.toggle() }
                        PanelMenuItem.row("Resolved or dismissed", checked: ui.showResolved) { ui.showResolved.toggle() }
                    } label: {
                        PRQuiet(glyph: "list-filter", text: all.count > kept.count ? "\(all.count - kept.count) hidden" : "Filter")
                    }
                    Button { ui.newestFirst.toggle() } label: { PRQuiet(glyph: "arrow-up-down", text: ui.newestFirst ? "Newest first" : "Oldest first") }
                        .buttonStyle(.plain).help("Change the order")
                }
            }
        }
    }

    @ViewBuilder private func older(_ count: Int) -> some View {
        if count > Self.page {
            let ui = PRDetailUI.shared
            Button { ui.allComments.toggle() } label: {
                Text(ui.allComments ? "Show only the \(Self.page) most recent" : "Show \(count - Self.page) older").font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                    .frame(maxWidth: .infinity).frame(height: 30).contentShape(Rectangle())
            }
            .buttonStyle(.plain)
        }
    }

    private func shows(_ item: Item, _ ui: PRDetailUI) -> Bool {
        switch item {
        case .entry(let e): (ui.showBots || !e.author.isBot) && (ui.showResolved || e.state != "DISMISSED")
        case .thread(let t): (ui.showBots || t.comments.first?.author.isBot != true) && (ui.showResolved || t.resolved != true)
        }
    }
}

private struct PRQuiet: View {
    let glyph: String
    let text: String
    @State private var hover = false
    var body: some View {
        HStack(spacing: 5) { Glyph(name: glyph, size: 12.5); Text(text).font(.inter(12)) }
            .foregroundStyle(hover ? Color.cText : Color.cText3).padding(.horizontal, 7).frame(height: 24)
            .background(hover ? Color.cHover : Color.clear, in: RoundedRectangle(cornerRadius: 6)).onHover { hover = $0 }
    }
}

/// A comment or a review: who and when on a band, the text below, its code threads under it.
private struct PRCommentCard: View {
    let entry: PRActivity
    let d: PullRequestDetail

    var body: some View {
        let p = entry.parsed
        VStack(alignment: .leading, spacing: 8) {
            VStack(alignment: .leading, spacing: 0) {
                HStack(spacing: 7) {
                    PRAvatar(login: entry.author.login, size: 18, url: entry.author.avatarUrl)
                    Text(entry.author.name).font(.inter(12.5, .semibold)).foregroundStyle(Color.cText)
                    if entry.author.isBot { Text("bot").foregroundStyle(Color.cText3) }
                    if entry.kind == "review" { Text(entry.verb).foregroundStyle(PRReviewText.color(entry.state ?? "")) }
                    if let t = entry.createdAt.flatMap(PRTime.ago) { Text(t).foregroundStyle(Color.cText3) }
                    if let a = p.onBehalfOf { PRAgentChip(agent: a, person: entry.author.login) }
                    Spacer(minLength: 8)
                    if entry.kind == "comment" {
                        PRReactions(reactions: entry.reactions, server: entry.myReactions, commentId: entry.id, kind: "comment", canReact: d.can.react)
                    }
                }
                .font(.inter(12)).lineLimit(1).padding(.horizontal, 12).frame(height: 36).background(Color.cHover.opacity(0.6))
                if !p.text.isEmpty { PRMarkdown(text: p.text, size: 13).padding(12) }
            }
            .clipShape(RoundedRectangle(cornerRadius: 9))
            .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
            let threads = entry.threads.compactMap(d.thread).filter { PRDetailUI.shared.showResolved || $0.resolved != true }
            if !threads.isEmpty {
                VStack(alignment: .leading, spacing: 8) { ForEach(threads) { PRThreadCard(thread: $0, canReact: d.can.react) } }
                    .padding(.leading, 12).overlay(alignment: .leading) { Rectangle().fill(Color.cBorder).frame(width: 2) }.padding(.leading, 14)
            }
        }
        .accessibilityElement(children: .contain).accessibilityIdentifier("pr-entry-\(entry.id)")
    }
}

// MARK: - Timeline

/// Everything that happened, oldest first, along a line.
private struct PRTimeline: View {
    @Environment(\.openURL) private var openURL
    let d: PullRequestDetail

    var body: some View {
        LazyVStack(alignment: .leading, spacing: 0) {
            let items = d.timeline
            ForEach(items) { item in
                HStack(alignment: .top, spacing: 14) {
                    marker(item).frame(width: 26, height: 26).background(Color.cPanel).padding(.top, 2)
                    row(item).frame(maxWidth: .infinity, alignment: .leading).padding(.top, 4).padding(.bottom, 20)
                }
                .background(alignment: .topLeading) {
                    if item.id != items.last?.id { Rectangle().fill(Color.cBorder).frame(width: 1).frame(maxHeight: .infinity).padding(.leading, 12.5) }
                }
            }
            if d.isPartial { PRReading("Reading what happened").padding(.leading, 40) } else { PRCommentComposer().padding(.leading, 40).id("pr-bottom") }
        }
        .accessibilityIdentifier("pr-timeline")
    }

    @ViewBuilder private func marker(_ item: PRTimelineItem) -> some View {
        switch item {
        case .opened: icon("arrow.triangle.pull", PRState.color("open"))
        case .merged: icon("arrow.triangle.merge", PRState.color("merged"))
        case .closed: icon("xmark", PRLook.bad)
        case .commit(let c): PRAvatar(login: c.author.login, size: 20, url: c.author.avatarUrl)
        case .thread(let t): PRAvatar(login: t.comments.first?.author.login ?? "ghost", size: 20, url: t.comments.first?.author.avatarUrl)
        case .entry(let e):
            if e.state == "APPROVED" { icon("checkmark", PRLook.good) } else if e.state == "CHANGES_REQUESTED" { icon("exclamationmark", PRLook.bad) } else { PRAvatar(login: e.author.login, size: 20, url: e.author.avatarUrl) }
        }
    }

    private func icon(_ symbol: String, _ color: Color) -> some View {
        Image(systemName: symbol).font(.system(size: 10.5, weight: .semibold)).foregroundStyle(color).frame(width: 22, height: 22).background(color.opacity(0.13), in: Circle())
    }

    @ViewBuilder private func row(_ item: PRTimelineItem) -> some View {
        switch item {
        case .opened(let who, _): line(who.name, "opened the pull request", item.at)
        case .merged(let who, _): line(who?.name, who == nil ? "Merged" : "merged the pull request", item.at)
        case .closed: line(nil, "Closed without merging", item.at)
        case .commit(let c):
            Button { if let u = c.url.flatMap(URL.init(string:)) { openURL(u) } } label: {
                VStack(alignment: .leading, spacing: 3) {
                    Text(c.title ?? "Untitled commit").font(.inter(12.5, .semibold)).foregroundStyle(Color.cText).lineLimit(1)
                    HStack(spacing: 7) {
                        Text(c.sha.prefix(7)).font(.system(size: 11, design: .monospaced))
                        if let t = c.at.flatMap(PRTime.ago) { Text(t).font(.inter(11.5)) }
                    }
                    .foregroundStyle(Color.cText3)
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain).help("Open the commit on GitHub")
        case .thread(let t): PRThreadCard(thread: t, canReact: d.can.react)
        case .entry(let e):
            let p = e.parsed
            VStack(alignment: .leading, spacing: 9) {
                HStack(spacing: 7) {
                    line(e.author.name, e.verb, e.createdAt)
                    if let a = p.onBehalfOf { PRAgentChip(agent: a, person: e.author.login) }
                    Spacer(minLength: 8)
                    if e.kind == "comment" { PRReactions(reactions: e.reactions, server: e.myReactions, commentId: e.id, kind: "comment", canReact: d.can.react) }
                }
                if !p.text.isEmpty { PRMarkdown(text: p.text, size: 13) }
                ForEach(e.threads.compactMap(d.thread)) { PRThreadCard(thread: $0, canReact: d.can.react) }
            }
        }
    }

    private func line(_ who: String?, _ what: String, _ at: String?) -> some View {
        HStack(spacing: 5) {
            if let who { Text(who).font(.inter(12.5, .semibold)).foregroundStyle(Color.cText) }
            Text(what).foregroundStyle(Color.cText2)
            if let t = at.flatMap(PRTime.ago) { Text(t).foregroundStyle(Color.cText3) }
        }
        .font(.inter(12.5)).lineLimit(1).frame(minHeight: 18)
    }
}

/// Wraps its children onto as many lines as they need.
struct PRFlow: Layout {
    var spacing: CGFloat = 5

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize { place(subviews, proposal.width ?? .infinity).size }
    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        for (s, p) in zip(subviews, place(subviews, bounds.width).points) { s.place(at: CGPoint(x: bounds.minX + p.x, y: bounds.minY + p.y), proposal: .unspecified) }
    }

    private func place(_ subviews: Subviews, _ width: CGFloat) -> (size: CGSize, points: [CGPoint]) {
        var points: [CGPoint] = [], x: CGFloat = 0, y: CGFloat = 0, line: CGFloat = 0, widest: CGFloat = 0
        for s in subviews {
            let size = s.sizeThatFits(.unspecified)
            if x > 0, x + size.width > width { x = 0; y += line + spacing; line = 0 }
            points.append(CGPoint(x: x, y: y))
            x += size.width + spacing
            line = max(line, size.height); widest = max(widest, x - spacing)
        }
        return (CGSize(width: widest, height: y + line), points)
    }
}
