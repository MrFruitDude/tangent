import Foundation

/// An agent can link a pull request and its verification files in one session update.
/// Match the PR itself, never just an issue, a branch name, or a PR number.
public struct ReviewEvidence: Equatable, Sendable, Identifiable {
    public let label: String
    public let url: URL
    public var id: String { url.absoluteString }

    public static func matches(_ link: String, ref: PRRef) -> Bool {
        guard let url = URL(string: link), url.scheme == "https", url.user == nil, url.password == nil,
              url.port == nil || url.port == 443,
              url.host?.lowercased() == (ref.host ?? "github.com").lowercased() else { return false }
        let path = url.pathComponents
        guard path.count >= 5, path[3] == "pull", path[4] == String(ref.number) else { return false }
        return "\(path[1])/\(path[2])".lowercased() == ref.repo.lowercased()
    }

    public static func sessions(_ sessions: [AgentSession], for ref: PRRef) -> [AgentSession] {
        sessions.filter { s in
            s.dismissedAt == nil && s.externalLinks.contains { matches($0.url, ref: ref) }
        }.sorted { ($0.updatedAt, $0.id) > ($1.updatedAt, $1.id) }
    }

    /// The only links eligible for a Tangent credential are uploads on this exact origin.
    /// Rebuild the request from a validated path so no query, fragment or authority survives.
    public static func uploadPath(_ url: URL, server: URL) -> String? {
        guard url.scheme == server.scheme, url.host?.lowercased() == server.host?.lowercased(),
              url.port == server.port, url.user == nil, url.password == nil,
              url.path.range(of: #"^/api/files/[a-zA-Z0-9_-]+$"#, options: .regularExpression) != nil else { return nil }
        return url.path
    }

    public static func collect(links: [AgentLink], markdown: [String], server: URL) -> [Self] {
        var seen = Set<URL>()
        var result: [Self] = []
        let types: Set<String> = ["png", "jpg", "jpeg", "gif", "heic", "webp", "mp4", "mov", "m4v", "webm"]
        func append(_ label: String, _ link: String, embedded: Bool) {
            guard let url = URL(string: link, relativeTo: server)?.absoluteURL,
                  url.user == nil, url.password == nil, url.host != nil else { return }
            let upload = uploadPath(url, server: server) != nil
            guard upload || (url.scheme == "https" && !link.hasPrefix("/")),
                  embedded || types.contains(url.pathExtension.lowercased()) ||
                  types.contains((label as NSString).pathExtension.lowercased()) ||
                  (url.host == "github.com" && url.path.hasPrefix("/user-attachments/assets/")) ||
                  (upload && ["screenshot", "recording"].contains(where: { label.lowercased().hasPrefix($0) })),
                  seen.insert(url).inserted else { return }
            result.append(Self(label: label.isEmpty ? "Verification" : label, url: url))
        }
        for link in links { append(link.label, link.url, embedded: false) }
        for body in markdown {
            for media in MarkdownMedia.find(in: body) { append(media.name, media.url, embedded: true) }
        }
        return result
    }
}
