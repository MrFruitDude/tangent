import SwiftUI
import TangentKit
import ImageIO
import CoreText
import PDFKit
import AVFoundation

/// The pull request view's Changes tab (wave 24 `diff-viewer`): the changed files from
/// `GET …/changes` (pr_changes.rs) parsed by TangentKit (`DiffModel.swift`). A file tree on
/// the left; a toolbar with the file count, implementation-only line totals and the marker that
/// opens the full count (REV-09), the commit filter (REV-20) and display options (unified or
/// split, REV-17; structural highlighting, REV-19; grouping by file type from `.gitattributes`,
/// REV-22); files drawn with my code theme (REV-25, REV-26), rich previews for images, fonts,
/// Markdown, PDFs and audio, and symlinks listed as files (REV-35). ⌘P and ⇧⌘E open the
/// command menu on the files and symbols (REV-37). Clicking a line still opens a review
/// comment there (REV-10).
@Observable @MainActor
final class DiffViewerUI {
    static let shared = DiffViewerUI()

    enum Grouping: String { case folder, fileType }
    enum Preview: Equatable { case loading, loaded(Data), failed(String) }

    var ref: PRRef?
    var changes: PRChanges?
    var files: [DiffFile] = []
    var attributes = GitAttributes.standard
    var summary: DiffSummary?
    var symbols: [DiffSymbol] = []
    var loading = false
    /// What loading said ("too large", or why it failed) and what the last layout change said,
    /// kept apart (`DiffNotices`).
    var notices = DiffNotices()
    /// The bar above the diff.
    var status: String? { notices.text }
    /// The commits the diff covers (all when empty).
    var selection = CommitSelection()
    var grouping: Grouping = .folder
    var hideTests = false
    var hideGenerated = false
    var collapsed: Set<String> = []
    var treeOpen = true
    var displayOpen = false
    var commitsOpen = false
    var fullCountOpen = false
    /// `file:<path>` or `line:<path>:<id>`: where the diff scrolls to next.
    var scrollTarget: String?
    /// The file last jumped to (highlighted in the tree) and the line a symbol jump landed on.
    var current: String?
    var highlighted: String?
    /// The diff area's width: split view needs `DiffLayout.splitMinWidth`.
    var width: Double = 0
    /// Markdown files shown as their text diff instead of rendered.
    var markdownSource: Set<String> = []
    var previews: [String: Preview] = [:]
    var playing: String?
    @ObservationIgnored private var player: AVAudioPlayer?
    @ObservationIgnored private var segmentCache: [String: [Int: [CodeSegment]]] = [:]
    @ObservationIgnored private var anchorCache: (count: Int, set: Set<String>) = (-1, [])

    // MARK: Loading

    func open(_ ref: PRRef, _ app: AppModel) async {
        if self.ref != ref {
            self.ref = ref
            changes = nil; files = []; summary = nil; symbols = []; selection = CommitSelection(); collapsed = []; previews = [:]; current = nil; highlighted = nil
            markdownSource = []; displayOpen = false; commitsOpen = false; fullCountOpen = false; notices = DiffNotices()
        }
        if changes == nil { await reload(app) }
    }

    func reload(_ app: AppModel) async {
        guard let ref, let c = app.sync.config else { return }
        loading = true
        defer { loading = false }
        do {
            let ch = try await PRChangesAPI.fetch(c, ref, range: changes.map { selection.range(in: $0.commits) } ?? nil)
            changes = ch
            files = UnifiedDiff.parse(ch.diff)
            attributes = GitAttributes(ch.gitattributes)
            summary = DiffSummary(files: files, attributes: attributes)
            symbols = DiffSymbols.symbols(in: files)
            segmentCache = [:]
            notices.loaded(truncated: ch.truncated)
        } catch {
            notices.failed((error as? Membership.Failure)?.message ?? "Couldn't load the changes.")
        }
    }

    // MARK: Files

    func category(_ f: DiffFile) -> FileCategory { attributes.categories(for: f.path).primary }

    /// The files the diff shows, after "Hide tests" and "Hide generated".
    var visibleFiles: [DiffFile] {
        files.filter { f in
            let c = category(f)
            return !(hideTests && c == .test) && !(hideGenerated && c == .generated)
        }
    }

    /// Files under their group headings: folders, or file types in a fixed order.
    var groups: [(title: String, files: [DiffFile])] {
        let v = visibleFiles
        switch grouping {
        case .folder:
            var order: [String] = []
            var by: [String: [DiffFile]] = [:]
            for f in v {
                if by[f.directory] == nil { order.append(f.directory) }
                by[f.directory, default: []].append(f)
            }
            return order.map { ($0.isEmpty ? "/" : String($0.dropLast()), by[$0] ?? []) }
        case .fileType:
            return FileCategory.order.compactMap { c in
                let fs = v.filter { category($0) == c }
                return fs.isEmpty ? nil : (c.title, fs)
            }
        }
    }

    func segments(_ f: DiffFile, structural: Bool) -> [Int: [CodeSegment]] {
        let key = "\(structural ? 1 : 0)|\(f.path)"
        if let s = segmentCache[key] { return s }
        let s = TokenDiff.segments(f, structural: structural)
        segmentCache[key] = s
        return s
    }

    /// Lines a new review thread can go on: the pull request's own diff rows (`/api/github/code/diff`),
    /// so a commit-filtered view only offers lines that exist in the whole pull request.
    func commentable(_ path: String, _ line: DiffLineItem) -> Bool {
        let rows = PRDetailUI.shared.diffRows
        if anchorCache.count != rows.count {
            anchorCache = (rows.count, Set(rows.compactMap { r in r.anchor.map { "\(r.path)|\($0.line)|\($0.side)" } }))
        }
        guard let a = line.anchor else { return false }
        return anchorCache.set.contains("\(path)|\(a.line)|\(a.side)")
    }

    // MARK: Actions (buttons, keys and automation share these)

    func setLayout(_ app: AppModel, _ layout: DiffLayout) {
        guard notices.layoutPicked(layout, width: width) else { return }
        app.workspace.updateSettings(["diff_layout": .string(layout.rawValue)])
    }

    func toggleLayout(_ app: AppModel) {
        let cur = DiffLayout.effective(app.workspace.mySettings.diffLayout, width: width == 0 ? 2000 : width)
        setLayout(app, cur == .split ? .unified : .split)
    }

    /// A click on one half of a split row: opens the comment box for that half's line (a
    /// removed line's on the LEFT side), when the pull request's diff has that line.
    @discardableResult
    func tapSplit(_ file: DiffFile, _ row: DiffSplitRow, _ half: DiffSplitRow.Half) -> PRDiffRow? {
        guard let l = row.line(half), commentable(file.path, l), let a = l.anchor else { return nil }
        return PRDetailUI.shared.startLineComment(path: file.path, line: a.line, side: a.side)
    }

    func setStructural(_ app: AppModel, _ on: Bool) {
        app.workspace.updateSettings(["diff_structural": .bool(on)])
    }

    /// A key from `DiffKeys` in the pull request view. False when it doesn't apply here.
    func run(_ cmd: DiffCommand, _ app: AppModel) -> Bool {
        let pr = PRDetailUI.shared
        guard pr.detail != nil else { return false }
        switch cmd {
        case .toggleLayout:
            guard pr.tab == "changes" else { return false }
            toggleLayout(app)
        case .goToFile, .goToSymbol:
            if pr.tab != "changes" {
                pr.tab = "changes"
                if pr.diffRows.isEmpty { Task { await pr.loadDiff(app) } }
            }
            if let r = pr.ref { Task { await open(r, app) } }
            app.palette = .scope(cmd == .goToFile ? .diffFiles : .diffSymbols)
        case .goToGuideSection:
            // The Guide tab's sections (REV-15); nothing while guides are switched off.
            let review = AgentReviewUI.shared
            guard review.settings?.guidesEnabled ?? true, let r = pr.ref else { return false }
            pr.tab = "guide"
            if review.guideRef != r || review.guide == nil { Task { await review.loadGuide(r, app) } }
            app.palette = .scope(.guideSections)
        }
        return true
    }

    func jump(toFile path: String) {
        guard let f = files.first(where: { $0.path == path }) else { return }
        let c = category(f)
        if c == .test { hideTests = false }
        if c == .generated { hideGenerated = false }
        collapsed.remove(path)
        current = path
        highlighted = nil
        scrollTarget = "file:\(path)"
    }

    func jump(to symbol: DiffSymbol) {
        collapsed.remove(symbol.path)
        current = symbol.path
        highlighted = "\(symbol.path):\(symbol.lineId)"
        scrollTarget = "line:\(symbol.path):\(symbol.lineId)"
    }

    /// The commit menu: adds or removes a commit (the run between picked commits is included).
    func toggleCommit(_ sha: String, _ app: AppModel) async {
        guard let ch = changes else { return }
        selection.toggle(sha, in: ch.commits)
        await reload(app)
    }

    func showAllCommits(_ app: AppModel) async {
        selection = CommitSelection()
        await reload(app)
    }

    // MARK: Previews

    func previewKey(_ sha: String, _ path: String) -> String { "\(sha):\(path)" }

    func loadPreview(_ app: AppModel, sha: String, path: String) async {
        let key = previewKey(sha, path)
        guard previews[key] == nil, let ref, let c = app.sync.config else { return }
        previews[key] = .loading
        do {
            previews[key] = .loaded(try await PRChangesAPI.blob(c, ref, path: path, sha: sha))
        } catch {
            // A preview scrolled away before it loaded: forget it, so it loads when it's back.
            if Task.isCancelled || (error as? URLError)?.code == .cancelled || error is CancellationError {
                previews[key] = nil
                return
            }
            previews[key] = .failed((error as? Membership.Failure)?.message ?? "Couldn't load \(path).")
        }
    }

    func togglePlay(_ key: String) {
        if playing == key { player?.stop(); playing = nil; return }
        guard case .loaded(let data) = previews[key], let p = try? AVAudioPlayer(data: data) else { return }
        player?.stop()
        player = p
        p.play()
        playing = key
    }
}

// MARK: - Colours

extension ThemeColor {
    var color: Color { Color(PlatformColor(hex: rgb, alpha: alpha)) }
}

/// My code theme for the current appearance.
struct CodeStyle {
    let prefs: CodeThemePrefs
    let dark: Bool
    var theme: CodeTheme { prefs.theme(dark: dark) }
    var colors: CodeThemeColors { theme.colors(dark: dark) }
    var size: CGFloat { CGFloat(prefs.fontSize.points) }
    var lineHeight: CGFloat { (size * CGFloat(prefs.spacing.lineHeight)).rounded() }
    var font: Font { .system(size: size, design: .monospaced) }
    var background: Color { prefs.usesBackground(dark: dark) ? colors.background.color : Color.cPanel }
    var hatched: Bool { prefs.showsDiagonalLines(dark: dark) }

    init(_ s: UserSettings, dark: Bool) {
        prefs = CodeThemePrefs(s)
        self.dark = dark
    }

    func text(_ segs: [CodeSegment], kind: DiffLineItem.Kind) -> Text {
        guard !segs.isEmpty else { return Text(" ") }
        var a = AttributedString()
        let c = colors
        for s in segs {
            var part = AttributedString(s.text)
            part.foregroundColor = c.color(s.kind).color
            if s.changed { part.backgroundColor = (kind == .added ? c.addedToken : c.removedToken).color }
            a += part
        }
        return Text(a)
    }

    func lineTint(_ kind: DiffLineItem.Kind?) -> Color {
        switch kind {
        case .added: colors.addedLine.color
        case .removed: colors.removedLine.color
        default: .clear
        }
    }
}

/// Diagonal lines over added (rising) and removed (falling) lines, so the two read apart
/// without colour (REV-26).
struct DiffHatch: View {
    let color: Color
    let rising: Bool

    var body: some View {
        Canvas { ctx, size in
            var p = Path()
            let step: CGFloat = 6
            var x = -size.height
            while x < size.width {
                if rising {
                    p.move(to: CGPoint(x: x, y: size.height)); p.addLine(to: CGPoint(x: x + size.height, y: 0))
                } else {
                    p.move(to: CGPoint(x: x, y: 0)); p.addLine(to: CGPoint(x: x + size.height, y: size.height))
                }
                x += step
            }
            ctx.stroke(p, with: .color(color), lineWidth: 1)
        }
        .allowsHitTesting(false)
    }
}

// MARK: - Page

struct DiffViewer: View {
    @Environment(AppModel.self) private var app
    @Environment(\.colorScheme) private var scheme
    let d: PullRequestDetail

    var body: some View {
        let ui = DiffViewerUI.shared
        let style = CodeStyle(app.workspace.mySettings, dark: scheme == .dark)
        HStack(spacing: 0) {
            if ui.treeOpen, !ui.files.isEmpty {
                DiffFileTree(style: style).frame(width: 264)
                Rectangle().fill(Color.cBorder).frame(width: 1)
            }
            VStack(spacing: 0) {
                DiffToolbar(style: style)
                if let ch = ui.changes, let r = ch.range {
                    DiffRangeBanner(range: r, covered: ui.selection.covered(in: ch.commits).count, total: ch.commits.count)
                }
                if let s = ui.status { Text(s).font(.inter(12)).foregroundStyle(Color.cText2).padding(.horizontal, 16).padding(.vertical, 6).frame(maxWidth: .infinity, alignment: .leading).accessibilityIdentifier("diff-status") }
                ZStack(alignment: .topTrailing) {
                    DiffFileList(d: d, style: style)
                    if ui.displayOpen { DiffDisplayPanel().padding(.trailing, 12).padding(.top, 4) }
                    if ui.commitsOpen { DiffCommitsPanel().padding(.trailing, 118).padding(.top, 4) }
                }
                .background(GeometryReader { g in Color.clear.onAppear { ui.width = g.size.width }.onChange(of: g.size.width) { _, w in ui.width = w } })
            }
        }
        .background(style.background)
        .task(id: PRDetailUI.shared.ref) {
            if let r = PRDetailUI.shared.ref { await ui.open(r, app) }
            if PRDetailUI.shared.diffRows.isEmpty { await PRDetailUI.shared.loadDiff(app) }
            // My reviewed files for the Reviewed checks (REV-16).
            if let r = PRDetailUI.shared.ref, AgentReviewUI.shared.reviewedRef != r { await AgentReviewUI.shared.loadReviewed(r, app) }
        }
        .accessibilityIdentifier("pr-changes")
    }
}

/// File count, totals with the full-count marker, the commit filter and display options.
private struct DiffToolbar: View {
    @Environment(AppModel.self) private var app
    let style: CodeStyle

    var body: some View {
        let ui = DiffViewerUI.shared
        let c = style.colors
        HStack(spacing: 10) {
            Button { ui.treeOpen.toggle() } label: {
                Image(systemName: "sidebar.left").font(.system(size: 12)).foregroundStyle(ui.treeOpen ? Color.cText : Color.cText3).frame(width: 24, height: 24)
            }
            .buttonStyle(.plain).help(ui.treeOpen ? "Hide file tree" : "Show file tree")
            if let s = ui.summary {
                Text("\(s.all.files) \(s.all.files == 1 ? "file" : "files")").font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                HStack(spacing: 5) {
                    Text("+\(s.implementation.additions)").foregroundStyle(c.added.color)
                    Text("−\(s.implementation.deletions)").foregroundStyle(c.removed.color)
                }
                .font(.system(size: 12, weight: .medium, design: .monospaced))
                if s.showsMarker {
                    Button { ui.fullCountOpen.toggle() } label: {
                        Text("[*]").font(.system(size: 11.5, weight: .semibold, design: .monospaced)).foregroundStyle(ui.fullCountOpen ? Color.cAccent : Color.cText3)
                    }
                    .buttonStyle(.plain).help(s.fullCountText).accessibilityIdentifier("diff-full-count-marker")
                    if ui.fullCountOpen {
                        HStack(spacing: 5) {
                            Text("All changes: \(s.all.files) files")
                            Text("+\(s.all.additions)").foregroundStyle(c.added.color)
                            Text("−\(s.all.deletions)").foregroundStyle(c.removed.color)
                        }
                        .font(.inter(12)).foregroundStyle(Color.cText2)
                        .padding(.horizontal, 8).frame(height: 22).background(RoundedRectangle(cornerRadius: 5).fill(Color.cHover))
                    }
                }
            } else if ui.loading {
                ProgressView().controlSize(.mini)
            }
            Spacer()
            if let ch = ui.changes {
                toolbarButton(ui.selection.title(in: ch.commits), icon: "point.3.connected.trianglepath.dotted", on: ui.commitsOpen || !ui.selection.isAll) {
                    ui.commitsOpen.toggle(); ui.displayOpen = false
                }
                .accessibilityIdentifier("diff-commits")
            }
            toolbarButton("Display", icon: "slider.horizontal.3", on: ui.displayOpen) { ui.displayOpen.toggle(); ui.commitsOpen = false }
                .accessibilityIdentifier("diff-display")
        }
        .padding(.horizontal, 12).frame(height: 40)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
    }

    private func toolbarButton(_ title: String, icon: String, on: Bool, _ action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 5) {
                Image(systemName: icon).font(.system(size: 11))
                Text(title).font(.inter(12, .medium))
                Image(systemName: "chevron.down").font(.system(size: 8, weight: .semibold))
            }
            .foregroundStyle(on ? Color.cText : Color.cText2)
            .padding(.horizontal, 9).frame(height: 26)
            .background(RoundedRectangle(cornerRadius: 6).fill(on ? Color.cSelected : Color.clear))
            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
        }
        .buttonStyle(.plain)
    }
}

/// Shown while the diff covers some commits only.
private struct DiffRangeBanner: View {
    @Environment(AppModel.self) private var app
    let range: PRChanges.CommitRange
    let covered: Int
    let total: Int

    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: "line.3.horizontal.decrease.circle").font(.system(size: 12)).foregroundStyle(Color.cAccent)
            Text("Showing \(covered) of \(total) commits (\(String(range.from.prefix(7)))…\(String(range.to.prefix(7)))). Comments and reviews still apply to the whole pull request.")
                .font(.inter(12)).foregroundStyle(Color.cText2)
            Spacer()
            Button("Show all commits") { Task { await DiffViewerUI.shared.showAllCommits(app) } }.buttonStyle(.plain).font(.inter(12, .medium)).foregroundStyle(Color.cAccent)
        }
        .padding(.horizontal, 14).frame(height: 32)
        .background(Color.cAccent.opacity(0.07))
        .accessibilityIdentifier("diff-range-banner")
    }
}

/// Display options: layout, structural highlighting, grouping, hiding tests and generated files.
private struct DiffDisplayPanel: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ui = DiffViewerUI.shared
        let s = app.workspace.mySettings
        let splitFits = ui.width == 0 || DiffLayout.effective(.split, width: ui.width) == .split
        let layout = DiffLayout.effective(s.diffLayout, width: ui.width == 0 ? 2000 : ui.width)
        VStack(alignment: .leading, spacing: 12) {
            row("Layout", detail: splitFits ? "⌘B switches" : "Split needs a wider window") {
                segmented(DiffLayout.allCases.map { ($0.title, $0.rawValue, $0 == .split && !splitFits) }, selected: layout.rawValue) { v in
                    ui.setLayout(app, DiffLayout(rawValue: v) ?? .unified)
                }
            }
            row("Structural highlighting", detail: "Marks the exact tokens that changed") {
                DiffSwitch(on: s.diffStructural) { ui.setStructural(app, !s.diffStructural) }
            }
            row("Group files by", detail: nil) {
                segmented([("Folder", "folder", false), ("File type", "fileType", false)], selected: ui.grouping.rawValue) { ui.grouping = DiffViewerUI.Grouping(rawValue: $0) ?? .folder }
            }
            Divider()
            row("Hide tests", detail: nil) { DiffSwitch(on: ui.hideTests) { ui.hideTests.toggle() } }
            row("Hide generated", detail: nil) { DiffSwitch(on: ui.hideGenerated) { ui.hideGenerated.toggle() } }
            Divider()
            Button {
                ui.displayOpen = false
                PRDetailUI.shared.close()
                app.go(.settings(.codeReviews)); app.settingsScrollTarget = "code-theme"
            } label: {
                HStack(spacing: 6) { Image(systemName: "paintpalette").font(.system(size: 11)); Text("Code theme…").font(.inter(12)) }.foregroundStyle(Color.cText2)
            }
            .buttonStyle(.plain)
        }
        .padding(14).frame(width: 300)
        .background(RoundedRectangle(cornerRadius: 10).fill(Color.cPanelRaised).shadow(color: .black.opacity(0.14), radius: 14, y: 6))
        .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Color.cBorder, lineWidth: 1))
        .accessibilityIdentifier("diff-display-panel")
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

    private func segmented(_ items: [(String, String, Bool)], selected: String, _ pick: @escaping (String) -> Void) -> some View {
        HStack(spacing: 2) {
            ForEach(items, id: \.1) { item in
                Button { pick(item.1) } label: {
                    Text(item.0).font(.inter(11.5, .medium)).foregroundStyle(item.2 ? Color.cText3.opacity(0.6) : selected == item.1 ? Color.cText : Color.cText2)
                        .padding(.horizontal, 8).frame(height: 22)
                        .background(RoundedRectangle(cornerRadius: 5).fill(selected == item.1 ? Color.cPanelRaised : Color.clear).shadow(color: .black.opacity(selected == item.1 ? 0.08 : 0), radius: 1, y: 0.5))
                }
                .buttonStyle(.plain).disabled(item.2)
            }
        }
        .padding(2).background(RoundedRectangle(cornerRadius: 6).fill(Color.cHover))
    }
}

/// A small on/off switch drawn in SwiftUI (so window captures show its state).
struct DiffSwitch: View {
    let on: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Capsule().fill(on ? Color.cAccent : Color.cBorderStrong).frame(width: 28, height: 16)
                .overlay(alignment: on ? .trailing : .leading) { Circle().fill(.white).frame(width: 12, height: 12).padding(2).shadow(color: .black.opacity(0.15), radius: 1, y: 0.5) }
        }
        .buttonStyle(.plain)
        .accessibilityValue(on ? "on" : "off")
    }
}

/// The commit filter: all commits, or a run of them.
private struct DiffCommitsPanel: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ui = DiffViewerUI.shared
        let commits = ui.changes?.commits ?? []
        let covered = ui.selection.covered(in: commits)
        VStack(alignment: .leading, spacing: 0) {
            Button { Task { await ui.showAllCommits(app) } } label: {
                HStack(spacing: 8) {
                    check(ui.selection.isAll)
                    Text("All commits").font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                    Spacer()
                    Text("\(commits.count)").font(.inter(11.5)).foregroundStyle(Color.cText3)
                }
                .padding(.horizontal, 10).frame(height: 30).contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            Divider().padding(.vertical, 2)
            ForEach(commits) { c in
                Button { Task { await ui.toggleCommit(c.sha, app) } } label: {
                    HStack(spacing: 8) {
                        check(covered.contains(c.sha))
                        Text(c.short).font(.system(size: 11, design: .monospaced)).foregroundStyle(Color.cText3)
                        Text(c.message).font(.inter(12.5)).foregroundStyle(Color.cText).lineLimit(1)
                        Spacer(minLength: 8)
                        Text(c.author.login ?? c.author.name ?? "").font(.inter(11.5)).foregroundStyle(Color.cText3)
                    }
                    .padding(.horizontal, 10).frame(height: 30).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
            Text("Picking two commits includes the ones between them. Reviews always cover the whole pull request.")
                .font(.inter(11)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true).padding(10)
        }
        .padding(.vertical, 4).frame(width: 380)
        .background(RoundedRectangle(cornerRadius: 10).fill(Color.cPanelRaised).shadow(color: .black.opacity(0.14), radius: 14, y: 6))
        .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Color.cBorder, lineWidth: 1))
        .accessibilityIdentifier("diff-commits-panel")
    }

    private func check(_ on: Bool) -> some View {
        Image(systemName: on ? "checkmark.square.fill" : "square").font(.system(size: 12)).foregroundStyle(on ? Color.cAccent : Color.cText3)
    }
}

// MARK: - File tree

private struct DiffFileTree: View {
    let style: CodeStyle

    var body: some View {
        let ui = DiffViewerUI.shared
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                HStack {
                    Text("Files").font(.inter(12, .semibold)).foregroundStyle(Color.cText2)
                    Spacer()
                    Text(ui.grouping == .fileType ? "By file type" : "By folder").font(.inter(11)).foregroundStyle(Color.cText3)
                }
                .padding(.horizontal, 14).frame(height: 34)
                ForEach(ui.groups, id: \.title) { g in
                    HStack(spacing: 6) {
                        Image(systemName: ui.grouping == .fileType ? "square.stack.3d.up" : "folder").font(.system(size: 10)).foregroundStyle(Color.cText3)
                        Text(g.title).font(.inter(11.5, .medium)).foregroundStyle(Color.cText3).lineLimit(1).truncationMode(.head)
                        Spacer()
                        if ui.grouping == .fileType { Text("\(g.files.count)").font(.inter(11)).foregroundStyle(Color.cText3) }
                    }
                    .padding(.horizontal, 14).padding(.top, 8).frame(height: 26)
                    ForEach(g.files) { f in DiffTreeRow(file: f, style: style) }
                }
                let hidden = ui.files.count - ui.visibleFiles.count
                if hidden > 0 {
                    Text("\(hidden) hidden by display options").font(.inter(11)).foregroundStyle(Color.cText3).padding(14)
                }
            }
            .padding(.bottom, 12)
        }
        .background(Color.cPanel)
        .accessibilityIdentifier("diff-tree")
    }
}

private struct DiffTreeRow: View {
    let file: DiffFile
    let style: CodeStyle
    @State private var hovering = false

    var body: some View {
        let ui = DiffViewerUI.shared
        let c = style.colors
        Button { ui.jump(toFile: file.path) } label: {
            HStack(spacing: 7) {
                DiffStatusIcon(file: file, style: style)
                Text(ui.grouping == .fileType ? file.path : file.name).font(.inter(12.5)).foregroundStyle(Color.cText).lineLimit(1).truncationMode(.middle)
                Spacer(minLength: 4)
                if file.isBinary || file.preview != nil, file.additions + file.deletions == 0 {
                    Text(file.preview?.title ?? "Binary").font(.inter(10.5)).foregroundStyle(Color.cText3)
                } else {
                    Text("+\(file.additions)").font(.system(size: 10.5, design: .monospaced)).foregroundStyle(c.added.color)
                    Text("−\(file.deletions)").font(.system(size: 10.5, design: .monospaced)).foregroundStyle(c.removed.color)
                }
            }
            .padding(.leading, 24).padding(.trailing, 12).frame(height: 26)
            .background(RoundedRectangle(cornerRadius: 5).fill(ui.current == file.path ? Color.cSelected : hovering ? Color.cHover : Color.clear).padding(.horizontal, 6))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hovering = $0 }
        .help(file.oldPath.map { "\($0) → \(file.path)" } ?? file.path)
    }
}

/// Added, deleted, renamed, modified, or a symlink.
struct DiffStatusIcon: View {
    let file: DiffFile
    let style: CodeStyle

    var body: some View {
        let c = style.colors
        let (name, color): (String, Color) = {
            if file.isSymlink { return ("link", Color.cText2) }
            switch file.status {
            case .added: return ("plus.square.fill", c.added.color)
            case .removed: return ("minus.square.fill", c.removed.color)
            case .renamed, .copied: return ("arrow.right.square.fill", Color.cAccent)
            case .modified: return ("square.fill", Color.cText3.opacity(0.55))
            }
        }()
        Image(systemName: name).font(.system(size: 10.5)).foregroundStyle(color).frame(width: 13)
    }
}

// MARK: - File list

private struct DiffFileList: View {
    let d: PullRequestDetail
    let style: CodeStyle

    var body: some View {
        let ui = DiffViewerUI.shared
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 0, pinnedViews: [.sectionHeaders]) {
                    Color.clear.frame(height: 0).id("diff-top")
                    if ui.files.isEmpty {
                        VStack(spacing: 8) {
                            if ui.loading { ProgressView().controlSize(.small) } else if ui.changes != nil {
                                Text("No changes in these commits").font(.inter(13.5, .medium)).foregroundStyle(Color.cText)
                            }
                        }
                        .frame(maxWidth: .infinity).padding(40)
                    }
                    ForEach(ui.groups, id: \.title) { g in
                        if ui.grouping == .fileType {
                            Text("\(g.title) · \(g.files.count)").font(.inter(12, .semibold)).foregroundStyle(Color.cText2)
                                .padding(.horizontal, 16).padding(.top, 18).padding(.bottom, 2)
                                .id("group:\(g.title)")
                        }
                        ForEach(g.files) { f in
                            Section {
                                if !ui.collapsed.contains(f.path) {
                                    DiffFileBody(file: f, d: d, style: style).id("body:\(f.path)")
                                }
                            } header: {
                                DiffFileHeader(file: f, style: style).id("file:\(f.path)")
                            }
                        }
                    }
                    Color.clear.frame(height: 80)
                }
                .padding(.horizontal, 12)
            }
            .onChange(of: ui.scrollTarget) { _, t in
                guard let t else { return }
                ui.scrollTarget = nil
                // A line sits inside its file's lazily built body: bring the file in first, then the line.
                if t.hasPrefix("line:"), let path = t.dropFirst(5).split(separator: ":").dropLast().joined(separator: ":") as String? {
                    withAnimation(nil) { proxy.scrollTo("file:\(path)", anchor: .top) }
                    DispatchQueue.main.asyncAfter(deadline: .now() + 0.2) { withAnimation(nil) { proxy.scrollTo(t, anchor: .center) } }
                } else {
                    withAnimation(nil) { proxy.scrollTo(t, anchor: .top) }
                }
            }
        }
    }
}

private struct DiffFileHeader: View {
    @Environment(AppModel.self) private var app
    let file: DiffFile
    let style: CodeStyle

    var body: some View {
        let ui = DiffViewerUI.shared
        let c = style.colors
        let cat = ui.category(file)
        HStack(spacing: 8) {
            Button { if ui.collapsed.contains(file.path) { ui.collapsed.remove(file.path) } else { ui.collapsed.insert(file.path) } } label: {
                Image(systemName: ui.collapsed.contains(file.path) ? "chevron.right" : "chevron.down").font(.system(size: 9, weight: .semibold)).foregroundStyle(Color.cText3).frame(width: 14)
            }
            .buttonStyle(.plain)
            DiffStatusIcon(file: file, style: style)
            HStack(spacing: 0) {
                if let old = file.oldPath, file.status == .renamed || file.status == .copied {
                    Text(old).foregroundStyle(Color.cText3)
                    Text("  →  ").foregroundStyle(Color.cText3)
                }
                Text(file.directory).foregroundStyle(Color.cText3)
                Text(file.name).foregroundStyle(Color.cText).fontWeight(.medium)
            }
            .font(.system(size: 12, design: .monospaced)).lineLimit(1).truncationMode(.head)
            if file.isSymlink { pill("Symlink") }
            if cat != .implementation { pill(cat.title) }
            Spacer(minLength: 8)
            if file.preview == .markdown, !file.hunks.isEmpty {
                Button { if ui.markdownSource.contains(file.path) { ui.markdownSource.remove(file.path) } else { ui.markdownSource.insert(file.path) } } label: {
                    Text(ui.markdownSource.contains(file.path) ? "Show preview" : "Show diff").font(.inter(11.5, .medium)).foregroundStyle(Color.cAccent)
                }
                .buttonStyle(.plain)
            }
            if file.additions + file.deletions > 0 {
                Text("+\(file.additions)").font(.system(size: 11, design: .monospaced)).foregroundStyle(c.added.color)
                Text("−\(file.deletions)").font(.system(size: 11, design: .monospaced)).foregroundStyle(c.removed.color)
                DiffBar(added: file.additions, removed: file.deletions, style: style)
            }
            ReviewedCheck(path: file.path)  // REV-16 (AgentReviewViews.swift)
        }
        .padding(.horizontal, 12).frame(height: 36)
        .background(UnevenRoundedRectangle(topLeadingRadius: 8, bottomLeadingRadius: ui.collapsed.contains(file.path) ? 8 : 0, bottomTrailingRadius: ui.collapsed.contains(file.path) ? 8 : 0, topTrailingRadius: 8).fill(Color.cPanelRaised))
        .overlay(UnevenRoundedRectangle(topLeadingRadius: 8, bottomLeadingRadius: ui.collapsed.contains(file.path) ? 8 : 0, bottomTrailingRadius: ui.collapsed.contains(file.path) ? 8 : 0, topTrailingRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
        .padding(.top, 12)
        .background(style.background)
    }

    private func pill(_ s: String) -> some View {
        Text(s).font(.inter(10.5, .medium)).foregroundStyle(Color.cText2).padding(.horizontal, 6).frame(height: 18).background(RoundedRectangle(cornerRadius: 4).fill(Color.cHover))
    }
}

/// Five squares: the share of added and removed lines.
private struct DiffBar: View {
    let added: Int
    let removed: Int
    let style: CodeStyle

    var body: some View {
        let total = max(1, added + removed)
        let a = Int((Double(added) / Double(total) * 5).rounded())
        let r = min(5 - a, Int((Double(removed) / Double(total) * 5).rounded()))
        HStack(spacing: 1.5) {
            ForEach(0..<5, id: \.self) { i in
                RoundedRectangle(cornerRadius: 1.5).fill(i < a ? style.colors.added.color : i < a + r ? style.colors.removed.color : Color.cBorderStrong).frame(width: 7, height: 7)
            }
        }
    }
}

/// A file's hunks, previews and threads (also drawn by the Guide tab, AgentReviewViews.swift).
struct DiffFileBody: View {
    @Environment(AppModel.self) private var app
    let file: DiffFile
    let d: PullRequestDetail
    let style: CodeStyle

    var body: some View {
        let ui = DiffViewerUI.shared
        let s = app.workspace.mySettings
        let layout = DiffLayout.effective(s.diffLayout, width: ui.width == 0 ? 2000 : ui.width)
        VStack(alignment: .leading, spacing: 0) {
            if file.isSymlink {
                DiffSymlinkRow(file: file, style: style)
            } else if let kind = file.preview, !(kind == .markdown && ui.markdownSource.contains(file.path)) {
                DiffPreview(file: file, kind: kind, style: style)
            } else if file.isBinary {
                note("Binary file not shown.")
            }
            if file.hunks.isEmpty, !file.isBinary, !file.isSymlink, file.preview == nil {
                if let m = file.modeChange { note("File mode changed from \(m.old) to \(m.new).") }
                else if file.status == .renamed { note("File renamed without changes.") }
                else { note("No changes to show.") }
            }
            if !file.isSymlink, file.preview == nil || (file.preview == .markdown && ui.markdownSource.contains(file.path)) {
                let segs = ui.segments(file, structural: s.diffStructural)
                ForEach(file.hunks) { h in
                    DiffHunkHeader(hunk: h, style: style)
                    if layout == .split {
                        ForEach(DiffLayout.splitRows(h)) { row in
                            DiffSplitLine(file: file, row: row, segs: segs, style: style)
                            // Under the half each belongs to: a removed line's LEFT-side
                            // threads on the left, an added (or unchanged) line's on the right.
                            ForEach(Array(row.threadLines.enumerated()), id: \.offset) { _, item in
                                if hasThreadsOrComposer(item.line) {
                                    threadsAndComposer(item.line, leading: 48)
                                        .frame(maxWidth: .infinity, alignment: .leading)
                                        .padding(.leading, item.half == .right ? ui.width / 2 : 0)
                                        .padding(.trailing, item.half == .left ? ui.width / 2 : 0)
                                }
                            }
                        }
                    } else {
                        ForEach(h.lines) { l in
                            DiffUnifiedLine(file: file, line: l, segs: segs[l.id] ?? [], style: style)
                                .id("line:\(file.path):\(l.id)")
                            threadsAndComposer(l)
                        }
                    }
                }
            }
        }
        .clipShape(UnevenRoundedRectangle(bottomLeadingRadius: 8, bottomTrailingRadius: 8))
        .overlay(UnevenRoundedRectangle(bottomLeadingRadius: 8, bottomTrailingRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1).padding(.top, -1))
    }

    private func hasThreadsOrComposer(_ l: DiffLineItem) -> Bool {
        guard let a = l.anchor else { return false }
        if d.threads.contains(where: { $0.path == file.path && $0.line == a.line && $0.side == a.side }) { return true }
        let row = PRDetailUI.shared.lineComment
        return row?.path == file.path && row?.anchor?.line == a.line && row?.anchor?.side == a.side
    }

    @ViewBuilder private func threadsAndComposer(_ l: DiffLineItem?, leading: CGFloat = 100) -> some View {
        if let l, let a = l.anchor {
            let pr = PRDetailUI.shared
            VStack(alignment: .leading, spacing: 0) {
                ForEach(d.threads.filter { $0.path == file.path && $0.line == a.line && $0.side == a.side }) { t in
                    PRThreadCard(thread: t, canReact: d.can.react).padding(.vertical, 6).padding(.leading, leading).padding(.trailing, 16)
                }
                if let row = pr.lineComment, row.path == file.path, row.anchor?.line == a.line, row.anchor?.side == a.side {
                    PRLineComposer(row: row).padding(.vertical, 6).padding(.leading, leading).padding(.trailing, 16)
                }
            }
        }
    }

    private func note(_ s: String) -> some View {
        Text(s).font(.inter(12)).foregroundStyle(Color.cText3).padding(.horizontal, 16).padding(.vertical, 12).frame(maxWidth: .infinity, alignment: .leading)
    }
}

private struct DiffHunkHeader: View {
    let hunk: DiffHunk
    let style: CodeStyle

    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: "arrow.up.and.down").font(.system(size: 9)).foregroundStyle(Color.cText3).frame(width: 84, alignment: .center)
            Text("@@ −\(hunk.oldStart),\(hunk.oldCount) +\(hunk.newStart),\(hunk.newCount) @@").foregroundStyle(Color.cText3)
            if !hunk.section.isEmpty { Text(hunk.section).foregroundStyle(Color.cText2) }
            Spacer()
        }
        .font(.system(size: max(10, style.size - 1), design: .monospaced))
        .frame(height: style.lineHeight + 4)
        .background(Color.cAccent.opacity(0.06))
    }
}

/// One line of the unified diff: old and new line numbers, the marker, the code.
private struct DiffUnifiedLine: View {
    let file: DiffFile
    let line: DiffLineItem
    let segs: [CodeSegment]
    let style: CodeStyle
    @State private var hovering = false

    var body: some View {
        let ui = DiffViewerUI.shared
        let c = style.colors
        let canComment = ui.commentable(file.path, line)
        HStack(alignment: .firstTextBaseline, spacing: 0) {
            Text(line.oldLine.map(String.init) ?? "").frame(width: 40, alignment: .trailing)
            Text(line.newLine.map(String.init) ?? "").frame(width: 40, alignment: .trailing)
            ZStack {
                if hovering, canComment {
                    Image(systemName: "plus").font(.system(size: 8, weight: .bold)).foregroundStyle(.white)
                        .frame(width: 14, height: 14).background(Color.cAccentFill, in: RoundedRectangle(cornerRadius: 4))
                } else {
                    Text(line.kind == .added ? "+" : line.kind == .removed ? "−" : "").foregroundStyle(line.kind == .added ? c.added.color : c.removed.color)
                }
            }
            .frame(width: 22)
            style.text(segs, kind: line.kind).font(style.font).frame(maxWidth: .infinity, alignment: .leading).fixedSize(horizontal: false, vertical: true)
        }
        .padding(.vertical, max(1, (style.lineHeight - style.size * 1.25) / 2))
        .font(.system(size: max(10, style.size - 1), design: .monospaced)).foregroundStyle(c.gutterText.color)
        .frame(minHeight: style.lineHeight)
        .padding(.leading, 3).padding(.trailing, 12)
        .overlay(alignment: .leading) { Rectangle().fill(line.kind == .added ? c.added.color : line.kind == .removed ? c.removed.color : .clear).frame(width: 3) }
        .background(style.lineTint(line.kind))
        .background {
            if style.hatched, line.kind != .context {
                DiffHatch(color: (line.kind == .added ? c.added : c.removed).color.opacity(0.28), rising: line.kind == .added)
            }
        }
        .overlay {
            if ui.highlighted == "\(file.path):\(line.id)" { Rectangle().strokeBorder(Color.cAccent.opacity(0.7), lineWidth: 1.5) }
        }
        .contentShape(Rectangle())
        .onHover { hovering = $0 }
        .onTapGesture {
            guard canComment, let a = line.anchor else { return }
            _ = PRDetailUI.shared.startLineComment(path: file.path, line: a.line, side: a.side)
        }
    }
}

/// One row of the split diff: before on the left, after on the right.
private struct DiffSplitLine: View {
    let file: DiffFile
    let row: DiffSplitRow
    let segs: [Int: [CodeSegment]]
    let style: CodeStyle

    var body: some View {
        HStack(alignment: .top, spacing: 0) {
            DiffSplitHalf(file: file, row: row, half: .left, segs: segs, style: style).id(row.scrollId(.left, path: file.path))
            Rectangle().fill(Color.cBorder).frame(width: 1)
            DiffSplitHalf(file: file, row: row, half: .right, segs: segs, style: style).id(row.scrollId(.right, path: file.path))
        }
        .frame(minHeight: style.lineHeight)
    }
}

/// One half of a split row. Like a unified line, hovering a line that can take a comment shows
/// "+", and clicking it opens the comment box: a removed line's on the LEFT side.
private struct DiffSplitHalf: View {
    let file: DiffFile
    let row: DiffSplitRow
    let half: DiffSplitRow.Half
    let segs: [Int: [CodeSegment]]
    let style: CodeStyle
    @State private var hovering = false

    var body: some View {
        let ui = DiffViewerUI.shared
        let c = style.colors
        let l = row.line(half)
        let number = half == .left ? l?.oldLine : l?.newLine
        let canComment = l.map { ui.commentable(file.path, $0) } ?? false
        HStack(alignment: .firstTextBaseline, spacing: 0) {
            Text(number.map(String.init) ?? "").font(.system(size: max(10, style.size - 1), design: .monospaced)).foregroundStyle(c.gutterText.color).frame(width: 40, alignment: .trailing)
            ZStack {
                if hovering, canComment {
                    Image(systemName: "plus").font(.system(size: 8, weight: .bold)).foregroundStyle(.white)
                        .frame(width: 14, height: 14).background(Color.cAccentFill, in: RoundedRectangle(cornerRadius: 4))
                } else {
                    Text(l?.kind == .added ? "+" : l?.kind == .removed ? "−" : "").font(.system(size: max(10, style.size - 1), design: .monospaced))
                        .foregroundStyle(l?.kind == .added ? c.added.color : c.removed.color)
                }
            }
            .frame(width: 20)
            Group {
                if let l { style.text(segs[l.id] ?? [], kind: l.kind) } else { Text(" ") }
            }
            .font(style.font).frame(maxWidth: .infinity, alignment: .leading).fixedSize(horizontal: false, vertical: true)
            .padding(.trailing, 8)
        }
        .padding(.vertical, max(1, (style.lineHeight - style.size * 1.25) / 2))
        .padding(.leading, 3)
        .frame(maxWidth: .infinity, minHeight: style.lineHeight, alignment: .leading)
        .overlay(alignment: .leading) { Rectangle().fill(l?.kind == .added ? c.added.color : l?.kind == .removed ? c.removed.color : .clear).frame(width: 3) }
        .background(l == nil ? Color.cHover.opacity(0.6) : style.lineTint(l?.kind))
        .background {
            if style.hatched, let k = l?.kind, k != .context {
                DiffHatch(color: (k == .added ? c.added : c.removed).color.opacity(0.28), rising: k == .added)
            }
        }
        .overlay {
            if row.owns(half), let l, ui.highlighted == "\(file.path):\(l.id)" { Rectangle().strokeBorder(Color.cAccent.opacity(0.7), lineWidth: 1.5) }
        }
        .contentShape(Rectangle())
        .onHover { hovering = $0 }
        .onTapGesture { _ = ui.tapSplit(file, row, half) }
    }
}

/// A symbolic link: where it points, before and after.
private struct DiffSymlinkRow: View {
    let file: DiffFile
    let style: CodeStyle

    var body: some View {
        let t = file.symlinkTarget
        let c = style.colors
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) {
                Image(systemName: "link").font(.system(size: 11)).foregroundStyle(Color.cText3)
                Text(file.status == .added ? "Symbolic link added" : file.status == .removed ? "Symbolic link removed" : "Symbolic link changed").font(.inter(12, .medium)).foregroundStyle(Color.cText2)
            }
            if let o = t.old { Text("− \(file.path) → \(o)").font(style.font).foregroundStyle(c.removed.color) }
            if let n = t.new { Text("+ \(file.path) → \(n)").font(style.font).foregroundStyle(c.added.color) }
        }
        .padding(14).frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityIdentifier("diff-symlink")
    }
}

// MARK: - Rich previews (REV-35)

private struct DiffPreview: View {
    @Environment(AppModel.self) private var app
    let file: DiffFile
    let kind: DiffPreviewKind
    let style: CodeStyle

    var body: some View {
        let ui = DiffViewerUI.shared
        let after = ui.changes?.afterSha
        let before = ui.changes?.beforeSha
        HStack(alignment: .top, spacing: 1) {
            if file.status != .added, let before { pane("Before", sha: before, path: file.oldPath ?? file.path) }
            if file.status != .removed, let after { pane("After", sha: after, path: file.path) }
        }
        .background(Color.cBorder)
        .accessibilityIdentifier("diff-preview-\(kind.rawValue)")
    }

    private func pane(_ title: String, sha: String, path: String) -> some View {
        let ui = DiffViewerUI.shared
        let key = ui.previewKey(sha, path)
        return VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text(title).font(.inter(11.5, .semibold)).foregroundStyle(title == "After" ? style.colors.added.color : style.colors.removed.color)
                Spacer()
                if case .loaded(let data) = ui.previews[key] {
                    Text(ByteCountFormatter.string(fromByteCount: Int64(data.count), countStyle: .file)).font(.inter(11)).foregroundStyle(Color.cText3)
                }
            }
            Group {
                switch ui.previews[key] {
                case .loaded(let data): DiffPreviewContent(kind: kind, data: data, key: key, style: style)
                case .failed(let m): Text(m).font(.inter(12)).foregroundStyle(Color.cText3)
                default: ProgressView().controlSize(.small).frame(maxWidth: .infinity, minHeight: 60)
                }
            }
        }
        .padding(14).frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(style.background)
        .task(id: key) { await ui.loadPreview(app, sha: sha, path: path) }
    }
}

private struct DiffPreviewContent: View {
    let kind: DiffPreviewKind
    let data: Data
    let key: String
    let style: CodeStyle

    var body: some View {
        switch kind {
        case .image: imageView
        case .font: fontView
        case .pdf: pdfView
        case .audio: audioView
        case .markdown: DiffMarkdownPreview(text: String(decoding: data, as: UTF8.self))
        }
    }

    @ViewBuilder private var imageView: some View {
        if let img = PreviewDecode.image(data) {
            VStack(alignment: .leading, spacing: 6) {
                img.image.resizable().interpolation(.none).aspectRatio(contentMode: .fit).frame(maxWidth: 360, maxHeight: 240)
                    .background(Checkerboard().opacity(0.5))
                Text("\(img.width) × \(img.height) px").font(.inter(11)).foregroundStyle(Color.cText3)
            }
            .frame(maxWidth: .infinity)
        } else {
            Text("This image can't be shown.").font(.inter(12)).foregroundStyle(Color.cText3)
        }
    }

    @ViewBuilder private var fontView: some View {
        if let f = PreviewDecode.font(data) {
            VStack(alignment: .leading, spacing: 6) {
                Text(f.name).font(.inter(12, .medium)).foregroundStyle(Color.cText2)
                Text("Aa Bb Cc 0123").font(Font(CTFontCreateCopyWithAttributes(f.font, 30, nil, nil))).foregroundStyle(Color.cText)
                Text("The quick brown fox jumps over the lazy dog.").font(Font(CTFontCreateCopyWithAttributes(f.font, 15, nil, nil))).foregroundStyle(Color.cText)
                Text("\(f.glyphs) glyphs").font(.inter(11)).foregroundStyle(Color.cText3)
            }
        } else {
            Text("This font can't be shown.").font(.inter(12)).foregroundStyle(Color.cText3)
        }
    }

    @ViewBuilder private var pdfView: some View {
        if let p = PreviewDecode.pdf(data) {
            VStack(alignment: .leading, spacing: 6) {
                p.first.resizable().aspectRatio(contentMode: .fit).frame(maxWidth: 220, maxHeight: 280).shadow(color: .black.opacity(0.12), radius: 3, y: 1)
                Text(p.pages == 1 ? "1 page" : "\(p.pages) pages").font(.inter(11)).foregroundStyle(Color.cText3)
            }
            .frame(maxWidth: .infinity)
        } else {
            Text("This PDF can't be shown.").font(.inter(12)).foregroundStyle(Color.cText3)
        }
    }

    @ViewBuilder private var audioView: some View {
        let ui = DiffViewerUI.shared
        if let a = PreviewDecode.audio(data) {
            HStack(spacing: 10) {
                Button { ui.togglePlay(key) } label: {
                    Image(systemName: ui.playing == key ? "pause.fill" : "play.fill").font(.system(size: 12)).foregroundStyle(.white)
                        .frame(width: 30, height: 30).background(Circle().fill(Color.cAccent))
                }
                .buttonStyle(.plain).help(ui.playing == key ? "Pause" : "Play")
                Waveform(seed: data.count).frame(height: 28)
                Text(a.duration).font(.system(size: 11.5, design: .monospaced)).foregroundStyle(Color.cText2)
            }
        } else {
            Text("This audio can't be played.").font(.inter(12)).foregroundStyle(Color.cText3)
        }
    }
}

/// Decoding preview bytes the same way on the Mac and iOS.
enum PreviewDecode {
    struct Img { var image: Image; var width: Int; var height: Int }

    static func image(_ data: Data) -> Img? {
        guard let src = CGImageSourceCreateWithData(data as CFData, nil), let cg = CGImageSourceCreateImageAtIndex(src, 0, nil) else { return nil }
        #if os(macOS)
        let image = Image(nsImage: NSImage(cgImage: cg, size: NSSize(width: cg.width, height: cg.height)))
        #else
        let image = Image(uiImage: UIImage(cgImage: cg))
        #endif
        return Img(image: image, width: cg.width, height: cg.height)
    }

    static func font(_ data: Data) -> (name: String, font: CTFont, glyphs: Int)? {
        guard let descs = CTFontManagerCreateFontDescriptorsFromData(data as CFData) as? [CTFontDescriptor], let d = descs.first else { return nil }
        let f = CTFontCreateWithFontDescriptor(d, 30, nil)
        return (CTFontCopyFullName(f) as String, f, CTFontGetGlyphCount(f))
    }

    static func pdf(_ data: Data) -> (first: Image, pages: Int)? {
        guard let doc = PDFDocument(data: data), let page = doc.page(at: 0) else { return nil }
        let thumb = page.thumbnail(of: CGSize(width: 440, height: 560), for: .mediaBox)
        #if os(macOS)
        return (Image(nsImage: thumb), doc.pageCount)
        #else
        return (Image(uiImage: thumb), doc.pageCount)
        #endif
    }

    static func audio(_ data: Data) -> (duration: String, seconds: Double)? {
        guard let p = try? AVAudioPlayer(data: data) else { return nil }
        let s = p.duration
        return (String(format: "%d:%04.1f", Int(s) / 60, s.truncatingRemainder(dividingBy: 60)), s)
    }
}

private struct Checkerboard: View {
    var body: some View {
        Canvas { ctx, size in
            let s: CGFloat = 8
            for y in stride(from: 0, to: size.height, by: s) {
                for x in stride(from: 0, to: size.width, by: s) where (Int(x / s) + Int(y / s)) % 2 == 0 {
                    ctx.fill(Path(CGRect(x: x, y: y, width: s, height: s)), with: .color(.gray.opacity(0.25)))
                }
            }
        }
    }
}

/// A decorative waveform for the audio preview (steady per file).
private struct Waveform: View {
    let seed: Int

    var body: some View {
        Canvas { ctx, size in
            var g = UInt64(truncatingIfNeeded: seed) | 1
            let bars = Int(size.width / 4)
            for i in 0..<bars {
                g = g &* 6364136223846793005 &+ 1442695040888963407
                let h = max(3, CGFloat((g >> 33) % 100) / 100 * size.height)
                ctx.fill(Path(roundedRect: CGRect(x: CGFloat(i) * 4, y: (size.height - h) / 2, width: 2, height: h), cornerRadius: 1), with: .color(Color.cText3.opacity(0.6)))
            }
        }
    }
}

/// Markdown rendered by block: headings, lists, quotes, code fences and paragraphs.
struct DiffMarkdownPreview: View {
    let text: String

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            ForEach(Array(blocks.enumerated()), id: \.offset) { _, b in
                switch b.kind {
                case "h1": inline(b.text).font(.inter(20, .semibold))
                case "h2": inline(b.text).font(.inter(16.5, .semibold)).padding(.top, 4)
                case "h3": inline(b.text).font(.inter(14, .semibold)).padding(.top, 2)
                case "li": HStack(alignment: .firstTextBaseline, spacing: 6) { Text("•").foregroundStyle(Color.cText3); inline(b.text) }.font(.inter(13))
                case "quote": inline(b.text).font(.inter(13)).foregroundStyle(Color.cText2).padding(.leading, 10).overlay(alignment: .leading) { Rectangle().fill(Color.cBorderStrong).frame(width: 2) }
                case "code": Text(b.text).font(.system(size: 11.5, design: .monospaced)).padding(8).frame(maxWidth: .infinity, alignment: .leading).background(RoundedRectangle(cornerRadius: 6).fill(Color.cHover))
                default: inline(b.text).font(.inter(13))
                }
            }
        }
        .foregroundStyle(Color.cText)
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func inline(_ s: String) -> Text {
        Text((try? AttributedString(markdown: s, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace))) ?? AttributedString(s))
    }

    private var blocks: [(kind: String, text: String)] {
        var out: [(String, String)] = []
        var para: [String] = []
        var code: [String]?
        func flush() { if !para.isEmpty { out.append(("p", para.joined(separator: " "))); para = [] } }
        for raw in text.split(separator: "\n", omittingEmptySubsequences: false).map(String.init) {
            let t = raw.trimmingCharacters(in: .whitespaces)
            if t.hasPrefix("```") {
                if let c = code { out.append(("code", c.joined(separator: "\n"))); code = nil } else { flush(); code = [] }
                continue
            }
            if code != nil { code?.append(raw); continue }
            if t.isEmpty { flush(); continue }
            if t.hasPrefix("### ") { flush(); out.append(("h3", String(t.dropFirst(4)))) }
            else if t.hasPrefix("## ") { flush(); out.append(("h2", String(t.dropFirst(3)))) }
            else if t.hasPrefix("# ") { flush(); out.append(("h1", String(t.dropFirst(2)))) }
            else if t.hasPrefix("- ") || t.hasPrefix("* ") { flush(); out.append(("li", String(t.dropFirst(2)))) }
            else if t.hasPrefix("> ") { flush(); out.append(("quote", String(t.dropFirst(2)))) }
            else { para.append(t) }
        }
        if let c = code { out.append(("code", c.joined(separator: "\n"))) }
        flush()
        return out
    }
}

// MARK: - Command menu: go to file, go to symbol, go to guide section (REV-37)

extension CommandPalette {
    func diffJumpItems(_ scope: PaletteScope, _ query: String) -> [Item] {
        let ui = DiffViewerUI.shared
        let q = query.lowercased()
        func rank(_ s: String) -> Int? {
            let t = s.lowercased()
            if q.isEmpty || t.hasPrefix(q) || t.contains("/" + q) { return 0 }
            if t.contains(q) { return 1 }
            return Fuzzy.matches(q, t) ? 2 : nil
        }
        func ranked(_ items: [(Item, String)]) -> [Item] {
            items.enumerated().compactMap { i, p in rank(p.1).map { ($0, i, p.0) } }.sorted { ($0.0, $0.1) < ($1.0, $1.1) }.map(\.2)
        }
        if scope == .guideSections {
            // The Guide's sections in order, core changes first; picking one scrolls the Guide to it.
            let review = AgentReviewUI.shared
            return ranked((review.guide?.sections ?? []).map { s in
                (Item(id: "guide-section-\(s.id)", title: s.title, subtitle: "\(s.isCore ? "Core change" : "Supporting change") · \(s.files.count) file\(s.files.count == 1 ? "" : "s")",
                      icon: icon(s.isCore ? "star" : "doc.text")) { review.jump(toSection: s.id); return true }, s.title)
            })
        }
        let style = CodeStyle(app.workspace.mySettings, dark: false)
        if scope == .diffFiles {
            return ranked(ui.files.map { f in
                (Item(id: "diff-file-\(f.path)", title: f.name, subtitle: f.directory.isEmpty ? f.status.title : String(f.directory.dropLast()),
                      icon: AnyView(DiffStatusIcon(file: f, style: style).frame(width: 16))) { ui.jump(toFile: f.path); return true }, f.path)
            })
        }
        return ranked(ui.symbols.map { s in
            (Item(id: "diff-symbol-\(s.id)", title: s.name, subtitle: "\(s.path):\(s.line)",
                  icon: icon(s.kind == "type" ? "cube" : s.kind == "scope" ? "curlybraces" : "function")) { ui.jump(to: s); return true }, s.name)
        })
    }
}
