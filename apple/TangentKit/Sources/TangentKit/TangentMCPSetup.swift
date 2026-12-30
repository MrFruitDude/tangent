import Foundation

/// Connects a coding agent to this workspace's MCP server: one command per client, or a prompt
/// that lets the agent install the server and both skills by itself.
/// Generated locally. Never interpolate credentials, account names or workspace content.
///
/// The clients and the two-step "add, then sign in" follow T3 Code's outside-agent setup
/// (docs/user/outside-agents.md, MIT License, Copyright (c) 2026 T3 Tools Inc.).
public struct TangentMCPSetup: Sendable {
    /// What the person uses. `other` gets the address and the prompt.
    public enum Client: String, CaseIterable, Sendable, Identifiable {
        case claude, codex, cursor, other
        public var id: String { rawValue }
        public var title: String {
            switch self {
            case .claude: "Claude Code"
            case .codex: "Codex"
            case .cursor: "Cursor"
            case .other: "Another"
            }
        }
    }

    public static let skills = ["tangent-issues", "tangent-collaboration"]
    public let endpoint: String
    public let prompt: String

    /// The one command to paste into a terminal; nil for a client without one.
    /// Claude Code: add the server for every project, then sign in in the browser. Codex starts
    /// that sign-in itself while it adds the server.
    /// Cursor has no command of its own; its install link opens Cursor with the server filled in.
    public func command(for client: Client) -> String? {
        switch client {
        case .claude: "claude mcp add --transport http --scope user tangent \(quotedURL) && claude mcp login tangent"
        case .codex: "codex mcp add tangent --url \(quotedURL)"
        case .cursor: "open '\(cursorLink)'"
        case .other: nil
        }
    }

    /// `cursor://…/mcp/install?name=…&config=<base64 of the server's JSON>`.
    public var cursorLink: String {
        let config = (try? JSONSerialization.data(withJSONObject: ["url": endpoint], options: [.sortedKeys, .withoutEscapingSlashes])) ?? Data()
        // Base64's own "+", "/" and "=" would read as something else in a query.
        let safe = config.base64EncodedString().addingPercentEncoding(withAllowedCharacters: .alphanumerics) ?? ""
        return "cursor://anysphere.cursor-deeplink/mcp/install?name=tangent&config=" + safe
    }

    /// POSIX shell quoting.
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
