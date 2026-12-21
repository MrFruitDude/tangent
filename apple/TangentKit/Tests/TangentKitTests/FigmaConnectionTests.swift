import Foundation
import Testing
@testable import TangentKit

/// INT-70: Settings › Integrations › Figma reads the server's connection (never the token).
@Test func figmaStateDecodesTheConnectedAccount() throws {
    let json = """
    {"oauth_available": false, "redirect_uri": "https://t.example/api/integrations/figma/callback", "scopes": "file_content:read current_user:read",
     "connection": {"account": "Ada Figma", "email": "ada@figma.example", "kind": "personal", "status": "active", "last_error": null,
                    "connected_at": "2026-12-10T00:00:00Z", "connected_by": "Ada Admin"},
     "editable": true}
    """
    let s = try JSONDecoder().decode(FigmaState.self, from: Data(json.utf8))
    let c = try #require(s.connection)
    #expect(!s.oauthAvailable && s.editable)
    #expect(c.title == "Ada Figma (ada@figma.example)")
    #expect(c.detail == "Personal access token · connected by Ada Admin")
    var broken = c
    broken.kind = "oauth"
    broken.status = "error"
    broken.lastError = "HTTP 403 after 1 attempt(s): permission is missing"
    #expect(broken.detail == "Signed in with Figma · connected by Ada Admin · HTTP 403 after 1 attempt(s): permission is missing")
    let none = try JSONDecoder().decode(FigmaState.self, from: Data(#"{"oauth_available": true, "connection": null, "editable": false}"#.utf8))
    #expect(none.connection == nil && none.oauthAvailable && !none.editable)
    #expect(FigmaState.tokenProblem("  ") != nil)
    #expect(FigmaState.tokenProblem("figd abc") != nil)
    #expect(FigmaState.tokenProblem(" figd_abc ") == nil)
}
