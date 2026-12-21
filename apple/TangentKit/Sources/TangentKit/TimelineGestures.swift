import Foundation
import CoreGraphics

// The project timeline's pointer decisions (PROJ-30, PROJ-45), kept out of the view so they can
// be tested: which drag a press on a bar starts, how clicks select milestones, and how a
// dependency line is routed between two bars. The view is `Shared/ProjectTimeline.swift`.

/// What a drag that starts on a project's bar does.
public enum TimelineHit: Equatable, Sendable {
    /// Started on the circle at the bar's end: draw a dependency link.
    case link
    /// Started on a milestone diamond: move that milestone (and the ones moving with it).
    case milestone(String)
    /// Started anywhere else on the bar: move the project's dates.
    case bar
    /// Outside the bar and its handles: no drag.
    case none
}

/// A bar's shape for hit-testing, in the bar's own coordinates (its top-left corner is 0,0).
public struct TimelineBarGeometry: Equatable, Sendable {
    public var width: Double
    public var height: Double
    /// Milestone diamonds by id, at their centre's x (they sit on the bar's middle line). A
    /// milestone may lie before the bar's start or after its end.
    public var milestones: [(id: String, x: Double)]
    /// Whether the bar offers the link circle at its end.
    public var linkHandle: Bool

    /// The link circle's centre is the bar's end on its middle line; the zone is a little larger
    /// than the 10-point circle so it is easy to grab.
    public static let handleRadius = 9.0
    /// A diamond is drawn 17 points wide.
    public static let diamondRadius = 8.5

    public init(width: Double, height: Double, milestones: [(id: String, x: Double)] = [], linkHandle: Bool = true) {
        (self.width, self.height, self.milestones, self.linkHandle) = (width, height, milestones, linkHandle)
    }

    public static func == (a: Self, b: Self) -> Bool {
        a.width == b.width && a.height == b.height && a.linkHandle == b.linkHandle
            && a.milestones.map(\.id) == b.milestones.map(\.id) && a.milestones.map(\.x) == b.milestones.map(\.x)
    }

    private static func distance(_ a: CGPoint, _ b: CGPoint) -> Double { Double(hypot(a.x - b.x, a.y - b.y)) }

    /// What a drag starting at `p` does. A diamond wins over the link circle when the two
    /// overlap (a milestone on the target date), the nearer one when both reach the point;
    /// the bar's body takes the rest of the bar.
    public func hit(_ p: CGPoint) -> TimelineHit {
        let mid = height / 2
        var best: (hit: TimelineHit, d: Double)?
        for m in milestones {
            let d = Self.distance(p, CGPoint(x: m.x, y: mid))
            if d <= Self.diamondRadius, d < (best?.d ?? .infinity) { best = (.milestone(m.id), d) }
        }
        if linkHandle {
            let d = Self.distance(p, CGPoint(x: width, y: mid))
            // A diamond keeps its whole shape; the circle only gets what is nearer to it.
            if d <= Self.handleRadius, d < (best?.d ?? .infinity) - 0.5 || best == nil { best = (.link, d) }
        }
        if let best { return best.hit }
        if p.x >= 0, p.x <= width, p.y >= 0, p.y <= height { return .bar }
        return .none
    }
}

/// Milestone selection on the timeline: ⇧- or ⌘-click adds or removes one; a plain click
/// leaves the selection alone (it opens the project).
public enum MilestoneSelection {
    public static func click(_ selection: Set<String>, _ id: String, extend: Bool) -> Set<String> {
        guard extend else { return selection }
        return selection.symmetricDifference([id])
    }

    /// The milestones a drag of `id` moves: every selected one when `id` is selected, every dated
    /// milestone of its project with ⇧ (`all`), else `id` alone.
    public static func dragSet(_ selection: Set<String>, _ id: String, all projectMilestones: [String], shift: Bool) -> [String] {
        if selection.contains(id) { return selection.sorted() }
        if shift { return projectMilestones }
        return [id]
    }

    /// The selection after milestones disappeared (deleted, or their project left the view).
    public static func pruned(_ selection: Set<String>, existing: Set<String>) -> Set<String> {
        selection.intersection(existing)
    }
}

/// A dependency line from the blocker's end to the blocked project's start.
public struct DependencyRoute: Equatable, Sendable {
    /// Corner points from start to end. Two points: a forward link, drawn as a smooth curve.
    /// More: an orthogonal path that goes around the bars (drawn with rounded corners).
    public var points: [CGPoint]
    public var start: CGPoint { points[0] }
    public var end: CGPoint { points[points.count - 1] }
    public var isCurve: Bool { points.count == 2 }

    /// How far the line leaves a bar's end, and comes in before a bar's start, before turning.
    public static let stub = 10.0

    /// The route from `blocker`'s end to `blocked`'s start. When the blocked bar starts well
    /// after the blocker ends, a curve joins them. Otherwise (a violated or tight dependency)
    /// the line leaves the blocker's end to the right, drops into the gap between the rows next
    /// to the blocked bar, runs left past the blocked bar's start, and comes in from the left,
    /// so it never crosses either bar.
    public static func route(from blocker: CGRect, to blocked: CGRect) -> DependencyRoute {
        let s = CGPoint(x: blocker.maxX, y: blocker.midY)
        let e = CGPoint(x: blocked.minX, y: blocked.midY)
        let stub = CGFloat(Self.stub)
        if e.x - s.x >= 2 * stub { return DependencyRoute(points: [s, e]) }
        // The gap next to the blocked bar, on the blocker's side; half the space between rows.
        let below = blocked.midY > blocker.midY
        let gap = max(4, (below ? blocked.minY - blocker.maxY : blocker.minY - blocked.maxY) / 2)
        let laneY = below ? blocked.minY - min(gap, 7) : blocked.maxY + min(gap, 7)
        let right = s.x + stub
        let left = e.x - stub
        return DependencyRoute(points: [
            s, CGPoint(x: right, y: s.y), CGPoint(x: right, y: laneY),
            CGPoint(x: left, y: laneY), CGPoint(x: left, y: e.y), e,
        ])
    }

    /// The segments of the route (for drawing and tests).
    public var segments: [(CGPoint, CGPoint)] {
        zip(points, points.dropFirst()).map { ($0, $1) }
    }

    /// Whether any straight segment passes through the inside of `rect` (touching its edge
    /// where the line begins or ends doesn't count).
    public func crosses(_ rect: CGRect) -> Bool {
        let inside = rect.insetBy(dx: 0.5, dy: 0.5)
        for (a, b) in segments {
            // Axis-aligned segments only (curves are only used when the bars don't overlap).
            let seg = CGRect(x: min(a.x, b.x), y: min(a.y, b.y), width: max(abs(a.x - b.x), 0.01), height: max(abs(a.y - b.y), 0.01))
            if seg.intersects(inside) { return true }
        }
        return false
    }
}

extension Workspace {
    /// Deletes milestones as one step that ⌘Z takes back: the milestones come back with the same
    /// ids, names, dates and order, and their issues return to them.
    public func deleteMilestones(_ ids: [String]) {
        let gone = ids.compactMap { milestones[$0] }
        guard !gone.isEmpty else { return }
        var inverse: [Mutation] = gone.map { m in
            var data: Row = ["project_id": .string(m.projectId), "name": .string(m.name), "sort_order": .number(m.sortOrder)]
            if let d = m.targetDate { data["target_date"] = .string(d) }
            if let d = m.description { data["description"] = .string(d) }
            return Mutation(entity: Milestone.entity, id: m.id, kind: "create", data: data)
        }
        let set = Set(gone.map(\.id))
        for issue in issues.values.sorted(by: { $0.id < $1.id }) {
            if let mid = issue.milestoneId, set.contains(mid) {
                inverse.append(Mutation(entity: Issue.entity, id: issue.id, kind: "update", data: ["milestone_id": .string(mid)]))
            }
        }
        // The server takes the issues out of the milestone (recorded, so the replica follows).
        submit(gone.map { Mutation(entity: Milestone.entity, id: $0.id, kind: "delete") })
        pushUndo(gone.count == 1 ? "Undo delete milestone" : "Undo delete of \(gone.count) milestones", inverse)
    }
}
