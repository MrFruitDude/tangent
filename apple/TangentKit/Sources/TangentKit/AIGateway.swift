import Foundation

// Settings › AI (providers, coding model, open-weight models: AI-17..21, AI-58) and Settings ›
// Usage (explorer, CSV, spend limits and reset schedule: BILL-01..05). The server side is
// `server/src/ai/`. Money travels as whole micro-dollars; keys are write-only.

private let decoder: JSONDecoder = {
    let d = JSONDecoder()
    d.keyDecodingStrategy = .convertFromSnakeCase
    return d
}()

public struct AIProvider: Decodable, Sendable, Identifiable, Hashable {
    public var id: String
    public var kind: String
    public var kindLabel: String
    public var family: String
    public var name: String
    public var baseUrl: String?
    public var region: String?
    public var hasKey: Bool
    public var defaultModel: String?
    public var enabled: Bool
    public var createdAt: String
    public var updatedAt: String
    public var lastTestAt: String?
    public var lastTestOk: Bool?
    public var lastTestError: String?
}

public struct AIModel: Decodable, Sendable, Identifiable, Hashable {
    public var id: String
    public var family: String
    public var label: String
    public var inputPerMtok: Double
    public var outputPerMtok: Double
    public var openWeight: Bool
    public var recommended: Bool
    public var enabled: Bool
    public var builtin: Bool
}

public struct AISettingsSnapshot: Decodable, Sendable, Hashable {
    public struct Family: Decodable, Sendable, Hashable { public var family: String; public var source: String; public var providerId: String? }
    public struct Resolved: Decodable, Sendable, Hashable {
        public var ok: Bool
        public var model: String?
        public var label: String?
        public var family: String?
        public var source: String?
        public var kind: String?
        public var message: String?
    }
    public struct ServerDefault: Decodable, Sendable, Hashable { public var kind: String; public var kindLabel: String; public var family: String; public var model: String? }
    public struct Kind: Decodable, Sendable, Hashable { public var kind: String; public var label: String; public var family: String }
    public var providers: [AIProvider]
    public var models: [AIModel]
    public var codingModel: String
    public var resolved: Resolved
    public var families: [Family]
    public var serverDefault: ServerDefault?
    public var kinds: [Kind]

    public init(providers: [AIProvider] = [], models: [AIModel] = [], codingModel: String = "auto", resolved: Resolved = .init(ok: false), families: [Family] = [], serverDefault: ServerDefault? = nil, kinds: [Kind] = []) {
        self.providers = providers; self.models = models; self.codingModel = codingModel; self.resolved = resolved
        self.families = families; self.serverDefault = serverDefault; self.kinds = kinds
    }
}

extension AISettingsSnapshot.Resolved {
    public init(ok: Bool) { self.ok = ok }
}

public struct AITestResult: Decodable, Sendable, Hashable {
    public var ok: Bool
    public var model: String?
    public var latencyMs: Int?
    public var reply: String?
    public var message: String?

    public init(ok: Bool, model: String? = nil, latencyMs: Int? = nil, reply: String? = nil, message: String? = nil) {
        self.ok = ok; self.model = model; self.latencyMs = latencyMs; self.reply = reply; self.message = message
    }
}

public struct UsageGroup: Decodable, Sendable, Identifiable, Hashable {
    public var key: String
    public var label: String
    public var spendMicros: Int64
    public var sessions: Int
    public var runs: Int
    public var avgSessionMicros: Int64
    public var inputTokens: Int64
    public var outputTokens: Int64
    public var id: String { key }
}

public struct UsagePoint: Decodable, Sendable, Hashable {
    public var bucket: String
    public var key: String
    public var spendMicros: Int64
    public var sessions: Int
    public var runs: Int
    public var avgSessionMicros: Int64
}

public struct UsageTotals: Decodable, Sendable, Hashable {
    public var spendMicros: Int64
    public var sessions: Int
    public var runs: Int
    public var avgSessionMicros: Int64
    public var inputTokens: Int64
    public var outputTokens: Int64
}

public struct UsageReport: Decodable, Sendable, Hashable {
    public var from: String
    public var to: String
    public var bucket: String
    public var group: String
    public var timeZone: String
    public var buckets: [String]
    public var groups: [UsageGroup]
    public var points: [UsagePoint]
    public var total: UsageTotals
}

public struct UsageSession: Decodable, Sendable, Identifiable, Hashable {
    public var id: String
    public var startedAt: String
    public var userId: String
    public var userName: String
    public var teamId: String?
    public var teamName: String?
    public var feature: String
    public var featureLabel: String
    public var automationId: String?
    public var automationName: String?
    public var model: String
    public var status: String?
    public var spendMicros: Int64
    public var runs: Int
    public var inputTokens: Int64
    public var outputTokens: Int64
}

public struct AISessionDetail: Decodable, Sendable, Hashable {
    public struct Call: Decodable, Sendable, Hashable { public var at: String; public var model: String; public var inputTokens: Int64; public var outputTokens: Int64; public var costMicros: Int64 }
    public struct Message: Decodable, Sendable, Hashable { public var role: String; public var content: String; public var at: String }
    public struct Blocked: Decodable, Sendable, Hashable { public var scope: String; public var limitMicros: Int64; public var spentMicros: Int64; public var resetsAt: String; public var message: String }
    public var id: String
    public var userId: String?
    public var userName: String?
    public var teamName: String?
    public var feature: String
    public var automationName: String?
    public var model: String
    public var status: String
    public var blocked: Blocked?
    public var lastError: String?
    public var startedAt: String
    public var spendMicros: Int64
    public var messages: [Message]
    public var calls: [Call]
}

public struct ResetSchedule: Codable, Sendable, Hashable {
    public var period: String
    public var time: String
    public var weekday: Int
    public var monthDay: Int
    public var timeZone: String

    public init(period: String = "monthly", time: String = "00:00", weekday: Int = 1, monthDay: Int = 1, timeZone: String = "UTC") {
        self.period = period; self.time = time; self.weekday = weekday; self.monthDay = monthDay; self.timeZone = timeZone
    }
}

public struct LimitSubject: Decodable, Sendable, Identifiable, Hashable {
    public var id: String
    public var name: String
    public var email: String?
    public var override: Bool
    public var limitMicros: Int64?
    public var effectiveMicros: Int64?
    public var spentMicros: Int64
}

public struct SpendLimits: Decodable, Sendable, Hashable {
    public struct Period: Decodable, Sendable, Hashable { public var start: String; public var end: String }
    public var workspaceMicros: Int64?
    public var personDefaultMicros: Int64?
    public var automationDefaultMicros: Int64?
    public var reset: ResetSchedule
    public var period: Period
    public var workspaceSpentMicros: Int64
    public var people: [LimitSubject]
    public var automations: [LimitSubject]
}

// MARK: Rules

public enum AIRules {
    public static let families: [(id: String, title: String)] = [("anthropic", "Anthropic models"), ("openai", "OpenAI models"), ("open_weight", "Open-weight models")]

    public static func familyTitle(_ f: String) -> String { families.first { $0.id == f }?.title ?? f }

    /// What the connection form asks for, per kind.
    public struct KindFields: Equatable, Sendable {
        public var keyRequired: Bool
        public var region: Bool
        public var baseURLRequired: Bool
        public var baseURLPlaceholder: String
        public var keyPlaceholder: String
        public var note: String
    }

    public static func fields(_ kind: String) -> KindFields {
        switch kind {
        case "openai":
            return .init(keyRequired: true, region: false, baseURLRequired: false, baseURLPlaceholder: "https://api.openai.com/v1", keyPlaceholder: "sk-…",
                         note: "Any endpoint that speaks the OpenAI Responses API works; leave the address empty for OpenAI.")
        case "anthropic":
            return .init(keyRequired: true, region: false, baseURLRequired: false, baseURLPlaceholder: "https://api.anthropic.com", keyPlaceholder: "sk-ant-…",
                         note: "Use a key from your own Anthropic organization: usage bills there and its spend limits apply. Any Messages-compatible endpoint works too.")
        case "bedrock":
            return .init(keyRequired: true, region: true, baseURLRequired: false, baseURLPlaceholder: "https://bedrock-mantle.<region>.api.aws/anthropic", keyPlaceholder: "Amazon Bedrock API key",
                         note: "Claude in Amazon Bedrock with an Amazon Bedrock API key. Usage bills to your AWS account.")
        default:
            return .init(keyRequired: false, region: false, baseURLRequired: true, baseURLPlaceholder: "http://localhost:8000/v1", keyPlaceholder: "Optional",
                         note: "An OpenAI-compatible server (vLLM, Ollama, a hosted provider) that serves open-weight models.")
        }
    }

    /// The form can be saved (and tested): required fields are present. When editing, an empty
    /// key keeps the saved one.
    public static func canSave(kind: String, baseURL: String, region: String, key: String, editingWithKey: Bool) -> Bool {
        let f = fields(kind)
        let t = { (s: String) in s.trimmingCharacters(in: .whitespaces) }
        if f.baseURLRequired && t(baseURL).isEmpty { return false }
        if f.region && t(region).isEmpty && t(baseURL).isEmpty { return false }
        if f.keyRequired && t(key).isEmpty && !editingWithKey { return false }
        if !t(baseURL).isEmpty && !(t(baseURL).hasPrefix("https://") || t(baseURL).hasPrefix("http://")) { return false }
        return true
    }

    /// The JSON body for create, update or a draft test. Omitted key = keep; fields left empty
    /// are cleared on update.
    public static func providerBody(kind: String, name: String, baseURL: String, region: String, key: String, defaultModel: String?, forUpdate: Bool) -> [String: Any] {
        let t = { (s: String) in s.trimmingCharacters(in: .whitespaces) }
        var b: [String: Any] = ["kind": kind, "base_url": t(baseURL), "region": t(region)]
        if !t(name).isEmpty { b["name"] = t(name) }
        if !t(key).isEmpty { b["api_key"] = t(key) } else if !forUpdate { b["api_key"] = "" }
        b["default_model"] = defaultModel ?? ""
        return b
    }

    /// "$12.40", or four decimals under a cent ("$0.0140").
    public static func money(_ micros: Int64) -> String {
        let dollars = Double(micros) / 1_000_000
        if micros != 0 && abs(micros) < 10_000 { return String(format: "$%.4f", dollars) }
        let f = NumberFormatter()
        f.numberStyle = .decimal
        f.minimumFractionDigits = 2
        f.maximumFractionDigits = 2
        f.locale = Locale(identifier: "en_US")
        return "$" + (f.string(from: NSNumber(value: dollars)) ?? String(format: "%.2f", dollars))
    }

    public static func limitLabel(_ micros: Int64?) -> String { micros.map(money) ?? "No limit" }

    /// A typed dollar amount as micro-dollars. Empty means no limit (`.some(nil)`); text that is
    /// not an amount is `nil`.
    public static func parseDollars(_ s: String) -> Int64?? {
        let t = s.trimmingCharacters(in: .whitespaces).replacingOccurrences(of: "$", with: "").replacingOccurrences(of: ",", with: "")
        if t.isEmpty { return .some(nil) }
        guard let d = Double(t), d >= 0, d.isFinite, d < 1e9 else { return nil }
        return .some(Int64((d * 1_000_000).rounded()))
    }

    /// The limit as a field shows it: "20" or "12.5", empty for none.
    public static func dollarsText(_ micros: Int64?) -> String {
        guard let m = micros else { return "" }
        let d = Double(m) / 1_000_000
        return d == d.rounded() ? String(Int64(d)) : String(format: "%.2f", d)
    }

    public static let weekdays = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"]

    /// "Resets every month on day 1 at 00:00 (UTC)".
    public static func resetSummary(_ r: ResetSchedule) -> String {
        switch r.period {
        case "daily": return "Resets every day at \(r.time) (\(r.timeZone))"
        case "weekly": return "Resets every \(weekdays[max(0, min(6, r.weekday - 1))]) at \(r.time) (\(r.timeZone))"
        default:
            let day = r.monthDay >= 29 ? "day \(r.monthDay) (or the month's last day)" : "day \(r.monthDay)"
            return "Resets every month on \(day) at \(r.time) (\(r.timeZone))"
        }
    }

    public static func validTime(_ s: String) -> Bool {
        let p = s.split(separator: ":")
        guard s.count == 5, p.count == 2, let h = Int(p[0]), let m = Int(p[1]) else { return false }
        return (0..<24).contains(h) && (0..<60).contains(m)
    }

    /// The body for a bulk override change.
    public static func overrideBody(scope: String, ids: [String], limitMicros: Int64?, clear: Bool) -> [String: Any] {
        var b: [String: Any] = ["scope": scope, "ids": ids, "clear": clear]
        b["limit_micros"] = limitMicros.map { NSNumber(value: $0) } ?? NSNull()
        return b
    }

    /// Models the coding-model menu offers: enabled ones whose family has a connection.
    public static func selectableModels(_ s: AISettingsSnapshot) -> [AIModel] {
        let served = Set(s.families.filter { $0.source != "none" }.map(\.family))
        return s.models.filter { $0.enabled && served.contains($0.family) }
    }

    /// "Auto · Claude Opus 5.5" or the chosen model's label.
    public static func choiceLabel(_ s: AISettingsSnapshot) -> String {
        if s.codingModel == "auto" { return s.resolved.label.map { "Auto · \($0)" } ?? "Auto" }
        return s.models.first { $0.id == s.codingModel }?.label ?? s.codingModel
    }

    /// Where new work runs: "Claude Opus 5.5 through Anthropic org", or why it can't.
    public static func routeSummary(_ s: AISettingsSnapshot) -> String {
        guard s.resolved.ok, let label = s.resolved.label else { return s.resolved.message ?? "No AI provider is connected." }
        if s.resolved.source == "server" { return "\(label) through the server's default provider" }
        let name = s.providers.first { $0.id == s.resolved.source }?.name ?? "your connection"
        return "\(label) through \(name)"
    }

    /// How the connection form's Test runs.
    public struct DraftTestPlan: Equatable, Sendable {
        /// Test the saved connection as it stands: nothing in the form differs from it.
        public var savedId: String?
        /// Test the form's settings with the saved connection's key, which the form doesn't
        /// hold (the address or region changed, the key field was left empty).
        public var reuseKeyOf: String?
    }

    public static func draftTestPlan(editing: String?, kind: String, baseURL: String, region: String, key: String, saved: AIProvider?) -> DraftTestPlan {
        let t = { (s: String) in s.trimmingCharacters(in: .whitespaces) }
        guard let id = editing, t(key).isEmpty, let saved else { return DraftTestPlan() }
        if kind == saved.kind, t(baseURL) == (saved.baseUrl ?? ""), t(region) == (saved.region ?? "") { return DraftTestPlan(savedId: id) }
        return saved.hasKey ? DraftTestPlan(reuseKeyOf: id) : DraftTestPlan()
    }

    /// The draft test's body: the form's fields and `model`; when reusing a saved key, the
    /// connection's id (`provider_id`) and `use_saved_key`, so the server takes the stored key.
    /// Servers that don't know these fields ignore them and ask for a key.
    public static func draftTestBody(kind: String, name: String, baseURL: String, region: String, key: String, model: String?, plan: DraftTestPlan) -> [String: Any] {
        var b = providerBody(kind: kind, name: name, baseURL: baseURL, region: region, key: key, defaultModel: model, forUpdate: plan.reuseKeyOf != nil)
        if let model { b["model"] = model }
        if let id = plan.reuseKeyOf { b["provider_id"] = id; b["use_saved_key"] = true }
        return b
    }

    /// What the form shows when a draft test that meant to reuse the saved key was refused for
    /// lack of one: the server can't reuse keys yet.
    public static let retypeKeyNote = "Retype the key to test a new address. This server can't test an unsaved address with the saved key."

    public static func draftTestRefused(_ message: String, plan: DraftTestPlan) -> AITestResult? {
        guard plan.reuseKeyOf != nil, message.localizedCaseInsensitiveContains("needs an API key") || message.localizedCaseInsensitiveContains("api_key") else { return nil }
        return AITestResult(ok: false, message: retypeKeyNote)
    }

    /// Where a Test result shows: always the form ("draft"); on the saved connection's row too
    /// when the test ran on that connection as saved, so the row says "Connection works" and an
    /// older failure there doesn't linger.
    public static func testSlots(plan: DraftTestPlan) -> [String] {
        plan.savedId.map { ["draft", $0] } ?? ["draft"]
    }

    /// What the saved connection's row shows once the form is saved: the form's last test when
    /// it worked (those settings are now the saved ones), else nothing, so an older result
    /// from before the change doesn't linger.
    public static func rowResultAfterSave(draftResult: AITestResult?) -> AITestResult? {
        draftResult?.ok == true ? draftResult : nil
    }

    /// A call or message time in the session detail, in this device's time zone like the
    /// session rows ("Dec 9, 14:05"), not the server's UTC stamp.
    public static func localTime(_ iso: String, timeZone: TimeZone = .current, locale: Locale = .current) -> String {
        guard let d = ISO8601.parse(iso) else { return iso }
        let f = DateFormatter()
        f.locale = locale
        f.timeZone = timeZone
        f.setLocalizedDateFormatFromTemplate("MMMdHHmm")
        return f.string(from: d)
    }

    /// The blocked banner of a session waiting at a spend limit. It reads neutrally when the
    /// session is someone else's ("Spend limit reached for Jonas"), instead of the server's
    /// "Your … limit", which speaks to the session's owner.
    public static func blockedBanner(_ d: AISessionDetail, meId: String?) -> (title: String, message: String)? {
        guard let b = d.blocked else { return nil }
        let amounts = "\(money(b.spentMicros)) of \(money(b.limitMicros))"
        let rest = "New agent work waits until the limit is raised or it resets; then reply or run it again."
        switch b.scope {
        case "person":
            if let owner = d.userId, owner != meId {
                let name = d.userName ?? "this person"
                return ("Spend limit reached for \(name): \(amounts)", "\(name)'s AI spend limit is reached. \(rest)")
            }
            return ("Your spend limit is reached: \(amounts)", b.message)
        case "workspace":
            return ("Workspace spend limit reached: \(amounts)", b.message)
        default:
            let name = d.automationName ?? "this automation"
            return ("Spend limit reached for \(name): \(amounts)", "\(name)'s AI spend limit is reached. \(rest)")
        }
    }

    /// "Tested 3 min ago", "Test failed: …", "Not tested yet".
    public static func testStatus(_ p: AIProvider, now: Date = Date()) -> String {
        guard let at = p.lastTestAt.flatMap(ISO8601.parse) else { return "Not tested yet" }
        let ago = RelativeDateTimeFormatter().localizedString(for: at, relativeTo: now)
        if p.lastTestOk == true { return "Connection works · tested \(ago)" }
        return "Test failed \(ago): \(p.lastTestError ?? "unknown error")"
    }

    public static let groups: [(id: String, title: String)] = [("none", "No grouping"), ("team", "Team"), ("feature", "Feature"), ("actor", "Person or automation"), ("model", "Model")]
    public static let buckets: [(id: String, title: String)] = [("day", "Daily"), ("week", "Weekly"), ("month", "Monthly")]
    public static let metrics: [(id: String, title: String)] = [("spend", "Spend"), ("sessions", "Sessions"), ("average", "Avg per session")]

    /// At most this many series get their own colour; the rest fold into "Other".
    public static let maxSeries = 7

    /// One bar segment for the chart: groups beyond the top `maxSeries` by spend fold into
    /// "Other", so a series keeps its colour slot (its rank in the totals) whatever the metric.
    public struct Segment: Hashable, Sendable, Identifiable {
        public var bucket: String
        public var key: String
        public var label: String
        public var slot: Int
        public var value: Double
        public var id: String { bucket + "|" + key }
    }

    public static func segments(_ r: UsageReport, metric: String) -> [Segment] {
        let ranked = r.groups.map(\.key)
        let top = Array(ranked.prefix(maxSeries))
        let label = Dictionary(uniqueKeysWithValues: r.groups.map { ($0.key, $0.label) })
        var acc: [String: (label: String, slot: Int, spend: Int64, sessions: Int)] = [:]
        for p in r.points {
            let inTop = top.firstIndex(of: p.key)
            let key = inTop != nil ? p.key : "other"
            let k = p.bucket + "|" + key
            var e = acc[k] ?? (inTop != nil ? label[p.key] ?? p.key : "Other", inTop ?? maxSeries, 0, 0)
            e.spend += p.spendMicros
            e.sessions += p.sessions
            acc[k] = e
        }
        return acc.map { k, e in
            let parts = k.split(separator: "|", maxSplits: 1).map(String.init)
            let value: Double
            switch metric {
            case "sessions": value = Double(e.sessions)
            case "average": value = e.sessions > 0 ? Double(e.spend) / Double(e.sessions) / 1_000_000 : 0
            default: value = Double(e.spend) / 1_000_000
            }
            return Segment(bucket: parts[0], key: parts[1], label: e.label, slot: e.slot, value: value)
        }
        .sorted { ($0.bucket, $0.slot) < ($1.bucket, $1.slot) }
    }

    /// The query string for the explorer, sessions and export.
    public static func usageQuery(from: String, to: String, bucket: String, group: String, kind: String? = nil) -> String {
        var items = [URLQueryItem(name: "from", value: from), URLQueryItem(name: "to", value: to), URLQueryItem(name: "bucket", value: bucket), URLQueryItem(name: "group", value: group)]
        if let kind { items.append(URLQueryItem(name: "kind", value: kind)) }
        var c = URLComponents()
        c.queryItems = items
        return c.percentEncodedQuery ?? ""
    }

    /// The range a preset covers, as `YYYY-MM-DD` in `tz`.
    public static func range(_ preset: String, now: Date = Date(), tz: TimeZone) -> (from: String, to: String) {
        var cal = Calendar(identifier: .gregorian)
        cal.timeZone = tz
        let f = DateFormatter()
        f.calendar = cal
        f.timeZone = tz
        f.locale = Locale(identifier: "en_US_POSIX")
        f.dateFormat = "yyyy-MM-dd"
        let today = cal.startOfDay(for: now)
        let from: Date
        switch preset {
        case "7d": from = cal.date(byAdding: .day, value: -6, to: today)!
        case "month": from = cal.date(from: cal.dateComponents([.year, .month], from: today))!
        case "90d": from = cal.date(byAdding: .day, value: -89, to: today)!
        default: from = cal.date(byAdding: .day, value: -29, to: today)!
        }
        return (f.string(from: from), f.string(from: today))
    }

    public static let ranges: [(id: String, title: String)] = [("7d", "Last 7 days"), ("30d", "Last 30 days"), ("month", "This month"), ("90d", "Last 90 days")]
}

enum ISO8601 {
    static func parse(_ s: String) -> Date? {
        let f = ISO8601DateFormatter()
        f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        return f.date(from: s) ?? ISO8601DateFormatter().date(from: s)
    }
}

// MARK: HTTP

public enum AIGatewayAPI {
    /// A JSON body from a dictionary (encode before crossing into async calls).
    public static func json(_ body: [String: Any]) -> Data { (try? JSONSerialization.data(withJSONObject: body)) ?? Data("{}".utf8) }

    private static func call<T: Decodable>(_ c: ServerConfig, _ path: String, _ method: String, _ body: Data?, _ type: T.Type, session: URLSession) async throws -> T {
        let data = try await Membership.send(c.url, path, method: method, body: body, token: c.token, session: session)
        return try decoder.decode(T.self, from: data)
    }

    public static func settings(_ c: ServerConfig, session: URLSession = .shared) async throws -> AISettingsSnapshot {
        try await call(c, "/api/ai/settings", "GET", nil, AISettingsSnapshot.self, session: session)
    }

    public static func setCodingModel(_ c: ServerConfig, _ id: String, session: URLSession = .shared) async throws -> AISettingsSnapshot {
        try await call(c, "/api/ai/settings", "PUT", json(["coding_model": id]), AISettingsSnapshot.self, session: session)
    }

    public static func createProvider(_ c: ServerConfig, _ body: Data, session: URLSession = .shared) async throws {
        _ = try await Membership.send(c.url, "/api/ai/providers", method: "POST", body: body, token: c.token, session: session)
    }

    public static func updateProvider(_ c: ServerConfig, id: String, _ body: Data, session: URLSession = .shared) async throws {
        _ = try await Membership.send(c.url, "/api/ai/providers/\(id)", method: "PATCH", body: body, token: c.token, session: session)
    }

    public static func deleteProvider(_ c: ServerConfig, id: String, session: URLSession = .shared) async throws {
        _ = try await Membership.send(c.url, "/api/ai/providers/\(id)", method: "DELETE", body: nil, token: c.token, session: session)
    }

    public static func testProvider(_ c: ServerConfig, id: String, session: URLSession = .shared) async throws -> AITestResult {
        try await call(c, "/api/ai/providers/\(id)/test", "POST", Data("{}".utf8), AITestResult.self, session: session)
    }

    public static func testDraft(_ c: ServerConfig, _ body: Data, session: URLSession = .shared) async throws -> AITestResult {
        try await call(c, "/api/ai/providers/test", "POST", body, AITestResult.self, session: session)
    }

    public static func setModel(_ c: ServerConfig, id: String, enabled: Bool, session: URLSession = .shared) async throws {
        _ = try await Membership.send(c.url, "/api/ai/models", method: "POST", body: json(["id": id, "enabled": enabled]), token: c.token, session: session)
    }

    public static func usage(_ c: ServerConfig, query: String, session: URLSession = .shared) async throws -> UsageReport {
        try await call(c, "/api/ai/usage?\(query)", "GET", nil, UsageReport.self, session: session)
    }

    public static func sessions(_ c: ServerConfig, query: String, session: URLSession = .shared) async throws -> [UsageSession] {
        struct R: Decodable { var sessions: [UsageSession] }
        return try await call(c, "/api/ai/usage/sessions?\(query)", "GET", nil, R.self, session: session).sessions
    }

    public static func exportCSV(_ c: ServerConfig, query: String, session: URLSession = .shared) async throws -> Data {
        try await Membership.send(c.url, "/api/ai/usage/export.csv?\(query)", method: "GET", body: nil, token: c.token, session: session)
    }

    public static func sessionDetail(_ c: ServerConfig, id: String, session: URLSession = .shared) async throws -> AISessionDetail {
        try await call(c, "/api/ai/sessions/\(id)", "GET", nil, AISessionDetail.self, session: session)
    }

    /// A manual run of a session; `prompt` makes it a reply.
    public static func runSession(_ c: ServerConfig, id: String, prompt: String?, session: URLSession = .shared) async throws {
        if let prompt {
            _ = try await Membership.send(c.url, "/api/ai/sessions/\(id)/reply", method: "POST", body: json(["prompt": prompt]), token: c.token, session: session)
        } else {
            _ = try await Membership.send(c.url, "/api/ai/sessions/\(id)/run", method: "POST", body: nil, token: c.token, session: session)
        }
    }

    public static func limits(_ c: ServerConfig, session: URLSession = .shared) async throws -> SpendLimits {
        try await call(c, "/api/ai/limits", "GET", nil, SpendLimits.self, session: session)
    }

    public static func putLimits(_ c: ServerConfig, _ body: Data, session: URLSession = .shared) async throws -> SpendLimits {
        try await call(c, "/api/ai/limits", "PUT", body, SpendLimits.self, session: session)
    }

    public static func putOverrides(_ c: ServerConfig, _ body: Data, session: URLSession = .shared) async throws -> SpendLimits {
        try await call(c, "/api/ai/limits/overrides", "PUT", body, SpendLimits.self, session: session)
    }
}
