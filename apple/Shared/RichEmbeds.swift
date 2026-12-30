import Foundation
import TangentKit
#if os(macOS)
import AppKit
import WebKit
#endif

/// Rich link embeds (INT-70, DIR-222, DIR-223, DIR-353, DIR-355, DIR-375): a Figma frame or file
/// link, or a Doop canvas or frame link, on its own line shows as a snapshot of the design (a
/// private Doop canvas as a plain link card); a Loom, YouTube, Descript or Tella link as
/// the video's poster, which plays in place when clicked. The snapshot comes from the server
/// (`/api/embeds`, server/src/embeds.rs), which fetched it once with the workspace's Figma
/// connection or the provider's oEmbed; the app never contacts the vendor to draw it. A
/// snapshot stays as it was until someone refreshes it while editing.
@MainActor
final class RichEmbedCache {
    static let shared = RichEmbedCache()
    static let didLoad = Notification.Name("TangentRichEmbedDidLoad")

    /// Asks the server for a link's embed (`refresh` takes a new snapshot); set by the app.
    var loader: ((String, Bool) async throws -> RichEmbed)?
    private(set) var embeds: [String: RichEmbed] = [:]
    private(set) var problems: [String: String] = [:]
    private var pending: Set<String> = []

    /// The kept embed for a link, loading it on first sight.
    func embed(_ url: String) -> RichEmbed? {
        if let e = embeds[url] { return e }
        if problems[url] == nil { load(url, refresh: false) }
        return nil
    }

    /// Forgets every embed; each loads again when drawn.
    func releaseMemory() { embeds = [:]; problems = [:] }

    func isLoading(_ url: String) -> Bool { pending.contains(url) }
    func problem(_ url: String) -> String? { problems[url] }

    func refresh(_ url: String) { load(url, refresh: true) }

    private func load(_ url: String, refresh: Bool) {
        guard let loader, !pending.contains(url) else { return }
        pending.insert(url)
        Task {
            do {
                embeds[url] = try await loader(url, refresh)
                problems[url] = nil
            } catch {
                problems[url] = error.localizedDescription
            }
            pending.remove(url)
            NotificationCenter.default.post(name: Self.didLoad, object: url)
        }
    }
}

/// The room a rich embed takes below its line: a 16:9 media area and a caption.
enum RichEmbedLayout {
    static let maxWidth: CGFloat = 560
    static let caption: CGFloat = 46

    static func width(_ available: CGFloat) -> CGFloat { min(max(120, available), maxWidth) }

    /// Whether a link takes a media area: a rich provider, unless it is a Doop canvas the server
    /// found no public image for (a private canvas), which shows as a plain link card with the
    /// Doop name (`LinkCardView`).
    @MainActor static func drawsMedia(_ e: MarkdownBlocks.LinkEmbed) -> Bool {
        guard let kind = e.provider.rich else { return false }
        let cache = RichEmbedCache.shared
        // A page preview (GitHub, Google Docs) that failed is the plain link card (EDIT-17).
        if kind == .link, cache.embeds[e.url] == nil, RichEmbed.pagePreviewIsPlainCard(problem: cache.problem(e.url)) { return false }
        return cache.embeds[e.url]?.isPlainCard != true
    }
    static func mediaHeight(_ available: CGFloat) -> CGFloat { (width(available) * 9 / 16).rounded() }
    static func height(_ available: CGFloat) -> CGFloat { mediaHeight(available) + caption }

    /// What the caption's second line reads: the vendor, the file or author, and the snapshot's
    /// state when it is not fresh.
    static func subtitle(_ e: RichEmbed?, provider: MarkdownBlocks.EmbedProvider, problem: String?) -> String {
        guard let e else { return problem.map { "\(provider.title) · \($0)" } ?? "\(provider.title) · Loading preview…" }
        var parts = [provider.title]
        if let s = e.subtitle, !s.isEmpty { parts.append(s) }
        if e.status != "ok", let m = e.error?.message { parts.append(m) }
        return parts.joined(separator: " · ")
    }
}

#if os(macOS)
/// One rich embed in a text view: snapshot or poster, caption, refresh button and player.
final class RichEmbedView: NSView {
    var embed: MarkdownBlocks.LinkEmbed? { didSet { if oldValue?.url != embed?.url { stopPlayer() } } }
    /// Shows the refresh button without a pointer over it (automation).
    var forceHover = false { didSet { needsDisplay = true } }
    private var hovering = false
    private(set) var player: WKWebView?
    nonisolated(unsafe) private var observers: [NSObjectProtocol] = []

    override var isFlipped: Bool { true }

    override init(frame: NSRect) {
        super.init(frame: frame)
        for name in [RichEmbedCache.didLoad, MediaCache.didLoad] {
            observers.append(NotificationCenter.default.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.needsDisplay = true }
            })
        }
        setAccessibilityRole(.group)
    }

    required init?(coder: NSCoder) { fatalError() }

    deinit { observers.forEach(NotificationCenter.default.removeObserver) }

    var current: RichEmbed? { embed.flatMap { RichEmbedCache.shared.embed($0.url) } }
    var editable: Bool { (superview as? NSTextView)?.isEditable == true }
    var showsRefresh: Bool { editable && (hovering || forceHover) && current != nil }

    var mediaRect: CGRect { CGRect(x: 0, y: 0, width: bounds.width, height: bounds.height - RichEmbedLayout.caption) }
    var refreshRect: CGRect { CGRect(x: bounds.width - 38, y: mediaRect.maxY + 9, width: 28, height: 28) }

    override func updateTrackingAreas() {
        trackingAreas.forEach(removeTrackingArea)
        addTrackingArea(NSTrackingArea(rect: bounds, options: [.mouseEnteredAndExited, .activeInKeyWindow, .inVisibleRect], owner: self))
        super.updateTrackingAreas()
    }
    override func mouseEntered(with event: NSEvent) { hovering = true; needsDisplay = true }
    override func mouseExited(with event: NSEvent) { hovering = false; needsDisplay = true }
    override func resetCursorRects() { addCursorRect(bounds, cursor: .pointingHand) }

    override func mouseDown(with event: NSEvent) {
        let p = convert(event.locationInWindow, from: nil)
        if showsRefresh, refreshRect.insetBy(dx: -4, dy: -4).contains(p) { refresh(); return }
        activate()
    }

    /// The refresh button: a new snapshot from the vendor.
    func refresh() {
        guard let e = embed else { return }
        stopPlayer()
        RichEmbedCache.shared.refresh(e.url)
        needsDisplay = true
    }

    /// A click: a video plays in place, a Miro board or a pen opens live in place (the provider's
    /// own frame); a design opens in Figma or Doop, a page in the browser.
    func activate() {
        guard let e = embed else { return }
        if e.provider.rich?.opensInPlace == true, let src = current?.player, let url = URL(string: src), url.scheme == "https" {
            startPlayer(url)
        } else if let u = URL(string: e.url) {
            NSWorkspace.shared.open(u)
        }
    }

    private func startPlayer(_ url: URL) {
        stopPlayer()
        let config = WKWebViewConfiguration()
        config.mediaTypesRequiringUserActionForPlayback = []
        let web = WKWebView(frame: mediaRect, configuration: config)
        web.wantsLayer = true
        web.layer?.cornerRadius = 8
        web.layer?.masksToBounds = true
        web.setAccessibilityLabel("\(embed?.provider.title ?? "Video") player")
        let src = url.absoluteString.replacingOccurrences(of: "\"", with: "%22")
        let html = "<!doctype html><meta name=viewport content='width=device-width'><style>html,body{margin:0;height:100%;background:#000}iframe{border:0;width:100%;height:100%}</style><iframe src=\"\(src)\" allow=\"autoplay; fullscreen; picture-in-picture\" allowfullscreen></iframe>"
        web.loadHTMLString(html, baseURL: URL(string: "https://tangent.invalid/"))
        addSubview(web)
        player = web
        needsDisplay = true
    }

    func stopPlayer() {
        player?.removeFromSuperview()
        player = nil
    }

    override func layout() {
        super.layout()
        player?.frame = mediaRect
    }

    override func draw(_ dirtyRect: NSRect) {
        guard let e = embed else { return }
        let cache = RichEmbedCache.shared
        let snap = cache.embed(e.url)
        let box = NSBezierPath(roundedRect: bounds.insetBy(dx: 0.5, dy: 0.5), xRadius: 8, yRadius: 8)
        Tokens.panelRaised.setFill(); box.fill()

        // Media: the snapshot or poster, fitted on a quiet backdrop.
        let media = mediaRect
        NSGraphicsContext.saveGraphicsState()
        NSBezierPath(roundedRect: media.insetBy(dx: 1, dy: 1), xRadius: 7, yRadius: 7).addClip()
        Tokens.hover.setFill(); media.fill()
        if let path = snap?.image, let img = MediaCache.shared.image(path), img.size.width > 0, img.size.height > 0 {
            let s = img.size
            let video = e.provider.rich?.opensInPlace == true
            // A poster fills the frame; a design is shown whole.
            let scale = video ? max(media.width / s.width, media.height / s.height) : min(media.width / s.width, media.height / s.height, 2)
            let w = s.width * scale, h = s.height * scale
            img.draw(in: CGRect(x: media.midX - w / 2, y: media.midY - h / 2, width: w, height: h), from: .zero, operation: .sourceOver, fraction: 1, respectFlipped: true, hints: nil)
        } else {
            let text = snap == nil ? (cache.problem(e.url) ?? "Loading preview…") : (snap?.error?.message ?? "No preview")
            let para = NSMutableParagraphStyle(); para.alignment = .center
            let attrs: [NSAttributedString.Key: Any] = [.font: Typeface.platform(12.5), .foregroundColor: Tokens.text3, .paragraphStyle: para]
            (text as NSString).draw(with: CGRect(x: media.minX + 24, y: media.midY + 4, width: media.width - 48, height: 40), options: [.usesLineFragmentOrigin], attributes: attrs)
            if let img = NSImage(systemSymbolName: LinkPreviews.symbol(e.provider), accessibilityDescription: nil)?.withSymbolConfiguration(.init(pointSize: 22, weight: .regular)) {
                let t = tinted(img, Tokens.text3)
                t.draw(in: CGRect(x: media.midX - t.size.width / 2, y: media.midY - t.size.height - 6, width: t.size.width, height: t.size.height))
            }
        }
        if e.provider.rich == .frame, snap?.hasSnapshot == true, player == nil {
            // A live frame: a badge saying a click opens it here.
            let label = "Click to open here" as NSString
            let attrs: [NSAttributedString.Key: Any] = [.font: Typeface.platform(12, .medium), .foregroundColor: NSColor.white]
            let size = label.size(withAttributes: attrs)
            let pill = CGRect(x: media.midX - size.width / 2 - 12, y: media.midY - 14, width: size.width + 24, height: 28)
            NSColor.black.withAlphaComponent(0.6).setFill()
            NSBezierPath(roundedRect: pill, xRadius: 14, yRadius: 14).fill()
            label.draw(at: CGPoint(x: pill.minX + 12, y: pill.midY - size.height / 2), withAttributes: attrs)
        }
        if e.provider.rich == .video, snap?.hasSnapshot == true, player == nil {
            let r: CGFloat = 26
            let c = CGRect(x: media.midX - r, y: media.midY - r, width: r * 2, height: r * 2)
            NSColor.black.withAlphaComponent(0.55).setFill()
            NSBezierPath(ovalIn: c).fill()
            let tri = NSBezierPath()
            tri.move(to: CGPoint(x: c.midX - 7, y: c.midY - 11)); tri.line(to: CGPoint(x: c.midX + 12, y: c.midY)); tri.line(to: CGPoint(x: c.midX - 7, y: c.midY + 11)); tri.close()
            NSColor.white.setFill(); tri.fill()
        }
        NSGraphicsContext.restoreGraphicsState()

        // Caption: the vendor's tile, the title, then vendor · file or author · state.
        let capY = media.maxY
        Tokens.border.setFill(); CGRect(x: 0, y: capY, width: bounds.width, height: 1).fill()
        let tile = CGRect(x: 10, y: capY + 9, width: 28, height: 28)
        Tokens.hover.setFill(); NSBezierPath(roundedRect: tile, xRadius: 6, yRadius: 6).fill()
        if let img = NSImage(systemSymbolName: LinkPreviews.symbol(e.provider), accessibilityDescription: e.provider.title)?.withSymbolConfiguration(.init(pointSize: 12, weight: .medium)) {
            let t = tinted(img, Tokens.text2)
            t.draw(in: CGRect(x: tile.midX - t.size.width / 2, y: tile.midY - t.size.height / 2, width: t.size.width, height: t.size.height))
        }
        let right: CGFloat = showsRefresh ? 48 : 12
        let w = bounds.width - 48 - right
        let title = e.title ?? snap?.title ?? LinkPreview.displayTitle(e)
        (title as NSString).draw(with: CGRect(x: 48, y: capY + 7, width: w, height: 17), options: [.usesLineFragmentOrigin, .truncatesLastVisibleLine],
                                 attributes: [.font: Typeface.platform(13, .medium), .foregroundColor: Tokens.text])
        let failing = snap.map { $0.status != "ok" } ?? (cache.problem(e.url) != nil)
        let sub = RichEmbedLayout.subtitle(snap, provider: e.provider, problem: cache.problem(e.url))
        (sub as NSString).draw(with: CGRect(x: 48, y: capY + 25, width: w, height: 15), options: [.usesLineFragmentOrigin, .truncatesLastVisibleLine],
                               attributes: [.font: Typeface.platform(11.5), .foregroundColor: failing ? PlatformColor(hex: 0xD9534F) : Tokens.text3])
        if showsRefresh {
            let r = refreshRect
            Tokens.hover.setFill(); NSBezierPath(roundedRect: r, xRadius: 6, yRadius: 6).fill()
            let symbol = cache.isLoading(e.url) ? "hourglass" : "arrow.clockwise"
            if let img = NSImage(systemSymbolName: symbol, accessibilityDescription: "Refresh preview")?.withSymbolConfiguration(.init(pointSize: 12, weight: .semibold)) {
                let t = tinted(img, Tokens.text2)
                t.draw(in: CGRect(x: r.midX - t.size.width / 2, y: r.midY - t.size.height / 2, width: t.size.width, height: t.size.height))
            }
        }
        Tokens.border.setStroke(); box.lineWidth = 1; box.stroke()
        setAccessibilityLabel("\(e.provider.title): \(title)")
    }

    private func tinted(_ img: NSImage, _ color: NSColor) -> NSImage {
        let t = img.copy() as! NSImage
        t.lockFocus(); color.set(); CGRect(origin: .zero, size: t.size).fill(using: .sourceAtop); t.unlockFocus()
        return t
    }

    /// What automation reads back.
    var summary: String {
        guard let e = embed else { return "-" }
        let s = current
        let img = s?.image.flatMap { MediaCache.shared.image($0) }.map { "\(Int($0.size.width))x\(Int($0.size.height))" } ?? "none"
        return "\(e.provider.title) \(Int(frame.width))x\(Int(frame.height)) status=\(s?.status ?? (RichEmbedCache.shared.problem(e.url).map { "failed: \($0)" } ?? "loading")) title=\(e.title ?? s?.title ?? "-") sub=\(RichEmbedLayout.subtitle(s, provider: e.provider, problem: RichEmbedCache.shared.problem(e.url))) image=\(img) player=\(player == nil ? "-" : (s?.player ?? "?")) refreshes=\(s?.refreshes ?? 0) refresh-button=\(showsRefresh ? "shown" : "hidden")"
    }
}
#endif
