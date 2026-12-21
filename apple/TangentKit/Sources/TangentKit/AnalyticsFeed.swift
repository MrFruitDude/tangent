import Foundation

// The spreadsheet analytics feed (INS-18, `server/src/analytics_feed.rs`): an hourly-refreshed
// copy of the public teams' issues and projects at secret addresses, as CSV for a spreadsheet's
// import-from-URL, and as one XLSX workbook. Admins turn it on, refresh it now, give it a new
// address, or turn it off, in Settings › Import / Export.

public struct AnalyticsFeedStatus: Decodable, Sendable, Equatable {
    public struct URLs: Decodable, Sendable, Equatable {
        public var issuesCSV: String
        public var projectsCSV: String
        public var xlsx: String
        enum CodingKeys: String, CodingKey { case issuesCSV = "issues_csv", projectsCSV = "projects_csv", xlsx }
    }

    public var enabled: Bool
    public var includeProjects: Bool
    public var urls: URLs?
    public var issues: Int
    public var projects: Int
    public var refreshedAt: Date?
    public var nextRefreshAt: Date?

    enum CodingKeys: String, CodingKey {
        case enabled, includeProjects = "include_projects", urls, issues, projects, refreshedAt = "refreshed_at", nextRefreshAt = "next_refresh_at"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        enabled = try c.decodeIfPresent(Bool.self, forKey: .enabled) ?? false
        includeProjects = try c.decodeIfPresent(Bool.self, forKey: .includeProjects) ?? true
        urls = try c.decodeIfPresent(URLs.self, forKey: .urls)
        issues = try c.decodeIfPresent(Int.self, forKey: .issues) ?? 0
        projects = try c.decodeIfPresent(Int.self, forKey: .projects) ?? 0
        refreshedAt = Dates.parse(try c.decodeIfPresent(String.self, forKey: .refreshedAt))
        nextRefreshAt = Dates.parse(try c.decodeIfPresent(String.self, forKey: .nextRefreshAt))
    }

    /// "312 issues and 14 projects, refreshed 10:04 UTC; next refresh after 11:04 if anything changed."
    public func summary(calendar: Calendar = .current) -> String {
        guard enabled else { return "Off. Turn it on to get addresses a spreadsheet can import every hour." }
        let f = DateFormatter()
        f.calendar = calendar
        f.timeZone = TimeZone(identifier: "UTC")
        f.dateFormat = "HH:mm"
        var parts = "\(issues) issue\(issues == 1 ? "" : "s")"
        if includeProjects { parts += " and \(projects) project\(projects == 1 ? "" : "s")" }
        if let r = refreshedAt { parts += ", refreshed \(f.string(from: r)) UTC" }
        if let n = nextRefreshAt { parts += "; next refresh after \(f.string(from: n)) UTC if anything changed" }
        return parts + "."
    }
}

extension SyncEngine {
    private func feedCall(_ path: String, method: String = "GET", body: [String: Any]? = nil) async throws -> AnalyticsFeedStatus {
        let data = try body.map { try JSONSerialization.data(withJSONObject: $0) }
        guard let req = request(path, method: method, body: data) else { throw SyncError.badResponse(0) }
        return try JSONDecoder().decode(AnalyticsFeedStatus.self, from: try await send(req))
    }

    public func analyticsFeed() async throws -> AnalyticsFeedStatus { try await feedCall("/api/admin/analytics-feed") }

    public func setAnalyticsFeed(enabled: Bool? = nil, includeProjects: Bool? = nil) async throws -> AnalyticsFeedStatus {
        var body: [String: Any] = [:]
        if let enabled { body["enabled"] = enabled }
        if let includeProjects { body["include_projects"] = includeProjects }
        return try await feedCall("/api/admin/analytics-feed", method: "POST", body: body)
    }

    public func refreshAnalyticsFeed() async throws -> AnalyticsFeedStatus { try await feedCall("/api/admin/analytics-feed/refresh", method: "POST") }

    public func rotateAnalyticsFeed() async throws -> AnalyticsFeedStatus { try await feedCall("/api/admin/analytics-feed/rotate", method: "POST") }
}
