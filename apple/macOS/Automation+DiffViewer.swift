#if DEBUG
import Foundation
import TangentKit

/// The pull request view's diff (DiffViewerViews.swift), through the same calls its buttons,
/// panels and keys make. One verb, `diff <sub> <args>` (open the PR view with `prview open`
/// and `prview tab changes` first):
///
///     diff state                          files, totals, layout, highlighting, grouping, commits, theme
///     diff files                          each file: path, status, category, +/−, preview, symlink target
///     diff layout unified|split|toggle    the display panel's Layout (⌘B is `key cmd+b`)
///     diff structural on|off              the display panel's Structural highlighting switch
///     diff group folder|type              the display panel's Group files by
///     diff hide tests|generated on|off    the display panel's Hide switches
///     diff display open|close             the Display button (the panel is drawn in the window)
///     diff commits open|close             the commit button
///     diff commit <sha>                   a commit's row in the commit panel (adds or removes it)
///     diff commits-all                    the panel's All commits row
///     diff marker                         the [*] beside the totals (opens the full count)
///     diff tree on|off                    the file tree button
///     diff file <path>                    a file in the tree (or picked from ⌘P): scrolls there
///     diff symbol <name>                  a symbol picked from ⇧⌘E
///     diff symbols                        what ⇧⌘E lists
///     diff split-click <path> <n> left|right  a click on a split row's half (old line n on the left,
///                                         new line n on the right): the half's own tap handler
///     diff split-rows <path>              each split row: its halves' lines, scroll ids and thread sides
///     diff collapse <path>                a file header's chevron
///     diff source <path>                  a Markdown file's Show diff / Show preview
///     diff segments <path> <line>         the new-side line's tokens: kind, and * where structural highlighting marks them
///     diff preview <path>                 the file's preview: kind, bytes before/after, what was decoded
///     diff play <path>                    an audio preview's play button
///     diff pref key=value …               Settings › Code & reviews › Code theme (code_* keys, diff_layout, diff_structural)
extension Automation {
    func diffViewerVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "diff" else { return nil }
        let ui = DiffViewerUI.shared
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: diff <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""
        let ws = app.workspace
        func settle() async { try? await Task.sleep(for: .milliseconds(250)) }
        func file(_ p: String) -> DiffFile? { ui.files.first { $0.path == p } }

        switch sub {
        case "state":
            if let r = PRDetailUI.shared.ref, ui.ref != r || ui.changes == nil { await ui.open(r, app) }
            guard let s = ui.summary, let ch = ui.changes else { return "error \(ui.status ?? "no diff loaded")" }
            let set = ws.mySettings
            let p = CodeThemePrefs(set)
            let eff = DiffLayout.effective(set.diffLayout, width: ui.width == 0 ? 2000 : ui.width)
            let range = ch.range.map { "\($0.from.prefix(7))..\($0.to.prefix(7))(base \($0.base.prefix(7)))" } ?? "all"
            return "files=\(s.all.files) shown=\(ui.visibleFiles.count) impl=\(s.implementation.files)files,+\(s.implementation.additions),-\(s.implementation.deletions) all=+\(s.all.additions),-\(s.all.deletions) marker=\(s.showsMarker) full_count_open=\(ui.fullCountOpen) "
                + "layout=\(eff.rawValue) preferred=\(set.diffLayout.rawValue) width=\(Int(ui.width)) split_fits=\(DiffLayout.effective(.split, width: ui.width) == .split) structural=\(set.diffStructural) group=\(ui.grouping.rawValue) "
                + "hide_tests=\(ui.hideTests) hide_generated=\(ui.hideGenerated) commits=\(ch.commits.count) selection=\"\(ui.selection.title(in: ch.commits))\" range=\(range) "
                + "gitattributes=\(ch.gitattributes == nil ? "none" : "\(ch.gitattributes!.split(separator: "\n").count)lines") groups=[\(ui.groups.map { "\($0.title):\($0.files.count)" }.joined(separator: ", "))] "
                + "theme=light:\(p.light.rawValue),dark:\(p.dark.rawValue) size=\(p.fontSize.rawValue) spacing=\(p.spacing.rawValue) theme_bg=\(p.themeBackground) diagonal=\(p.diagonalLines) "
                + "current=\(ui.current ?? "-") highlighted=\(ui.highlighted ?? "-") tree=\(ui.treeOpen) display=\(ui.displayOpen) commits_panel=\(ui.commitsOpen) palette=\(app.palette.map { "\($0)" } ?? "none") status=\(ui.status ?? "-")"
        case "files":
            return ui.files.map { f in
                var s = "\(f.path):\(f.status.rawValue):\(ui.category(f).rawValue):+\(f.additions)-\(f.deletions)"
                if let o = f.oldPath { s += ":from=\(o)" }
                if let k = f.preview { s += ":preview=\(k.rawValue)" }
                if f.isSymlink { s += ":symlink→\(f.symlinkTarget.new ?? f.symlinkTarget.old ?? "?")" }
                if f.isBinary { s += ":binary" }
                if let m = f.modeChange { s += ":mode=\(m.old)→\(m.new)" }
                return s
            }.joined(separator: " | ")
        case "layout":
            switch rest {
            case "toggle": ui.toggleLayout(app)
            case "unified", "split": ui.setLayout(app, DiffLayout(rawValue: rest)!)
            default: return "error usage: diff layout unified|split|toggle"
            }
            await settle()
            return "ok preferred=\(ws.mySettings.diffLayout.rawValue) layout=\(DiffLayout.effective(ws.mySettings.diffLayout, width: ui.width).rawValue) width=\(Int(ui.width)) status=\(ui.status ?? "-")"
        case "structural":
            ui.setStructural(app, rest == "on")
            await settle()
            return "ok structural=\(ws.mySettings.diffStructural)"
        case "group":
            ui.grouping = rest == "type" ? .fileType : .folder
            return "ok groups=[\(ui.groups.map { "\($0.title):\($0.files.map(\.name).joined(separator: ","))" }.joined(separator: " | "))]"
        case "hide":
            let p = rest.split(separator: " ")
            guard p.count == 2 else { return "error usage: diff hide tests|generated on|off" }
            if p[0] == "tests" { ui.hideTests = p[1] == "on" } else { ui.hideGenerated = p[1] == "on" }
            return "ok shown=\(ui.visibleFiles.count) of \(ui.files.count)"
        case "display":
            ui.displayOpen = rest != "close"; ui.commitsOpen = false
            return "ok"
        case "commits":
            ui.commitsOpen = rest != "close"; ui.displayOpen = false
            return "ok " + (ui.changes?.commits.map { "\($0.short) \($0.message)" }.joined(separator: " | ") ?? "")
        case "commit":
            guard let c = ui.changes?.commits.first(where: { $0.sha.hasPrefix(rest) }) else { return "error unknown commit" }
            await ui.toggleCommit(c.sha, app)
            return ui.changes.map { ch in "ok selection=\"\(ui.selection.title(in: ch.commits))\" range=\(ch.range.map { "\($0.from.prefix(7))..\($0.to.prefix(7))" } ?? "all") files=\(ui.files.map(\.path).joined(separator: ","))" } ?? "error \(ui.status ?? "")"
        case "commits-all":
            await ui.showAllCommits(app)
            return "ok files=\(ui.files.count)"
        case "marker":
            ui.fullCountOpen.toggle()
            return "ok open=\(ui.fullCountOpen) \(ui.summary?.fullCountText ?? "")"
        case "tree":
            ui.treeOpen = rest != "off"
            return "ok"
        case "file":
            guard file(rest) != nil else { return "error no file \(rest)" }
            ui.jump(toFile: rest)
            await settle()
            return "ok current=\(ui.current ?? "-")"
        case "symbols":
            return ui.symbols.map { "\($0.name)(\($0.kind))@\($0.path):\($0.line)" }.joined(separator: " | ")
        case "symbol":
            guard let s = ui.symbols.first(where: { $0.name == rest }) else { return "error no symbol \(rest)" }
            ui.jump(to: s)
            await settle()
            return "ok \(s.name) \(s.path):\(s.line)"
        case "split-click":
            let p = rest.split(separator: " ").map(String.init)
            guard p.count == 3, let n = Int(p[1]), let f = file(p[0]) else { return "error usage: diff split-click <path> <line> left|right" }
            let half: DiffSplitRow.Half = p[2] == "left" ? .left : .right
            let rows = f.hunks.flatMap { DiffLayout.splitRows($0) }
            guard let row = rows.first(where: { r in (half == .left ? r.left?.oldLine : r.right?.newLine) == n && r.line(half) != nil }) else { return "error no \(p[2]) line \(n)" }
            guard let c = ui.tapSplit(f, row, half), let a = c.anchor else { return "error that line takes no comment" }
            await settle()
            return "ok composer \(c.path):\(a.line) side=\(a.side)"
        case "split-rows":
            guard let f = file(rest) else { return "error no file \(rest)" }
            let rows = f.hunks.flatMap { DiffLayout.splitRows($0) }
            return "ok " + rows.map { r in
                let l = r.left.map { "\($0.kind)\($0.oldLine ?? 0)" } ?? "-"
                let rt = r.right.map { "\($0.kind)\($0.newLine ?? 0)" } ?? "-"
                let ids = [r.scrollId(.left, path: f.path), r.scrollId(.right, path: f.path)].filter { $0.hasPrefix("line:") }.count
                return "\(l)|\(rt) ids=\(ids) threads=\(r.threadLines.compactMap { $0.line.anchor?.side }.joined(separator: "+"))"
            }.joined(separator: "; ")
        case "collapse":
            if ui.collapsed.contains(rest) { ui.collapsed.remove(rest) } else { ui.collapsed.insert(rest) }
            return "ok collapsed=\(ui.collapsed.sorted())"
        case "source":
            if ui.markdownSource.contains(rest) { ui.markdownSource.remove(rest) } else { ui.markdownSource.insert(rest) }
            return "ok source=\(ui.markdownSource.sorted())"
        case "segments":
            let p = rest.split(separator: " ")
            guard p.count == 2, let f = file(String(p[0])), let n = Int(p[1]) else { return "error usage: diff segments <path> <new line>" }
            let segs = ui.segments(f, structural: ws.mySettings.diffStructural)
            let lines = f.hunks.flatMap(\.lines)
            guard let l = lines.first(where: { $0.newLine == n && $0.kind != .removed }) else { return "error no line \(n)" }
            let show: (DiffLineItem) -> String = { l in (segs[l.id] ?? []).filter { $0.kind != .whitespace }.map { "\($0.text)/\($0.kind.rawValue)\($0.changed ? "*" : "")" }.joined(separator: " ") }
            var out = "\(l.kind) [\(show(l))]"
            // The removed line it was compared with, when there is one.
            if let h = f.hunks.first(where: { $0.lines.contains(l) }), let pair = TokenDiff.pairs(h, language: f.language).first(where: { $0.added.id == l.id }) { out += " was [\(show(pair.removed))]" }
            return out
        case "preview":
            guard let f = file(rest), let k = f.preview ?? (f.isSymlink ? nil : nil), let ch = ui.changes else { return "error no preview for \(rest)" }
            await ui.loadPreview(app, sha: ch.afterSha, path: f.path)
            if f.status != .added { await ui.loadPreview(app, sha: ch.beforeSha, path: f.oldPath ?? f.path) }
            for _ in 0..<20 where [ch.afterSha, ch.beforeSha].contains(where: { ui.previews[ui.previewKey($0, f.path)] == .loading }) { await settle() }
            func describe(_ sha: String, _ path: String) -> String {
                switch ui.previews[ui.previewKey(sha, path)] {
                case .loaded(let d):
                    var s = "\(d.count)B"
                    switch k {
                    case .image: if let i = PreviewDecode.image(d) { s += " \(i.width)x\(i.height)px" }
                    case .font: if let fo = PreviewDecode.font(d) { s += " \"\(fo.name)\" \(fo.glyphs)glyphs" }
                    case .pdf: if let p = PreviewDecode.pdf(d) { s += " \(p.pages)pages" }
                    case .audio: if let a = PreviewDecode.audio(d) { s += " \(a.duration)" }
                    case .markdown: s += " \"\(String(decoding: d, as: UTF8.self).split(separator: "\n").first ?? "")\""
                    }
                    return s
                case .failed(let m): return "failed(\(m))"
                case .loading: return "loading"
                case nil: return "-"
                }
            }
            return "ok \(k.rawValue) status=\(f.status.rawValue) before=\(f.status == .added ? "none" : describe(ch.beforeSha, f.oldPath ?? f.path)) after=\(f.status == .removed ? "none" : describe(ch.afterSha, f.path))"
        case "play":
            guard let ch = ui.changes else { return "error" }
            let key = ui.previewKey(ch.afterSha, rest)
            ui.togglePlay(key)
            return "ok playing=\(ui.playing ?? "-")"
        case "pref":
            var fields: Row = [:]
            for p in rest.split(separator: " ") {
                let kv = p.split(separator: "=", maxSplits: 1).map(String.init)
                guard kv.count == 2 else { continue }
                fields[kv[0]] = kv[1] == "true" ? .bool(true) : kv[1] == "false" ? .bool(false) : .string(kv[1])
            }
            ws.updateSettings(fields)
            await settle()
            let s = ws.mySettings
            return "ok code_light_theme=\(s.codeLightTheme) code_dark_theme=\(s.codeDarkTheme) code_font_size=\(s.codeFontSize) code_line_spacing=\(s.codeLineSpacing) code_theme_background=\(s.codeThemeBackground) code_diagonal_lines=\(s.codeDiagonalLines) diff_layout=\(s.diffLayout.rawValue) diff_structural=\(s.diffStructural)"
        default:
            return "error unknown diff command \(sub)"
        }
    }
}
#endif
