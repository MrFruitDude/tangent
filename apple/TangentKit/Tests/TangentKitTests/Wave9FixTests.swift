import Foundation
import Testing
@testable import TangentKit

/// Fixes for the defects wave 9's verifiers found on the client.
@MainActor
struct Wave9FixTests {
    // MARK: Co-editing: the diff works in linear space

    /// A seeded generator, so a failure names its case.
    struct Rng { var s: UInt64; mutating func next(_ n: Int) -> Int { s = s &* 6364136223846793005 &+ 1442695040888963407; return Int((s >> 33) % UInt64(n)) } }

    /// Longest common subsequence length, for checking the diff is minimal.
    static func lcs(_ a: [Character], _ b: [Character]) -> Int {
        var prev = [Int](repeating: 0, count: b.count + 1)
        for x in a {
            var cur = [Int](repeating: 0, count: b.count + 1)
            for (j, y) in b.enumerated() { cur[j + 1] = x == y ? prev[j] + 1 : max(prev[j + 1], cur[j]) }
            prev = cur
        }
        return prev[b.count]
    }

    @Test func aLargeEditDiffsWithoutCopyingItsWorkingArrayPerStep() {
        // 3,800 characters with 600 scattered edits: the old diff kept a copy of its 15,000-slot
        // array for every step (600+ steps: about 10 million integers, 80 MB; a page ten times
        // longer needs a hundred times that).
        var r = Rng(s: 7)
        let alphabet = Array("abcdefghij klmnop\n")
        let a = (0..<3_800).map { _ in alphabet[r.next(alphabet.count)] }
        var b = a
        for _ in 0..<600 {
            let i = r.next(b.count)
            if r.next(2) == 0 { b.remove(at: i) } else { b.insert(alphabet[r.next(alphabet.count)], at: i) }
        }
        let (hunks, scratch) = TextMerge.diffMeasured(a, b)
        #expect(scratch < 500_000, "working memory stays near-linear: \(scratch) integers")
        // The hunks still turn a into b.
        var out: [Character] = []
        var pos = 0
        for h in hunks { out += a[pos..<h.a0]; out += b[h.b0..<h.b1]; pos = h.a1 }
        out += a[pos...]
        #expect(out == b)
        // Past about 2,000 differences the middle is one change, as on the server.
        var far = a
        for i in stride(from: 0, to: far.count, by: 1) where i % 2 == 0 { far[i] = "#" }
        let (fallback, _) = TextMerge.diffMeasured(a, far)
        #expect(fallback.count == 1, "over the server's trace budget: one replacement")
    }

    /// The diff before the fix (a copy of the row per step): the fixed one must pick the same
    /// changes, so the merge stays the server's.
    static func referenceDiff(_ a: [Character], _ b: [Character]) -> [TextMerge.Hunk] {
        var pre = 0
        while pre < a.count, pre < b.count, a[pre] == b[pre] { pre += 1 }
        var suf = 0
        while suf < a.count - pre, suf < b.count - pre, a[a.count - 1 - suf] == b[b.count - 1 - suf] { suf += 1 }
        let x = Array(a[pre..<(a.count - suf)]), y = Array(b[pre..<(b.count - suf)])
        let n = x.count, m = y.count
        if n == 0 && m == 0 { return [] }
        if n == 0 || m == 0 { return [.init(a0: pre, a1: pre + n, b0: pre, b1: pre + m)] }
        let off = n + m
        var v = [Int](repeating: 0, count: 2 * off + 2)
        var trace: [[Int]] = []
        var dmax = 0
        outer: for d in 0...off {
            trace.append(v)
            for k in stride(from: -d, through: d, by: 2) {
                let i = k + off
                var px = (k == -d || (k != d && v[i - 1] < v[i + 1])) ? v[i + 1] : v[i - 1] + 1
                var py = px - k
                while px < n, py < m, x[px] == y[py] { px += 1; py += 1 }
                v[i] = px
                if px >= n && py >= m { dmax = d; break outer }
            }
        }
        var equal: [(Int, Int, Int)] = []
        var px = n, py = m
        for d in stride(from: dmax, through: 0, by: -1) {
            let vd = trace[d], k = px - py, i = k + off
            let prevK = (k == -d || (k != d && vd[i - 1] < vd[i + 1])) ? k + 1 : k - 1
            let prevX = d == 0 ? 0 : vd[prevK + off]
            let startX = d == 0 ? 0 : (prevK == k + 1 ? prevX : prevX + 1)
            if px > startX { equal.append((startX, startX - k, px - startX)) }
            if d > 0 { px = prevX; py = prevX - prevK }
        }
        var out: [TextMerge.Hunk] = []
        var ax = 0, by = 0
        for (sx, sy, len) in equal.reversed() + [(n, m, 0)] {
            if sx > ax || sy > by { out.append(.init(a0: pre + ax, a1: pre + sx, b0: pre + by, b1: pre + sy)) }
            ax = sx + len; by = sy + len
        }
        return out
    }

    @Test func theBoundedDiffPicksTheSameChangesAsBefore() {
        var r = Rng(s: 42)
        let alphabet = Array("abc <>12")
        for seed in 0..<400 {
            let a = (0..<r.next(seed < 300 ? 40 : 400)).map { _ in alphabet[r.next(alphabet.count)] }
            var b = a
            for _ in 0..<r.next(seed < 300 ? 12 : 150) {
                if !b.isEmpty, r.next(2) == 0 { b.remove(at: r.next(b.count)) } else { b.insert(alphabet[r.next(alphabet.count)], at: r.next(b.count + 1)) }
            }
            let hunks = TextMerge.diff(a, b)
            #expect(hunks == Self.referenceDiff(a, b), "seed \(seed)")
            var out: [Character] = []
            var pos = 0, kept = 0
            for h in hunks { kept += h.a0 - pos; out += a[pos..<h.a0]; out += b[h.b0..<h.b1]; pos = h.a1 }
            kept += a.count - pos
            out += a[pos...]
            #expect(out == b, "seed \(seed)")
            if seed < 300 { #expect(kept == Self.lcs(a, b), "seed \(seed): minimal") }
        }
    }

    // MARK: Co-editing: every body write carries its base

    @Test func setDocumentBodyAlwaysSendsABaseRevision() throws {
        let ws = Workspace(store: try LocalStore.inMemory())
        ws.meId = "u1"
        ws.replaceAll(entities: [
            "users": [["id": "u1", "name": "Maya Chen", "role": "member", "active": true]],
            "documents": [["id": "d1", "title": "Spec", "body": "v1", "revision": 4, "creator_id": "u1", "location": "personal",
                           "created_at": "2026-01-01T00:00:00.000Z", "updated_at": "2026-01-01T00:00:00.000Z"]],
        ], seq: 10)
        // Nothing in flight: based on the replica's revision.
        ws.setDocumentBody("d1", "v2")
        #expect(ws.store.outbox().last?.data["base_revision"]?.int == 4)
        // The editor's save is still unanswered when an inline-comment quote (or automation)
        // writes the body: it builds on the same base, so the server merges instead of replacing.
        ws.setDocumentBody("d1", "v2 and a quote")
        let m = try #require(ws.store.outbox().last)
        #expect(m.data["body"]?.string == "v2 and a quote")
        #expect(m.data["base_revision"]?.int == 4, "a body write in flight must not turn the next one into a replace")
        // A co-editor's row arrives under my pending writes (revision 5): still based on 4, the
        // base of my writes in flight, which the server follows through my own submissions.
        ws.apply(ops: [Op(seq: 11, entity: "documents", id: "d1", kind: "upsert", data: [
            "id": "d1", "title": "Spec", "body": "Intro v1", "revision": 5, "creator_id": "u1", "location": "personal",
            "created_at": "2026-01-01T00:00:00.000Z", "updated_at": "2026-01-02T00:00:00.000Z"])])
        ws.setDocumentBody("d1", "v2 and a quote!")
        #expect(ws.store.outbox().last?.data["base_revision"]?.int == 4)
        // A pending restore has no base of its own: the write is based on the replica's revision.
        ws.store.clearOutbox()
        ws.restoreDocumentRevision("d1", DocumentRevision(revision: 2, at: "2026-01-01T00:00:00.000Z", actorId: "u1", actorKind: .person, body: "v0"))
        ws.setDocumentBody("d1", "v0 edited")
        #expect(ws.store.outbox().last?.data["base_revision"]?.int == ws.documents["d1"]?.revision)
    }

    // MARK: Co-editing: undo stays coherent when a co-editor's change arrives

    /// The text system's undo, as NSTextView keeps it: each step replaces a range of the text
    /// as it will be then with what was there, and checks it finds the text it put in.
    struct UndoStep { var range: NSRange; var restore: String; var expected: String }

    struct Page {
        var text = "" as NSString
        var undo: [UndoStep] = []
        var redo: [UndoStep] = []
        var guardian = CoEditUndoGuard()
        /// Steps that found other text than they put in: ⌘Z would corrupt the page.
        var corrupt = 0

        mutating func local(_ range: NSRange, _ new: String, isUndo: Bool = false, isRedo: Bool = false) {
            let old = text.substring(with: range)
            text = text.replacingCharacters(in: range, with: new) as NSString
            let step = UndoStep(range: NSRange(location: range.location, length: (new as NSString).length), restore: old, expected: new)
            if isUndo { redo.append(step) } else { undo.append(step); if !isRedo { redo = [] } }
            guardian.local(range, length: (new as NSString).length)
        }

        mutating func undoLast(_ fromRedo: Bool = false) {
            guard let step = fromRedo ? redo.popLast() : undo.popLast() else { return }
            guard NSMaxRange(step.range) <= text.length, text.substring(with: step.range) == step.expected else { corrupt += 1; return }
            local(step.range, step.restore, isUndo: !fromRedo, isRedo: fromRedo)
        }

        /// A co-editor's change; `guarded` false is the editor before the fix.
        mutating func remote(_ range: NSRange, _ new: String, guarded: Bool) {
            text = text.replacingCharacters(in: range, with: new) as NSString
            if guarded, guardian.remote(range, length: (new as NSString).length) { undo = []; redo = [] }
        }
    }

    static func runUndoFuzz(guarded: Bool, seeds: Int) -> (corrupt: Int, undosApplied: Int) {
        var corrupt = 0, applied = 0
        for seed in 0..<seeds {
            var r = Rng(s: UInt64(seed) &+ 99)
            var p = Page(text: "The plan. We ship on Friday. Notes follow here." as NSString)
            for _ in 0..<60 {
                let len = p.text.length
                let at = r.next(len + 1)
                let span = NSRange(location: at, length: min(r.next(4), len - at))
                switch r.next(6) {
                case 0, 1: p.local(span, ["x", "yy", "", "zzz"][r.next(4)])
                case 2: let before = p.undo.count; p.undoLast(); if p.undo.count < before { applied += 1 }
                case 3: p.undoLast(true)
                default: p.remote(span, ["<co>", "", "!"][r.next(3)], guarded: guarded)
                }
            }
            while !p.undo.isEmpty { let n = p.undo.count; p.undoLast(); if p.undo.count < n { applied += 1 } }
            corrupt += p.corrupt
        }
        return (corrupt, applied)
    }

    @Test func undoAfterACoEditorsChangeNeverCorruptsThePage() {
        let before = Self.runUndoFuzz(guarded: false, seeds: 200)
        #expect(before.corrupt > 0, "without the guard, ⌘Z after a co-editor's change hits the wrong text")
        let after = Self.runUndoFuzz(guarded: true, seeds: 200)
        #expect(after.corrupt == 0, "with the guard every undo step finds the text it put in")
        #expect(after.undosApplied > 100, "and undo still works most of the time: \(after.undosApplied)")
    }

    @Test func aCoEditorWritingBelowMyEditsKeepsMyUndo() {
        var g = CoEditUndoGuard()
        // I type "Hello" at 0 in "\n\nfooter".
        g.local(NSRange(location: 0, length: 0), length: 5)
        #expect(g.reach == 5)
        var clear = g.remote(NSRange(location: 7, length: 0), length: 3)
        #expect(!clear, "below my edits: undo stays")
        clear = g.remote(NSRange(location: 5, length: 0), length: 2)
        #expect(!clear, "right after them too")
        clear = g.remote(NSRange(location: 2, length: 1), length: 0)
        #expect(clear, "inside them: clear")
        #expect(g.reach == 0)
        // A deletion of mine reaches to where it happened, and later text moves with it.
        g.local(NSRange(location: 10, length: 4), length: 0)
        #expect(g.reach == 10)
        g.local(NSRange(location: 2, length: 0), length: 3)
        #expect(g.reach == 13)
        clear = g.remote(NSRange(location: 0, length: 0), length: 1)
        #expect(clear, "above my edits: clear")
    }

    @Test func aSpliceIsTheOneSpanThatDiffersAndMovesTheCaret() {
        let s = try! #require(TextSplice(from: "Plan: ship.", to: "Plan: ship Friday."))
        #expect(s.range == NSRange(location: 10, length: 0) && s.replacement == " Friday")
        #expect(s.map(NSRange(location: 3, length: 2)) == NSRange(location: 3, length: 2), "before the change: stays")
        #expect(s.map(NSRange(location: 11, length: 0)) == NSRange(location: 18, length: 0), "after it: moves")
        #expect(TextSplice(from: "same", to: "same") == nil)
        let emoji = try! #require(TextSplice(from: "a👋b", to: "a👋👋b"))
        #expect(emoji.range.location == 3 && emoji.length == 2, "UTF-16 offsets, like the text view")
    }

    // MARK: Agent chat: nothing of the previous account survives a switch

    @Test func agentChatStateResetsOnAccountSwitchAndDropsLateAnswers() {
        let chat = AgentChat(id: "c1", title: "Q3 plan", status: "working", createdAt: "", updatedAt: "", messages: nil, preview: "secret")
        var s = AgentChatState()
        s.open = true; s.maximized = true; s.showHistory = true
        s.chats = [chat]; s.chat = chat
        s.messages = [AgentMessage(id: 1, chatId: "c1", role: "user", content: "Summarize the layoffs doc")]
        s.draft = "and the salaries"; s.selection = "Confidential"; s.error = "x"; s.sending = true
        s.settings.personalGuidance = "Maya's guidance"; s.settingsLoaded = true; s.inlineError = "y"
        let before = s.epoch
        #expect(!s.isEmpty)
        s.resetForAccount()
        #expect(s.isEmpty, "transcript, chat list, draft, selection and settings are gone")
        #expect(s.chats.isEmpty && s.chat == nil && s.messages.isEmpty && s.draft.isEmpty && s.selection == nil)
        #expect(s.settings == AgentSettings() && !s.settingsLoaded && !s.open)
        #expect(s.epoch == before + 1)
        // The chat list the previous account asked for arrives after the switch: dropped.
        let late = s.apply(epoch: before) { $0.chats = [chat]; $0.messages = [AgentMessage(id: 2, chatId: "c1", role: "assistant", content: "…")] }
        #expect(!late && s.chats.isEmpty && s.messages.isEmpty)
        let now = s.apply(epoch: s.epoch) { $0.draft = "hello" }
        #expect(now && s.draft == "hello")
    }

    // MARK: The old per-Mac "desktop alerts" switch moves to the synced setting once

    func signedIn(seq: Int = 5) throws -> Workspace {
        let ws = Workspace(store: try LocalStore.inMemory())
        ws.meId = "u1"
        ws.replaceAll(entities: ["users": [["id": "u1", "name": "Maya Chen", "role": "member", "active": true]]], seq: seq)
        return ws
    }

    @Test func aMacThatHadDesktopAlertsOffKeepsThemOffAfterTheUpdate() throws {
        let suite = "tangent.tests.alerts.\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        defaults.set(false, forKey: LegacyDesktopAlerts.key)

        // Not signed in (or not synced yet): wait, keep the old switch.
        let early = try signedIn(seq: 0)
        #expect(!LegacyDesktopAlerts.migrate(defaults, into: early))
        #expect(defaults.object(forKey: LegacyDesktopAlerts.key) != nil)

        let ws = try signedIn()
        #expect(ws.notificationChannels.isEnabled(.desktop), "on by default")
        #expect(LegacyDesktopAlerts.migrate(defaults, into: ws))
        #expect(!ws.notificationChannels.isEnabled(.desktop), "off, as the old switch was")
        #expect(ws.store.outbox().last?.entity == UserPreference.entity, "saved to my synced settings")
        #expect(defaults.object(forKey: LegacyDesktopAlerts.key) == nil, "the old key is gone")
        // Once: turning desktop alerts back on in Settings is not undone on the next launch.
        ws.updateNotificationChannels { $0.setEnabled(.desktop, true) }
        #expect(!LegacyDesktopAlerts.migrate(defaults, into: ws))
        #expect(ws.notificationChannels.isEnabled(.desktop))
    }

    @Test func aMacThatHadDesktopAlertsOnChangesNothing() throws {
        let suite = "tangent.tests.alerts.\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        defaults.set(true, forKey: LegacyDesktopAlerts.key)
        let ws = try signedIn()
        ws.updateNotificationChannels { $0.setEnabled(.email, false) }
        let before = ws.store.outbox().count
        #expect(!LegacyDesktopAlerts.migrate(defaults, into: ws))
        #expect(ws.store.outbox().count == before && ws.notificationChannels.isEnabled(.desktop) && !ws.notificationChannels.isEnabled(.email))
        #expect(defaults.object(forKey: LegacyDesktopAlerts.key) == nil)
    }

    // MARK: Team intake: say why a switch didn't change

    @Test func intakeErrorsSayWhyInPlainWords() {
        let refused = Data(#"{"error":{"message":"your role cannot manage intake addresses in this workspace"}}"#.utf8)
        #expect(IntakeEmailError(status: 403, body: refused).message == "Only admins can change this")
        let bad = Data(#"{"error":{"message":"a workspace template needs `team_id`: the team its emailed issues go to"}}"#.utf8)
        #expect(IntakeEmailError(status: 400, body: bad).message == "A workspace template needs `team_id`: the team its emailed issues go to")
        #expect(IntakeEmailError(status: 404, body: Data(#"{"error":{"message":"no such team"}}"#.utf8)).message == "No such team")
        #expect(IntakeEmailError(status: 500, body: Data("oops".utf8)).message == "Couldn't change email intake (server error 500)")
        #expect(IntakeEmailError(status: 403, body: Data()).errorDescription == "Only admins can change this")
    }
}

