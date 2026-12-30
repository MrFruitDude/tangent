import Foundation
import Testing
@testable import TangentKit

@Suite struct GitHubMarkdownTests {
    /// The parts of a description that used to show as raw text.
    @Test func readsAWholeDescription() {
        let b = GitHubMarkdown.parse("""
        ## What and why

        The list was slow. It now
        loads once.

        | Part | Before | After |
        |---|---:|:---:|
        | Open | 4.2 s | **0.4 s** |
        | a \\| b | 1 |

        ```mermaid
        xychart-beta
          x-axis [a, b]
        ```

        - one
          - nested
        - [x] done
        - [ ] open

        1. first
        2. second
           still second

        ---
        > quoted
        > more
        """)
        #expect(b[0] == .heading(2, "What and why"))
        #expect(b[1] == .paragraph("The list was slow. It now\nloads once."))
        guard case .table(let t) = b[2] else { Issue.record("no table"); return }
        #expect(t.head.map(\.text) == ["Part", "Before", "After"])
        #expect(t.align == [.leading, .trailing, .center])
        #expect(t.rows.map { $0.map(\.text) } == [["Open", "4.2 s", "**0.4 s**"], ["a | b", "1", ""]])
        #expect(b[3] == .code(language: "mermaid", text: "xychart-beta\n  x-axis [a, b]"))
        #expect(b[4] == .list(ordered: false, start: 1, items: [
            GitHubListItem(checked: nil, blocks: [.paragraph("one"), .list(ordered: false, start: 1, items: [GitHubListItem(checked: nil, blocks: [.paragraph("nested")])])]),
            GitHubListItem(checked: true, blocks: [.paragraph("done")]),
            GitHubListItem(checked: false, blocks: [.paragraph("open")]),
        ]))
        #expect(b[5] == .list(ordered: true, start: 1, items: [
            GitHubListItem(checked: nil, blocks: [.paragraph("first")]), GitHubListItem(checked: nil, blocks: [.paragraph("second\nstill second")]),
        ]))
        #expect(b[6] == .rule)
        #expect(b[7] == .quote([.paragraph("quoted\nmore")]))
        #expect(b.count == 8)
    }

    @Test func detailsKeepTheirBlocksAndCodeThatShowsTheirTag() {
        let b = GitHubMarkdown.parse("""
        <details open>
        <summary><b>How it was tested</b></summary>

        ```html
        </details>
        ```

        <details><summary>Inner</summary>

        text
        </details>
        </details>
        after
        """)
        #expect(b == [
            .details(summary: "**How it was tested**", open: true, [.code(language: "html", text: "</details>"), .details(summary: "Inner", open: false, [.paragraph("text")])]),
            .paragraph("after"),
        ])
    }

    @Test func imagesAndUploads() {
        let up = "https://github.com/user-attachments/assets/0f3a-11"
        #expect(GitHubMarkdown.parse("Before\n\n<p align=\"center\"><img width=\"420\" alt=\"The list\" src=\"\(up)\" /></p>\n\n\(up)") == [
            .paragraph("Before"),
            .media([GitHubMedia(kind: .upload, url: up, label: "The list", width: 420)]),
            .media([GitHubMedia(kind: .upload, url: up)]),
        ])
        #expect(GitHubMarkdown.parse("[![CI](https://x.dev/ci.png \"t\")](https://x.dev/runs) ![b](https://x.dev/b.png)") == [
            .media([GitHubMedia(kind: .image, url: "https://x.dev/ci.png", label: "CI", link: "https://x.dev/runs"), GitHubMedia(kind: .image, url: "https://x.dev/b.png", label: "b")]),
        ])
        guard case .table(let t)? = GitHubMarkdown.parse("| Before | After |\n|---|---|\n| ![](\(up)) | <img src='https://x.dev/a.gif'> |").first else { Issue.record("no table"); return }
        #expect(t.showsMedia && t.rows[0].map(\.media.count) == [1, 1])
        guard case .table(let h)? = GitHubMarkdown.parse("<table>\n<tr><th>Light</th><th>Dark</th></tr>\n<tr><td><img src=\"\(up)\"></td><td>none</td></tr>\n</table>").first else { Issue.record("no table"); return }
        #expect(h.head.map(\.text) == ["Light", "Dark"] && h.rows[0][0].media.count == 1 && h.rows[0][1].text == "none")
    }

    /// A private upload is read through the server; other addresses are not sent there.
    @Test func uploadsLoadThroughTheServer() {
        let ref = PRRef(repo: "acme/app", number: 7)
        #expect(GitHubMedia(kind: .upload, url: "https://github.com/user-attachments/assets/a1").source(for: ref) == "/api/github/pr/acme/app/7/media?url=https%3A%2F%2Fgithub.com%2Fuser-attachments%2Fassets%2Fa1")
        #expect(GitHubMedia(kind: .image, url: "https://x.dev/a.png").source(for: ref) == "https://x.dev/a.png")
        #expect(SyncEngine.serverFilePath("/api/github/pr/acme/app/7/media?url=x", base: "http://s") != nil)
        #expect(SyncEngine.serverFilePath("/api/github/pr/acme/app/7", base: "http://s") == nil)
    }

    @Test func commentsAlertsAndLeftovers() {
        #expect(GitHubMarkdown.parse("a\n<!-- x\ny -->\nb") == [.paragraph("a\nb")])
        #expect(GitHubMarkdown.parse("`<!-- kept -->`") == [.paragraph("`<!-- kept -->`")])
        #expect(GitHubMarkdown.parse("> [!WARNING]\n> Careful") == [.alert("warning", [.paragraph("Careful")])])
        #expect(GitHubMarkdown.parse("Press <kbd>⌘K</kbd> and `a<b>c`<br>next") == [.paragraph("Press `⌘K` and `a<b>c`\nnext")])
        #expect(GitHubMarkdown.parse("Released in\n2026. It works") == [.paragraph("Released in\n2026. It works")])
        #expect(GitHubMarkdown.parse("```\nnever closed") == [.code(language: "", text: "never closed")])
        #expect(GitHubMarkdown.parse("Title\n===\nText\n---") == [.heading(1, "Title"), .heading(2, "Text")])
        #expect(GitHubMarkdown.parse("a\n# b #\nc") == [.paragraph("a"), .heading(1, "b"), .paragraph("c")])
    }

    /// Deep nesting ends as text instead of running out of stack.
    @Test func hostileNesting() {
        _ = GitHubMarkdown.parse(String(repeating: ">", count: 5000) + " x")
        _ = GitHubMarkdown.parse((0..<300).map { String(repeating: "  ", count: $0) + "- x" }.joined(separator: "\n"))
        _ = GitHubMarkdown.parse(String(repeating: "<details>\n", count: 300))
    }

    @Test func aPreviewIsWordsAlone() {
        #expect(GitHubInline.plain("**Fix before merge:** No other\n\n- test runs `resolve`\n![x](https://x.dev/a.png) [here](https://x.dev)") == "Fix before merge: No other test runs resolve here")
    }

    @Test func linksWhatGitHubLinks() {
        let ref = PRRef(repo: "acme/app", number: 7)
        func l(_ s: String) -> String { GitHubInline.linked(s, ref: ref) }
        #expect(l("Fixes #12, see other/repo#3.") == "Fixes [#12](https://github.com/acme/app/issues/12), see [other/repo#3](https://github.com/other/repo/issues/3).")
        #expect(l("by @lee-k :rocket: a@b.com") == "by [@lee-k](https://github.com/lee-k) 🚀 a@b.com")
        #expect(l("(https://github.com/acme/app/pull/9).") == "([#9](https://github.com/acme/app/pull/9)).")
        #expect(l("https://x.dev/a_b") == "[https://x.dev/a\\_b](https://x.dev/a_b)")
        #expect(l("`#12` [#4](https://x.dev/#5) &#39; a#1 12:30:45") == "`#12` [#4](https://x.dev/#5) &#39; a#1 12:30:45")
    }
}
