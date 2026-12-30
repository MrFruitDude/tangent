#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Look-and-interaction pass for Settings.
///
///     look-settings <page>          open any Settings page by its case name (workspace, members, teams,
///                                   workspaceSecurity, identity, labels, projects, releases, templates,
///                                   asks, pulse, emoji, integrations, api, ai, usage, agent, agentPersonal,
///                                   mcpConnectors, agents, automations, imports, auditLog, preferences,
///                                   account, notifications, codeReviews, security) or a team key
///     look-settings-pages           every page name the verb accepts
///     look-settings-scroll-offset   how far the open Settings page is scrolled ("0": at its top)
extension Automation {
    static let lookSettingsPages: [String: SettingsPage] = [
        "teams": .teams, "pulse": .pulse, "members": .members, "integrations": .integrations,
        "preferences": .preferences, "account": .account, "auditLog": .auditLog, "labels": .labels,
        "api": .api, "templates": .templates, "emoji": .emoji, "ai": .ai, "usage": .usage,
        "agent": .agent, "agentPersonal": .agentPersonal, "imports": .imports, "workspace": .workspace,
        "notifications": .notifications, "automations": .automations, "agents": .agents,
        "projects": .projects, "releases": .releases, "security": .security,
        "workspaceSecurity": .workspaceSecurity, "identity": .identity, "asks": .asks,
        "codeReviews": .codeReviews, "mcpConnectors": .mcpConnectors, "services": .services, "advanced": .advanced,
    ]

    func lookSettingsVerb(_ command: String, _ arg: String) async -> String? {
        switch command {
        case "look-settings":
            if let p = Self.lookSettingsPages[arg] {
                app.go(.settings(p))
            } else if let t = app.workspace.team(forKey: arg) {
                app.go(.settings(.team(t.id)))
            } else {
                return "error unknown settings page '\(arg)'"
            }
            try? await Task.sleep(for: .milliseconds(600))
            return "ok \(arg)"
        case "look-settings-pages":
            return Self.lookSettingsPages.keys.sorted().joined(separator: ",")
        case "look-settings-scroll-offset":
            guard let window = NSApp.windows.filter({ $0.isVisible && $0.contentView != nil && $0.level == .normal }).max(by: { $0.frame.width * $0.frame.height < $1.frame.width * $1.frame.height }),
                  let root = window.contentView else { return "error no window" }
            var found: [NSScrollView] = []
            func walk(_ v: NSView) {
                if let sv = v as? NSScrollView, let doc = sv.documentView, !(doc is NSTableView), !(doc is NSTextView), sv.frame.width > 400 { found.append(sv) }
                v.subviews.forEach(walk)
            }
            walk(root)
            guard let sv = found.max(by: { ($0.documentView?.frame.height ?? 0) < ($1.documentView?.frame.height ?? 0) }), let doc = sv.documentView else { return "error no scroll view" }
            let maxY = max(0, doc.frame.height - sv.contentView.bounds.height)
            let y = doc.isFlipped ? sv.contentView.bounds.origin.y : maxY - sv.contentView.bounds.origin.y
            return "\(Int(y.rounded()))"
        default:
            return nil
        }
    }
}
#endif
