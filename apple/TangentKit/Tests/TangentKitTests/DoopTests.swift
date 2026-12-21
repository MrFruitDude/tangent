import Foundation
import Testing
@testable import TangentKit

/// Doop (DIR-375): which pasted links the editor draws as a Doop preview, the host patterns
/// that decide it (the same rules as server/src/doop.rs), and the settings model. Tests pass
/// their hosts explicitly; `DoopLinks.hosts` keeps the default so tests running in parallel
/// see the same thing.

private let workspace = ["doop.design", "*-doop.example.com"]

@Test func doopCanvasAndFrameLinksAreRecognised() {
    typealias P = MarkdownBlocks.EmbedProvider
    let cases: [(String, P?)] = [
        ("https://doop.design/c/EUq6e92D4h", .doop),
        ("https://doop.design/c/EUq6e92D4h?page=pg1", .doop),
        ("https://doop.design/c/EUq6e92D4h?frame=fr_12-ab&element=btn", .doop),
        ("https://doop.design/c/EUq6e92D4h/proto?frame=f1", .doop),
        ("https://acme-doop.example.com/c/EUq6e92D4h?frame=f1", .doop),
        ("https://big-co-doop.example.com/c/EUq6e92D4h", .doop),
        // Not canvases, not ids, not Doop's servers.
        ("https://doop.design/", nil),
        ("https://doop.design/settings", nil),
        ("https://doop.design/c/ab", nil),
        ("https://doop.design/c/EUq6e92D4h?frame=a%2Fb", nil),
        ("http://doop.design/c/EUq6e92D4h", nil),
        ("https://doop.example.com/c/EUq6e92D4h", nil),
        ("https://a.b-doop.example.com/c/EUq6e92D4h", nil),
        ("https://doop.design.evil.example/c/EUq6e92D4h", nil),
        ("https://other.example/c/EUq6e92D4h", nil),
    ]
    for (url, provider) in cases {
        #expect(P.of(url, doopHosts: workspace) == provider, "\(url)")
    }
    #expect(P.of("https://doop.design/c/EUq6e92D4h", doopHosts: workspace)?.rich == .design)
    #expect(P.doop.title == "Doop")
    // The default list is Doop's hosted server; an empty list recognises no Doop links.
    #expect(DoopLinks.defaultHosts == ["doop.design"])
    #expect(P.of("https://doop.design/c/EUq6e92D4h") == .doop)
    #expect(P.of("https://doop.design/c/EUq6e92D4h", doopHosts: []) == nil)
    // Other providers are unaffected by a Doop host list.
    #expect(P.of("https://www.figma.com/design/AbCdEfGhIj1234567890/App", doopHosts: workspace) == .figma)
}

@Test func doopHostPatternsMatchLikeTheServer() {
    func on(_ pattern: String, _ url: String) -> Bool { DoopLinks.isDoopServer(URL(string: url)!, hosts: [pattern]) }
    #expect(on("doop.design", "https://DOOP.design/c/x"))
    #expect(!on("doop.design", "https://doop.design:8443/c/x"), "another port is another server")
    #expect(on("doop.design:8443", "https://doop.design:8443/c/x"))
    #expect(!on("doop.design", "https://evil.doop.design/c/x"))
    #expect(on("*-doop.example.com", "https://acme-doop.example.com/c/x"))
    #expect(!on("*-doop.example.com", "https://-doop.example.com/c/x"))
    #expect(on("*.doop.example.com", "https://team.doop.example.com/c/x"))
    #expect(!on("*.doop.example.com", "https://doop.example.com/c/x"))
    #expect(on("http://127.0.0.1:8123", "http://127.0.0.1:8123/c/x"), "a local Doop over http when the pattern says so")
    #expect(!on("http://127.0.0.1:8123", "http://127.0.0.1:8124/c/x"))
    #expect(!on("127.0.0.1:8123", "http://127.0.0.1:8123/c/x"), "https unless the pattern says http")
    for ok in ["doop.design", "*-doop.example.com", "*.doop.example.com", "http://192.168.1.4:3000", "localhost:3000"] {
        #expect(DoopLinks.patternProblem(ok) == nil, "\(ok)")
    }
    for bad in ["*", "*.com", "*.ca", "doop.*.com", "a*b*.example.com", "Doop Server", "https://doop.example.com/c/x", "doop.example.com:http", "doop_example.com", "com"] {
        #expect(DoopLinks.patternProblem(bad) != nil, "\(bad)")
    }
}

@Test func doopLinksStandAloneBecomePreviews() {
    let text = "Design review\n\nhttps://doop.design/c/EUq6e92D4h?frame=f1\n\nSee https://doop.design/c/EUq6e92D4h in the canvas.\n"
    let found = MarkdownBlocks.linkEmbeds(in: text)
    #expect(found.map(\.provider) == [.doop], "only the link on its own line")
    #expect(LinkPreview.fallbackTitle(found[0]) == "Doop frame")
    let canvas = MarkdownBlocks.LinkEmbed(line: NSRange(location: 0, length: 0), url: "https://doop.design/c/EUq6e92D4h", provider: .doop)
    #expect(LinkPreview.fallbackTitle(canvas) == "Doop canvas")
    #expect(DoopLinks.frame("https://doop.design/c/EUq6e92D4h?frame=f1") == "f1")
}

@Test func doopPreviewAnswersDecode() throws {
    let ok = #"{"url":"https://doop.design/c/EUq6e92D4h?frame=f1","provider":"doop","providerName":"Doop","kind":"design","title":"Checkout redesign","subtitle":"doop.design","image":"/api/embeds/images/abc","imageWidth":1600,"imageHeight":1000,"player":null,"status":"ok","error":null,"fetchedAt":"2026-12-10T10:00:00.000Z","refreshes":0}"#
    let e = try JSONDecoder().decode(RichEmbed.self, from: Data(ok.utf8))
    #expect(e.kind == .design && e.hasSnapshot && e.aspect == 1000.0 / 1600.0)
    // A private canvas: no image, the error the apps turn into a plain link card.
    let priv = #"{"url":"https://doop.design/c/Priv1234","provider":"doop","providerName":"Doop","kind":"design","title":null,"subtitle":null,"image":null,"imageWidth":null,"imageHeight":null,"player":null,"status":"error","error":{"code":"no_preview","message":"This Doop canvas is private or has no preview image. Open it in Doop."},"fetchedAt":"2026-12-10T10:00:00.000Z","refreshes":0}"#
    let p = try JSONDecoder().decode(RichEmbed.self, from: Data(priv.utf8))
    #expect(!p.hasSnapshot && p.error?.code == "no_preview")
    #expect(p.isPlainDoopCard)
    #expect(!e.isPlainDoopCard)
}

@Test func doopSettingsDecodeAndEdit() throws {
    let json = #"{"hosts":["doop.design","*-doop.example.com"],"defaultHosts":["doop.design"],"editable":true,"apps":[{"clientId":"c1","name":"Doop","redirectHost":"doop.design","installed":true,"webhook":true,"sessions":2}],"health":{"state":"connected","detail":"Installed from doop.design · 2 design sessions"}}"#
    let s = try JSONDecoder().decode(DoopState.self, from: Data(json.utf8))
    #expect(s.installedApp?.redirectHost == "doop.design")
    #expect(s.appSummary == "Installed from doop.design · 2 design sessions")
    let guest = try JSONDecoder().decode(DoopState.self, from: Data(#"{"hosts":["doop.design"],"defaultHosts":["doop.design"],"editable":false}"#.utf8))
    #expect(guest.apps == nil && guest.installedApp == nil)
    #expect(try DoopState.adding(" Acme-Doop.Example.com/ ", to: s.hosts).get() == s.hosts + ["acme-doop.example.com"])
    #expect(DoopState.adding("doop.design", to: s.hosts) == .failure(DoopHostProblem(message: "doop.design is already in the list.")))
    if case .failure(let p) = DoopState.adding("*.ca", to: s.hosts) { #expect(p.message.contains("wildcard")) } else { Issue.record("*.ca was accepted") }
    if case .failure = DoopState.adding("  ", to: s.hosts) {} else { Issue.record("an empty host was accepted") }
}
