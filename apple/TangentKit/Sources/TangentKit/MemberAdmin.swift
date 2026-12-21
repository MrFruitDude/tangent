import Foundation

/// Where a person stands in the workspace. Pending people are open invites.
public enum MemberState: String, CaseIterable, Sendable {
    case active, suspended, pending, departed

    public var title: String {
        switch self {
        case .active: "Active"
        case .suspended: "Suspended"
        case .pending: "Pending"
        case .departed: "Departed"
        }
    }
}

/// The workspace roles, highest first.
public enum WorkspaceRole: String, CaseIterable, Sendable {
    case owner, admin, member, guest

    public var title: String { rawValue.capitalized }

    public var rank: Int {
        switch self {
        case .owner: 3
        case .admin: 2
        case .member: 1
        case .guest: 0
        }
    }

    public var summary: String {
        switch self {
        case .owner: "Everything admins can do, plus security, audit log and workspace permissions"
        case .admin: "Runs workspace settings, members and teams"
        case .member: "Uses every feature; cannot open administration"
        case .guest: "Reaches only the teams they were added to"
        }
    }
}

/// One row of the member administration list: a person, or a pending invite.
public struct MemberRow: Identifiable, Hashable, Sendable {
    public var id: String
    public var name: String
    public var email: String?
    public var role: String
    public var state: MemberState
    /// Team keys (people only).
    public var teams: [String]
    public var isMe: Bool

    public init(id: String, name: String, email: String?, role: String, state: MemberState, teams: [String], isMe: Bool) {
        self.id = id; self.name = name; self.email = email; self.role = role; self.state = state; self.teams = teams; self.isMe = isMe
    }
}

/// Rules the member administration page follows. The server enforces the same ones
/// (`server/src/members.rs`); the client uses them to offer only actions that can succeed.
public enum MemberRules {
    /// Can `actor` change `target`'s role to `role`, or suspend/reactivate them?
    public static func canChange(actor: User?, target: MemberRow, to role: String? = nil) -> Bool {
        guard let actor, actor.isAdmin, target.state != .pending else { return false }
        let touchesOwner = target.role == "owner" || role == "owner"
        return !touchesOwner || actor.isOwner
    }

    /// Roles `actor` may hand out from the list.
    public static func assignableRoles(actor: User?) -> [WorkspaceRole] {
        guard let actor, actor.isAdmin else { return [] }
        return WorkspaceRole.allCases.filter { actor.isOwner || $0 != .owner }
    }

    /// Whether the change would leave the workspace with no active owner or admin.
    public static func leavesNoOne(_ rows: [MemberRow], changing ids: Set<String>, role: String?, active: Bool?) -> String? {
        let after = rows.filter { $0.state != .pending }.map { r -> (String, Bool) in
            guard ids.contains(r.id) else { return (r.role, r.state == .active) }
            return (role ?? r.role, active ?? (r.state == .active))
        }
        let hadOwner = rows.contains { $0.role == "owner" && $0.state == .active }
        if hadOwner && !after.contains(where: { $0.0 == "owner" && $0.1 }) { return "The workspace needs at least one active owner." }
        if !after.contains(where: { ($0.0 == "owner" || $0.0 == "admin") && $0.1 }) { return "The workspace needs at least one active admin." }
        return nil
    }

    /// The list: people (not integration actors) and pending invites, filtered by state and
    /// role, ordered by state then name.
    public static func rows(users: [User], invites: [Membership.PendingInvite], teams: [String: [String]], meId: String?,
                            states: Set<MemberState> = Set(MemberState.allCases), roles: Set<String> = [], search: String = "") -> [MemberRow] {
        var out = users.filter { !$0.isSystem }.map {
            MemberRow(id: $0.id, name: $0.name, email: $0.email, role: $0.role, state: $0.memberState, teams: teams[$0.id] ?? [], isMe: $0.id == meId)
        }
        out += invites.map { MemberRow(id: "invite:\($0.id)", name: $0.email, email: $0.email, role: $0.role, state: .pending, teams: [], isMe: false) }
        let q = search.trimmingCharacters(in: .whitespaces).lowercased()
        out = out.filter { r in
            states.contains(r.state) && (roles.isEmpty || roles.contains(r.role))
                && (q.isEmpty || r.name.lowercased().contains(q) || (r.email ?? "").lowercased().contains(q))
        }
        let order = Dictionary(uniqueKeysWithValues: MemberState.allCases.enumerated().map { ($1, $0) })
        return out.sorted { (order[$0.state]!, $0.name.lowercased()) < (order[$1.state]!, $1.name.lowercased()) }
    }

    /// The lowest role allowed each workspace action when the server's settings are not loaded
    /// yet (`server/src/members.rs` `PERMISSIONS`).
    public static let defaultPermissions: [String: WorkspaceRole] = [
        "invite": .admin, "create_teams": .member, "manage_integrations": .member, "create_api_keys": .member, "install_apps": .member,
        "manage_automations": .member,
        // AUTO-10: who creates, edits and deletes shared automation templates (AutomationAuthoring.swift).
        "manage_automation_templates": .member,
        // RLS-04: admins manage release pipelines unless an owner lets members (Releases.swift).
        "manage_release_pipelines": .admin,
        // ASK-03: admins manage Asks channels, teams and templates unless they open it to members (Asks.swift).
        "manage_asks": .admin,
    ]

    /// Whether `me` may do the workspace action `key` (`invite`, `create_teams`,
    /// `manage_integrations`, `create_api_keys`). The server's answer for this person wins when
    /// loaded; guests and suspended people never may.
    public static func may(_ key: String, me: User?, permissions: MemberAdminAPI.Permissions?) -> Bool {
        guard let me, me.active, !me.isGuest else { return false }
        if let allowed = permissions?.allowed[key] { return allowed }
        let need = permissions?.permissions[key].flatMap(WorkspaceRole.init(rawValue:)) ?? defaultPermissions[key] ?? .owner
        return (WorkspaceRole(rawValue: me.role) ?? .guest).rank >= need.rank
    }

    /// Workspace-wide pages (Integrations, workspace views, workspace permissions): not for guests.
    public static func seesWorkspaceWide(_ me: User?) -> Bool {
        guard let me else { return false }
        return !me.isGuest
    }

    /// Billing (Settings › Usage: AI usage, its CSV and spend limits) belongs to active owners
    /// (MEM-07; `server/src/ai/mod.rs` refuses everyone else).
    public static func holdsBilling(_ me: User?) -> Bool {
        guard let me else { return false }
        return me.active && me.isOwner
    }

    /// Workspace exports belong to active owners (MEM-07): the emailed issue export, the member,
    /// team and API-key tables, the analytics feed and the Google Sheets sync.
    public static func exportsWorkspace(_ me: User?) -> Bool { holdsBilling(me) }

    /// Sign-in security (login methods, SAML, SCIM, claimed domains, the AI vendor's sign-in and
    /// the IP allowlist) is changed by active owners only (MEM-07). Admins still read it.
    public static func changesSecurity(_ me: User?) -> Bool { holdsBilling(me) }

    /// What an admin reads beside a setting only owners change.
    public static let ownersOnlyNote = "Only owners can change this."

    /// A guest's own Account pages (`SettingsPage` names). Guests can't open settings beyond their
    /// own Account tab (MEM-13).
    public static let accountSettingsPages: Set<String> = ["preferences", "account", "notifications", "codeReviews", "security", "agentPersonal"]

    /// Whether `me` may open the settings page named `page` (a `SettingsPage` case name). Guests
    /// get their Account pages, and Members only as "Who are the admins?" (MEM-06).
    public static func maySeeSettings(_ page: String, me: User?) -> Bool {
        seesWorkspaceWide(me) || accountSettingsPages.contains(page) || page == "members"
    }

    /// Whether `me` sees the whole member list (states, roles, search); guests see only the active
    /// owners and admins.
    public static func seesFullMemberList(_ me: User?) -> Bool { seesWorkspaceWide(me) }

    /// Where Settings opens for `me`: Teams, or Preferences for a guest.
    public static func settingsHome(_ me: User?) -> String { seesWorkspaceWide(me) ? "teams" : "preferences" }

    /// The badge next to a person's name on their profile: their state when they can't sign in
    /// (MEM-04: a suspended person's profile stays viewable), or Guest.
    public static func profileBadge(_ user: User?) -> String? {
        guard let user else { return nil }
        switch user.memberState {
        case .suspended: return MemberState.suspended.title
        case .departed: return MemberState.departed.title
        default: return user.isGuest ? WorkspaceRole.guest.title : nil
        }
    }

    /// People outside `team` who lose an assignment or a subscription when it turns private:
    /// what the confirmation names before the switch.
    public static func droppedByPrivacy(team: String, issues: [Issue], subscriptions: [IssueSubscription], members: Set<String>) -> (assignees: Int, subscribers: Int) {
        let teamIssues = Set(issues.filter { $0.teamId == team }.map(\.id))
        let assignees = issues.filter { $0.teamId == team && $0.assigneeId.map { !members.contains($0) } == true }.count
        let subscribers = subscriptions.filter { teamIssues.contains($0.issueId) && !members.contains($0.userId) }.count
        return (assignees, subscribers)
    }

    /// Current admins and owners, owners first: what "Who are the admins?" shows.
    public static func admins(_ users: [User]) -> [User] {
        users.filter { $0.isAdmin && $0.active && !$0.isSystem }.sorted { ($0.isOwner ? 0 : 1, $0.name) < ($1.isOwner ? 0 : 1, $1.name) }
    }
}

/// HTTP calls for member administration, workspace permissions and the audit log.
public enum MemberAdminAPI {
    public struct Permissions: Decodable, Sendable, Equatable {
        public struct Key: Decodable, Sendable, Equatable, Identifiable {
            public var key: String
            public var setBy: String
            public var description: String
            public var id: String { key }
            enum CodingKeys: String, CodingKey { case key, setBy = "set_by", description }
        }
        public var permissions: [String: String]
        public var editable: [String]
        public var allowed: [String: Bool]
        public var keys: [Key]
    }

    public struct AuditEvent: Decodable, Sendable, Identifiable, Hashable {
        public struct Actor: Decodable, Sendable, Hashable { public var id: String; public var name: String?; public var email: String? }
        public struct Target: Decodable, Sendable, Hashable { public var type: String; public var id: String? }
        public var id: Int
        public var type: String
        public var actor: Actor?
        public var ip: String?
        public var country: String?
        public var target: Target?
        public var data: JSON
        public var createdAt: String
        enum CodingKeys: String, CodingKey { case id, type, actor, ip, country, target, data, createdAt = "created_at" }
    }

    public struct AuditPage: Decodable, Sendable {
        public var events: [AuditEvent]
        public var next: Int?
    }

    public struct AuditType: Decodable, Sendable, Hashable, Identifiable {
        public var type: String
        public var description: String
        public var id: String { type }
    }

    public static func setRole(_ c: ServerConfig, ids: [String], role: String? = nil, active: Bool? = nil, session: URLSession = .shared) async throws {
        var body: [String: Any] = ["user_ids": ids]
        if let role { body["role"] = role }
        if let active { body["active"] = active }
        _ = try await Membership.send(c.url, "/api/users/bulk", method: "POST", body: try JSONSerialization.data(withJSONObject: body), token: c.token, session: session)
    }

    public static func remove(_ c: ServerConfig, id: String, session: URLSession = .shared) async throws {
        _ = try await Membership.send(c.url, "/api/users/\(id)/remove", method: "POST", body: Data("{}".utf8), token: c.token, session: session)
    }

    public static func permissions(_ c: ServerConfig, session: URLSession = .shared) async throws -> Permissions {
        let data = try await Membership.send(c.url, "/api/workspace/permissions", method: "GET", body: nil, token: c.token, session: session)
        return try JSONDecoder().decode(Permissions.self, from: data)
    }

    public static func setPermission(_ c: ServerConfig, key: String, level: String, session: URLSession = .shared) async throws -> Permissions {
        let body = try JSONSerialization.data(withJSONObject: [key: level])
        let data = try await Membership.send(c.url, "/api/workspace/permissions", method: "PUT", body: body, token: c.token, session: session)
        return try JSONDecoder().decode(Permissions.self, from: data)
    }

    /// Audit events, newest first. `types` are exact types or prefixes ending in `.`.
    /// `exclude` leaves types or prefixes out, such as `auth.signin` to hide sign-ins.
    public static func audit(_ c: ServerConfig, types: [String] = [], exclude: [String] = [], actor: String? = nil, since: String? = nil, until: String? = nil,
                             before: Int? = nil, limit: Int = 100, session: URLSession = .shared) async throws -> AuditPage {
        var q = URLComponents()
        var items = [URLQueryItem(name: "limit", value: String(limit))]
        if !types.isEmpty { items.append(URLQueryItem(name: "type", value: types.joined(separator: ","))) }
        if !exclude.isEmpty { items.append(URLQueryItem(name: "exclude", value: exclude.joined(separator: ","))) }
        if let actor, !actor.isEmpty { items.append(URLQueryItem(name: "actor", value: actor)) }
        if let since { items.append(URLQueryItem(name: "since", value: since)) }
        if let until { items.append(URLQueryItem(name: "until", value: until)) }
        if let before { items.append(URLQueryItem(name: "before", value: String(before))) }
        q.queryItems = items
        let data = try await Membership.send(c.url, "/api/audit?\(q.percentEncodedQuery ?? "")", method: "GET", body: nil, token: c.token, session: session)
        return try JSONDecoder().decode(AuditPage.self, from: data)
    }

    public static func auditTypes(_ c: ServerConfig, session: URLSession = .shared) async throws -> [AuditType] {
        struct R: Decodable { var types: [AuditType] }
        let data = try await Membership.send(c.url, "/api/audit/types", method: "GET", body: nil, token: c.token, session: session)
        return try JSONDecoder().decode(R.self, from: data).types
    }

    /// A one-line description of an audit event for the log page.
    public static func describe(_ e: AuditEvent, users: [String: User]) -> String {
        let who = { (id: String?) in id.flatMap { users[$0]?.name } ?? "someone" }
        let target = e.target?.type == "user" ? who(e.target?.id) : nil
        switch e.type {
        case "member.role_changed": return "\(target ?? "Someone")'s role: \(e.data.object?["from"]?.string ?? "?") → \(e.data.object?["to"]?.string ?? "?")"
        case "member.suspended": return "Suspended \(target ?? "someone")"
        case "member.reactivated": return "Reactivated \(target ?? "someone")"
        case "member.removed": return "Removed \(target ?? "someone") from the workspace"
        case "member.left": return "Left the workspace"
        case "member.invited": return "Invited \(e.data.object?["email"]?.string ?? "someone") as \(e.data.object?["role"]?.string ?? "member")"
        case "member.joined": return "Joined as \(e.data.object?["role"]?.string ?? "member")"
        case "auth.signin": return "Signed in (\((e.data.object?["method"]?.string ?? "").replacingOccurrences(of: "_", with: " ")))"
        case "auth.credentials_revoked": return "Revoked \(target ?? "someone")'s API tokens"
        case "team.created": return "Created team \(e.data.object?["key"]?.string ?? "")"
        case "team.deleted": return "Deleted team \(e.data.object?["key"]?.string ?? "")"
        case "team.privacy_changed": return "Made team \(e.data.object?["key"]?.string ?? "") \(e.data.object?["private"]?.bool == true ? "private" : "public")"
        case "team.member_added": return "Added \(who(e.data.object?["user_id"]?.string)) to a team"
        case "team.member_removed": return "Removed \(who(e.data.object?["user_id"]?.string)) from a team"
        case "workspace.permissions_changed": return "Changed workspace permissions"
        case "billing.limits_changed":
            let fields = (e.data.object ?? [:]).keys.sorted().map { k -> String in
                switch k {
                case "workspace_micros": "the workspace spend limit"
                case "person_default_micros": "the default limit per person"
                case "automation_default_micros": "the default limit per automation"
                case "reset": "the reset schedule"
                default: k
                }
            }
            return fields.isEmpty ? "Changed spend limits" : "Changed " + fields.joined(separator: ", ")
        case "billing.limit_overrides_changed":
            let n = e.data.object?["count"]?.int ?? 0
            let what = e.data.object?["scope"]?.string == "automation" ? (n == 1 ? "automation" : "automations") : (n == 1 ? "person" : "people")
            return e.data.object?["clear"]?.bool == true ? "Returned \(n) \(what) to the default spend limit" : "Set the spend limit of \(n) \(what)"
        default: return e.type
        }
    }
}
