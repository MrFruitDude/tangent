import Foundation

/// Three-way text merge for live co-editing (DOC-07). The same algorithm as the server's
/// `doc_collab::merge3` (server/src/doc_collab.rs): a Myers diff of Unicode scalars against the
/// common base; changes to different places both apply; where both sides changed the same
/// characters, `ours` stays and the typing in `theirs` follows it, so nothing typed is lost or
/// doubled. The server's answer is authoritative; the apps use this to keep typing that has not
/// been sent yet when a co-editor's change arrives.
public enum TextMerge {
    /// A change from `a` to `b`: `a[a0..<a1]` became `b[b0..<b1]`.
    public struct Hunk: Equatable, Sendable {
        public var a0, a1, b0, b1: Int
        public init(a0: Int, a1: Int, b0: Int, b1: Int) { self.a0 = a0; self.a1 = a1; self.b0 = b0; self.b1 = b1 }
    }

    /// Past this much changed text (in either version, after trimming the common start and
    /// end) the middle is one replacement. The server's `MAX_SPAN`.
    static let maxSpan = 200_000
    /// Past this many frontier cells (the sum of 2d + 1 over the steps, about 2,000
    /// differences) the middle is one replacement. The server's `MAX_TRACE_CELLS`; counted the
    /// same way so both fall back in the same cases.
    static let maxTraceCells = 4_000_000
    /// Steps between saved rows of the forward search (see `diffMeasured`).
    static let checkpointEvery = 32

    /// The changes turning `a` into `b`, in order.
    public static func diff<T: Equatable>(_ a: [T], _ b: [T]) -> [Hunk] { diffMeasured(a, b).hunks }

    /// `diff`, plus the most integers its working arrays held at once (for the memory test).
    ///
    /// Myers' greedy search, as on the server, so both pick the same changes. The backtrack
    /// needs the search's row before every step; keeping a copy of the whole row per step grew
    /// with steps × text length. Instead only the live part of every 32nd row is kept, and each
    /// stretch of 32 rows is searched again when the backtrack reaches it: memory is linear in
    /// the text plus about D²/32 for D changes, for twice the search time. The limits
    /// (`maxSpan`, `maxTraceCells`) are the server's (server/src/doc_collab.rs).
    static func diffMeasured<T: Equatable>(_ a: [T], _ b: [T]) -> (hunks: [Hunk], scratch: Int) {
        var pre = 0
        while pre < a.count, pre < b.count, a[pre] == b[pre] { pre += 1 }
        var suf = 0
        while suf < a.count - pre, suf < b.count - pre, a[a.count - 1 - suf] == b[b.count - 1 - suf] { suf += 1 }
        let x = Array(a[pre..<(a.count - suf)]), y = Array(b[pre..<(b.count - suf)])
        let n = x.count, m = y.count
        if n == 0 && m == 0 { return ([], 0) }
        let whole = [Hunk(a0: pre, a1: pre + n, b0: pre, b1: pre + m)]
        if n == 0 || m == 0 || n > maxSpan || m > maxSpan { return (whole, 0) }
        let maxD = n + m
        let off = maxD
        let every = checkpointEvery
        var v = [Int](repeating: 0, count: 2 * maxD + 2)
        /// The part of the row step `d` can read: diagonals -d...d.
        func row(_ d: Int) -> [Int] { Array(v[(off - d)...(off + d)]) }
        /// One step of the search; true when it reaches the end.
        func step(_ d: Int) -> Bool {
            var k = -d
            while k <= d {
                let i = k + off
                var px = (k == -d || (k != d && v[i - 1] < v[i + 1])) ? v[i + 1] : v[i - 1] + 1
                var py = px - k
                while px < n, py < m, x[px] == y[py] { px += 1; py += 1 }
                v[i] = px
                if px >= n && py >= m { return true }
                k += 2
            }
            return false
        }
        var checkpoints: [[Int]] = []  // the row before step c, for c = 0, every, 2 × every, …
        var saved = 0, scratch = v.count
        var found: Int?
        var cells = 0
        for d in 0...maxD {
            cells += 2 * d + 1
            if cells > maxTraceCells { return (whole, scratch) }
            if d % every == 0 { checkpoints.append(row(d)); saved += 2 * d + 1; scratch = max(scratch, v.count + saved) }
            if step(d) { found = d; break }
        }
        guard let dmax = found else { return (whole, scratch) }
        // Backtrack from the end, one stretch of rows at a time.
        var equal: [(Int, Int, Int)] = []
        var px = n, py = m
        var segment: [[Int]] = []  // the rows before steps first..., searched again
        var first = Int.max
        for d in stride(from: dmax, through: 0, by: -1) {
            if d < first {
                first = (d / every) * every
                let c = checkpoints[first / every]
                for k in -first...first { v[k + off] = c[k + first] }
                if first == 0 { v[off + 1] = 0 }  // step 0 starts from diagonal 1, zero at the start
                segment = [c]
                var held = 2 * first + 1
                for s in first..<d { _ = step(s); segment.append(row(s + 1)); held += 2 * s + 3 }
                scratch = max(scratch, v.count + saved + held)
            }
            let vd = segment[d - first]
            func at(_ k: Int) -> Int { vd[k + d] }
            let k = px - py
            let prevK = (k == -d || (k != d && at(k - 1) < at(k + 1))) ? k + 1 : k - 1
            let prevX = d == 0 ? 0 : at(prevK)
            let prevY = prevX - prevK
            let startX = d == 0 ? 0 : (prevK == k + 1 ? prevX : prevX + 1)
            let startY = startX - k
            if px > startX { equal.append((startX, startY, px - startX)) }
            if d > 0 { px = prevX; py = prevY }
        }
        equal.reverse()
        var out: [Hunk] = []
        var ax = 0, by = 0
        for (sx, sy, len) in equal + [(n, m, 0)] {
            if sx > ax || sy > by { out.append(Hunk(a0: pre + ax, a1: pre + sx, b0: pre + by, b1: pre + sy)) }
            ax = sx + len
            by = sy + len
        }
        return (out, scratch)
    }

    static func collides(_ h: Hunk, _ s: Int, _ e: Int) -> Bool {
        switch (h.a0 == h.a1, s == e) {
        case (false, false): return h.a0 < e && s < h.a1
        case (true, false): return s < h.a0 && h.a0 < e
        case (false, true): return h.a0 < s && s < h.a1
        case (true, true): return h.a0 == s
        }
    }

    public static func merge<T: Equatable>(base: [T], ours: [T], theirs: [T]) -> [T] {
        let ho = diff(base, ours), ht = diff(base, theirs)
        var i = 0, j = 0, pos = 0
        var out: [T] = []
        out.reserveCapacity(max(ours.count, theirs.count))
        while i < ho.count || j < ht.count {
            let takeOurs: Bool
            if i < ho.count, j < ht.count { takeOurs = (ho[i].a0, ho[i].a1) <= (ht[j].a0, ht[j].a1) } else { takeOurs = i < ho.count }
            let oi = i, tj = j
            let first: Hunk
            if takeOurs { first = ho[i]; i += 1 } else { first = ht[j]; j += 1 }
            var s = first.a0, e = first.a1
            while true {
                var grew = false
                while i < ho.count, collides(ho[i], s, e) { s = min(s, ho[i].a0); e = max(e, ho[i].a1); i += 1; grew = true }
                while j < ht.count, collides(ht[j], s, e) { s = min(s, ht[j].a0); e = max(e, ht[j].a1); j += 1; grew = true }
                if !grew { break }
            }
            out.append(contentsOf: base[pos..<s])
            let go = Array(ho[oi..<i]), gt = Array(ht[tj..<j])
            func text(_ side: [Hunk], _ full: [T]) -> [T] {
                let f = side[0], l = side[side.count - 1]
                return Array(full[(f.b0 - (f.a0 - s))..<(l.b1 + (e - l.a1))])
            }
            switch (go.isEmpty, gt.isEmpty) {
            case (false, true): out.append(contentsOf: text(go, ours))
            case (true, false): out.append(contentsOf: text(gt, theirs))
            default:
                let o = text(go, ours), t = text(gt, theirs)
                out.append(contentsOf: o)
                if o != t { for h in gt { out.append(contentsOf: theirs[h.b0..<h.b1]) } }
            }
            pos = e
        }
        out.append(contentsOf: base[pos...])
        return out
    }

    /// Merges `ours` and `theirs`, two edits of `base`.
    public static func merge3(base: String, ours: String, theirs: String) -> String {
        if ours == base || ours == theirs { return theirs }
        if theirs == base { return ours }
        let r = merge(base: Array(base.unicodeScalars), ours: Array(ours.unicodeScalars), theirs: Array(theirs.unicodeScalars))
        var view = String.UnicodeScalarView()
        view.append(contentsOf: r)
        return String(view)
    }
}
