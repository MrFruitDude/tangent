import Foundation
import Testing
@testable import TangentKit

private func hook(_ id: String, url: String, team: String? = nil, types: [String] = ["Issue"]) -> Webhook {
    Webhook(id: id, label: nil, url: url, secret: "s", enabled: true, allPublicTeams: team == nil, resourceTypes: types,
            team: team.map { Webhook.TeamRef(id: $0, key: "TNG", name: "Tangent") }, createdAt: "2026-12-09T00:00:00Z", failures: [])
}

@Test func webhookFormChecksURLLabelTypesDuplicatesAndQuotas() {
    let none: [Webhook] = []
    #expect(WebhookRules.problem(label: "", url: "ftp://x", types: ["Issue"], teamId: nil, existing: none) == "Enter an http(s) URL")
    #expect(WebhookRules.problem(label: "", url: "https://", types: ["Issue"], teamId: nil, existing: none) == "Enter an http(s) URL")
    #expect(WebhookRules.problem(label: String(repeating: "a", count: 65), url: "https://h.example/x", types: ["Issue"], teamId: nil, existing: none)?.contains("64") == true)
    #expect(WebhookRules.problem(label: "see https://x", url: "https://h.example/x", types: ["Issue"], teamId: nil, existing: none) == "A label can't contain a URL")
    #expect(WebhookRules.problem(label: "Deploys", url: "https://h.example/x", types: [], teamId: nil, existing: none) == "Pick at least one resource type")
    #expect(WebhookRules.problem(label: "Deploys", url: "https://h.example/x", types: ["Issue"], teamId: nil, existing: none) == nil)
    // The same URL is fine for another scope, not for the same one.
    let one = [hook("a", url: "https://h.example/x")]
    #expect(WebhookRules.problem(label: "", url: "https://h.example/x", types: ["Issue"], teamId: nil, existing: one) != nil)
    #expect(WebhookRules.problem(label: "", url: "https://h.example/x", types: ["Issue"], teamId: "t", existing: one) == nil)
    // 30 per team, 50 in all.
    let team = (0..<30).map { hook("t\($0)", url: "https://h.example/\($0)", team: "t") }
    #expect(WebhookRules.problem(label: "", url: "https://h.example/new", types: ["Issue"], teamId: "t", existing: team) == "A team can have at most 30 webhooks")
    #expect(WebhookRules.problem(label: "", url: "https://h.example/new", types: ["Issue"], teamId: nil, existing: team) == nil)
    let all = team + (0..<20).map { hook("w\($0)", url: "https://w.example/\($0)") }
    #expect(WebhookRules.problem(label: "", url: "https://h.example/new", types: ["Issue"], teamId: nil, existing: all) == "A workspace can have at most 50 webhooks")
}

@Test func webhookCreateInputScopesToATeamOrAllPublicTeams() {
    let all = WebhookRules.createInput(label: "  Deploys ", url: " https://h.example/x ", types: ["Comment", "Issue"], teamId: nil)
    #expect(all["url"] as? String == "https://h.example/x" && all["label"] as? String == "Deploys")
    #expect(all["allPublicTeams"] as? Bool == true && all["teamId"] == nil)
    #expect(all["resourceTypes"] as? [String] == ["Issue", "Comment"], "menu order")
    let team = WebhookRules.createInput(label: "", url: "https://h.example/x", types: ["Issue"], teamId: "t")
    #expect(team["teamId"] as? String == "t" && team["allPublicTeams"] == nil && team["label"] == nil)
}

@Test func webhooksReadAsSummaries() {
    #expect(WebhookRules.summary(["Comment", "Issue"]) == "Issues, Comments")
    #expect(WebhookRules.summary(["Issue", "Comment", "Project", "Cycle"]) == "4 resource types")
    #expect(WebhookRules.summary([]) == "No resource types")
    #expect(hook("a", url: "https://hooks.example.com/x").title == "hooks.example.com")
    #expect(hook("a", url: "https://h.example/x", team: "t").scope == "Tangent")
    #expect(hook("a", url: "https://h.example/x").scope == "All public teams")
    let f = Webhook.Failure(id: "f", createdAt: "", executionId: "e", httpStatus: 503, responseOrError: "the server answered HTTP 503")
    #expect(WebhookRules.failureLine(f) == "HTTP 503 · the server answered HTTP 503")
    let n = InboxNotification(row: ["id": "n", "user_id": "u", "kind": "webhook_disabled", "data": .object(["label": "Deploys", "failed_deliveries": 10])])!
    #expect(n.kind == .webhookDisabled && n.kind.title == "Webhook turned off")
    #expect(n.webhookDisabledSentence == "Tangent turned off the webhook Deploys: 10 deliveries in a row failed")
}

/// Wave 14 defect: a member's REST hook follows that person's teams; the list says so instead of
/// "All public teams", and it doesn't count against the admins' quota.
@Test func restHooksReadAsFollowingTheirCreatorsTeams() throws {
    let json: [String: Any] = ["id": "w", "label": "Zapier: New issue", "url": "https://hooks.zapier.com/x", "enabled": true, "allPublicTeams": true,
                               "resourceTypes": ["Issue"], "createdAt": "2026-12-09T00:00:00Z", "team": NSNull(), "failures": [],
                               "followsCreator": true, "creator": ["id": "u", "name": "Sam Member"]]
    let w = try WebhooksAPI.decode(json, Webhook.self)
    #expect(w.scope == "Follows Sam Member's teams")
    var narrowed = w
    narrowed.team = Webhook.TeamRef(id: "t", key: "TNG", name: "Tangent")
    #expect(narrowed.scope == "Tangent")
    let rest = (0..<50).map { i -> Webhook in
        var h = hook("r\(i)", url: "https://zap.example/\(i)")
        h.followsCreator = true
        return h
    }
    #expect(WebhookRules.problem(label: "", url: "https://h.example/new", types: ["Issue"], teamId: nil, existing: rest) == nil)
}

@Test func webhooksDecodeFromTheGraphQLShape() throws {
    let json: [String: Any] = ["id": "w", "label": NSNull(), "url": "https://h.example/x", "secret": "tangent_wh_1", "enabled": false, "allPublicTeams": true,
                               "resourceTypes": ["Issue"], "createdAt": "2026-12-09T00:00:00Z", "team": NSNull(),
                               "failures": [["id": "f", "createdAt": "2026-12-09T00:00:00Z", "executionId": "e", "httpStatus": 500.0, "responseOrError": "x"]]]
    let w = try WebhooksAPI.decode(json, Webhook.self)
    #expect(w.enabled == false && w.team == nil && w.failures.first?.httpStatus == 500)
}
