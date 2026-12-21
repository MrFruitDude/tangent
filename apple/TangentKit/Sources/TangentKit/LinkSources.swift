import Foundation

/// Display names for external link sources (`Attachment.source`). The server decides which
/// source a URL belongs to (`SOURCES` in server/src/external_links.rs); clients only name them,
/// so this table holds ids and names, never host rules. Unknown ids show as written.
public enum LinkSource {
    public static let names: [String: String] = [
        "zendesk": "Zendesk", "intercom": "Intercom", "front": "Front", "discord": "Discord",
        "slack": "Slack", "github": "GitHub", "gitlab": "GitLab", "sentry": "Sentry", "jira": "Jira",
        "figma": "Figma", "notion": "Notion", "helpscout": "Help Scout", "freshdesk": "Freshdesk",
        "hubspot": "HubSpot", "salesforce": "Salesforce", "pagerduty": "PagerDuty", "posthog": "PostHog",
        "loom": "Loom", "gong": "Gong", "teams": "Microsoft Teams",
        "dixa": "Dixa", "happyfox": "HappyFox", "gleap": "Gleap", "pylon": "Pylon", "plain": "Plain",
        "chatwoot": "Chatwoot", "deskpro": "Deskpro", "supportbee": "SupportBee", "unthread": "Unthread",
        "thena": "Thena", "clearfeed": "ClearFeed", "sparrowdesk": "SparrowDesk", "hipporello": "Hipporello",
        "startdeliver": "Startdeliver", "fernand": "Fernand", "atlas": "Atlas",
        "honeybadger": "Honeybadger", "spike": "Spike", "flare": "Flare", "rollbar": "Rollbar",
        "nightwatch": "Laravel Nightwatch", "datadog": "Datadog", "highlight": "Highlight",
    ]

    /// Support and community sources, offered first in the filter menu.
    public static let featured = ["zendesk", "intercom", "front", "discord", "slack"]

    public static func name(_ id: String) -> String { names[id] ?? id }
}

extension Workspace {
    /// Issue id → the sources of its external links.
    public var linkSources: [String: Set<String>] {
        indexed("linkSources") {
            var out: [String: Set<String>] = [:]
            for a in attachments.values { if let s = a.source { out[a.issueId, default: []].insert(s) } }
            return out
        }
    }

    /// Sources the filter menu offers: the featured support sources, then any other source a
    /// link in the workspace carries, by name.
    public func filterableLinkSources() -> [String] {
        let present = Set(linkSources.values.flatMap { $0 })
        let others = present.subtracting(LinkSource.featured).sorted { LinkSource.name($0).localizedCaseInsensitiveCompare(LinkSource.name($1)) == .orderedAscending }
        return LinkSource.featured + others
    }
}

extension Attachment {
    /// An external link's second line: its product and record first ("Zendesk #4512 · Open").
    /// `detail` is the row's own subtitle (`displaySubtitle()`). A Slack message reads as its
    /// channel and what it is ("#support · Slack message"), from the channel's name when known
    /// (`channelNames`: Slack channel id → name), else just "Slack message"; never the raw
    /// `C0SUPPORT/1765229000.000200` id.
    public func externalLinkLine(detail: String?, channelNames: [String: String] = [:]) -> String? {
        if source == "slack" {
            let channelId = metadata["channel"]?.string ?? externalId.flatMap { $0.split(separator: "/").first.map(String.init) }
            let name = (metadata["channel_name"]?.string).flatMap { $0.isEmpty ? nil : $0 } ?? channelId.flatMap { channelNames[$0] }
            let what = detail ?? "Slack message"
            if let name { return "#\(name.hasPrefix("#") ? String(name.dropFirst()) : name) · \(what)" }
            return what == "Slack message" ? what : "Slack · \(what)"
        }
        // A Teams or Discord message: the product, then its channel and first line (the server's
        // subtitle), never the raw message id.
        if let s = source, ["teams", "discord"].contains(s), metadata["channel"] != nil || metadata["conversation"] != nil {
            return [LinkSource.name(s), detail].compactMap { $0 }.joined(separator: " · ")
        }
        // A Salesforce case reads as its case number, not its record id.
        let shown = source == "salesforce" ? (salesforceCase["number"] ?? externalId) : externalId
        let origin = source.map { LinkSource.name($0) + (shown.map { " #\($0)" } ?? "") }
        let d = detail ?? (origin == nil ? url.flatMap { URL(string: $0)?.host } : nil)
        let parts = [origin, d].compactMap { $0 }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }
}
