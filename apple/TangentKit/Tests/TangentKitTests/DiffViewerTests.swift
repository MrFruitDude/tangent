import Foundation
import Testing
@testable import TangentKit

// The diff viewer's model (wave 24 `diff-viewer`): parsing (REV-09), implementation-only line
// totals (REV-09), `.gitattributes` categories (REV-22), split rows (REV-17), token diffs
// (REV-19), themes (REV-25 / REV-26), previews and symlinks (REV-35), keys, symbols and the
// commit filter (REV-20, REV-37).

let sampleDiff = """
diff --git a/server/src/sync.rs b/server/src/sync.rs
index 3f2a1c0..8b9d4e2 100644
--- a/server/src/sync.rs
+++ b/server/src/sync.rs
@@ -41,7 +41,8 @@ impl Session {
     fn on_wake(&mut self) {
-        self.socket.close();
+        let since = self.replica.last_seq();
+        self.socket.resume(since);
     }

     fn reconnect(&mut self) {
-        self.socket.open(retry_delay);
+        self.socket.open(backoff_delay);
     }
diff --git a/server/tests/sync.rs b/server/tests/sync.rs
new file mode 100644
index 0000000..1111111
--- /dev/null
+++ b/server/tests/sync.rs
@@ -0,0 +1,3 @@
+#[test]
+fn resumes() {
+}
diff --git a/README.md b/README.md
index 2..3 100644
--- a/README.md
+++ b/README.md
@@ -1,2 +1,2 @@
-# Sync
+# Sync engine
 Resumes after sleep.
\\ No newline at end of file
diff --git a/docs/old.md b/docs/new.md
similarity index 100%
rename from docs/old.md
rename to docs/new.md
diff --git a/scripts/run.sh b/scripts/run.sh
old mode 100644
new mode 100755
diff --git a/assets/logo.png b/assets/logo.png
index 4444444..5555555 100644
Binary files a/assets/logo.png and b/assets/logo.png differ
diff --git a/latest b/latest
new file mode 120000
index 0000000..6666666
--- /dev/null
+++ b/latest
@@ -0,0 +1 @@
+releases/v2
\\ No newline at end of file
diff --git a/Cargo.lock b/Cargo.lock
index 7..8 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -10,1 +10,1 @@
-version = "1.0.0"
+version = "1.0.1"
diff --git a/old/gone.swift b/old/gone.swift
deleted file mode 100644
index 9999999..0000000
--- a/old/gone.swift
+++ /dev/null
@@ -1,2 +0,0 @@
-import Foundation
-let x = 1

"""

@Test func unifiedDiffsParseIntoFilesHunksAndLines() {
    let files = UnifiedDiff.parse(sampleDiff)
    #expect(files.map(\.path) == ["server/src/sync.rs", "server/tests/sync.rs", "README.md", "docs/new.md", "scripts/run.sh", "assets/logo.png", "latest", "Cargo.lock", "old/gone.swift"])
    let sync = files[0]
    #expect(sync.status == .modified)
    #expect(sync.hunks.count == 1)
    #expect(sync.hunks[0].section == "impl Session {")
    #expect((sync.additions, sync.deletions) == (3, 2))
    let lines = sync.hunks[0].lines
    #expect(lines[0].kind == .context && lines[0].oldLine == 41 && lines[0].newLine == 41)
    #expect(lines[1].kind == .removed && lines[1].oldLine == 42 && lines[1].newLine == nil && lines[1].text == "        self.socket.close();")
    #expect(lines[2].kind == .added && lines[2].newLine == 42)
    #expect(lines[5].kind == .context && lines[5].text.isEmpty, "a blank context line inside the hunk stays a line")
    #expect(lines.last?.newLine == 48)
    #expect(lines[2].anchor! == (42, "RIGHT") && lines[1].anchor! == (42, "LEFT"))

    #expect(files[1].status == .added && files[1].newMode == "100644" && files[1].additions == 3)
    #expect(files[2].hunks[0].lines.last?.noNewline == true)
    #expect(files[3].status == .renamed && files[3].oldPath == "docs/old.md" && files[3].similarity == 100 && files[3].hunks.isEmpty)
    #expect(files[4].modeChange! == ("100644", "100755"))
    #expect(files[5].isBinary && files[5].preview == .image)
    #expect(files[6].isSymlink && files[6].status == .added && files[6].symlinkTarget.new == "releases/v2" && files[6].preview == nil)
    #expect(files[8].status == .removed && files[8].deletions == 2 && files[8].path == "old/gone.swift")
    #expect(files[0].directory == "server/src/" && files[0].name == "sync.rs" && files[7].directory == "")
}

@Test func hunkCountsDecideWhereAHunkEnds() {
    // A removed line that starts with "-- " and an added "diff --git" inside a hunk stay content.
    let d = "diff --git a/a.sql b/a.sql\n--- a/a.sql\n+++ b/a.sql\n@@ -1,2 +1,2 @@\n--- old comment\n+diff --git x\n same\n"
    let f = UnifiedDiff.parse(d)
    #expect(f.count == 1)
    #expect(f[0].hunks[0].lines.map(\.kind) == [.removed, .added, .context])
    #expect(f[0].hunks[0].lines[0].text == "-- old comment")
    #expect(UnifiedDiff.parse("").isEmpty)
}

@Test func lineTotalsCountImplementationOnlyWithAFullCountMarker() {
    let files = UnifiedDiff.parse(sampleDiff)
    let s = DiffSummary(files: files, attributes: GitAttributes(nil))
    #expect(s.all == DiffTotals(files: 9, additions: 9, deletions: 6))
    // sync.rs (+3 −2), run.sh (mode), latest (+1, a symlink with no category) and gone.swift (−2);
    // the test, README, docs rename, image and lock file are left out.
    #expect(s.implementation == DiffTotals(files: 4, additions: 4, deletions: 4))
    #expect(s.showsMarker)
    #expect(s.fullCountText.contains("+9 −6"))
    // Only implementation changes: no marker.
    let only = DiffSummary(files: [files[0]], attributes: .standard)
    #expect(!only.showsMarker)
}

@Test func gitattributesTagFilesAndRepositoryLinesWin() {
    let attrs = GitAttributes("""
    # categories for review
    tests/** review-test
    docs/** review-documentation
    generated/** linguist-generated=true
    web/**/*.tsx review-test
    *.stories.tsx -review-test
    "assets/brand kit/*" review-assets
    Cargo.lock -review-generated review-implementation
    scripts/*.sh review-agent-guidance
    vendor/** linguist-generated
    vendor/keep.c linguist-generated=false
    """)
    #expect(attrs.categories(for: "tests/sync.rs").primary == .test)
    #expect(attrs.categories(for: "docs/guide.txt").primary == .documentation)
    #expect(attrs.categories(for: "generated/api.ts").primary == .generated)
    #expect(attrs.categories(for: "web/ui/Button.tsx").primary == .test)
    #expect(attrs.categories(for: "web/ui/Button.stories.tsx").isImplementation, "-review-test on a later line removes what an earlier line set")
    #expect(GitAttributes("*.stories.tsx -review-test\nweb/**/*.tsx review-test").categories(for: "web/ui/Button.stories.tsx").primary == .test, "later lines win")
    #expect(attrs.categories(for: "assets/brand kit/logo.txt").primary == .assets)
    #expect(attrs.categories(for: "Cargo.lock").isImplementation, "the repository overrides the built-in lock file rule")
    #expect(attrs.categories(for: "scripts/run.sh").primary == .agentGuidance)
    #expect(attrs.categories(for: "vendor/lib.c").primary == .generated)
    #expect(attrs.categories(for: "vendor/keep.c").isImplementation)
    #expect(attrs.value("review-test", for: "web/ui/Button.stories.tsx") == .unset)
    #expect(attrs.value("review-test", for: "src/main.rs") == .unspecified)
    // A slash anchors the pattern at the root; no slash matches a name at any depth.
    let anchored = GitAttributes("/build/out.js review-generated\nREADME review-documentation", defaults: false)
    #expect(anchored.categories(for: "build/out.js").primary == .generated)
    #expect(anchored.categories(for: "web/build/out.js").isImplementation)
    #expect(anchored.categories(for: "a/b/README").primary == .documentation)
}

@Test func builtInRulesCategorizeCommonFiles() {
    let s = GitAttributes.standard
    #expect(s.categories(for: "server/tests/pr_detail.rs").primary == .test)
    #expect(s.categories(for: "apple/TangentKit/Tests/TangentKitTests/DiffViewerTests.swift").primary == .test)
    #expect(s.categories(for: "web/src/button.test.tsx").primary == .test)
    #expect(s.categories(for: "docs/sync.md").primary == .documentation)
    #expect(s.categories(for: "AGENTS.md").primary == .agentGuidance)
    #expect(!s.categories(for: "CLAUDE.md").tags.contains(.documentation))
    #expect(s.categories(for: "apple/Shared/Resources/en.lproj/Localizable.strings").primary == .localization)
    #expect(s.categories(for: "package-lock.json").primary == .generated)
    #expect(s.categories(for: "assets/logo.png").primary == .assets)
    #expect(s.categories(for: "server/src/main.rs").isImplementation)
    #expect(FileCategory.allCases.map(\.attribute).contains("review-agent-guidance"))
}

@Test func splitRowsPairRemovedAndAddedRuns() {
    let h = UnifiedDiff.parse(sampleDiff)[0].hunks[0]
    let rows = DiffLayout.splitRows(h)
    #expect(rows.count == 8)
    #expect(rows[0].left?.oldLine == 41 && rows[0].right?.newLine == 41)
    #expect(rows[1].left?.kind == .removed && rows[1].right?.kind == .added)
    #expect(rows[2].left == nil && rows[2].right?.kind == .added, "the extra added line has a blank on the left")
    #expect(rows[6].left?.text.contains("retry_delay") == true && rows[6].right?.text.contains("backoff_delay") == true)
    // Split needs room: a narrow window shows unified whatever I prefer.
    #expect(DiffLayout.effective(.split, width: 1200) == .split)
    #expect(DiffLayout.effective(.split, width: 700) == .unified)
    #expect(DiffLayout.effective(.unified, width: 1600) == .unified)
}

@Test func structuralHighlightingMarksOnlyTheChangedTokens() {
    let file = UnifiedDiff.parse(sampleDiff)[0]
    let segs = TokenDiff.segments(file, structural: true)
    let lines = file.hunks[0].lines
    // `self.socket.open(retry_delay);` → `self.socket.open(backoff_delay);`: just the argument.
    let old = segs[lines[7].id]!, new = segs[lines[8].id]!
    #expect(old.filter(\.changed).map(\.text) == ["retry_delay"])
    #expect(new.filter(\.changed).map(\.text) == ["backoff_delay"])
    #expect(new.first { $0.text == "open" }?.kind == .function)
    #expect(new.first { $0.text == "self" }?.kind == .keyword)
    // A rewrite with little in common is left whole: nothing singled out.
    let close = segs[lines[1].id]!
    #expect(TokenDiff.pairs(file.hunks[0], language: .rust).count == 2)
    // Lines pair with their most similar counterpart, not just by position.
    let block = UnifiedDiff.parse("diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1,2 +1,3 @@\n-fn reconnect(delay: u64) {\n-    self.socket.open(retry_delay(n));\n+fn reconnect(delay: Duration) {\n+    self.backoff.reset();\n+    self.socket.open(backoff_delay(n, delay));\n")[0]
    let p = TokenDiff.pairs(block.hunks[0], language: .rust)
    #expect(p.map { "\($0.removed.oldLine!)-\($0.added.newLine!)" } == ["1-1", "2-3"], "the reset() line has no counterpart")
    #expect(close.allSatisfy { !$0.changed } || close.filter(\.changed).count < close.count)
    // Off: line-based only.
    let off = TokenDiff.segments(file, structural: false)
    #expect(off.values.allSatisfy { $0.allSatisfy { !$0.changed } })
    // Segments always give the line back.
    #expect(new.map(\.text).joined() == lines[8].text)
}

@Test func tokenDiffComparesTokenSequences() {
    let a = SyntaxLexer.tokens("let total = price * qty;", .swift)
    let b = SyntaxLexer.tokens("let total = price * quantity + tax;", .swift)
    let r = TokenDiff.compare(old: a, new: b)!
    #expect(zip(a, r.old).filter(\.1).map(\.0.text) == ["qty"])
    #expect(zip(b, r.new).filter(\.1).map(\.0.text) == ["quantity", " ", "+", " ", "tax"])
    #expect(TokenDiff.compare(old: SyntaxLexer.tokens("import os", .python), new: SyntaxLexer.tokens("x = compute(y, z) * 42", .python)) == nil, "unrelated lines")
}

@Test func lexerClassifiesCommonSyntax() {
    let t = SyntaxLexer.tokens("    // resume \"later\"", .rust)
    #expect(t.last?.kind == .comment)
    let s = SyntaxLexer.tokens("let name = \"a \\\"quoted\\\" b\" // done", .javascript)
    #expect(s.contains { $0.kind == .string && $0.text == "\"a \\\"quoted\\\" b\"" })
    #expect(s.last?.kind == .comment)
    let r = SyntaxLexer.tokens("#[derive(Debug)] pub struct Session<'a> { n: 0x1F }", .rust)
    #expect(r.first?.kind == .attribute)
    #expect(r.contains { $0.text == "Session" && $0.kind == .type })
    #expect(r.contains { $0.text == "0x1F" && $0.kind == .number })
    #expect(SyntaxLexer.tokens("SELECT id FROM users", .sql).filter { $0.kind == .keyword }.count == 2)
    #expect(CodeLanguage.of("a/b/View.swift") == .swift && CodeLanguage.of("x.tsx") == .javascript && CodeLanguage.of("Makefile") == .shell && CodeLanguage.of("LICENSE") == .plain)
}

@Test func themesHaveLightAndDarkVariantsAndAColorblindSafeOne() {
    for theme in CodeTheme.allCases {
        #expect(theme.colors(dark: false) != theme.colors(dark: true), "\(theme) differs per mode")
    }
    // Colour-blind safe: blue additions, orange removals; no red/green pair.
    for dark in [false, true] {
        let c = CodeTheme.colorblind.colors(dark: dark)
        let (addHue, addSat) = c.added.hueSaturation
        let (delHue, _) = c.removed.hueSaturation
        #expect((190...215).contains(addHue) && addSat > 0.5, "additions are blue: \(addHue)")
        #expect((25...45).contains(delHue), "removals are orange: \(delHue)")
    }
    let tangent = CodeTheme.tangent.colors(dark: false)
    #expect((140...170).contains(tangent.added.hueSaturation.0) && tangent.removed.hueSaturation.0 > 340 || tangent.removed.hueSaturation.0 < 10)
    #expect(!CodeTheme.tangent.hasBackground && CodeTheme.quartz.hasBackground)
    #expect(CodeTheme.colorblind.supportsDiagonalLines && !CodeTheme.ember.supportsDiagonalLines)
    #expect(CodeFontSize.allCases.map(\.points) == [11, 12, 13, 14])
    #expect(CodeLineSpacing.compact.lineHeight < CodeLineSpacing.relaxed.lineHeight)
}

@Test func codeThemePreferencesResolveFromSettings() {
    var row: Row = ["id": "s", "user_id": "u"]
    var p = CodeThemePrefs(UserSettings(row: row)!)
    #expect(p.light == .tangent && p.dark == .tangent && p.fontSize == .default && p.spacing == .default && !p.themeBackground && !p.diagonalLines)
    #expect(UserSettings(row: row)!.diffLayout == .unified && UserSettings(row: row)!.diffStructural)
    row["code_light_theme"] = "quartz"; row["code_dark_theme"] = "colorblind"; row["code_font_size"] = "larger"; row["code_line_spacing"] = "relaxed"
    row["code_theme_background"] = true; row["code_diagonal_lines"] = true; row["diff_layout"] = "split"; row["diff_structural"] = false
    let s = UserSettings(row: row)!
    p = CodeThemePrefs(s)
    #expect(p.theme(dark: false) == .quartz && p.theme(dark: true) == .colorblind && p.fontSize == .larger && p.spacing == .relaxed)
    #expect(p.usesBackground(dark: false) && p.usesBackground(dark: true))
    #expect(!p.showsDiagonalLines(dark: false) && p.showsDiagonalLines(dark: true), "quartz has no diagonal lines; colorblind does")
    #expect(s.diffLayout == .split && !s.diffStructural)
}

@Test func previewsAndKeysAndSymbols() {
    #expect(DiffPreviewKind.of("a/b/logo.PNG") == .image)
    #expect(DiffPreviewKind.of("fonts/Inter.ttf") == .font)
    #expect(DiffPreviewKind.of("README.md") == .markdown && DiffPreviewKind.markdown.hasTextDiff)
    #expect(DiffPreviewKind.of("spec.pdf") == .pdf)
    #expect(DiffPreviewKind.of("sounds/ping.wav") == .audio)
    #expect(DiffPreviewKind.of("Makefile") == nil && DiffPreviewKind.of("a.svg") == nil)

    #expect(DiffKeys.command(key: "b", command: true, shift: false, option: false, control: false) == .toggleLayout)
    #expect(DiffKeys.command(key: "b", command: false, shift: false, option: false, control: true) == .toggleLayout)
    #expect(DiffKeys.command(key: "p", command: true, shift: false, option: false, control: false) == .goToFile)
    #expect(DiffKeys.command(key: "E", command: true, shift: true, option: false, control: false) == .goToSymbol)
    #expect(DiffKeys.command(key: "e", command: true, shift: false, option: false, control: false) == nil)
    #expect(DiffKeys.command(key: "b", command: false, shift: false, option: false, control: false) == nil)
    #expect(DiffKeys.command(key: "g", command: true, shift: false, option: true, control: false) == .goToGuideSection)
    #expect(DiffKeys.command(key: "©", command: true, shift: false, option: true, control: false) == .goToGuideSection, "⌥G types ©")
    #expect(DiffKeys.command(key: "g", command: true, shift: false, option: false, control: false) == nil, "⌘G alone is not the guide jump")
    #expect(DiffKeys.command(key: "g", command: false, shift: false, option: true, control: false) == nil)

    let files = UnifiedDiff.parse(sampleDiff + """
    diff --git a/web/api.ts b/web/api.ts
    --- a/web/api.ts
    +++ b/web/api.ts
    @@ -1,1 +1,3 @@ export class Client {
    +export const fetchIssues = async (team: string) => {
    +};
     interface Options {}

    """)
    let syms = DiffSymbols.symbols(in: files)
    let names = syms.map(\.name)
    #expect(names.contains("on_wake") && names.contains("reconnect") && names.contains("resumes"))
    #expect(names.contains("Session"), "the hunk header's scope")
    #expect(names.contains("fetchIssues") && names.contains("Options") && names.contains("Client"))
    #expect(syms.first { $0.name == "reconnect" }?.line == 46)
    #expect(syms.first { $0.name == "on_wake" }?.kind == "function")
    #expect(DiffSymbols.declaration("impl Display for Session {")! == ("Session", "type"))
}

@Test func commitSelectionCoversAContinuousRun() {
    let c = ["a1", "b2", "c3", "d4"].map { PRCommit(sha: $0, short: $0, message: $0, body: nil, author: .init(login: "lee", name: nil), date: nil, parents: []) }
    var s = CommitSelection()
    #expect(s.isAll && s.range(in: c) == nil && s.title(in: c) == "All commits")
    s.toggle("b2", in: c)
    #expect(s.range(in: c)! == ("b2", "b2") && s.title(in: c) == "1 commit")
    s.toggle("d4", in: c)
    #expect(s.range(in: c)! == ("b2", "d4"))
    #expect(s.covered(in: c) == ["b2", "c3", "d4"], "picking around a commit includes it")
    s.toggle("a1", in: c)
    #expect(s.range(in: c) == nil && s.isAll, "every commit is the whole pull request")
    s = CommitSelection(picked: ["c3"])
    s.toggle("c3", in: c)
    #expect(s.isAll)
}

@Test func changesDecode() throws {
    let json = """
    {"repo":"tangent-dev/tangent","number":40,"base_sha":"000","head_sha":"ccc","additions":3,"deletions":1,"changed_files":2,
     "commits":[{"sha":"aaa","short":"aaa","message":"Sync","body":"","author":{"login":"lee","name":"Lee"},"date":"2026-12-08T10:00:00Z","parents":["000"]}],
     "range":{"from":"bbb","to":"ccc","base":"aaa"},"diff":"diff --git a/x b/x\\n","truncated":false,"gitattributes":null}
    """
    let c = try PRChanges.decode(Data(json.utf8))
    #expect(c.commits.first?.author.login == "lee")
    #expect(c.range?.base == "aaa" && c.afterSha == "ccc" && c.beforeSha == "aaa")
    #expect(c.gitattributes == nil)
}

// MARK: - Wave 24 fixes

@Test func previewPathsAreStrictlyEncoded() {
    let ref = PRRef(repo: "tangent-dev/tangent", number: 40, host: "ghe.example.com")
    let path = PRChangesAPI.blobPath(ref, path: "lib/c++/a+b & c.png", sha: "cccc")
    #expect(path.hasSuffix("/blob?path=lib%2Fc%2B%2B%2Fa%2Bb%20%26%20c.png&ref=cccc&host=ghe.example.com"), "\(path)")
    #expect(!path.split(separator: "?")[1].contains("+"), "a bare + reads as a space on the server")
    #expect(PRChangesAPI.query([("path", "é=ü")]) == "path=%C3%A9%3D%C3%BC")
}

@Test func symbolsSkipCommentsAndCommentBlocks() {
    let files = UnifiedDiff.parse("""
    diff --git a/src/a.rs b/src/a.rs
    --- a/src/a.rs
    +++ b/src/a.rs
    @@ -1,2 +1,8 @@
    +// fn commented_out() {}
    +/* struct Hidden {
    +   fn inside_block() */ fn after_block() {
    +    * class Star
    +let s = "x"; // impl Display for Ghost {
    +/// fn doc_example() -> u8
     fn real() {}
    -/*
    +fn added_while_old_side_opens_a_comment() {}
    diff --git a/tool.py b/tool.py
    --- a/tool.py
    +++ b/tool.py
    @@ -1,1 +1,6 @@
    +# def hashed(): pass
    +\"\"\"
    +def in_docstring(): pass
    +\"\"\"
    +def kept(): pass
     x = 1
    diff --git a/lib/a.rb b/lib/a.rb
    --- a/lib/a.rb
    +++ b/lib/a.rb
    @@ -1,1 +1,5 @@
    +=begin
    +def in_begin_block
    +=end
    +def kept_ruby
     end

    """)
    let names = Set(DiffSymbols.symbols(in: files).map(\.name))
    #expect(names.isSuperset(of: ["after_block", "real", "added_while_old_side_opens_a_comment", "kept", "kept_ruby"]), "\(names.sorted())")
    for hidden in ["commented_out", "Hidden", "inside_block", "Star", "Ghost", "doc_example", "hashed", "in_docstring", "in_begin_block"] {
        #expect(!names.contains(hidden), "\(hidden) is in a comment")
    }
}

/// Wave 24 fix (REV-17): in split view each half of a changed row has its own threads, comment
/// box and scroll target; an unchanged line (both halves) has them once, on the right.
@Test func splitRowsGiveEachChangedHalfItsThreadsAndScrollTarget() {
    let file = UnifiedDiff.parse(sampleDiff)[0]
    let rows = DiffLayout.splitRows(file.hunks[0])
    let changed = rows.first { $0.left?.kind == .removed && $0.right?.kind == .added }!
    let lines = changed.threadLines
    #expect(lines.map(\.half) == [.left, .right])
    #expect(lines[0].line.anchor!.side == "LEFT" && lines[1].line.anchor!.side == "RIGHT", "a removed line's threads are LEFT-side")
    #expect(changed.scrollId(.left, path: file.path) == "line:\(file.path):\(changed.left!.id)")
    #expect(changed.scrollId(.right, path: file.path) == "line:\(file.path):\(changed.right!.id)", "an added line's symbol jump lands on the right")

    let context = rows.first { $0.left?.kind == .context }!
    #expect(context.threadLines.map(\.half) == [.right], "one line, one set of threads")
    #expect(context.scrollId(.right, path: file.path) == "line:\(file.path):\(context.right!.id)")
    #expect(context.scrollId(.left, path: file.path) != context.scrollId(.right, path: file.path), "no two views share an id")

    let onlyAdded = rows.first { $0.left == nil && $0.right?.kind == .added }!
    #expect(onlyAdded.threadLines.map(\.half) == [.right])
    #expect(onlyAdded.scrollId(.right, path: file.path).hasPrefix("line:"))
    // Every added line a symbol can point at has a split scroll target.
    let targets = Set(rows.flatMap { [$0.scrollId(.left, path: file.path), $0.scrollId(.right, path: file.path)] })
    for l in file.hunks[0].lines { #expect(targets.contains("line:\(file.path):\(l.id)"), "line \(l.id)") }
}

/// Wave 24 fix: changing the layout never erases the "too large" notice.
@Test func layoutNoticesLeaveTheTruncationNoticeAlone() {
    var n = DiffNotices()
    n.loaded(truncated: true)
    #expect(n.text == DiffNotices.tooLarge)
    let unified = n.layoutPicked(.unified, width: 1400)
    #expect(unified)
    #expect(n.text == DiffNotices.tooLarge, "switching layout keeps the notice")
    let narrow = n.layoutPicked(.split, width: 700)
    #expect(!narrow)
    #expect(n.text == "\(DiffNotices.tooLarge) \(DiffNotices.needsWidth)")
    let wide = n.layoutPicked(.split, width: 1400)
    #expect(wide)
    #expect(n.text == DiffNotices.tooLarge, "only the layout's own notice goes")
    n.loaded(truncated: false)
    #expect(n.text == nil)
}
