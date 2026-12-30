import Foundation

/// What Settings lists, and where everything it no longer lists is found.
///
/// The app keeps a case for every page it ever had (`SettingsPage`), so saved links, pinned tabs
/// and automation still open them. This is the short list a person sees: "You" and "Workspace".
/// Names are `SettingsPage` case names.
public enum SettingsLayout {
    public struct Entry: Equatable, Sendable, Identifiable {
        public var page: String
        public var title: String
        public var glyph: String
        public var id: String { page }
    }

    public struct Group: Equatable, Sendable, Identifiable {
        public var title: String
        public var entries: [Entry]
        public var id: String { title }
    }

    /// The list for `me`: guests have their own pages only (MEM-13).
    public static func groups(me: User?) -> [Group] {
        let you = Group(title: "You", entries: [
            Entry(page: "preferences", title: "Preferences", glyph: "sliders-horizontal"),
            Entry(page: "account", title: "Profile", glyph: "user-round"),
            Entry(page: "notifications", title: "Notifications", glyph: "bell"),
            Entry(page: "security", title: "Security", glyph: "shield"),
        ])
        guard MemberRules.seesWorkspaceWide(me) else { return [you] }
        let admin = me?.isAdmin == true
        var workspace: [Entry] = []
        if admin { workspace.append(Entry(page: "workspace", title: "General", glyph: "settings")) }
        workspace += [
            Entry(page: "members", title: "Members", glyph: "ribbon.people"),
            Entry(page: "teams", title: "Teams", glyph: "users"),
            Entry(page: "integrations", title: "Connectors", glyph: "link"),
            Entry(page: "agent", title: "Tangent Agent", glyph: "ribbon.agents"),
        ]
        if admin { workspace.append(Entry(page: "imports", title: "Data", glyph: "download")) }
        workspace.append(Entry(page: "advanced", title: "Advanced", glyph: "ellipsis"))
        return [you, Group(title: "Workspace", entries: workspace)]
    }

    /// The entry of the list that stays lit while `page` is open: a team's settings belong to
    /// Teams, and a page without an entry of its own to Advanced.
    public static func listed(_ page: String) -> String {
        switch page {
        case "team": "teams"
        case "agentPersonal", "agents", "mcpConnectors": "agent"
        case "codeReviews": "preferences"
        case "preferences", "account", "notifications", "security", "workspace", "members", "teams", "integrations", "agent", "imports", "advanced": page
        default: "advanced"
        }
    }

    /// The page drawn for `page`: agent personalization is part of Tangent Agent now.
    public static func drawn(_ page: String) -> String { page == "agentPersonal" ? "agent" : page }

    /// Whether a scroll target asked for on Connectors is on that page. The rest ("integrations-slack",
    /// or the GitHub app's own sections) moved to Other services, behind Advanced.
    public static func connectorsHolds(_ anchor: String) -> Bool {
        !anchor.hasPrefix("integrations-") || ["integrations-github", "integrations-linear", "integrations-mcp"].contains(anchor)
    }
}

/// One team's settings, in five short tabs, and a last one for what few teams change.
public enum TeamSettingsTab: String, CaseIterable, Sendable, Identifiable {
    case general, members, statuses, cycles, labels, advanced

    public var id: String { rawValue }
    public var title: String { rawValue.capitalized }

    /// The tab that holds a section, by its scroll target, so a link to "slas" or "workflow"
    /// opens the right tab first. Nil for a target outside the team pages.
    public static func holding(_ anchor: String) -> TeamSettingsTab? {
        switch anchor {
        case "general", "triage", "privacy", "lifecycle": .general
        case "members", "membership": .members
        case "workflow", "pull-requests": .statuses
        case "cycles", "cycle-calendar": .cycles
        case "labels": .labels
        case "hierarchy", "estimates", "sub-issues", "triage-suggestions", "thread-summaries", "triage-duty", "triage-rules", "slas",
             "auto-close", "intake-email", "recurring", "release-automation", "pr-branch-rules", "slack", "agent-skills", "agent-connectors",
             "projects", "project-statuses", "project-labels", "team-scim-mapping": .advanced
        default: nil
        }
    }
}
