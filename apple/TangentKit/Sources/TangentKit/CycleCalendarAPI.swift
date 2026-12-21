import Foundation

/// Your private cycle calendar for a team: an .ics feed at a secret address of your own, plus
/// the same address as a webcal link, a Google Calendar subscribe link and a one-off .ics
/// download (server/src/calendar.rs).
public struct CycleCalendarFeed: Decodable, Equatable, Sendable {
    public var url: String
    public var webcal: String
    public var google: String
    public var name: String
    /// The feed as an .ics attachment; servers from before per-person addresses don't send it.
    public var download: String?

    /// Where "Download .ics" goes.
    public var downloadURL: String { download ?? url + "?download=1" }
}

public enum CycleCalendarAPI {
    /// Your feed for the team; the server creates your secret address on first request.
    public static func feed(_ config: ServerConfig, team: String, session: URLSession = .shared) async throws -> CycleCalendarFeed {
        let data = try await Membership.send(config.url, "/api/teams/\(team)/calendar", method: "GET", body: nil, token: config.token, session: session)
        return try JSONDecoder().decode(CycleCalendarFeed.self, from: data)
    }

    /// Replace your secret address: calendars subscribed to your old one stop updating.
    public static func rotate(_ config: ServerConfig, team: String, session: URLSession = .shared) async throws -> CycleCalendarFeed {
        let data = try await Membership.send(config.url, "/api/teams/\(team)/calendar/rotate", method: "POST", body: nil, token: config.token, session: session)
        return try JSONDecoder().decode(CycleCalendarFeed.self, from: data)
    }
}
