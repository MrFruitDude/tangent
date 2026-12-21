import Foundation
import Testing
@testable import TangentKit

// ASK-04, 05, 07, 09, 14, 18, 22, 23, CUST-16: what Settings › Asks › Slack reads from
// `GET /api/slack/asks-config` (server/src/chat/asks.rs `config_json`) and the edits it sends.

private let served = """
{
  "options": {"auto_join": true, "agent": true, "external_actions": false, "customer_visibility": "slack_members", "unfurls": false},
  "workspaces": [{"workspace_id": "T0ACME", "name": "Acme", "asks_allowed": true}, {"workspace_id": "T0BETA", "name": "Beta", "asks_allowed": false}],
  "channels": [
    {"workspace_id": "T0ACME", "channel_id": "C0HELP", "name": "help-desk", "is_private": false, "is_shared": false, "intake_channel_id": "ch-help"},
    {"workspace_id": "T0ACME", "channel_id": "C0PRIV", "name": "hr-private", "is_private": true, "is_shared": false, "intake_channel_id": null},
    {"workspace_id": "T0ACME", "channel_id": "C0EXT", "name": "partner-acme", "is_private": false, "is_shared": true, "intake_channel_id": null}
  ],
  "channel_options": {
    "slack-public": {"emoji": true, "pings": ["left_triage", "completed", "canceled"], "customer_id": null, "workspace_id": null, "slack_channel_id": null, "is_private": false},
    "ch-help": {"emoji": false, "pings": ["completed"], "customer_id": "acme", "workspace_id": "T0ACME", "slack_channel_id": "C0HELP", "is_private": false},
    "ch-hr": {"emoji": true, "pings": ["completed"], "customer_id": null, "workspace_id": "T0ACME", "slack_channel_id": "C0PRIV", "is_private": true}
  },
  "public_channel_id": "slack-public"
}
"""

@Test func slackAsksConfigDecodesWhatTheServerSends() throws {
    let c = try SlackAsksConfig.decode(Data(served.utf8))
    #expect(c.options.autoJoin && c.options.agent && !c.options.externalActions && !c.options.unfurls)
    #expect(c.options.customerVisibility == .slackMembers)
    #expect(c.workspaces.map(\.asksAllowed) == [true, false])
    #expect(c.channel("ch-help").emoji == false)
    #expect(c.channel("ch-help").customerId == "acme")
    #expect(c.channel("unknown").emoji == true, "a channel the server hasn't configured has the defaults")
    #expect(c.channel("unknown").pings == SlackAskPing.allCases)
    #expect(c.unconfigured.map(\.channelId) == ["C0PRIV", "C0EXT"])
    #expect(c.channels[1].label == "#hr-private")
}

@Test func slackAsksRulesWordTheSettings() throws {
    let c = try SlackAsksConfig.decode(Data(served.utf8))
    #expect(SlackAsksRules.pingsSummary(c.channel("ch-help").pings) == "When it is completed")
    #expect(SlackAsksRules.pingsSummary(SlackAskPing.allCases) == "When it leaves triage, is completed or is canceled")
    #expect(SlackAsksRules.pingsSummary([]) == "Never")
    #expect(SlackAsksRules.workspaceDetail(c.workspaces[1]) == "Needs the Advanced level: only the first Slack workspace takes Asks at Basic.")
    #expect(SlackAsksRules.workspaceDetail(c.workspaces[0]) == "Takes Asks")
    #expect(SlackAsksRules.channelKind(c.channels[1]) == "Private channel")
    #expect(SlackAsksRules.channelKind(c.channels[2]) == "Shared with another organization")
    #expect(SlackAskCustomerVisibility.allCases.map(\.title) == ["Tangent users only", "All members of the Slack workspace", "Members, and guests when a template asks"])
    // Only a single Slack channel can be tied to a customer.
    #expect(!SlackAsksRules.takesCustomer(intakeId: "slack-public", config: c))
    #expect(!SlackAsksRules.takesCustomer(intakeId: IntakeChannel.privateId, config: c))
    #expect(SlackAsksRules.takesCustomer(intakeId: "ch-help", config: c))
    // Toggling a ping keeps the server's order.
    #expect(SlackAsksRules.toggle(.leftTriage, in: [.completed]) == [.leftTriage, .completed])
    #expect(SlackAsksRules.toggle(.completed, in: [.leftTriage, .completed]) == [.leftTriage])
    // The reserved channels can't be deleted (the card offers no Delete).
    let reserved = IntakeChannel(row: ["id": .string("slack-public"), "name": .string("All public Slack channels"), "kind": .string("slack")])
    let own = IntakeChannel(row: ["id": .string("ch-help"), "name": .string("#help-desk"), "kind": .string("slack")])
    #expect(reserved?.isReserved == true && own?.isReserved == false)
}

// Wave 23 fixes.

@Test func privateSlackChannelsDontOfferEveryMessage() throws {
    let c = try SlackAsksConfig.decode(Data(served.utf8))
    #expect(SlackAsksRules.offersEveryMessage(intakeId: "ch-help", config: c))
    #expect(!SlackAsksRules.offersEveryMessage(intakeId: "ch-hr", config: c), "the server never files every message of a private channel")
    #expect(!SlackAsksRules.offersEveryMessage(intakeId: "slack-public", config: c))
    #expect(!SlackAsksRules.offersEveryMessage(intakeId: IntakeChannel.privateId, config: c))
}

@Test func theTangentUsersAudienceHasATangentWireValue() throws {
    #expect(SlackAskCustomerVisibility.tangentUsers.rawValue == "tangent_users")
    #expect(!SlackAskCustomerVisibility.allCases.contains { $0.rawValue.contains("linear_users") })
    let json = served.replacingOccurrences(of: "\"customer_visibility\": \"slack_members\"", with: "\"customer_visibility\": \"tangent_users\"")
    #expect(try SlackAsksConfig.decode(Data(json.utf8)).options.customerVisibility == .tangentUsers)
}
