import Foundation
import CoreGraphics

/// An offline renderer for the common part of Mermaid: flowcharts (`flowchart` / `graph` in any
/// direction, with rectangle, rounded, stadium, circle and diamond nodes, solid, dotted and thick
/// edges, with or without arrows and labels) and sequence diagrams (participants, actors,
/// solid and dashed messages, self messages, notes). It parses the source and lays it out as
/// boxes, lines and text, which the app draws. No network and no JavaScript.
public enum Mermaid {
    // MARK: Model

    public enum Shape: Equatable, Sendable { case rect, round, stadium, circle, diamond }

    public struct Node: Equatable, Sendable {
        public var id: String
        public var label: String
        public var shape: Shape
    }

    public struct Edge: Equatable, Sendable {
        public var from: String
        public var to: String
        public var label: String?
        public var dashed = false
        public var thick = false
        public var arrow = true
    }

    public enum Direction: String, Sendable { case down = "TD", up = "BT", right = "LR", left = "RL" }

    public struct Flowchart: Equatable, Sendable {
        public var direction: Direction = .down
        public var nodes: [Node] = []
        public var edges: [Edge] = []
    }

    public struct Message: Equatable, Sendable {
        public var from: String
        public var to: String
        public var text: String
        public var dashed: Bool
        public var arrow: Bool
        /// A note over one or two participants (`to` repeats `from` for one).
        public var isNote = false
    }

    public struct Sequence: Equatable, Sendable {
        public var participants: [(id: String, label: String)] = []
        public var messages: [Message] = []

        public static func == (a: Sequence, b: Sequence) -> Bool {
            a.participants.map(\.id) == b.participants.map(\.id) && a.participants.map(\.label) == b.participants.map(\.label) && a.messages == b.messages
        }
    }

    public enum Diagram: Equatable, Sendable {
        case flowchart(Flowchart)
        case sequence(Sequence)
        /// A diagram type this renderer does not draw; its first word.
        case unsupported(String)
    }

    // MARK: Diagram types

    /// Mermaid's diagram keywords and the short type name each one draws. The apps render every
    /// one of them with the Mermaid library bundled in the app (offline, `MermaidRenderer`); the
    /// layout below is the fallback for flowcharts and sequence diagrams while it loads.
    public static let types: [(keyword: String, type: String)] = [
        ("flowchart-elk", "flowchart"), ("flowchart", "flowchart"), ("graph", "flowchart"), ("sequenceDiagram", "sequence"),
        ("classDiagram-v2", "class"), ("classDiagram", "class"), ("stateDiagram-v2", "state"), ("stateDiagram", "state"),
        ("erDiagram", "er"), ("gantt", "gantt"), ("pie", "pie"), ("journey", "journey"), ("gitGraph", "git"),
        ("mindmap", "mindmap"), ("timeline", "timeline"), ("quadrantChart", "quadrant"), ("xychart-beta", "xychart"), ("xychart", "xychart"),
        ("sankey-beta", "sankey"), ("sankey", "sankey"), ("requirementDiagram", "requirement"), ("C4Context", "c4"), ("C4Container", "c4"),
        ("C4Component", "c4"), ("C4Dynamic", "c4"), ("C4Deployment", "c4"), ("block-beta", "block"), ("block", "block"),
        ("packet-beta", "packet"), ("packet", "packet"), ("kanban", "kanban"), ("architecture-beta", "architecture"),
        ("architecture", "architecture"), ("radar-beta", "radar"), ("treemap-beta", "treemap"), ("zenuml", "zenuml"),
    ]

    /// The diagram type a source declares, after any front matter (`---` … `---`), init
    /// directives (`%%{init: …}%%`) and comments, as Mermaid reads it; nil when it declares none.
    public static func diagramType(_ source: String) -> String? {
        var lines = source.components(separatedBy: .newlines).map { $0.trimmingCharacters(in: .whitespaces) }[...]
        if lines.first == "---", let end = lines.dropFirst().firstIndex(of: "---") { lines = lines[(end + 1)...] }
        guard let header = lines.first(where: { !$0.isEmpty && !$0.hasPrefix("%%") }) else { return nil }
        let word = String(header.prefix { !$0.isWhitespace && $0 != ":" && $0 != ";" })
        return types.first { $0.keyword.caseInsensitiveCompare(word) == .orderedSame }?.type
    }

    // MARK: Parsing

    public static func parse(_ source: String) -> Diagram {
        let lines = source.components(separatedBy: .newlines)
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .filter { !$0.isEmpty && !$0.hasPrefix("%%") }
        guard let header = lines.first else { return .unsupported("") }
        let words = header.split(separator: " ").map(String.init)
        switch words.first?.lowercased() {
        case "flowchart", "graph":
            var f = Flowchart()
            let dir = words.count > 1 ? words[1].uppercased() : "TD"
            f.direction = dir == "LR" ? .right : dir == "RL" ? .left : dir == "BT" ? .up : .down
            for line in lines.dropFirst() {
                for statement in line.split(separator: ";").map({ $0.trimmingCharacters(in: .whitespaces) }) where !statement.isEmpty {
                    parseFlowStatement(statement, into: &f)
                }
            }
            return .flowchart(f)
        case "sequencediagram":
            var s = Sequence()
            for line in lines.dropFirst() { parseSequenceLine(line, into: &s) }
            return .sequence(s)
        default:
            return .unsupported(words.first ?? "")
        }
    }

    private static let ignoredFlowWords: Set<String> = ["subgraph", "end", "classdef", "class", "style", "linkstyle", "click", "direction"]

    static func parseFlowStatement(_ st: String, into f: inout Flowchart) {
        let first = st.split(separator: " ").first.map { $0.lowercased() } ?? ""
        if ignoredFlowWords.contains(first) { return }
        let chars = Array(st)
        var i = 0
        func skipSpaces() { while i < chars.count, chars[i] == " " { i += 1 } }

        func node() -> [String] {
            var ids: [String] = []
            repeat {
                skipSpaces()
                if !ids.isEmpty { i += 1; skipSpaces() } // past "&"
                let start = i
                while i < chars.count, chars[i].isLetter || chars[i].isNumber || chars[i] == "_" || chars[i] == "." { i += 1 }
                guard i > start else { return ids }
                let id = String(chars[start..<i])
                var label: String?, shape = Shape.rect
                let openers: [(String, String, Shape)] = [("((", "))", .circle), ("([", "])", .stadium), ("[[", "]]", .rect), ("[(", ")]", .round),
                                                          ("[", "]", .rect), ("(", ")", .round), ("{", "}", .diamond), (">", "]", .rect)]
                for (open, close, s) in openers where String(chars[i...].prefix(open.count)) == open {
                    let bodyStart = i + open.count
                    var j = bodyStart
                    while j + close.count <= chars.count, String(chars[j..<(j + close.count)]) != close { j += 1 }
                    guard j + close.count <= chars.count else { break }
                    label = String(chars[bodyStart..<j]).trimmingCharacters(in: CharacterSet(charactersIn: "\" "))
                    shape = s
                    i = j + close.count
                    break
                }
                if let idx = f.nodes.firstIndex(where: { $0.id == id }) {
                    if let label { f.nodes[idx].label = label; f.nodes[idx].shape = shape }
                } else {
                    f.nodes.append(Node(id: id, label: label ?? id, shape: shape))
                }
                ids.append(id)
                skipSpaces()
            } while i < chars.count && chars[i] == "&"
            return ids
        }

        func edge() -> Edge? {
            skipSpaces()
            let rest = String(chars[i...])
            // "-- text -->", "-. text .->", "== text ==>"
            for (open, closes) in [("-- ", ["-->", "---"]), ("-. ", [".->", ".-"]), ("== ", ["==>", "==="])] where rest.hasPrefix(open) {
                for close in closes {
                    if let r = rest.range(of: close, range: rest.index(rest.startIndex, offsetBy: open.count)..<rest.endIndex) {
                        let text = String(rest[rest.index(rest.startIndex, offsetBy: open.count)..<r.lowerBound]).trimmingCharacters(in: .whitespaces)
                        i += rest.distance(from: rest.startIndex, to: r.upperBound)
                        return Edge(from: "", to: "", label: text, dashed: open == "-. ", thick: open == "== ", arrow: close.hasSuffix(">"))
                    }
                }
            }
            for token in ["-.->", "-.-", "==>", "===", "-->", "---", "--o", "--x"] where rest.hasPrefix(token) {
                i += token.count
                var e = Edge(from: "", to: "", label: nil, dashed: token.hasPrefix("-."), thick: token.hasPrefix("=="), arrow: token.hasSuffix(">"))
                skipSpaces()
                if i < chars.count, chars[i] == "|", let close = chars[(i + 1)...].firstIndex(of: "|") {
                    e.label = String(chars[(i + 1)..<close]).trimmingCharacters(in: CharacterSet(charactersIn: "\" "))
                    i = close + 1
                }
                return e
            }
            return nil
        }

        var left = node()
        while !left.isEmpty, let e = edge() {
            let right = node()
            guard !right.isEmpty else { break }
            for a in left { for b in right { var x = e; x.from = a; x.to = b; f.edges.append(x) } }
            left = right
        }
    }

    static func parseSequenceLine(_ line: String, into s: inout Sequence) {
        func declare(_ id: String, _ label: String? = nil) {
            if let i = s.participants.firstIndex(where: { $0.id == id }) {
                if let label { s.participants[i].label = label }
            } else {
                s.participants.append((id, label ?? id))
            }
        }
        let lower = line.lowercased()
        for word in ["participant ", "actor "] where lower.hasPrefix(word) {
            let rest = String(line.dropFirst(word.count))
            if let r = rest.range(of: " as ") {
                declare(String(rest[..<r.lowerBound]).trimmingCharacters(in: .whitespaces), String(rest[r.upperBound...]).trimmingCharacters(in: .whitespaces))
            } else {
                declare(rest.trimmingCharacters(in: .whitespaces))
            }
            return
        }
        if lower.hasPrefix("note ") {
            // "Note over A,B: text", "Note right of A: text"
            guard let colon = line.firstIndex(of: ":") else { return }
            let head = line[line.index(line.startIndex, offsetBy: 5)..<colon]
            let who = head.replacingOccurrences(of: "over ", with: "").replacingOccurrences(of: "right of ", with: "").replacingOccurrences(of: "left of ", with: "")
                .split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces) }
            guard let a = who.first else { return }
            declare(a)
            if who.count > 1 { declare(who[1]) }
            s.messages.append(Message(from: a, to: who.count > 1 ? who[1] : a, text: String(line[line.index(after: colon)...]).trimmingCharacters(in: .whitespaces),
                                      dashed: false, arrow: false, isNote: true))
            return
        }
        for token in ["-->>", "->>", "-->", "->", "--x", "-x", "--)", "-)"] {
            guard let r = line.range(of: token) else { continue }
            let from = String(line[..<r.lowerBound]).trimmingCharacters(in: .whitespaces)
            let rest = line[r.upperBound...]
            let colon = rest.firstIndex(of: ":")
            let to = String(rest[..<(colon ?? rest.endIndex)]).trimmingCharacters(in: CharacterSet(charactersIn: " +-"))
            let text = colon.map { String(rest[rest.index(after: $0)...]).trimmingCharacters(in: .whitespaces) } ?? ""
            guard !from.isEmpty, !to.isEmpty else { return }
            declare(from); declare(to)
            s.messages.append(Message(from: from, to: to, text: text, dashed: token.hasPrefix("--"), arrow: token != "->" && token != "-->"))
            return
        }
    }

    // MARK: Layout

    public struct Box: Equatable, Sendable {
        public var rect: CGRect
        public var shape: Shape
        public var label: String
        /// Notes and actor boxes draw with a tint.
        public var tinted = false
    }

    public struct Line: Equatable, Sendable {
        public var points: [CGPoint]
        public var dashed = false
        public var thick = false
        public var arrow = true
        public var label: String?
        public var labelAt: CGPoint = .zero
    }

    public struct Layout: Equatable, Sendable {
        public var size: CGSize
        public var boxes: [Box]
        public var lines: [Line]
        /// Set for a diagram type this renderer does not draw.
        public var unsupported: String?
    }

    /// Lays a diagram out; `measure` gives a label's text size.
    public static func layout(_ diagram: Diagram, measure: (String) -> CGSize) -> Layout {
        switch diagram {
        case .flowchart(let f): return layoutFlow(f, measure: measure)
        case .sequence(let s): return layoutSequence(s, measure: measure)
        case .unsupported(let kind): return Layout(size: CGSize(width: 320, height: 36), boxes: [], lines: [], unsupported: kind)
        }
    }

    /// Ranks for a flowchart: the longest path from a start, with edges that close a cycle ignored.
    static func ranks(_ f: Flowchart) -> [String: Int] {
        let ids = f.nodes.map(\.id)
        var state: [String: Int] = [:] // 1 visiting, 2 done
        var forward: [(String, String)] = []
        var out: [String: [String]] = [:]
        for e in f.edges { out[e.from, default: []].append(e.to) }
        func visit(_ v: String) {
            state[v] = 1
            for w in out[v] ?? [] {
                if state[w] == 1 { continue } // back edge
                forward.append((v, w))
                if state[w] == nil { visit(w) }
            }
            state[v] = 2
        }
        for v in ids where state[v] == nil { visit(v) }
        var rank: [String: Int] = Dictionary(uniqueKeysWithValues: ids.map { ($0, 0) })
        // Relax in passes (the graph is acyclic now, so this settles within the node count).
        for _ in 0..<max(1, ids.count) {
            var changed = false
            for (a, b) in forward where rank[b]! < rank[a]! + 1 { rank[b] = rank[a]! + 1; changed = true }
            if !changed { break }
        }
        return rank
    }

    static func layoutFlow(_ f: Flowchart, measure: (String) -> CGSize) -> Layout {
        guard !f.nodes.isEmpty else { return Layout(size: CGSize(width: 1, height: 1), boxes: [], lines: []) }
        let rank = ranks(f)
        let maxRank = rank.values.max() ?? 0
        var layers: [[String]] = Array(repeating: [], count: maxRank + 1)
        for n in f.nodes { layers[rank[n.id]!].append(n.id) }
        // Order each layer by the mean position of its parents (one sweep down).
        var position: [String: Double] = [:]
        for (li, layer) in layers.enumerated() {
            if li > 0 {
                layers[li] = layer.enumerated().sorted { a, b in
                    func bary(_ id: String) -> Double {
                        let parents = f.edges.filter { $0.to == id }.compactMap { position[$0.from] }
                        return parents.isEmpty ? Double.greatestFiniteMagnitude : parents.reduce(0, +) / Double(parents.count)
                    }
                    let x = bary(a.element), y = bary(b.element)
                    return x == y ? a.offset < b.offset : x < y
                }.map(\.element)
            }
            for (i, id) in layers[li].enumerated() { position[id] = Double(i) }
        }
        let byId = Dictionary(uniqueKeysWithValues: f.nodes.map { ($0.id, $0) })
        var sizes: [String: CGSize] = [:]
        for n in f.nodes {
            let t = measure(n.label)
            var s = CGSize(width: ceil(t.width) + 28, height: ceil(t.height) + 18)
            switch n.shape {
            case .diamond: s = CGSize(width: s.width * 1.35 + 8, height: s.height * 1.6)
            case .circle: let d = max(s.width, s.height); s = CGSize(width: d, height: d)
            case .stadium: s.width += 12
            default: break
            }
            sizes[n.id] = CGSize(width: max(s.width, 60), height: s.height)
        }
        let horizontal = f.direction == .right || f.direction == .left
        let labelled = f.edges.contains { $0.label?.isEmpty == false }
        let gapAcross: CGFloat = 28, gapAlong: CGFloat = labelled ? 64 : 44
        // "Along" is the flow direction; "across" is within a layer.
        func along(_ s: CGSize) -> CGFloat { horizontal ? s.width : s.height }
        func across(_ s: CGSize) -> CGFloat { horizontal ? s.height : s.width }
        let layerAlong = layers.map { $0.map { along(sizes[$0]!) }.max() ?? 0 }
        let layerAcross = layers.map { l in l.map { across(sizes[$0]!) }.reduce(0, +) + CGFloat(max(0, l.count - 1)) * gapAcross }
        let totalAcross = layerAcross.max() ?? 0
        var centers: [String: CGPoint] = [:]
        var a: CGFloat = 0
        for (li, layer) in layers.enumerated() {
            var c = (totalAcross - layerAcross[li]) / 2
            for id in layer {
                let s = sizes[id]!
                let mid = CGPoint(x: c + across(s) / 2, y: a + layerAlong[li] / 2)
                centers[id] = horizontal ? CGPoint(x: mid.y, y: mid.x) : mid
                c += across(s) + gapAcross
            }
            a += layerAlong[li] + gapAlong
        }
        let totalAlong = a - gapAlong
        let pad: CGFloat = 8
        var size = horizontal ? CGSize(width: totalAlong, height: totalAcross) : CGSize(width: totalAcross, height: totalAlong)
        // Mirror for bottom-to-top and right-to-left.
        for (id, p) in centers {
            var q = p
            if f.direction == .up { q.y = size.height - p.y }
            if f.direction == .left { q.x = size.width - p.x }
            centers[id] = CGPoint(x: q.x + pad, y: q.y + pad)
        }
        size = CGSize(width: size.width + pad * 2, height: size.height + pad * 2)
        let boxes = f.nodes.map { n -> Box in
            let s = sizes[n.id]!, c = centers[n.id]!
            return Box(rect: CGRect(x: c.x - s.width / 2, y: c.y - s.height / 2, width: s.width, height: s.height), shape: n.shape, label: n.label)
        }
        let rects = Dictionary(uniqueKeysWithValues: zip(f.nodes.map(\.id), boxes.map(\.rect)))
        let lines = f.edges.compactMap { e -> Line? in
            guard let r1 = rects[e.from], let r2 = rects[e.to] else { return nil }
            let p1 = clip(r1, toward: CGPoint(x: r2.midX, y: r2.midY), shape: byId[e.from]!.shape)
            let p2 = clip(r2, toward: CGPoint(x: r1.midX, y: r1.midY), shape: byId[e.to]!.shape)
            return Line(points: [p1, p2], dashed: e.dashed, thick: e.thick, arrow: e.arrow, label: e.label,
                        labelAt: CGPoint(x: (p1.x + p2.x) / 2, y: (p1.y + p2.y) / 2))
        }
        return Layout(size: size, boxes: boxes, lines: lines)
    }

    /// Where the line from a box's centre toward `p` leaves the box.
    static func clip(_ r: CGRect, toward p: CGPoint, shape: Shape) -> CGPoint {
        let c = CGPoint(x: r.midX, y: r.midY)
        let dx = p.x - c.x, dy = p.y - c.y
        guard dx != 0 || dy != 0 else { return c }
        let hw = r.width / 2, hh = r.height / 2
        let t: CGFloat
        if shape == .diamond {
            t = 1 / (abs(dx) / hw + abs(dy) / hh)
        } else if shape == .circle {
            t = hw / sqrt(dx * dx + dy * dy)
        } else {
            t = min(dx == 0 ? .greatestFiniteMagnitude : hw / abs(dx), dy == 0 ? .greatestFiniteMagnitude : hh / abs(dy))
        }
        return CGPoint(x: c.x + dx * t, y: c.y + dy * t)
    }

    static func layoutSequence(_ s: Sequence, measure: (String) -> CGSize) -> Layout {
        guard !s.participants.isEmpty else { return Layout(size: CGSize(width: 1, height: 1), boxes: [], lines: []) }
        let index = Dictionary(uniqueKeysWithValues: s.participants.enumerated().map { ($0.element.id, $0.offset) })
        let widths = s.participants.map { max(80, ceil(measure($0.label).width) + 28) }
        // Gaps between neighbours wide enough for the messages that cross them.
        var gaps = Array(repeating: CGFloat(48), count: max(0, s.participants.count - 1))
        for m in s.messages where !m.isNote {
            guard let a = index[m.from], let b = index[m.to], a != b else { continue }
            let lo = min(a, b), hi = max(a, b)
            let need = ceil(measure(m.text).width) + 24
            let have = (lo..<hi).reduce(CGFloat(0)) { $0 + gaps[$1] + (widths[$1] + widths[$1 + 1]) / 2 }
            if need > have { gaps[lo] += need - have }
        }
        var centers: [CGFloat] = []
        var x: CGFloat = 8
        for (i, w) in widths.enumerated() {
            centers.append(x + w / 2)
            x += w + (i < gaps.count ? gaps[i] : 0)
        }
        let width = x + 8
        let head: CGFloat = 34
        var boxes = s.participants.enumerated().map { i, p in
            Box(rect: CGRect(x: centers[i] - widths[i] / 2, y: 8, width: widths[i], height: head), shape: .rect, label: p.label, tinted: true)
        }
        var lines: [Line] = []
        var y: CGFloat = 8 + head + 28
        for m in s.messages {
            guard let a = index[m.from], let b = index[m.to] else { continue }
            if m.isNote {
                let lo = min(centers[a], centers[b]) - 40, hi = max(centers[a], centers[b]) + 40
                let t = measure(m.text)
                let w = max(hi - lo, ceil(t.width) + 20)
                boxes.append(Box(rect: CGRect(x: (lo + hi) / 2 - w / 2, y: y - 12, width: w, height: ceil(t.height) + 12), shape: .rect, label: m.text, tinted: true))
                y += ceil(t.height) + 24
                continue
            }
            if a == b {
                let x0 = centers[a]
                lines.append(Line(points: [CGPoint(x: x0, y: y), CGPoint(x: x0 + 36, y: y), CGPoint(x: x0 + 36, y: y + 18), CGPoint(x: x0, y: y + 18)],
                                  dashed: m.dashed, arrow: m.arrow, label: m.text, labelAt: CGPoint(x: x0 + 42 + measure(m.text).width / 2, y: y + 2)))
                y += 46
            } else {
                lines.append(Line(points: [CGPoint(x: centers[a], y: y), CGPoint(x: centers[b], y: y)], dashed: m.dashed, arrow: m.arrow,
                                  label: m.text, labelAt: CGPoint(x: (centers[a] + centers[b]) / 2, y: y - 10)))
                y += 38
            }
        }
        let bottom = y - 10
        // Lifelines first, so messages draw over them.
        let lifelines = centers.map { Line(points: [CGPoint(x: $0, y: 8 + head), CGPoint(x: $0, y: bottom)], dashed: true, arrow: false) }
        return Layout(size: CGSize(width: max(width, 120), height: bottom + 8), boxes: boxes, lines: lifelines + lines)
    }
}
