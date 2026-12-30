import Foundation
import ImageIO
import TangentKit
#if os(macOS)
import AppKit
import AVKit
typealias PlatformImage = NSImage
#else
import UIKit
typealias PlatformImage = UIImage
#endif

/// An image, video or audio file: `![name](url)`, on a line of its own or inside a paragraph
/// (TangentKit `MarkdownMedia`). The editor keeps the Markdown and draws the media in the space
/// below its line; several in one paragraph stack there.
struct MediaEmbed: Equatable {
    enum Kind { case image, video, audio }

    var range: NSRange
    var name: String
    var url: String
    var kind: Kind
    /// The line (paragraph) it sits in: the media goes below it.
    var line: NSRange

    static func find(in text: String) -> [MediaEmbed] {
        MarkdownMedia.find(in: text).map { m in
            MediaEmbed(range: m.range, name: m.name, url: m.url, kind: kind(name: m.name, url: m.url), line: m.line)
        }
    }

    /// A link (not a file) that draws as a Figma snapshot or a video player instead: the link
    /// embeds of `RichEmbeds.swift`, fetched by the server (`/api/embeds`).
    static func linkKind(_ url: String) -> RichEmbedKind? { MarkdownBlocks.EmbedProvider.of(url)?.rich }

    /// Uploads are named by their file name, so the extension tells video and audio apart.
    static func kind(name: String, url: String) -> Kind {
        let ext = ((URL(string: url)?.pathExtension).flatMap { $0.isEmpty ? nil : $0 } ?? (name as NSString).pathExtension).lowercased()
        if ["mp4", "mov", "m4v", "webm"].contains(ext) { return .video }
        if ["mp3", "m4a", "wav", "aac", "aiff", "ogg"].contains(ext) { return .audio }
        return .image
    }
}

/// Loads embedded images once per URL (server files with the session's token) and says how
/// much room each embed takes at a given text width.
@MainActor
final class MediaCache {
    static let shared = MediaCache()
    static let didLoad = Notification.Name("TangentMediaDidLoad")

    /// An authorized request for a server file (`/api/files/…`); set by the app.
    var request: (String) -> URLRequest? = { _ in nil }
    /// Decoded images, up to 48 MB of pixels; the least useful go first and load again when
    /// drawn. Sizes stay, so text doesn't move when one does.
    private let images: NSCache<NSString, PlatformImage> = {
        let c = NSCache<NSString, PlatformImage>()
        c.totalCostLimit = 48 << 20
        return c
    }()
    private var sizes: [String: CGSize] = [:]
    private var files: [String: URL] = [:]
    private var pending: Set<String> = []
    private var failed: Set<String> = []

    private func authorized(_ url: String) -> URLRequest? {
        request(url) ?? URL(string: url).flatMap { ["http", "https"].contains($0.scheme?.lowercased() ?? "") ? URLRequest(url: $0) : nil }
    }

    /// A local copy of a video or audio file for AVKit, downloaded once with the session's
    /// token (so no token goes into a URL, and the server needs no byte-range support).
    func localFile(_ url: String, name: String) -> URL? {
        if let file = files[url] { return file }
        guard !pending.contains(url), !failed.contains(url), let req = authorized(url) else { return nil }
        pending.insert(url)
        Task {
            var saved: URL?
            if let (data, response) = try? await URLSession.shared.data(for: req),
               (response as? HTTPURLResponse).map({ (200..<300).contains($0.statusCode) }) ?? true {
                let ext = (name as NSString).pathExtension
                saved = Self.save(data, ext: ext.isEmpty ? "bin" : ext)
            }
            pending.remove(url)
            if let saved { files[url] = saved } else { failed.insert(url) }
            NotificationCenter.default.post(name: Self.didLoad, object: url)
        }
        return nil
    }

    private static func save(_ data: Data, ext: String) -> URL? {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("tangent-media", isDirectory: true)
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let file = dir.appendingPathComponent(UUID().uuidString).appendingPathExtension(ext)
        return (try? data.write(to: file)) == nil ? nil : file
    }

    /// The local copy of an address that turned out to be a video, once it has loaded.
    func video(_ url: String) -> URL? { files[url] }
    func hasFailed(_ url: String) -> Bool { failed.contains(url) }

    func image(_ url: String) -> PlatformImage? {
        if let image = images.object(forKey: url as NSString) { return image }
        load(url)
        return nil
    }

    /// Lets go of every decoded image (Tangent went to the background). One that failed may
    /// have been offline: it gets another try.
    func releaseMemory() {
        images.removeAllObjects()
        failed = []
    }

    /// An image at most as many pixels as the widest place that draws it needs, at the size its
    /// file says. A screenshot of 6000 pixels would otherwise hold 100 MB. Animations stay whole.
    private static func decode(_ data: Data) -> (image: PlatformImage, cost: Int)? {
        guard let source = CGImageSourceCreateWithData(data as CFData, [kCGImageSourceShouldCache: false] as CFDictionary),
              CGImageSourceGetCount(source) == 1, let whole = PlatformImage(data: data),
              let small = CGImageSourceCreateThumbnailAtIndex(source, 0, [kCGImageSourceCreateThumbnailFromImageAlways: true, kCGImageSourceCreateThumbnailWithTransform: true,
                                                                          kCGImageSourceThumbnailMaxPixelSize: 1800, kCGImageSourceShouldCacheImmediately: true] as CFDictionary)
        else { return PlatformImage(data: data).map { ($0, Int($0.size.width * $0.size.height) * 4) } }
        let cost = small.bytesPerRow * small.height
        #if os(macOS)
        return (PlatformImage(cgImage: small, size: whole.size), cost)
        #else
        let scale = whole.size.width > 0 ? CGFloat(small.width) / whole.size.width : 1
        return (PlatformImage(cgImage: small, scale: scale, orientation: .up), cost)
        #endif
    }

    private func load(_ url: String) {
        guard !pending.contains(url), !failed.contains(url) else { return }
        guard let req = authorized(url) else { failed.insert(url); return }
        pending.insert(url)
        Task {
            let result = try? await URLSession.shared.data(for: req)
            pending.remove(url)
            let sent = (result?.1 as? HTTPURLResponse).map { (200..<300).contains($0.statusCode) } ?? true
            if let (data, response) = result, sent, response.mimeType?.hasPrefix("video/") == true, let file = Self.save(data, ext: response.mimeType == "video/quicktime" ? "mov" : "mp4") {
                // An upload's address doesn't say that it is a video.
                files[url] = file
            } else if let (data, _) = result, sent, let image = Self.decode(data) {
                images.setObject(image.image, forKey: url as NSString, cost: image.cost)
                sizes[url] = image.image.size
            } else {
                failed.insert(url)
            }
            NotificationCenter.default.post(name: Self.didLoad, object: url)
        }
    }

    /// The size an embed is drawn at; zero height when it cannot be shown.
    func size(of e: MediaEmbed, width: CGFloat) -> CGSize {
        let w = max(60, width)
        switch e.kind {
        case .audio:
            #if os(macOS)
            return CGSize(width: min(w, 420), height: 40)
            #else
            return .zero
            #endif
        case .video:
            #if os(macOS)
            let vw = min(w, 560)
            return CGSize(width: vw, height: (vw * 9 / 16).rounded())
            #else
            return .zero
            #endif
        case .image:
            if failed.contains(e.url) { return .zero }
            guard let s = sizes[e.url] ?? image(e.url)?.size else { return CGSize(width: min(w, 240), height: 140) }
            guard s.width > 0, s.height > 0 else { return .zero }
            let scale = min(1, w / s.width, 440 / s.height)
            return CGSize(width: (s.width * scale).rounded(), height: (s.height * scale).rounded())
        }
    }
}

/// Places embed views inside a text view, below each embed's line. Views are keyed by URL and
/// occurrence, so typing elsewhere moves them instead of recreating them.
@MainActor
struct EmbedLayout {
    struct Placement { var key: String; var embed: MediaEmbed; var frame: CGRect }

    static func placements(text: String, layoutManager lm: NSLayoutManager, container tc: NSTextContainer, origin: CGPoint) -> [Placement] {
        lm.ensureLayout(for: tc)
        var seen: [String: Int] = [:]
        var out: [Placement] = []
        /// Height already used below each line by earlier embeds in it.
        var below: [Int: CGFloat] = [:]
        let length = (text as NSString).length
        for e in MediaEmbed.find(in: text) {
            let n = seen[e.url, default: 0]
            seen[e.url] = n + 1
            let size = MediaCache.shared.size(of: e, width: tc.size.width)
            guard size.height > 0, length > 0 else { continue }
            // Below the line's last fragment, so an image inside a wrapped paragraph doesn't
            // cover the text after it.
            let last = max(e.line.location, NSMaxRange(e.line) - 1, NSMaxRange(e.range) - 1)
            let glyph = lm.glyphIndexForCharacter(at: min(length - 1, last))
            let used = lm.lineFragmentUsedRect(forGlyphAt: glyph, effectiveRange: nil)
            // A media line whose hidden source takes no room has an empty used rect (reported at
            // the text's top): measure from its fragment's top instead (MarkdownStyler).
            let lineBottom = used.isEmpty ? lm.lineFragmentRect(forGlyphAt: glyph, effectiveRange: nil).minY + max(used.height, MarkdownStyler.hiddenMediaLineHeight) : used.maxY
            let offset = below[e.line.location, default: 0]
            below[e.line.location] = offset + size.height + 8
            out.append(Placement(key: "\(e.url)#\(n)", embed: e,
                                 frame: CGRect(x: origin.x, y: origin.y + lineBottom + 6 + offset, width: size.width, height: size.height)))
        }
        return out
    }
}

#if os(macOS)
/// The view drawn for one embed: an image, or AVKit's player for video and audio.
@MainActor
enum EmbedViews {
    static func make(_ e: MediaEmbed) -> NSView {
        switch e.kind {
        case .image:
            let iv = NSImageView()
            iv.imageScaling = .scaleProportionallyUpOrDown
            iv.wantsLayer = true
            iv.layer?.cornerRadius = 6
            iv.layer?.masksToBounds = true
            iv.layer?.backgroundColor = Tokens.hover.cgColor
            iv.toolTip = e.name
            iv.setAccessibilityLabel(e.name)
            return iv
        case .video, .audio:
            let pv = AVPlayerView()
            pv.controlsStyle = .inline
            pv.wantsLayer = true
            pv.layer?.cornerRadius = 6
            pv.layer?.masksToBounds = true
            pv.setAccessibilityLabel(e.name)
            return pv
        }
    }

    static func update(_ view: NSView, _ e: MediaEmbed) {
        if let iv = view as? NSImageView, iv.image == nil, let image = MediaCache.shared.image(e.url) {
            iv.image = image
            iv.layer?.backgroundColor = nil
        }
        if let pv = view as? AVPlayerView, pv.player == nil, let file = MediaCache.shared.localFile(e.url, name: e.name) {
            pv.player = AVPlayer(url: file)
            // An address ending in `#t=62` starts playback there (EDIT-27).
            if let t = MarkdownBlocks.startTime(of: e.url) { pv.player?.seek(to: CMTime(seconds: Double(t), preferredTimescale: 600)) }
        }
        // Captions over the video, following playback (EDIT-26, VideoCaptions.swift).
        if let pv = view as? AVPlayerView, pv.player != nil, e.kind == .video { CaptionOverlay.attach(pv, url: e.url) }
    }
}
#else
@MainActor
enum EmbedViews {
    static func make(_ e: MediaEmbed) -> UIView {
        let iv = UIImageView()
        iv.contentMode = .scaleAspectFit
        iv.layer.cornerRadius = 6
        iv.clipsToBounds = true
        iv.backgroundColor = Tokens.hover
        iv.accessibilityLabel = e.name
        return iv
    }

    static func update(_ view: UIView, _ e: MediaEmbed) {
        if let iv = view as? UIImageView, iv.image == nil, let image = MediaCache.shared.image(e.url) {
            iv.image = image
            iv.backgroundColor = nil
        }
    }
}
#endif
