import SwiftUI
import TangentKit
#if os(macOS)
import AppKit
#endif
import AVKit

// GitHub's Markdown on the page (TangentKit `GitHubMarkdown`): headings, lists and tasks, tables,
// code in my code theme, diagrams, quotes and alerts, sections, screenshots and videos. Spacing and
// the table of screenshots follow T3 Code's `PullRequestMarkdown.tsx` (MIT License, Copyright (c)
// 2026 T3 Tools Inc., Resources/LICENSE-t3code.txt).

/// A pull request's text: its description, a comment, a review or the guide.
struct PRMarkdown: View {
    let text: String
    var size: CGFloat = 13.5

    var body: some View {
        GitHubBlocks(blocks: GitHubTextCache.blocks(text), size: size)
            .frame(maxWidth: .infinity, alignment: .leading)
            .environment(\.openURL, OpenURLAction { url in
                // A pull request opens here, one step deeper; anything else in the browser.
                guard let ref = PRRef(url.absoluteString), PRDetailUI.shared.ref != nil else { return .systemAction }
                PRDetailUI.shared.follow(ref)
                return .handled
            })
    }
}

/// Parsed text, kept while the page redraws.
@MainActor
enum GitHubTextCache {
    private final class Box<T> { let value: T; init(_ v: T) { value = v } }
    private static let parsed = { let c = NSCache<NSString, Box<[GitHubBlock]>>(); c.countLimit = 400; return c }()
    private static let inline = { let c = NSCache<NSString, Box<AttributedString>>(); c.countLimit = 3000; return c }()

    static func blocks(_ text: String) -> [GitHubBlock] {
        if let b = parsed.object(forKey: text as NSString) { return b.value }
        let b = GitHubMarkdown.parse(text)
        parsed.setObject(Box(b), forKey: text as NSString)
        return b
    }

    static func attributed(_ text: String, size: CGFloat, weight: Typeface.Weight, ref: PRRef?) -> AttributedString {
        let key = "\(size)|\(weight)|\(ref?.description ?? "")|\(text)" as NSString
        if let a = inline.object(forKey: key) { return a.value }
        let linked = GitHubInline.linked(text, ref: ref)
        var a = (try? AttributedString(markdown: linked, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace))) ?? AttributedString(text)
        for run in a.runs {
            let intent = run.inlinePresentationIntent ?? []
            if intent.contains(.code) {
                a[run.range].font = .system(size: size - 1.5, design: .monospaced)
                a[run.range].backgroundColor = Color.cSelected
            } else {
                let strong = intent.contains(.stronglyEmphasized)
                let font = Font.inter(size, strong ? .semibold : weight)
                a[run.range].font = intent.contains(.emphasized) ? font.italic() : font
            }
            if run.link != nil { a[run.range].foregroundColor = Color.cAccent }
        }
        inline.setObject(Box(a), forKey: key)
        return a
    }

    static func releaseMemory() { parsed.removeAllObjects(); inline.removeAllObjects() }
}

private struct GitHubText: View {
    let text: String
    var size: CGFloat
    var weight: Typeface.Weight = .regular

    var body: some View {
        Text(GitHubTextCache.attributed(text, size: size, weight: weight, ref: PRDetailUI.shared.ref))
            .lineSpacing(size * 0.28).textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
    }
}

private struct GitHubBlocks: View {
    let blocks: [GitHubBlock]
    let size: CGFloat
    var spacing: CGFloat = 11

    var body: some View {
        VStack(alignment: .leading, spacing: spacing) {
            ForEach(Array(blocks.enumerated()), id: \.offset) { i, b in
                GitHubBlockView(block: b, size: size).padding(.top, i > 0 && isHeading(b) ? 9 : 0)
            }
        }
    }

    private func isHeading(_ b: GitHubBlock) -> Bool { if case .heading = b { true } else { false } }
}

private struct GitHubBlockView: View {
    let block: GitHubBlock
    let size: CGFloat

    var body: some View {
        switch block {
        case .heading(let level, let text):
            GitHubText(text: text, size: size + [6.5, 3.5, 1.5, 0.5, 0, 0][min(max(level, 1), 6) - 1], weight: .semibold)
                .foregroundStyle(level > 5 ? Color.cText2 : Color.cText).accessibilityAddTraits(.isHeader)
        case .paragraph(let text):
            GitHubText(text: text, size: size).foregroundStyle(Color.cText)
        case .list(let ordered, let start, let items):
            VStack(alignment: .leading, spacing: 5) {
                ForEach(Array(items.enumerated()), id: \.offset) { i, item in
                    HStack(alignment: .firstTextBaseline, spacing: 8) {
                        mark(item, ordered ? "\(start + i)." : nil)
                        AnyView(GitHubBlocks(blocks: item.blocks, size: size, spacing: 5))
                    }
                }
            }
        case .quote(let inner):
            AnyView(GitHubBlocks(blocks: inner, size: size)).opacity(0.75).padding(.leading, 12)
                .overlay(alignment: .leading) { RoundedRectangle(cornerRadius: 1).fill(Color.cBorderStrong).frame(width: 2) }
        case .alert(let kind, let inner):
            let look = Self.alert(kind)
            VStack(alignment: .leading, spacing: 6) {
                Label(kind.capitalized, systemImage: look.symbol).font(.inter(size - 1, .semibold)).foregroundStyle(look.color)
                AnyView(GitHubBlocks(blocks: inner, size: size))
            }
            .padding(.horizontal, 12).padding(.vertical, 9).frame(maxWidth: .infinity, alignment: .leading)
            .background(look.color.opacity(0.07), in: RoundedRectangle(cornerRadius: 8))
        case .code("mermaid", let source):
            GitHubDiagram(source: source, size: size)
        case .code(let language, let text):
            GitHubCode(text: text, language: language)
        case .table(let t):
            if t.showsMedia { GitHubMediaTable(table: t, size: size) } else { GitHubDataTable(table: t, size: size) }
        case .details(let summary, let open, let inner):
            GitHubDetails(summary: summary, open: open, inner: inner, size: size)
        case .media(let media):
            if media.count > 1, media.allSatisfy({ $0.link != nil || ($0.width ?? 999) < 200 }) {
                // Badges and small images run on in a line.
                HStack(spacing: 6) { ForEach(Array(media.enumerated()), id: \.offset) { GitHubMediaView(media: $1) } }
            } else {
                VStack(alignment: .leading, spacing: 10) { ForEach(Array(media.enumerated()), id: \.offset) { GitHubMediaView(media: $1) } }
            }
        case .rule:
            Rectangle().fill(Color.cBorder).frame(height: 1).padding(.vertical, 4)
        }
    }

    @ViewBuilder private func mark(_ item: GitHubListItem, _ number: String?) -> some View {
        if let done = item.checked {
            Image(systemName: done ? "checkmark.square.fill" : "square").font(.system(size: size - 0.5))
                .foregroundStyle(done ? Color.cAccent : Color.cText3).accessibilityLabel(done ? "Done" : "To do")
        } else if let number {
            Text(number).font(.inter(size)).monospacedDigit().foregroundStyle(Color.cText2).frame(minWidth: 16, alignment: .trailing)
        } else {
            Text("•").font(.inter(size)).foregroundStyle(Color.cText3).frame(width: 12).accessibilityHidden(true)
        }
    }

    private static func alert(_ kind: String) -> (symbol: String, color: Color) {
        switch kind {
        case "tip": ("lightbulb", Color(hexString: "#2F9E6E"))
        case "important": ("exclamationmark.bubble", Color(hexString: "#8E6CEF"))
        case "warning": ("exclamationmark.triangle", Color(hexString: "#C98A1B"))
        case "caution": ("exclamationmark.octagon", Color(hexString: "#E5484D"))
        default: ("info.circle", Color(hexString: "#3E7BD9"))
        }
    }
}

// MARK: - Tables

private struct GitHubDataTable: View {
    let table: GitHubTable
    let size: CGFloat

    var body: some View {
        Grid(alignment: .topLeading, horizontalSpacing: 0, verticalSpacing: 0) {
            row(table.head, weight: .semibold)
            ForEach(Array(table.rows.enumerated()), id: \.offset) { _, r in
                Rectangle().fill(Color.cBorder).frame(height: Tokens.hairline).gridCellUnsizedAxes(.horizontal)
                row(r, weight: .regular)
            }
        }
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
        .accessibilityElement(children: .contain)
    }

    @ViewBuilder private func row(_ cells: [GitHubCell], weight: Typeface.Weight) -> some View {
        if !cells.isEmpty {
            GridRow {
                ForEach(Array(cells.enumerated()), id: \.offset) { i, c in
                    let a = i < table.align.count ? table.align[i] : .leading
                    GitHubText(text: c.text, size: size - 1, weight: weight)
                        .foregroundStyle(weight == .semibold ? Color.cText2 : Color.cText)
                        .multilineTextAlignment(a == .center ? .center : a == .trailing ? .trailing : .leading)
                        .padding(.horizontal, 11).padding(.vertical, 7)
                        .gridColumnAlignment(a == .center ? .center : a == .trailing ? .trailing : .leading)
                }
            }
        }
    }
}

/// Screenshots side by side: equal columns, their titles above.
private struct GitHubMediaTable: View {
    let table: GitHubTable
    let size: CGFloat

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            ForEach(Array(([table.head] + table.rows).filter { !$0.isEmpty }.enumerated()), id: \.offset) { i, r in
                HStack(alignment: .top, spacing: 12) {
                    ForEach(Array(r.enumerated()), id: \.offset) { _, c in
                        VStack(alignment: .leading, spacing: 6) {
                            if !c.text.isEmpty { GitHubText(text: c.text, size: size - 1, weight: i == 0 && !table.head.isEmpty ? .semibold : .regular).foregroundStyle(Color.cText) }
                            ForEach(Array(c.media.enumerated()), id: \.offset) { GitHubMediaView(media: $1) }
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                    }
                }
            }
        }
    }
}

// MARK: - Sections and code

private struct GitHubDetails: View {
    let summary: String
    let inner: [GitHubBlock]
    let size: CGFloat
    @State private var open: Bool

    init(summary: String, open: Bool, inner: [GitHubBlock], size: CGFloat) {
        self.summary = summary; self.inner = inner; self.size = size
        _open = State(initialValue: open)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 9) {
            Button { open.toggle() } label: {
                HStack(alignment: .firstTextBaseline, spacing: 6) {
                    Image(systemName: "chevron.right").font(.system(size: 9.5, weight: .semibold)).foregroundStyle(Color.cText3).rotationEffect(.degrees(open ? 90 : 0))
                    Text(GitHubTextCache.attributed(summary, size: size, weight: .medium, ref: nil)).foregroundStyle(Color.cText).multilineTextAlignment(.leading)
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain).accessibilityValue(open ? "Open" : "Closed")
            if open { AnyView(GitHubBlocks(blocks: inner, size: size)).padding(.leading, 16) }
        }
    }
}

private struct GitHubCode: View {
    @Environment(AppModel.self) private var app
    @Environment(\.colorScheme) private var scheme
    let text: String
    let language: String
    @State private var hover = false
    @State private var copied = false

    var body: some View {
        Text(colored).font(.system(size: 12, design: .monospaced)).lineSpacing(3).foregroundStyle(Color.cText)
            .textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
            .padding(.horizontal, 12).padding(.vertical, 10).frame(maxWidth: .infinity, alignment: .leading)
            .background(Color.cHover, in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
            .overlay(alignment: .topTrailing) {
                Button {
                    app.copy(text); copied = true
                    Task { try? await Task.sleep(for: .seconds(1.5)); copied = false }
                } label: {
                    Glyph(name: copied ? "check" : "copy", size: 13).foregroundStyle(Color.cText2).frame(width: 24, height: 24)
                        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 6)).overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                }
                .buttonStyle(.plain).help("Copy").accessibilityLabel("Copy code").padding(6).opacity(hover || copied ? 1 : 0)
            }
            .onHover { hover = $0 }
    }

    private var colored: AttributedString {
        guard text.utf8.count < 40_000 else { return AttributedString(text) }
        let colors = CodeStyle(app.workspace.mySettings, dark: scheme == .dark).colors
        let lines = text.components(separatedBy: "\n")
        var out = AttributedString()
        for (i, line) in lines.enumerated() {
            if language == "diff" {
                var a = AttributedString(line)
                if line.hasPrefix("+") { a.foregroundColor = Color(hexString: "#2F9E6E") } else if line.hasPrefix("-") { a.foregroundColor = Color(hexString: "#E5484D") }
                out += a
            } else if let lang = Self.languages[language] ?? (language.isEmpty ? nil : .of("x." + language)), lang != .plain {
                for t in SyntaxLexer.tokens(line, lang) {
                    var a = AttributedString(t.text)
                    a.foregroundColor = colors.color(t.kind).color
                    out += a
                }
            } else { out += AttributedString(line) }
            if i < lines.count - 1 { out += AttributedString("\n") }
        }
        return out
    }

    /// Names people write after the fence that aren't file endings.
    private static let languages: [String: CodeLanguage] = [
        "typescript": .javascript, "javascript": .javascript, "rust": .rust, "python": .python, "ruby": .ruby, "shell": .shell, "console": .shell, "golang": .go,
        "kotlin": .cFamily, "csharp": .cFamily, "c++": .cFamily, "objective-c": .cFamily, "graphql": .plain, "text": .plain, "txt": .plain,
    ]
}

/// A Mermaid diagram, drawn by the library in the app; its source when it can't be.
private struct GitHubDiagram: View {
    @Environment(\.colorScheme) private var scheme
    let source: String
    let size: CGFloat
    #if os(macOS)
    @State private var drawn = 0
    #endif

    var body: some View {
        #if os(macOS)
        let _ = drawn
        Group {
            switch MermaidRenderer.shared.result(source, dark: scheme == .dark) {
            case .image(let r):
                Image(nsImage: r.image).resizable().aspectRatio(contentMode: .fit).frame(maxWidth: r.size.width, maxHeight: 620)
                    .frame(maxWidth: .infinity).padding(14)
                    .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
                    .accessibilityElement(children: .ignore).accessibilityLabel("Diagram").accessibilityValue(source)
            case .failure(let why):
                VStack(alignment: .leading, spacing: 6) {
                    GitHubCode(text: source, language: "mermaid")
                    Text("This diagram can’t be drawn: \(why)").font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                }
            case nil:
                RoundedRectangle(cornerRadius: 8).fill(Color.cHover).frame(height: 180).accessibilityLabel("Drawing the diagram")
            }
        }
        .onReceive(NotificationCenter.default.publisher(for: MermaidRenderer.didDraw)) { _ in drawn += 1 }
        #else
        GitHubCode(text: source, language: "mermaid")
        #endif
    }
}

// MARK: - Images and videos

private struct GitHubMediaView: View {
    @Environment(\.openURL) private var openURL
    let media: GitHubMedia
    @State private var loads = 0

    var body: some View {
        let _ = loads
        let url = PRDetailUI.shared.ref.map(media.source(for:)) ?? media.url
        Group {
            if let file = MediaCache.shared.video(url) {
                GitHubVideo(file: file).aspectRatio(16 / 10, contentMode: .fit).frame(maxWidth: 720).clipShape(RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
            } else if let image = MediaCache.shared.image(url) {
                Button { if let u = URL(string: media.link ?? media.url) { openURL(u) } } label: {
                    picture(image).resizable().aspectRatio(contentMode: .fit)
                        .frame(maxWidth: media.width ?? image.size.width, maxHeight: 900)
                        .clipShape(RoundedRectangle(cornerRadius: image.size.height > 60 ? 8 : 3))
                        .overlay { if image.size.height > 60 { RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1) } }
                }
                .buttonStyle(.plain).accessibilityLabel(media.label.isEmpty ? "Image" : media.label)
            } else if MediaCache.shared.hasFailed(url) {
                Button { if let u = URL(string: media.url) { openURL(u) } } label: {
                    HStack(spacing: 8) {
                        Glyph(name: "paperclip", size: 13).foregroundStyle(Color.cText3)
                        Text(media.label.isEmpty ? "Open attachment" : media.label).font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(1)
                        Image(systemName: "arrow.up.right").font(.system(size: 9.5)).foregroundStyle(Color.cText3)
                    }
                    .padding(.horizontal, 10).frame(height: 30).overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1)).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            } else {
                RoundedRectangle(cornerRadius: 8).fill(Color.cHover).frame(maxWidth: media.width ?? 420).frame(height: media.link != nil ? 20 : 180)
                    .accessibilityLabel("Loading image")
            }
        }
        .onReceive(NotificationCenter.default.publisher(for: MediaCache.didLoad)) { n in if n.object as? String == url { loads += 1 } }
    }

    private func picture(_ i: PlatformImage) -> Image {
        #if os(macOS)
        Image(nsImage: i)
        #else
        Image(uiImage: i)
        #endif
    }
}

#if os(macOS)
private struct GitHubVideo: NSViewRepresentable {
    let file: URL
    func makeNSView(context: Context) -> AVPlayerView {
        let v = AVPlayerView()
        v.controlsStyle = .inline
        v.player = AVPlayer(url: file)
        return v
    }
    func updateNSView(_ v: AVPlayerView, context: Context) {
        if (v.player?.currentItem?.asset as? AVURLAsset)?.url != file { v.player = AVPlayer(url: file) }
    }
    static func dismantleNSView(_ v: AVPlayerView, coordinator: ()) { v.player?.pause(); v.player = nil }
}
#else
private struct GitHubVideo: View {
    let file: URL
    var body: some View { VideoPlayer(player: AVPlayer(url: file)) }
}
#endif
