import SwiftUI
import TangentKit

/// The workspace's name at the top of the sidebar, and its menu: preferences, workspace settings,
/// members, switching workspace and logging out.
struct WorkspaceMenu: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        PanelMenu {
            let me = app.workspace.me
            PanelMenuItem.row("Preferences", glyph: "settings", detail: "G then S") { app.go(.settings(.preferences)) }
            PanelMenuItem.separator
            // Everyone but guests has workspace pages; General is for admins, so others start at Members.
            if MemberRules.seesWorkspaceWide(me) {
                PanelMenuItem.row("Workspace settings", glyph: "building-2") { app.go(.settings(me?.isAdmin == true ? .workspace : .members)) }
                PanelMenuItem.row("Invite and manage members", glyph: "users") { app.go(.settings(.members)) }
                PanelMenuItem.separator
            }
            PanelMenuItem.submenu("Switch workspace", glyph: "arrow-right-left") {
                if let notice = app.accountNotice { PanelMenuItem.title(notice) }
                app.accounts.switcherRows.map { row in
                    PanelMenuItem.row(row.title, subtitle: row.subtitle, checked: row.active) { app.switchAccount(row.id) }
                }
                PanelMenuItem.separator
                PanelMenuItem.row("Add a workspace…", glyph: "plus", detail: "O then W") { app.startAddingAccount() }
            }
            PanelMenuItem.row("Log out", glyph: "log-out") { app.signOut() }
        } label: { name }
        .help(app.workspace.info?.name ?? "Workspace menu")
    }

    private var name: some View {
        HStack(spacing: 7) {
            WorkspaceLogo(info: app.workspace.info, size: 18)  // WorkspaceSettingsViews.swift
            Text(app.workspace.info?.name ?? "Tangent").font(.inter(13.5, .medium)).foregroundStyle(Color.cText).lineLimit(1).truncationMode(.tail)
            Glyph(name: "chevron-down", size: 12).foregroundStyle(Color.cText2)
        }
        .padding(.horizontal, 6).frame(height: 28).contentShape(Rectangle())
    }
}
