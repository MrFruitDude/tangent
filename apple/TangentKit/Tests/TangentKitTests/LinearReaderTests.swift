import Foundation
import Testing
@testable import TangentKit

private let org = #"{"id":"workspace","name":"Example"}"#
private let teamA = #"{"id":"a","key":"APP","name":"Apple"}"#
private let teamB = #"{"id":"b","key":"WEB","name":"Web"}"#

private func fixture(_ field: String, nodes: [String], next: String? = nil) -> (Data, Int) {
    let cursor = next.map { "\"\($0)\"" } ?? "null"
    let json = """
    {"data":{"organization":\(org),"\(field)":{"nodes":[\(nodes.joined(separator: ","))],
    "pageInfo":{"hasNextPage":\(next != nil),"endCursor":\(cursor)}}}}
    """
    return (Data(json.utf8), 200)
}

private func variables(_ request: URLRequest) throws -> [String: Any] {
    #expect(request.url?.absoluteString == "https://api.linear.app/graphql")
    #expect(request.httpMethod == "POST")
    #expect(request.value(forHTTPHeaderField: "Authorization") == "fixture-key")
    let body = try #require(request.httpBody)
    #expect(!String(decoding: body, as: UTF8.self).contains("fixture-key"))
    let data = try #require(JSONSerialization.jsonObject(with: body) as? [String: Any])
    let query = try #require(data["query"] as? String)
    #expect(query.trimmingCharacters(in: .whitespacesAndNewlines).hasPrefix("query "))
    #expect(!query.contains("mutation"))
    return try #require(data["variables"] as? [String: Any])
}

@Test func linearReaderTeamPagesAndSelection() async throws {
    let reader = LinearReader(key: " fixture-key\n") { request in
        let vars = try variables(request)
        if let cursor = vars["after"] as? String {
            #expect(cursor == "p2")
            return fixture("teams", nodes: [teamA, teamB])
        }
        return fixture("teams", nodes: [teamB], next: "p2")
    }
    let directory = try await reader.directory()
    #expect(directory.teams.map(\.key) == ["APP", "WEB"])
    let connection = LinearReader.Connection(organization: directory.organization, teams: directory.teams, key: "fixture-key")
    let saved = try JSONEncoder().encode(connection.selecting([directory.teams[1]]))
    let restored = try JSONDecoder().decode(LinearReader.Connection.self, from: saved)
    #expect(restored.teams.map(\.id) == ["b"])
    #expect(restored.id == "workspace")
}

private func issue(_ team: String, _ url: String) -> String {
    """
    {"id":"\(team == teamA ? "1" : "2")","identifier":"APP-1","title":"\(String(repeating: "界🧪", count: 400))",
    "url":"\(url)","team":\(team),"state":{"name":"Done","color":"#00ff00"},"updatedAt":"2026-01-01"}
    """
}

@Test func linearReaderCombinesTeamsAndRestrictsLinks() async throws {
    let reader = LinearReader(key: "fixture-key") { request in
        let vars = try variables(request)
        #expect(vars["teams"] as? [String] == ["a", "b"])
        #expect(vars["after"] as? String == "p1")
        return fixture("issues", nodes: [issue(teamA, "https://linear.app/test/issue/APP-1"),
                                         issue(teamB, "https://linear.app@invalid.example/path")], next: "p2")
    }
    let page = try await reader.issues(organizationID: "workspace", teams: ["b", "a"], after: "p1")
    #expect(page.next == "p2")
    #expect(page.rows.map(\.team.key) == ["APP", "WEB"])
    #expect(page.rows.first?.link?.host == "linear.app")
    #expect(page.rows.last?.link == nil)
}

@Test func linearReaderRejectsScopeChangesAndEmptySelection() async {
    let reader = LinearReader(key: "fixture-key") { _ in
        fixture("issues", nodes: [issue(teamB, "file:///tmp/no")])
    }
    for (workspace, teams) in [("another", ["b"]), ("workspace", ["a"]), ("workspace", [])] {
        await #expect(throws: LinearReader.Failure.teamAccess) {
            try await reader.issues(organizationID: workspace, teams: Set(teams))
        }
    }
}

@Test func linearReaderRejectsStalledPagination() async {
    let reader = LinearReader(key: "fixture-key") { _ in fixture("teams", nodes: [teamA], next: "loop") }
    await #expect(throws: LinearReader.Failure.invalidResponse) { try await reader.directory() }
}

@Test func linearReaderRejectsPartialResultsAndRedactsErrors() async {
    let partial = String(decoding: fixture("teams", nodes: [teamA]).0.dropLast(), as: UTF8.self)
        + #","errors":[{"message":"sensitive details"}]}"#
    let cases: [(Int, String, LinearReader.Failure)] = [
        (200, partial, .invalidResponse), (401, "fixture-key", .denied), (403, "", .denied),
        (429, "", .busy), (502, "", .unavailable), (302, "", .invalidResponse),
        (400, #"{"errors":[{"extensions":{"code":"RATELIMITED"}}]}"#, .busy)
    ]
    for (status, json, expected) in cases {
        let reader = LinearReader(key: "fixture-key") { _ in (Data(json.utf8), status) }
        await #expect(throws: expected) { try await reader.directory() }
    }
}
