import Foundation
import Testing
@testable import TangentKit

/// Rich link embeds (INT-70, DIR-222, DIR-223, DIR-353, DIR-355): which pasted links the editor
/// draws as a Figma snapshot or a video, and the server's answer for one.

@Test func richEmbedLinksAreRecognised() {
    typealias P = MarkdownBlocks.EmbedProvider
    let cases: [(String, P?, RichEmbedKind?)] = [
        ("https://www.figma.com/design/AbCdEfGhIj1234567890/App?node-id=12-34", .figma, .design),
        ("https://figma.com/file/AbCdEfGhIj1234567890/App", .figma, .design),
        ("https://www.figma.com/proto/AbCdEfGhIj1234567890/App", .figma, .design),
        ("https://www.youtube.com/watch?v=dQw4w9WgXcQ", .youtube, .video),
        ("https://youtu.be/dQw4w9WgXcQ", .youtube, .video),
        ("https://www.youtube.com/shorts/dQw4w9WgXcQ", .youtube, .video),
        ("https://www.loom.com/share/0123456789abcdef0123456789abcdef", .loom, .video),
        ("https://share.descript.com/view/aB3xY9kLm", .descript, .video),
        ("https://www.tella.tv/video/launch-demo-1a2b", .tella, .video),
        ("https://tella.com/video/launch-demo-1a2b", .tella, .video),
        // Every supported link is drawn from the server's snapshot (EDIT-17, wave 28).
        ("https://vimeo.com/123456", .vimeo, .video),
        ("https://github.com/tangent-dev/tangent", .github, .link),
        ("https://share.descript.com/", nil, nil),
        ("https://www.tella.tv/pricing", nil, nil),
        ("https://www.figma.com/community", nil, nil),
        ("https://example.com/video/1", nil, nil),
    ]
    for (url, provider, kind) in cases {
        #expect(P.of(url) == provider, "\(url)")
        #expect(P.of(url)?.rich == kind, "\(url)")
    }
    #expect(MarkdownBlocks.EmbedProvider.descript.title == "Descript")
    #expect(MarkdownBlocks.EmbedProvider.tella.title == "Tella")
}

@Test func richEmbedsAreFoundOnTheirOwnLineOnly() {
    let text = "Design:\nhttps://www.figma.com/design/AbCdEfGhIj1234567890/App?node-id=1-2\n\nSee https://youtu.be/dQw4w9WgXcQ inline\n[Demo](https://share.descript.com/view/aB3xY9kLm)\n`https://www.tella.tv/video/x`\n[https://www.loom.com/share/0123456789abcdef](https://www.loom.com/share/0123456789abcdef)"
    let found = MarkdownBlocks.linkEmbeds(in: text).filter { $0.provider.rich != nil }
    #expect(found.map(\.provider) == [.figma, .descript], "inline, code and plain [url](url) links stay links")
    #expect(found[1].title == "Demo")
    // Pasting a Tella link puts it on its own line as an embed, like the others.
    let p = MarkdownBlocks.pasteURL("Watch: ", selection: NSRange(location: 7, length: 0), url: "https://www.tella.tv/video/launch-demo-1a2b")
    #expect(MarkdownBlocks.linkEmbeds(in: p.edit.text).map(\.provider) == [.tella])
}

@Test func richEmbedAnswerDecodes() throws {
    let json = #"""
    {"url":"https://www.figma.com/design/AbCdEfGhIj1234567890?node-id=12-34","provider":"figma","providerName":"Figma","kind":"design",
     "title":"Checkout","subtitle":"Mobile app","image":"/api/embeds/images/abc","imageWidth":800,"imageHeight":600,"player":null,
     "status":"stale","error":{"code":"no_access","message":"Share it with them."},"fetchedAt":"2026-12-10T10:00:00.000Z","refreshes":2}
    """#
    let e = try JSONDecoder().decode(RichEmbed.self, from: Data(json.utf8))
    #expect(e.kind == .design && e.title == "Checkout" && e.image == "/api/embeds/images/abc")
    #expect(e.aspect == 600.0 / 800.0)
    #expect(e.status == "stale" && e.error?.code == "no_access" && e.refreshes == 2)
    #expect(e.hasSnapshot)
    let video = try JSONDecoder().decode(RichEmbed.self, from: Data(#"{"url":"u","provider":"loom","kind":"video","status":"error","error":{"code":"private","message":"m"},"fetchedAt":"x","refreshes":0}"#.utf8))
    #expect(!video.hasSnapshot && video.aspect == 9.0 / 16.0 && video.player == nil)
}

@Test func embedImagesAreAuthorizedLikeFiles() {
    let base = "http://127.0.0.1:9"
    #expect(SyncEngine.serverFilePath("/api/embeds/images/abc123", base: base) == "/api/embeds/images/abc123")
    #expect(SyncEngine.serverFilePath("http://127.0.0.1:9/api/embeds/images/abc123", base: base) == "/api/embeds/images/abc123")
    #expect(SyncEngine.serverFilePath("/api/files/f1", base: base) == "/api/files/f1")
    #expect(SyncEngine.serverFilePath("/api/other", base: base) == nil)
    #expect(SyncEngine.serverFilePath("https://evil.example/api/embeds/images/x", base: base) == nil, "the token goes only to this server")
}

@Test func embedLinksArePercentEncodedForTheServer() {
    #expect(SyncEngine.queryValue("https://www.figma.com/design/K/App?node-id=1-2&t=a+b") == "https%3A%2F%2Fwww.figma.com%2Fdesign%2FK%2FApp%3Fnode-id%3D1-2%26t%3Da%2Bb")
}
