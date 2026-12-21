import Foundation

/// A snapshot of one library tab. Reads are local to this account and never change a
/// document's revision. Keep a tree together when its newest activity is on a child.
public struct DocumentLibrary {
    public struct Entry: Identifiable {
        public enum Activity: String { case viewed = "Viewed", edited = "Edited", created = "Created" }
        public let document: Document
        public var id: String { document.id }
        public let depth: Int
        public let childCount: Int
        public let activity: Activity
        public let date: Date

        init(_ doc: Document, depth: Int, childCount: Int, viewed: Date?) {
            document = doc
            self.depth = depth
            self.childCount = childCount
            if let viewed, viewed > doc.updatedAt, viewed.timeIntervalSince(doc.createdAt) > 2 {
                date = viewed
                activity = .viewed
            } else {
                date = doc.updatedAt
                activity = doc.updatedAt > doc.createdAt ? .edited : .created
            }
        }
    }

    public struct Group: Identifiable {
        public let id: String
        public fileprivate(set) var rows: [Entry]
        public fileprivate(set) var count: Int
    }

    public let previews: [Entry]
    public let groups: [Group]

    @MainActor public init(_ workspace: Workspace, tab: DocumentsTab, viewed: [String: Date],
                           collapsed: Set<String> = [], now: Date = .now, calendar: Calendar = .current,
                           include: (DocumentPlace) -> Bool = { _ in true }) {
        let roots = workspace.documents(in: tab).filter { include(workspace.place(ofDocument: $0.id)) }
        var children = [String: [Document]]()
        for doc in workspace.documents.values {
            if let parent = doc.parentId { children[parent, default: []].append(doc) }
        }
        var seen = Set<String>()
        func visit(_ doc: Document, depth: Int, into rows: inout [Entry]) {
            guard depth < Document.maxDepth, seen.insert(doc.id).inserted else { return }
            let pages = children[doc.id] ?? []
            rows.append(Entry(doc, depth: depth, childCount: pages.count, viewed: viewed[doc.id]))
            for page in pages.sorted(by: { ($0.sortOrder, $0.createdAt, $0.id) < ($1.sortOrder, $1.createdAt, $1.id) }) {
                visit(page, depth: depth + 1, into: &rows)
            }
        }

        var trees = [(date: Date, rows: [Entry])]()
        for root in roots {
            var rows = [Entry]()
            visit(root, depth: 0, into: &rows)
            if let latest = rows.map(\.date).max() { trees.append((latest, rows)) }
        }
        // The preview strip shows recently updated pages, including nested pages,
        // independently of reading history or disclosure state in the list.
        previews = Array(trees.flatMap(\.rows).sorted {
            ($0.document.updatedAt, $0.id) > ($1.document.updatedAt, $1.id)
        }.prefix(5))

        let today = calendar.startOfDay(for: now)
        let yesterday = calendar.date(byAdding: .day, value: -1, to: today) ?? today
        let week = calendar.dateInterval(of: .weekOfYear, for: now)?.start ?? today
        let lastWeek = calendar.date(byAdding: .weekOfYear, value: -1, to: week) ?? week
        var month = Date.FormatStyle.dateTime.month(.wide)
        month.calendar = calendar
        month.timeZone = calendar.timeZone
        func heading(_ date: Date) -> String {
            if date >= today { return "Today" }
            if date >= yesterday { return "Yesterday" }
            if date >= week { return "This week" }
            if date >= lastWeek { return "Last week" }
            if calendar.isDate(date, equalTo: now, toGranularity: .month) { return "This month" }
            return calendar.isDate(date, equalTo: now, toGranularity: .year)
                ? date.formatted(month)
                : date.formatted(month.year())
        }

        var result = [Group]()
        for tree in trees.sorted(by: { ($0.date, $0.rows[0].id) > ($1.date, $1.rows[0].id) }) {
            let name = heading(tree.date)
            if result.last?.id != name { result.append(Group(id: name, rows: [], count: 0)) }
            let index = result.count - 1
            result[index].count += tree.rows.count
            var hiddenBelow = Document.maxDepth
            for row in tree.rows where row.depth <= hiddenBelow {
                result[index].rows.append(row)
                hiddenBelow = collapsed.contains(row.id) ? row.depth : Document.maxDepth
            }
        }
        groups = result
    }
}
