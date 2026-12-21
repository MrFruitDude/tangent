import Foundation

// The summary sidebar of a project view (VIEW-15): the listed projects broken down by lead,
// team or health, each row narrowing the list to its value with one click. Issue views break
// down by assignee, label or project (`Workspace.summary`, SavedViews.swift).

extension Workspace {
    public enum ProjectSummaryKind: String, CaseIterable, Sendable {
        case lead, team, health
        public var title: String {
            switch self {
            case .lead: "Leads"
            case .team: "Teams"
            case .health: "Health"
            }
        }
        public var field: ProjectCondition.Field {
            switch self {
            case .lead: .lead
            case .team: .team
            case .health: .health
            }
        }
    }

    /// The projects broken down by lead, team or health, most first ("No …" last). A project
    /// in several teams counts once in each.
    public func projectSummary(_ list: [Project], by kind: ProjectSummaryKind) -> [SummaryRow] {
        var counts: [String?: Int] = [:]
        for p in list {
            switch kind {
            case .lead: counts[p.leadId, default: 0] += 1
            case .health: counts[p.health?.rawValue, default: 0] += 1
            case .team:
                if p.teamIds.isEmpty { counts[nil, default: 0] += 1 }
                for t in Set(p.teamIds) { counts[t, default: 0] += 1 }
            }
        }
        let rows = counts.map { value, n -> SummaryRow in
            let title: String = switch kind {
            case .lead: value.flatMap { users[$0]?.name } ?? "No lead"
            case .team: value.flatMap { teams[$0]?.name } ?? "No team"
            case .health: value.flatMap(ProjectHealth.init(rawValue:))?.title ?? "No update"
            }
            return SummaryRow(value: value, title: title, count: n)
        }
        return rows.sorted { a, b in
            if (a.value == nil) != (b.value == nil) { return b.value == nil }
            if a.count != b.count { return a.count > b.count }
            return a.title.localizedCaseInsensitiveCompare(b.title) == .orderedAscending
        }
    }
}

extension ProjectFilter {
    /// The filter with one field narrowed to a single value (nil: "has none"), replacing any
    /// condition on that field: what a summary sidebar row does when clicked.
    public func narrowed(_ field: ProjectCondition.Field, to value: String?) -> ProjectFilter {
        var f = self
        f.conditions.removeAll { $0.field == field }
        f.conditions.append(ProjectCondition(field, .in, [value]))
        return f
    }
}
