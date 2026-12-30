import Foundation
import Testing
@testable import TangentKit

private let repository = URL(fileURLWithPath: #filePath)
    .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
    .deletingLastPathComponent().deletingLastPathComponent()

private func skill(_ name: String) -> String? {
    try? String(contentsOf: repository.appendingPathComponent("server/src/skills/\(name).md"), encoding: .utf8)
}

@Test func mcpSetupIncludesBothSkillsAndUsesCurrentWorkspace() throws {
    for (base, expected) in [
        ("https://example.org/team/", "https://example.org/team/mcp"),
        ("http://127.0.0.1:17889", "http://127.0.0.1:17889/mcp"),
        ("http://[::1]:17889/", "http://[::1]:17889/mcp")
    ] {
        let setup = try #require(TangentMCPSetup(server: URL(string: base), load: skill))
        #expect(setup.endpoint == expected)
        #expect(setup.prompt.contains(expected))
        #expect(setup.command(for: .claude) == "claude mcp add --transport http --scope user tangent '\(expected)' && claude mcp login tangent")
        #expect(setup.command(for: .codex) == "codex mcp add tangent --url '\(expected)'")
        #expect(setup.command(for: .other) == nil)
        #expect(setup.prompt.contains("list_teams"))
        for name in ["tangent-issues", "tangent-collaboration"] {
            let content = try #require(skill(name))
            #expect(setup.prompt.contains("\(name)/SKILL.md"))
            #expect(setup.prompt.contains(content))
        }
    }
}

@Test func mcpSetupRequiresCompleteResourcesAndCleanURL() {
    #expect(TangentMCPSetup(server: nil, load: skill) == nil)
    for invalid in ["http://example.org", "https://me:private@example.org", "https://example.org?key=private",
                    "https://example.org/#private", "file:///tmp/site"] {
        #expect(TangentMCPSetup(server: URL(string: invalid), load: skill) == nil)
    }
    let server = URL(string: "https://example.org")
    #expect(TangentMCPSetup(server: server) { $0 == "tangent-issues" ? skill($0) : nil } == nil)
    #expect(TangentMCPSetup(server: server) { _ in "malformed" } == nil)
}

/// Cursor reads the server's JSON back out of its install link, whatever base64 produced.
@Test func cursorLinkCarriesTheServer() throws {
    for base in ["https://example.org/team", "http://127.0.0.1:17889", "https://example.org/a>b?".replacingOccurrences(of: "?", with: "")] {
        guard let url = URL(string: base), let setup = TangentMCPSetup(server: url, load: skill) else { continue }
        let link = try #require(URLComponents(string: setup.cursorLink))
        #expect(link.scheme == "cursor" && link.host == "anysphere.cursor-deeplink" && link.path == "/mcp/install")
        #expect(link.queryItems?.first { $0.name == "name" }?.value == "tangent")
        let config = try #require(link.queryItems?.first { $0.name == "config" }?.value.flatMap { Data(base64Encoded: $0) })
        #expect(try JSONDecoder().decode([String: String].self, from: config) == ["url": setup.endpoint])
        #expect(setup.command(for: .cursor) == "open '\(setup.cursorLink)'")
    }
}
