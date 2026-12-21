import Foundation

/// How a rich link embed is drawn (`MarkdownBlocks.EmbedProvider.rich`): a design snapshot
/// (Figma, Doop), a video poster that plays in place (Loom, YouTube, Vimeo, Descript, Tella), a
/// poster whose live frame opens in place (Miro boards, CodePen pens) or the page's own card
/// (GitHub, Google Docs), opened in the browser.
public enum RichEmbedKind: String, Codable, Sendable {
    case design, video, frame, link

    /// A click loads the provider's player or live frame in place.
    public var opensInPlace: Bool { self == .video || self == .frame }
}

/// The server's snapshot of a rich link (`GET /api/embeds?url=`, server/src/embeds.rs). The
/// server fetches it once from the vendor (Figma's images API, the provider's oEmbed) and keeps
/// it, so viewers never contact the vendor; `refresh` takes it again (INT-70's refresh button).
public struct RichEmbed: Codable, Equatable, Sendable {
    public struct Failure: Codable, Equatable, Sendable {
        public var code: String
        public var message: String?
    }

    /// The canonical link the snapshot is kept under.
    public var url: String
    public var provider: String
    public var providerName: String?
    public var kind: RichEmbedKind
    public var title: String?
    public var subtitle: String?
    /// The snapshot or poster, a server path (`/api/embeds/images/<id>`).
    public var image: String?
    public var imageWidth: Int?
    public var imageHeight: Int?
    /// The video player address, on the provider's own host.
    public var player: String?
    /// `ok`, `stale` (a refresh failed; the earlier snapshot stays) or `error` (none taken).
    public var status: String
    public var error: Failure?
    public var fetchedAt: String
    public var refreshes: Int

    public var hasSnapshot: Bool { image != nil }

    /// A Doop canvas with no public image (a private canvas): drawn as a plain link card with
    /// the Doop name instead of an empty media area.
    public var isPlainDoopCard: Bool { provider == "doop" && isPlainCard }

    /// A link with no preview image to show (a private Doop canvas, a private Google document,
    /// a private repository), or a page preview (GitHub, Google Docs) whose fetch failed: drawn
    /// as a plain link card with the server's title, if any, never as an error box.
    public var isPlainCard: Bool {
        guard image == nil, let error else { return false }
        return error.code == "no_preview" || kind == .link
    }

    /// A page preview the app could not even ask the server for is a plain link card too.
    public static func pagePreviewIsPlainCard(problem: String?) -> Bool { problem != nil }

    /// Height over width of the snapshot; 16:9 when unknown.
    public var aspect: Double {
        guard let w = imageWidth, let h = imageHeight, w > 0, h > 0 else { return 9.0 / 16.0 }
        return Double(h) / Double(w)
    }
}

extension SyncEngine {
    /// A query value with everything but unreserved characters percent-encoded (a link's own
    /// `?`, `&`, `=` and `+` must reach the server intact).
    public nonisolated static func queryValue(_ s: String) -> String {
        var allowed = CharacterSet.alphanumerics.intersection(CharacterSet(charactersIn: Unicode.Scalar(0)..<Unicode.Scalar(128)))
        allowed.insert(charactersIn: "-._~")
        return s.addingPercentEncoding(withAllowedCharacters: allowed) ?? s
    }

    /// The embed for a pasted link: the kept snapshot, or a new one on first sight.
    public func richEmbed(_ url: String, refresh: Bool = false) async throws -> RichEmbed {
        let req: URLRequest?
        if refresh {
            req = request("/api/embeds/refresh", method: "POST", body: try JSONSerialization.data(withJSONObject: ["url": url]))
        } else {
            req = request("/api/embeds?url=" + Self.queryValue(url))
        }
        guard let req else { throw SyncError.badResponse(0) }
        return try JSONDecoder().decode(RichEmbed.self, from: try await send(req))
    }
}
