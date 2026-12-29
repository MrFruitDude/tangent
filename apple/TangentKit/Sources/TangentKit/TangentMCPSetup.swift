import Foundation

/// Generate the handoff locally. Never interpolate credentials, account names or workspace content.
public struct TangentMCPSetup: Sendable {
    public static let skills = ["tangent-issues", "tangent-collaboration"]
    public let endpoint: String
    public let prompt: String

    /// POSIX shell quoting for manual setup on an unmanaged Mac.
    public var claudeCommand: String { "claude mcp add --transport http tangent " + quotedURL }
    public var codexCommand: String { "codex mcp add tangent --url " + quotedURL }
    private var quotedURL: String { "'" + endpoint.replacingOccurrences(of: "'", with: "'\\''") + "'" }

    public init?(server: URL?, load: (String) -> String?) {
        guard let server, let parts = URLComponents(url: server, resolvingAgainstBaseURL: false),
              let host = parts.host?.lowercased(), !host.isEmpty,
              parts.user == nil, parts.password == nil, parts.query == nil, parts.fragment == nil,
              parts.scheme?.lowercased() == "https" ||
                (parts.scheme?.lowercased() == "http" && ["localhost", "127.0.0.1", "[::1]", "::1"].contains(host))
        else { return nil }
        let address = server.appendingPathComponent("mcp").absoluteString
        var files: [String] = []
        for name in Self.skills {
            guard let markdown = load(name), markdown.hasPrefix("---\nname: \(name)\n") else { return nil }
            files.append("File \(name)/SKILL.md\n```markdown\n\(markdown.trimmingCharacters(in: .newlines))\n```")
        }
        endpoint = address
        prompt = """
        Connect my current agent to Tangent using Streamable HTTP.
        Server name: tangent
        Endpoint: \(address)

        1. Inspect the existing MCP configuration and skill locations. Reuse a matching server. Preserve unrelated settings. If the name points elsewhere, stop and ask before changing it. Use the managed hub and skill repository where required. A loopback address must reach Tangent from the MCP host.
        2. Use the client's OAuth sign-in with the least access needed. If unavailable, use a scoped personal key from the client's secret store or TANGENT_TOKEN as a bearer credential. Never ask for a key in chat, write it into a project or print it.
        3. Install both files below in the client's persistent skill directory. Preserve local edits. If skills are unsupported, use the client's persistent instructions. Do not modify shared project files without permission.
        4. Reload the connection. Check tools/list and call list_teams to confirm the intended workspace without writing anything. Report the connection, skill locations and any remaining sign-in or restart step. Do not create a test issue.

        \(files.joined(separator: "\n\n"))
        """
    }
}
