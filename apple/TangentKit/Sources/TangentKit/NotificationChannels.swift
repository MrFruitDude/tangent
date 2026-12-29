import Foundation

// Where my notifications go outside the inbox (INBOX-15, INBOX-18, INBOX-19, INBOX-21).
// The choices live in one private, synced `user_preferences` row (`notification_channels`);
// the server reads the same row when it emails or pushes (server/src/notify_channels.rs).

/// A channel with its own settings page.
public enum NotificationChannel: String, CaseIterable, Sendable, Identifiable {
    case desktop, mobile, email, slack
    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .desktop: "Desktop"
        case .mobile: "Mobile"
        case .email: "Email"
        case .slack: "Slack"
        }
    }

    public var detail: String {
        switch self {
        case .desktop: "Alerts from the Mac app while Tangent isn't the active app."
        case .mobile: "Push alerts on your iPhone or iPad, within your reachable hours."
        case .email: "Email for notifications you haven't read in Tangent."
        case .slack: "Direct messages from the Tangent bot in Slack."
        }
    }

    /// Whether the channel is on when I never changed it.
    public var onByDefault: Bool { self != .slack }
}

/// A group of notification kinds that is switched on or off as a whole.
public struct NotificationCategory: Sendable, Identifiable, Hashable {
    public let id: String
    public let title: String
    public let detail: String
    public let kinds: [String]

    /// The groups, in settings order. Matches `CATEGORIES` in server/src/notify_channels.rs.
    public static let all: [NotificationCategory] = [
        .init(id: "assignments", title: "Assignments", detail: "An issue is assigned or shared with you, or lands in triage while you are on duty", kinds: ["assigned", "triage_duty", "issue_shared"]),
        .init(id: "mentions", title: "Mentions", detail: "Someone mentions you in an issue, a comment, an update or a page",
              kinds: ["mention", "update_mention", "document_mention", "discussion_mention", "initiative_update_mention"]),
        .init(id: "comments", title: "Comments and replies", detail: "New comments on issues, updates and pages you follow",
              kinds: ["coding_input", "agent_work", "comment", "update_comment", "document_comment", "initiative_update_comment", "discussion_comment"]),
        .init(id: "status", title: "Status and priority", detail: "Issues you follow change status or priority", kinds: ["status", "priority"]),
        .init(id: "projects", title: "Projects and initiatives", detail: "New issues, updates and changes in projects and initiatives you follow",
              kinds: ["project_issue", "project_description", "project_document", "project_closed", "project_update", "initiative_owner", "initiative_update", "pulse_digest"]),
        .init(id: "customers", title: "Customer requests", detail: "New requests on work you follow, and news from customers you follow",
              kinds: ["customer_request", "customer_request_added", "customer_request_important", "customer_request_completed", "customer_request_canceled"]),
        .init(id: "documents", title: "Pages", detail: "Edits to pages you follow, and pages shared with you", kinds: ["document_edit", "document_share"]),
        .init(id: "reviews", title: "Pull request reviews", detail: "Review requests to you and your teams, comments and reviews, failing checks and the merge queue",
              kinds: ["pr_review_requested", "pr_team_review_requested", "pr_comment", "pr_review", "pr_checks", "pr_queue"]),
        .init(id: "reminders", title: "Reminders", detail: "Reminders you set, and reminders to write an update",
              kinds: ["reminder", "update_reminder", "initiative_update_reminder"]),
        .init(id: "views", title: "Views and housekeeping", detail: "Work entering views you follow, and auto-archived work",
              kinds: ["view_entered", "view_closed", "project_view_entered", "project_view_changed", "auto_archived", "project_auto_archived"]),
        .init(id: "workspace", title: "Workspace", detail: "Announcements, app install requests, webhooks turned off and failed automation runs",
              kinds: ["announcement", "app_request", "app_request_approved", "app_request_declined", "webhook_disabled", "automation_run_failed"]),
    ]

    /// The group of a notification kind (`other` when no group lists it).
    public static func of(kind: String) -> String {
        all.first { $0.kinds.contains(kind) }?.id ?? "other"
    }
}

/// Mail from the server itself that I can opt in to or out of (INBOX-21).
public enum ServerMailKind: String, CaseIterable, Sendable, Identifiable {
    case changelog, announcements, policy
    public var id: String { rawValue }
    public var title: String {
        switch self {
        case .changelog: "What's new"
        case .announcements: "Service announcements"
        case .policy: "Policy updates"
        }
    }
    public var detail: String {
        switch self {
        case .changelog: "The changelog when your server is upgraded to a new Tangent version"
        case .announcements: "Planned maintenance, downtime and other notes from your server's admins"
        case .policy: "Changes to terms, privacy and data-processing agreements"
        }
    }
    public var onByDefault: Bool { self != .changelog }
}

/// Reachable hours: when phone push may alert me (INBOX-18).
public struct ReachableHours: Equatable, Sendable {
    public var enabled = false
    /// ISO weekdays, 1 Monday to 7 Sunday.
    public var days: [Int] = [1, 2, 3, 4, 5]
    public var start = "09:00"
    public var end = "18:00"
    public var timeZone = TimeZone.current.identifier

    public init() {}

    static func minutes(_ s: String) -> Int? {
        let p = s.split(separator: ":")
        guard p.count == 2, let h = Int(p[0]), let m = Int(p[1]), (0..<24).contains(h), (0..<60).contains(m) else { return nil }
        return h * 60 + m
    }

    /// Whether `date` is within the hours (the server makes the same check before it pushes).
    public func reachable(at date: Date) -> Bool {
        guard enabled else { return true }
        var cal = Calendar(identifier: .gregorian)
        cal.timeZone = TimeZone(identifier: timeZone) ?? .gmt
        let c = cal.dateComponents([.weekday, .hour, .minute], from: date)
        let day = ((c.weekday ?? 1) + 5) % 7 + 1  // Sunday 1 → 7, Monday 2 → 1
        let minute = (c.hour ?? 0) * 60 + (c.minute ?? 0)
        let s = Self.minutes(start) ?? 540, e = Self.minutes(end) ?? 1080
        let prev = day == 1 ? 7 : day - 1
        if s == e { return days.contains(day) }
        if s < e { return days.contains(day) && minute >= s && minute < e }
        return (days.contains(day) && minute >= s) || (days.contains(prev) && minute < e)
    }

    /// "Mon–Fri, 09:00–18:00" style summary.
    public var summary: String {
        guard enabled else { return "Any time" }
        let names = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
        let sorted = days.sorted()
        let dayText: String
        if sorted == [1, 2, 3, 4, 5] { dayText = "Weekdays" }
        else if sorted == Array(1...7) { dayText = "Every day" }
        else { dayText = sorted.compactMap { (1...7).contains($0) ? names[$0 - 1] : nil }.joined(separator: ", ") }
        return "\(dayText), \(start)–\(end)"
    }
}

/// My channel choices, read from and written back to the synced JSON.
public struct NotificationChannels: Equatable, Sendable {
    public private(set) var raw: [String: JSON]

    public init(raw: JSON = .null) { self.raw = raw.object ?? [:] }

    private func section(_ key: String) -> [String: JSON] { raw[key]?.object ?? [:] }
    private mutating func update(_ key: String, _ change: (inout [String: JSON]) -> Void) {
        var s = section(key)
        change(&s)
        raw[key] = .object(s)
    }

    public func isEnabled(_ c: NotificationChannel) -> Bool { section(c.rawValue)["enabled"]?.bool ?? c.onByDefault }
    public mutating func setEnabled(_ c: NotificationChannel, _ on: Bool) { update(c.rawValue) { $0["enabled"] = .bool(on) } }

    public func offCategories(_ c: NotificationChannel) -> Set<String> { Set(section(c.rawValue)["off"]?.array?.compactMap(\.string) ?? []) }
    public func isOn(_ category: String, for c: NotificationChannel) -> Bool { !offCategories(c).contains(category) }
    public mutating func setCategory(_ category: String, for c: NotificationChannel, on: Bool) {
        var off = offCategories(c)
        if on { off.remove(category) } else { off.insert(category) }
        update(c.rawValue) { $0["off"] = .array(off.sorted().map(JSON.string)) }
    }

    /// Whether `channel` alerts for this notification kind.
    public func wants(_ kind: String, on channel: NotificationChannel) -> Bool {
        isEnabled(channel) && isOn(NotificationCategory.of(kind: kind), for: channel)
    }

    /// How many groups are on, for the channel list ("7 of 9 types").
    public func enabledCount(_ c: NotificationChannel) -> Int {
        NotificationCategory.all.filter { isOn($0.id, for: c) }.count
    }

    /// Email: `true` for a digest (the default), `false` for one email per notification.
    public var emailDigest: Bool { section("email")["format"]?.string != "each" }
    public mutating func setEmailDigest(_ digest: Bool) { update("email") { $0["format"] = .string(digest ? "digest" : "each") } }

    public var schedule: ReachableHours {
        let s = section("schedule")
        var h = ReachableHours()
        h.enabled = s["enabled"]?.bool ?? false
        if let d = s["days"]?.array?.compactMap(\.int), !d.isEmpty || s["days"] != nil { h.days = d }
        if let v = s["start"]?.string { h.start = v }
        if let v = s["end"]?.string { h.end = v }
        if let v = s["timezone"]?.string { h.timeZone = v }
        return h
    }
    public mutating func setSchedule(_ h: ReachableHours) {
        raw["schedule"] = ["enabled": .bool(h.enabled), "days": .array(h.days.sorted().map { .number(Double($0)) }), "start": .string(h.start), "end": .string(h.end), "timezone": .string(h.timeZone)]
    }

    public func wantsMail(_ kind: ServerMailKind) -> Bool { section("news")[kind.rawValue]?.bool ?? kind.onByDefault }
    public mutating func setMail(_ kind: ServerMailKind, _ on: Bool) { update("news") { $0[kind.rawValue] = .bool(on) } }

    public var json: JSON { .object(raw) }
}

extension Workspace {
    /// The `user_preferences` key of my channel choices.
    public static let notificationChannelsKey = "notification_channels"

    private var myChannelsRow: UserPreference? {
        guard let me = meId else { return nil }
        return userPreferences.values.first { $0.userId == me && $0.key == Self.notificationChannelsKey }
    }

    public var notificationChannels: NotificationChannels { NotificationChannels(raw: myChannelsRow?.value ?? .null) }

    /// Saves my channel choices to my synced settings row (created on first change).
    public func setNotificationChannels(_ value: NotificationChannels) {
        guard let me = meId else { return }
        if let row = myChannelsRow {
            submit([Mutation(entity: UserPreference.entity, id: row.id, kind: "update", data: ["value": value.json])])
        } else {
            let id = UUID().uuidString.lowercased()
            submit([Mutation(entity: UserPreference.entity, id: id, kind: "create", data: ["key": .string(Self.notificationChannelsKey), "value": value.json])])
            patchLocal(entity: UserPreference.entity, id: id, ["user_id": .string(me)])
        }
    }

    public func updateNotificationChannels(_ change: (inout NotificationChannels) -> Void) {
        var c = notificationChannels
        change(&c)
        setNotificationChannels(c)
    }
}

// MARK: Server calls

/// What this server can deliver (`GET /api/notification-channels/status`).
public struct DeliveryStatus: Decodable, Sendable, Equatable {
    /// `smtp`, `dev_mail_dir`, `test` or `not_configured`.
    public var email: String
    public var emailAddress: String?
    /// `apns`, `test` or `not_configured`.
    public var push: String
    public var pushDevices: Int

    enum CodingKeys: String, CodingKey { case email, emailAddress = "email_address", push, pushDevices = "push_devices" }
    public init(email: String, emailAddress: String?, push: String, pushDevices: Int) {
        self.email = email; self.emailAddress = emailAddress; self.push = push; self.pushDevices = pushDevices
    }
    public var emailReady: Bool { email != "not_configured" }
    public var pushReady: Bool { push != "not_configured" }
}

/// A team's or a template's intake address (`/api/intake-email`, ISS-04/ISS-05).
public struct IntakeAddress: Decodable, Sendable, Hashable, Identifiable {
    public var id: String
    public var teamId: String
    public var teamKey: String
    public var kind: String?
    public var templateId: String?
    public var templateName: String?
    public var emailAlias: String
    public var emailAddress: String?
    public var lastUsedAt: String?

    enum CodingKeys: String, CodingKey {
        case id, teamId = "team_id", teamKey = "team_key", kind, templateId = "template_id", templateName = "template_name"
        case emailAlias = "email_alias", emailAddress = "email_address", lastUsedAt = "last_used_at"
    }
    public init(id: String, teamId: String, teamKey: String, kind: String?, templateId: String?, templateName: String? = nil, emailAlias: String, emailAddress: String?, lastUsedAt: String? = nil) {
        self.id = id; self.teamId = teamId; self.teamKey = teamKey; self.kind = kind; self.templateId = templateId
        self.templateName = templateName; self.emailAlias = emailAlias; self.emailAddress = emailAddress; self.lastUsedAt = lastUsedAt
    }
    /// The address to show: the full one, or the local part when the server has no intake domain.
    public var display: String { emailAddress ?? "\(emailAlias)@…" }
}

/// Why the server refused an intake-address change, in words for the settings row (the
/// switch snaps back; this says why).
public struct IntakeEmailError: Error, LocalizedError, Equatable, Sendable {
    public var status: Int
    public var message: String
    public var errorDescription: String? { message }

    public init(status: Int, body: Data) {
        self.status = status
        struct E: Decodable { struct Inner: Decodable { var message: String }; var error: Inner }
        let said = (try? JSONDecoder().decode(E.self, from: body))?.error.message.trimmingCharacters(in: .whitespacesAndNewlines)
        if status == 403 {
            message = "Only admins can change this"
        } else if let said, !said.isEmpty {
            message = said.prefix(1).uppercased() + said.dropFirst()
        } else {
            message = "Couldn't change email intake (server error \(status))"
        }
    }
}

public struct IntakeEmailList: Decodable, Sendable {
    public var domain: String?
    public var webhook: Bool
    public var smtp: String?
    public var addresses: [IntakeAddress]

    public func team(_ id: String) -> IntakeAddress? { addresses.first { $0.kind == "team" && $0.teamId == id && $0.templateId == nil } }
    public func template(_ id: String) -> IntakeAddress? { addresses.first { $0.templateId == id } }
}

extension SyncEngine {
    public func deliveryStatus() async throws -> DeliveryStatus {
        guard let req = request("/api/notification-channels/status") else { throw SyncError.badResponse(0) }
        return try JSONDecoder().decode(DeliveryStatus.self, from: try await send(req))
    }

    public func intakeEmail() async throws -> IntakeEmailList {
        guard let req = request("/api/intake-email") else { throw SyncError.badResponse(0) }
        return try JSONDecoder().decode(IntakeEmailList.self, from: try await intakeAnswer(req))
    }

    /// Turns a team's intake address on or off; returns the address when on.
    public func setTeamIntakeEmail(team: String, enabled: Bool) async throws -> IntakeAddress? {
        try await setIntake(path: "/api/teams/\(team)/intake-email", body: ["enabled": enabled])
    }

    /// Turns a template's intake address on or off. A workspace template needs `team`.
    public func setTemplateIntakeEmail(template: String, enabled: Bool, team: String? = nil) async throws -> IntakeAddress? {
        var body: [String: Any] = ["enabled": enabled]
        if let team { body["team_id"] = team }
        return try await setIntake(path: "/api/templates/\(template)/intake-email", body: body)
    }

    private func setIntake(path: String, body: [String: Any]) async throws -> IntakeAddress? {
        let data = try JSONSerialization.data(withJSONObject: body)
        guard let req = request(path, method: "PUT", body: data) else { throw SyncError.badResponse(0) }
        struct Answer: Decodable { var enabled: Bool; var address: IntakeAddress? }
        return try JSONDecoder().decode(Answer.self, from: try await intakeAnswer(req)).address
    }

    /// The body of a 2xx answer, else an `IntakeEmailError` saying why.
    private func intakeAnswer(_ req: URLRequest) async throws -> Data {
        let (data, status) = try await sendForAnswer(req)
        guard (200..<300).contains(status) else { throw IntakeEmailError(status: status, body: data) }
        return data
    }
}

/// The per-Mac "Desktop alerts" switch the Mac app had before desktop alerts followed my synced
/// channel settings (INBOX-15). Someone who had switched it off must not get alerts back after
/// the update: on the first launch with a synced workspace, an off switch turns the synced
/// desktop channel off for whoever is signed in, once, and the old key is removed.
public enum LegacyDesktopAlerts {
    /// The old `UserDefaults` key (a Bool, on when missing).
    public static let key = "desktopAlerts"

    /// Moves the old switch into my synced settings. Waits (returns false, keeps the key) until
    /// someone is signed in and the workspace has synced. True when it turned desktop alerts off.
    @MainActor @discardableResult
    public static func migrate(_ defaults: UserDefaults, into ws: Workspace) -> Bool {
        guard let old = defaults.object(forKey: key) as? Bool else { return false }
        guard ws.meId != nil, ws.lastSeq > 0 else { return false }
        defaults.removeObject(forKey: key)
        guard !old else { return false }
        if ws.notificationChannels.isEnabled(.desktop) { ws.updateNotificationChannels { $0.setEnabled(.desktop, false) } }
        return true
    }
}
