import Foundation

/// Something I opened: what the "Recently viewed" list keeps, on this device only.
public struct RecentPlace: Hashable, Sendable, Identifiable {
    public enum Kind: String, CaseIterable, Sendable {
        case issue, project, initiative, document, cycle, user, team

        /// The word in the list's first column; an issue shows its identifier there instead.
        public var title: String {
            switch self {
            case .issue: "Issue"
            case .project: "Project"
            case .initiative: "Initiative"
            case .document: "Document"
            case .cycle: "Cycle"
            case .user: "User"
            case .team: "Team"
            }
        }
    }

    public var kind: Kind
    public var target: String
    public var id: String { text }

    public init(_ kind: Kind, _ target: String) { self.kind = kind; self.target = target }

    /// "cycle:<id>", as it is kept.
    public var text: String { kind.rawValue + ":" + target }

    public init?(text: String) {
        guard let colon = text.firstIndex(of: ":"), let kind = Kind(rawValue: String(text[..<colon])) else { return nil }
        let target = String(text[text.index(after: colon)...])
        guard !target.isEmpty else { return nil }
        self.init(kind, target)
    }
}

/// One row of "Recently viewed": what it is, and its title as it reads now.
public struct RecentRow: Equatable, Sendable, Identifiable {
    public var place: RecentPlace
    /// "TNG-12" for an issue, else the kind ("Cycle").
    public var tag: String
    public var title: String
    public var id: String { place.id }
}

extension Workspace {
    /// The rows of "Recently viewed", newest first. What was deleted, or that I may no longer
    /// see, is left out; `limit` rows remain when there are that many.
    public func recentRows(limit: Int = 15) -> [RecentRow] {
        var rows: [RecentRow] = []
        for place in recents.places {
            guard rows.count < limit else { break }
            guard let title = recentTitle(place) else { continue }
            let tag = place.kind == .issue ? issues[place.target].map(identifier) ?? place.kind.title : place.kind.title
            rows.append(RecentRow(place: place, tag: tag, title: title))
        }
        return rows
    }

    private func recentTitle(_ place: RecentPlace) -> String? {
        func named(_ s: String, _ fallback: String) -> String { s.isEmpty ? fallback : s }
        switch place.kind {
        case .issue: return issues[place.target].map { named($0.title, "Untitled") }
        case .project: return projects[place.target].flatMap { $0.deletedAt == nil ? $0.name : nil }
        case .initiative: return initiatives[place.target]?.name
        case .document: return documents[place.target].map { named($0.title, "Untitled") }
        case .cycle: return cycles[place.target]?.displayName
        case .user: return users[place.target]?.name
        case .team: return teams[place.target].flatMap { $0.deletedAt == nil ? $0.name : nil }
        }
    }
}
