import Foundation

/// A link that opens the new-issue composer, prefilled (docs/links.md):
///
///     tangent://new?team=TNG&title=Crash&status=Todo&priority=high&assignee=me&labels=Bug,Docs
///     https://<server>/new?…            https://<server>/team/TNG/new?…   (the server redirects)
///
/// Keys: team, title, description, status, priority, assignee, estimate, cycle, labels, project,
/// milestone, links, template. Values are names people can type (a team key, a status name, an
/// email, label names); ids work too. The link only carries text: it is resolved against this
/// device's replica, so it never shows anything its reader cannot already see.
public struct NewIssueLink: Equatable, Sendable {
    public static let keys = ["team", "title", "description", "status", "priority", "assignee", "estimate", "cycle", "labels", "project", "milestone", "links", "template"]

    /// The query's values, by key (the last one wins).
    public var values: [String: String]

    public init(values: [String: String]) { self.values = values }

    /// A new-issue link, or nil for any other link.
    public static func parse(_ url: URL) -> NewIssueLink? {
        guard let c = URLComponents(url: url, resolvingAgainstBaseURL: false) else { return nil }
        var values: [String: String] = [:]
        switch c.scheme?.lowercased() {
        case "tangent":
            guard c.host?.lowercased() == "new" else { return nil }
        case "http", "https":
            let parts = c.path.split(separator: "/").map(String.init)
            if parts == ["new"] {
            } else if parts.count == 3, parts[0] == "team", parts[2] == "new" {
                values["team"] = parts[1]
            } else {
                return nil
            }
        default: return nil
        }
        for item in c.queryItems ?? [] {
            guard let v = item.value, keys.contains(item.name) else { continue }
            if item.name == "team", values["team"] != nil, c.scheme != "tangent" { continue }
            values[item.name] = v
        }
        return NewIssueLink(values: values)
    }

    /// The `tangent://new` link for these values, keys in a fixed order.
    public var url: URL {
        var c = URLComponents()
        c.scheme = "tangent"
        c.host = "new"
        let items = Self.keys.compactMap { k in values[k].map { URLQueryItem(name: k, value: $0) } }
        c.queryItems = items.isEmpty ? nil : items
        // `+` would read as a space in some decoders: always send it encoded.
        c.percentEncodedQuery = c.percentEncodedQuery?.replacingOccurrences(of: "+", with: "%2B")
        return c.url ?? URL(string: "tangent://new")!
    }

    /// The same link on a server, for sharing outside the app (`/new` or `/team/KEY/new`).
    public func webURL(server: URL) -> URL {
        var c = URLComponents(url: server, resolvingAgainstBaseURL: false) ?? URLComponents()
        let base = c.path.hasSuffix("/") ? String(c.path.dropLast()) : c.path
        var rest = values
        if let team = rest.removeValue(forKey: "team") {
            c.path = base + "/team/" + team + "/new"
        } else {
            c.path = base + "/new"
        }
        let items = Self.keys.compactMap { k in rest[k].map { URLQueryItem(name: k, value: $0) } }
        c.queryItems = items.isEmpty ? nil : items
        c.percentEncodedQuery = c.percentEncodedQuery?.replacingOccurrences(of: "+", with: "%2B")
        return c.url ?? server
    }
}

/// A link resolved against the replica: the composer's fields, and the keys it could not match.
public struct ResolvedLink: Sendable {
    public var fields: IssueFields
    /// Keys whose value matched nothing (or no team was found), to tell the person.
    public var unresolved: [String]
    /// The template the link named, already applied to `fields`.
    public var template: IssueTemplate?
}

extension Workspace {
    /// The composer a new-issue link opens. The team comes first (the link's, else `fallbackTeam`,
    /// else my first team), then its template, then every other key on top.
    public func resolve(_ link: NewIssueLink, fallbackTeam: String? = nil, now: Date = Date()) -> ResolvedLink? {
        var unresolved: [String] = []
        let v = link.values
        func clean(_ s: String) -> String { s.trimmingCharacters(in: .whitespacesAndNewlines) }
        func same(_ a: String, _ b: String) -> Bool { a.compare(b, options: [.caseInsensitive, .diacriticInsensitive]) == .orderedSame }

        var teamId: String?
        if let key = v["team"].map(clean) {
            // A retired or deleted team takes no new issues: the key is reported as unresolved.
            teamId = (teams[key] ?? teams.values.first { same($0.key, key) || same($0.name, key) || $0.previousKeys.contains { same($0, key) } })
                .flatMap { $0.isActive ? $0.id : nil }
            if teamId == nil { unresolved.append("team") }
        }
        guard let team = composerTeam(preferring: [teamId, fallbackTeam]) else { return nil }
        var f = IssueFields(teamId: team)
        f.stateId = defaultState(team: team)?.id
        f.source = IssueSource.link.rawValue

        var template: IssueTemplate?
        if let key = v["template"].map(clean), !key.isEmpty {
            template = self.template(named: key, team: team)
            if let t = template { f = apply(t, to: f) } else { unresolved.append("template") }
        }
        if let title = v["title"] { f.title = title }
        if let d = v["description"] { f.description = d }
        if let s = v["status"].map(clean), !s.isEmpty {
            let own = teamStates(f.teamId)
            let aliases: [String: String] = ["todo": "unstarted", "in progress": "started", "done": "completed"]
            let hit = states[s].keep { $0.teamId == f.teamId }
                ?? own.first { same($0.name, s) }
                ?? own.first { same($0.type.rawValue, s) || $0.type.rawValue == aliases[s.lowercased()] }
            if let hit { f.stateId = hit.id } else { unresolved.append("status") }
        }
        if let p = v["priority"].map(clean), !p.isEmpty {
            let hit = Int(p).flatMap(Priority.init(rawValue:)) ?? Priority.allCases.first { same($0.title, p) || same(String(describing: $0), p) }
            if let hit { f.priority = hit.rawValue } else { unresolved.append("priority") }
        }
        if let a = v["assignee"].map(clean), !a.isEmpty {
            let people = users.values.filter { $0.kind == "person" && $0.active }
            let hit: User? = same(a, "me") ? me : (users[a].keep { $0.kind == "person" }
                ?? people.first { $0.email.map { same($0, a) } ?? false }
                ?? people.first { same($0.name, a) }
                ?? people.first { same($0.name.split(separator: " ").first.map(String.init) ?? "", a) })
            if let hit { f.assigneeId = hit.id } else { unresolved.append("assignee") }
        }
        if let e = v["estimate"].map(clean), !e.isEmpty {
            let settings = estimateSettings(team: f.teamId)
            let hit = Int(e).keep { settings.values.contains($0) } ?? settings.values.first { same(settings.scale.label($0), e) }
            if let hit { f.estimate = hit } else { unresolved.append("estimate") }
        }
        if let c = v["cycle"].map(clean), !c.isEmpty {
            let open = cycles(team: f.teamId).filter { $0.completedAt == nil }
            let hit: Cycle? = switch c.lowercased() {
            case "current": currentCycle(team: f.teamId, now: now)
            case "next", "upcoming": nextCycle(team: f.teamId, now: now)
            default: open.first { $0.id == c || String($0.number) == c || $0.name.map { same($0, c) } == true }
            }
            if let hit { f.cycleId = hit.id } else { unresolved.append("cycle") }
        }
        if let l = v["labels"], !clean(l).isEmpty {
            var missed = false
            for name in l.split(separator: ",").map({ clean(String($0)) }) where !name.isEmpty {
                let usable = labels.values.filter { !$0.isGroup && ($0.teamId == nil || $0.teamId == f.teamId) }
                let hit = labels[name].flatMap { equivalentLabel($0.id, team: f.teamId) }
                    ?? usable.first { same(labelPath($0), name) }?.id ?? usable.first { same($0.name, name) }?.id
                if let hit { if !f.labelIds.contains(hit) { f.labelIds = labelsAfterToggle(f.labelIds, hit) } } else { missed = true }
            }
            if missed { unresolved.append("labels") }
        }
        if let p = v["project"].map(clean), !p.isEmpty {
            let live = projects.values.filter(\.isLive)
            let hit = live.first { $0.id == p } ?? live.first { $0.identifier.map { same($0, p) } == true } ?? live.first { same($0.name, p) }
            if let hit {
                f.projectId = hit.id
                if let m = f.milestoneId, milestones[m]?.projectId != hit.id { f.milestoneId = nil }
            } else { unresolved.append("project") }
        }
        if let m = v["milestone"].map(clean), !m.isEmpty {
            let candidates = milestones.values.filter { f.projectId == nil || $0.projectId == f.projectId }
            let hit = milestones[m] ?? candidates.first { same($0.name, m) }
            if let hit, f.projectId == nil || hit.projectId == f.projectId {
                f.projectId = hit.projectId
                f.milestoneId = hit.id
            } else { unresolved.append("milestone") }
        }
        if let links = v["links"] {
            let urls = links.split(separator: ",").map { clean(String($0)) }.filter { !$0.isEmpty }
            let ok = urls.filter { URL(string: $0).flatMap(\.scheme).map { $0 == "http" || $0 == "https" } == true }
            f.links = ok
            if ok.count < urls.count { unresolved.append("links") }
        }
        return ResolvedLink(fields: f, unresolved: unresolved, template: template)
    }

    /// The link that opens the composer with these fields: names and keys rather than ids where
    /// a reader can type them, so the link reads plainly and survives in another workspace with
    /// the same names. Empty fields are left out.
    public func newIssueLink(for f: IssueFields, includeTitle: Bool = true) -> NewIssueLink {
        var v: [String: String] = [:]
        if let t = teams[f.teamId] { v["team"] = t.key }
        if includeTitle, !f.title.isEmpty { v["title"] = f.title }
        if includeTitle, !f.description.isEmpty { v["description"] = f.description }
        if let s = f.stateId.flatMap({ states[$0] }), s.id != defaultState(team: f.teamId)?.id { v["status"] = s.name }
        if let p = Priority(rawValue: f.priority), p != .none { v["priority"] = p.title.lowercased() }
        if let u = f.assigneeId.flatMap({ users[$0] }) { v["assignee"] = u.email ?? u.name }
        if let e = f.estimate { v["estimate"] = String(e) }
        if let c = f.cycleId.flatMap({ cycles[$0] }) { v["cycle"] = String(c.number) }
        let names = f.labelIds.compactMap { labels[$0].map(labelPath) }
        if !names.isEmpty { v["labels"] = names.joined(separator: ",") }
        if let p = f.projectId.flatMap({ projects[$0] }) { v["project"] = p.identifier ?? p.name }
        if let m = f.milestoneId.flatMap({ milestones[$0] }) { v["milestone"] = m.name }
        if !f.links.isEmpty { v["links"] = f.links.joined(separator: ",") }
        if let t = f.templateId.flatMap({ templates[$0] }) { v["template"] = t.name }
        return NewIssueLink(values: v)
    }

    /// A link that starts a new issue like `issueId`: same team, status, priority, assignee,
    /// labels, project, milestone and cycle; the title and description are left for the filer.
    public func newIssueLink(like issueId: String) -> NewIssueLink? {
        guard let i = issues[issueId] else { return nil }
        var f = IssueFields(teamId: i.teamId)
        f.stateId = i.stateId
        f.priority = i.priority.rawValue
        f.assigneeId = i.assigneeId
        f.labelIds = i.labelIds
        f.projectId = i.projectId
        f.milestoneId = i.milestoneId
        f.cycleId = i.completedAt == nil ? i.cycleId.keep { cycles[$0]?.completedAt == nil } : nil
        f.estimate = i.estimate
        return newIssueLink(for: f, includeTitle: false)
    }

    /// A link that opens the composer with a template applied.
    public func newIssueLink(template id: String) -> NewIssueLink? {
        guard let t = templates[id] else { return nil }
        var v = ["template": t.name]
        if let team = t.teamId.flatMap({ teams[$0] }) { v["team"] = team.key }
        return NewIssueLink(values: v)
    }
}

extension Optional {
    /// The value when it passes `test`, else nil.
    func keep(_ test: (Wrapped) -> Bool) -> Wrapped? {
        guard let v = self, test(v) else { return nil }
        return v
    }
}
