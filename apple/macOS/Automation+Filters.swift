#if DEBUG
import Foundation
import TangentKit

/// Filter v2 and display-option verbs. Each calls the same `AppModel` action the UI control
/// calls (FilterBuilder.swift, ViewOptions.swift), so a capture shows what a click does.
///
///     filter-builder open|close         the advanced builder popover
///     filter-add <path> <field> <option>  add a condition in a group (path: root, 0, 0.1 …)
///     filter-group <path> all|any         add a nested group inside that group
///     filter-match <path> all|any         a group's AND / OR
///     filter-op <path>/<i> <op>           condition i's operator (in, notIn, includesAll, before, after, on, empty, notEmpty)
///     filter-value <path>/<i> <option>    toggle one value of condition i
///     filter-date <path>/<i> <value>      today | yesterday | -P1W | 2026-12-01
///     filter-remove <path>/<i>            remove condition i;  filter-remove-group <path>
///     filter-replace <field> <option>     what ⌥-click on an option does
///     filter-type <text>                  type into the open filter menu (value search)
///     filter-quick <text>                 Return in the filter menu: apply the first value found
///     filter-json                         the current filter as stored
///     display-reverse on|off   display-nest on|off   display-fields <a,b,…>
///     group-move <section title>|<index>  group-shift <section title>|up|down  group-reset
///     group-drop <section title>|<target title or end>  what dropping a dragged list header above
///                                         another header (or below the last row) does
///     issue-link <KEY-n> <url>            add a link (or a pull request for …/pull/… URLs)
///     rows                                list rows with nesting depth: "TNG-3 >TNG-5 >>TNG-9 …"
extension Automation {
    func filtersVerb(_ command: String, _ arg: String) async -> String? {
        let reply: String
        switch command {
        case "filter-builder":
            app.filterPanelOpen = false
            app.filterBuilderOpen = arg != "close"
            reply = "ok"
        case "filter-add":
            let p = arg.split(separator: " ", maxSplits: 2).map(String.init)
            guard p.count == 3, let path = Self.path(p[0]), let field = FilterCondition.Field(rawValue: p[1]) else {
                return "error usage: filter-add <path> <field> <option>"
            }
            guard let o = app.filterOptions(field).first(where: { $0.title.lowercased() == p[2].lowercased() }) else { return "error no option '\(p[2])'" }
            guard app.viewFilter.group(at: path) != nil else { return "error no group at \(p[0])" }
            app.addFilterCondition(path, o.preset ?? FilterCondition(field, .in, [o.value]))
            reply = "ok"
        case "filter-group", "filter-match":
            let p = arg.split(separator: " ").map(String.init)
            guard let path = p.first.flatMap(Self.path), app.viewFilter.group(at: path) != nil else {
                return "error usage: \(command) <path> all|any"
            }
            let m = ViewFilter.Match(rawValue: p.count > 1 ? p[1] : "any") ?? .any
            if command == "filter-group" { app.addFilterGroup(path, match: m) } else { app.setFilterMatch(path, m) }
            reply = "ok"
        case "filter-op", "filter-value", "filter-date", "filter-remove":
            let p = arg.split(separator: " ", maxSplits: 1).map(String.init)
            guard let (path, i) = p.first.flatMap(Self.condition), let g = app.viewFilter.group(at: path), g.conditions.indices.contains(i) else {
                return "error no condition '\(p.first ?? "")'"
            }
            let c = g.conditions[i]
            let rest = p.count > 1 ? p[1] : ""
            switch command {
            case "filter-op":
                guard let op = FilterCondition.Op(rawValue: rest), ViewFilter.ops(for: c.field).contains(op) else { return "error op not offered for \(c.field.rawValue)" }
                app.setFilterOp(path, i, op)
            case "filter-value":
                guard let o = app.filterOptions(c.field).first(where: { $0.preset == nil && $0.title.lowercased() == rest.lowercased() }) else { return "error no option '\(rest)'" }
                app.toggleConditionValue(path, i, o.value)
            case "filter-date": app.setConditionDate(path, i, rest)
            default: app.removeFilterCondition(path, i)
            }
            reply = "ok"
        case "filter-remove-group":
            guard let path = Self.path(arg), !path.isEmpty else { return "error usage: filter-remove-group <path>" }
            app.removeFilterGroup(path); reply = "ok"
        case "filter-replace":
            let p = arg.split(separator: " ", maxSplits: 1).map(String.init)
            guard p.count == 2, let field = FilterCondition.Field(rawValue: p[0]),
                  let o = app.filterOptions(field).first(where: { $0.title.lowercased() == p[1].lowercased() }) else { return "error usage: filter-replace <field> <option>" }
            app.pickFilterOption(field, o, replacing: true); reply = "ok"
        case "filter-type":
            app.filterPanelOpen = true
            app.filterQuery = arg
            try? await Task.sleep(for: .milliseconds(150))
            return app.quickFilterResults(arg).prefix(8).map { "\($0.field.title) › \($0.option.title)" }.joined(separator: " | ")
        case "filter-quick":
            guard let r = app.quickFilterResults(arg).first else { return "error nothing matches '\(arg)'" }
            app.pickFilterOption(r.field, r.option, replacing: false)
            reply = "ok \(r.field.title) › \(r.option.title)"
        case "filter-json":
            return ViewJSON.encode(app.viewFilter)
        case "display-reverse": app.display.reverse = arg != "off"; reply = "ok"
        case "display-nest": app.display.nestSubIssues = arg != "off"; reply = "ok"
        case "display-fields":
            app.display.fields = arg.split(separator: ",").compactMap { DisplayField(rawValue: String($0)) }; reply = "ok"
        case "group-move":
            guard let bar = arg.range(of: "|", options: .backwards), let to = Int(arg[bar.upperBound...]),
                  let s = app.sections.first(where: { $0.title.lowercased() == arg[..<bar.lowerBound].lowercased() }) else { return "error usage: group-move <title>|<index>" }
            app.moveGroup(s.id, to: to); reply = "ok"
        case "group-shift":
            guard let bar = arg.range(of: "|", options: .backwards),
                  let s = app.sections.first(where: { $0.title.lowercased() == arg[..<bar.lowerBound].lowercased() }) else { return "error usage: group-shift <title>|up|down" }
            app.shiftGroup(s.id, by: arg[bar.upperBound...] == "up" ? -1 : 1); reply = "ok"
        case "group-reset": app.resetGroupOrder(); reply = "ok"
        case "group-drop":
            // Runs the list's real drop handler (`IssueTableView.Coordinator.dropGroup`) with the
            // row a drop above the target header reports; only the pointer drag itself is skipped.
            guard let bar = arg.range(of: "|", options: .backwards), let c = IssueTableView.Coordinator.latest,
                  let s = app.sections.first(where: { $0.title.lowercased() == arg[..<bar.lowerBound].lowercased() }) else { return "error usage: group-drop <title>|<target title or end>" }
            let target = arg[bar.upperBound...].lowercased()
            let row: Int? = target == "end" ? c.rows.count : c.rows.firstIndex {
                if case .group(_, let g) = $0 { g.title.lowercased() == target } else { false }
            }
            guard let row else { return "error no group header '\(target)' in the list" }
            reply = c.dropGroup(s.id, above: row) ? "ok row \(row)" : "error drop refused"
        case "issue-link":
            // "issue-link TNG-3 <url>": what the issue's "Add link" does; GitHub pull URLs are pull requests.
            let p = arg.split(separator: " ", maxSplits: 1).map(String.init)
            let ws = app.workspace
            guard p.count == 2, let issue = ws.issues.values.first(where: { ws.identifier($0).lowercased() == p[0].lowercased() }) else { return "error usage: issue-link <KEY-n> <url>" }
            ws.addLink(issueId: issue.id, url: p[1], kind: p[1].contains("/pull/") ? .pullRequest : .link)
            reply = "ok"
        case "rows":
            let ws = app.workspace
            return app.sections.map { s in
                "\(s.title): " + s.issues.map { String(repeating: ">", count: s.depth[$0.id] ?? 0) + ws.identifier($0) }.joined(separator: " ")
            }.joined(separator: " | ")
        default:
            return nil
        }
        try? await Task.sleep(for: .milliseconds(120))
        return reply
    }

    /// "root" is the top level; "0.1" is the second group inside the first.
    static func path(_ s: String) -> [Int]? {
        if s == "root" { return [] }
        let parts = s.split(separator: ".").map { Int($0) }
        return parts.isEmpty || parts.contains(nil) ? nil : parts.compactMap { $0 }
    }

    /// "<path>/<index>" or just "<index>" for a top-level condition.
    static func condition(_ s: String) -> ([Int], Int)? {
        let parts = s.split(separator: "/", omittingEmptySubsequences: false).map(String.init)
        if parts.count == 1 { return Int(parts[0]).map { ([], $0) } }
        guard parts.count == 2, let p = path(parts[0]), let i = Int(parts[1]) else { return nil }
        return (p, i)
    }
}
#endif
