#if os(macOS)
import Foundation
import Testing
import WebKit
@testable import TangentKit

/// The rules that keep the diagram drawer offline are ones WebKit takes. When it refused them, every
/// diagram in the app showed its source instead.
@MainActor @Test func webKitTakesTheRulesThatKeepDiagramsOffline() async throws {
    let folder = FileManager.default.temporaryDirectory.appendingPathComponent("rules-\(UUID().uuidString)")
    defer { try? FileManager.default.removeItem(at: folder) }
    let store = try #require(WKContentRuleListStore(url: folder))
    let list = try await store.compileContentRuleList(forIdentifier: "test", encodedContentRuleList: MermaidOffline.rules)
    #expect(list?.identifier == "test")
    #expect(MermaidOffline.rules.contains("https?") && MermaidOffline.rules.contains("wss?") && MermaidOffline.rules.contains("ftp"))
}
#endif
