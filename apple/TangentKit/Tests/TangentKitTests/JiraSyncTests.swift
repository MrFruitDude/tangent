import Foundation
import Testing
@testable import TangentKit

// INT-28 to INT-40: what Settings › Integrations › Jira reads from `GET /api/jira` and the banner
// reads from `GET /api/jira/items/{kind}/{id}` (shapes from server/src/jira_sync/mod.rs
// `overview_json` and `item_json`).

@Test func jiraOverviewDecodesSitesMappingsAndYourAccount() throws {
    let served = """
    {"may_manage": true,
     "sites": [{"id": "s1", "host": "acme.atlassian.net", "kind": "cloud", "my_account": {"account_id": "acc-sam", "display_name": "Sam Jira"},
                "service_account": false, "manual_webhook": false, "webhook": "installed", "webhook_url": "https://t.test/api/jira/webhook/s1/x",
                "jql": "labels = Bug", "enabled_by": "Ada Admin", "status": "active", "last_error": null, "metadata_at": "2026-12-10T09:00:00.000Z",
                "spaces": [{"key": "ENG", "name": "Engineering", "id": "10000"}, {"key": "OPS", "name": "Operations", "id": "10010"}],
                "priorities": 5, "fields": 2},
               {"id": "s2", "host": "jira.corp.test/second", "kind": "server", "my_account": null, "service_account": true, "manual_webhook": true,
                "webhook": "awaiting_secret", "spaces": [], "status": "active"}],
     "mappings": [{"id": "m1", "site_id": "s1", "host": "acme.atlassian.net", "space_key": "ENG", "space_name": "Engineering", "team_id": "t1",
                   "team_key": "TNG", "team_name": "Tangent", "direction": "both", "sync_issues": true, "synced": 3, "errors": 1}]}
    """
    let o = try JiraOverview.decode(Data(served.utf8))
    #expect(o.mayManage && o.sites.count == 2 && o.mappings.count == 1)
    let s = o.sites[0]
    #expect(s.host == "acme.atlassian.net" && s.myAccount == "Sam Jira" && s.myAccountId == "acc-sam")
    #expect(s.jql == "labels = Bug" && s.webhook == "installed" && s.spaces.map(\.key) == ["ENG", "OPS"])
    #expect(s.summary == "Jira Cloud · enabled by Ada Admin · 2 spaces")
    let now = Dates.parse("2026-12-10T09:05:00.000Z")!
    #expect(s.metadataLine(now: now).hasPrefix("5 priorities and 2 fields, read "))
    #expect(o.sites[1].awaitingSecret && o.sites[1].summary == "Waiting for the webhook secret from your Jira admin")
    #expect(o.sites[1].kindLabel == "Jira Server" && o.sites[1].myAccount == nil)
    let m = o.mappings[0]
    #expect(m.twoWay && m.teamKey == "TNG" && m.spaceName == "Engineering")
    #expect(m.detail == "Two-way: new issues on either side · 3 synced issues · 1 in error")
    #expect(o.unmappedSpaces(site: "s1").map(\.key) == ["OPS"], "each space maps to one team")
}

@Test func jiraConnectAnswerCarriesTheManualWebhookURL() throws {
    let served = #"{"site_id": "s9", "webhook_url": "https://t.test/api/jira/webhook/s9/tok", "overview": {"may_manage": true, "sites": [{"id": "s9", "host": "x.atlassian.net", "kind": "cloud", "webhook": "awaiting_secret"}], "mappings": []}}"#
    let o = try JiraOverview.decode(Data(served.utf8))
    #expect(o.pendingWebhookURL == "https://t.test/api/jira/webhook/s9/tok")
    #expect(o.sites.first?.awaitingSecret == true)
    let failing = try JiraOverview.decode(Data(#"{"may_manage": true, "sites": [{"id": "a", "host": "h", "kind": "cloud", "status": "error", "last_error": "HTTP 401 after 1 attempt(s)"}], "mappings": []}"#.utf8))
    #expect(failing.sites[0].summary == "Needs attention: HTTP 401 after 1 attempt(s)")
}

@Test func jiraBannerSaysLinkStateAndErrors() throws {
    let ok = try JiraItemStatus.decode(Data(#"{"linked": true, "key": "ENG-1", "url": "https://acme.atlassian.net/browse/ENG-1", "host": "acme.atlassian.net", "state": "synced", "direction": "jira", "account_linked": true}"#.utf8))
    #expect(ok.title == "Synced with ENG-1 in Jira" && ok.detail == nil && !ok.isError)
    var unlinked = ok
    unlinked.accountLinked = false
    #expect(unlinked.detail?.contains("Link your Atlassian account") == true)
    let bad = try JiraItemStatus.decode(Data(#"{"linked": true, "key": "ENG-1", "state": "error", "error": "Jira refused permission (HTTP 403): check that the connected account can browse, create and edit issues in this space", "account_linked": true}"#.utf8))
    #expect(bad.isError && bad.title == "Jira sync stopped for ENG-1" && bad.detail?.contains("HTTP 403") == true)
    let none = try JiraItemStatus.decode(Data(#"{"linked": false}"#.utf8))
    #expect(!none.linked && none.title.isEmpty)
}

@Test func jiraConnectFormRules() {
    #expect(!JiraRules.connectReady(host: "acme.atlassian.net", token: "t", email: "", kind: "cloud", serviceAccount: false), "Cloud tokens need the account email")
    #expect(JiraRules.connectReady(host: "acme.atlassian.net", token: "t", email: "a@acme.test", kind: "cloud", serviceAccount: false))
    #expect(JiraRules.connectReady(host: "acme.atlassian.net", token: "t", email: "", kind: "cloud", serviceAccount: true))
    #expect(JiraRules.connectReady(host: "jira.corp", token: "pat", email: "", kind: "server", serviceAccount: false))
    #expect(!JiraRules.connectReady(host: " ", token: "t", email: "a", kind: "cloud", serviceAccount: false))
    #expect(JiraRules.manualWebhook(requested: false, serviceAccount: true), "service accounts can't create webhooks")
    #expect(!JiraRules.manualWebhook(requested: false, serviceAccount: false))
    #expect(JiraRules.directionLabel("jira") == "One-way: new issues come from Jira")
}

@Test func jiraComponentLabelsLoseGroupAndDeleteInLabelSettings() throws {
    let json = #"{"may_manage":false,"sites":[],"mappings":[],"component_labels":["comp-1"]}"#
    let o = try JiraOverview.decode(Data(json.utf8))
    #expect(o.componentLabelIds == ["comp-1"])
    let locked = JiraRules.labelActions(["lbl-bug", "comp-1"], components: o.componentLabelIds)
    #expect(locked == JiraRules.LabelActions(group: false, delete: false, rename: false, move: false), "one component in the selection locks the bulk actions")
    #expect(JiraRules.labelActions(["lbl-bug"], components: o.componentLabelIds) == JiraRules.LabelActions())
    // An older server without the list locks nothing (it still refuses).
    #expect(try JiraOverview.decode(Data(#"{"sites":[]}"#.utf8)).componentLabelIds.isEmpty)
}
