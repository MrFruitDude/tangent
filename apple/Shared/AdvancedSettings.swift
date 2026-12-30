import SwiftUI
import TangentKit

/// Settings › Advanced: what the owner of a server needs now and then. The first card opens
/// pages of their own; the workspace's address, domains and deletion are here.
struct AdvancedSettings: View {
    @Environment(AppModel.self) private var app
    @Environment(\.openSettings) private var openSettings

    private struct Link: Identifiable {
        let title: String, detail: String
        let page: SettingsPage
        var id: String { title }
    }

    private var links: [Link] {
        let me = app.workspace.me
        var out = [Link(title: "API keys", detail: "Keys and webhooks for your own scripts and apps.", page: .api)]
        if me?.isAdmin == true {
            out.append(Link(title: "Sign-in and domains", detail: "Which ways to sign in are allowed, and single sign-on.", page: .identity))
            out.append(Link(title: "Allowed addresses", detail: "Limit the workspace to your own network.", page: .workspaceSecurity))
        }
        if me?.isAdmin == true { out.append(Link(title: "Models and limits", detail: "Which AI models people can choose, and what they may spend.", page: .ai)) }
        if me?.isOwner == true { out.append(Link(title: "Audit log", detail: "Who changed what in this workspace.", page: .auditLog)) }
        out += [
            Link(title: "Shared labels", detail: "Labels every team can use.", page: .labels),
            Link(title: "Project statuses and labels", detail: "Used by projects across the workspace.", page: .projects),
            Link(title: "Automations", detail: "Turn automations on or off, and set their limits.", page: .automations),
            Link(title: "Other services", detail: "Slack, GitLab, Jira, the GitHub app and more.", page: .services),
        ]
        return out
    }

    var body: some View {
        let links = links
        Text("Advanced").font(.inter(22, .semibold)).foregroundStyle(Color.cText).padding(.bottom, 6)
        Text("Most workspaces never change these.").font(.inter(13)).foregroundStyle(Color.cText3).padding(.bottom, 24)
        VStack(spacing: 0) {
            ForEach(links) { link in
                Button { if let openSettings { openSettings(link.page) } else { app.go(.settings(link.page)) } } label: {
                    HStack(spacing: 12) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(link.title).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                            Text(link.detail).font(.inter(12)).foregroundStyle(Color.cText3)
                        }
                        Spacer(minLength: 12)
                        Glyph(name: "chevron-right", size: 12).foregroundStyle(Color.cText3)
                    }
                    .padding(.horizontal, SettingsMetrics.rowHorizontalPadding).padding(.vertical, SettingsMetrics.rowVerticalPadding)
                    .frame(minHeight: SettingsMetrics.rowMinHeight).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .overlay(alignment: .bottom) { if link.id != links.last?.id { SettingsDivider() } }
            }
        }
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
        .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
        .padding(.bottom, 32)
        if app.workspace.me?.isAdmin == true { WorkspaceAdvancedSections() }  // WorkspaceSettingsViews.swift
    }
}
