#if DEBUG
import Foundation
import TangentKit

/// Keyboard navigation verbs (KeyboardNav.swift, FavoriteFolders.swift):
///
///     palette-items                      what the open command menu lists: "title|title|…"
///     help [open|close|search <text>]    the help panel; replies with the shown shortcut count
///     shortcuts                          the registry: "<section>: <keys> <title>; …"
///     favorite-page <KEY>:<page>         toggles a team page favorite (all, active, backlog, board, cycle-current, cycle-upcoming)
///     favorite-folder new <name> | rename <old>|<new> | delete <name> | file <favorite>|<folder or -> | tree
///     folder-prompt new|rename <name>|text <name>|commit   drive the folder name prompt
///     archive-issue <ID> [off]           archives an issue (or restores it)
///     home | home-set <home or ->|<message or -> | welcome | welcome-seen
extension Automation {
    func keyboardNavVerb(_ command: String, _ arg: String) async -> String? {
        let ws = app.workspace
        let ui = KeyboardUI.shared
        func favorite(_ title: String) -> Favorite? {
            ws.myFavorites.first { app.favoriteTitle($0).lowercased().hasPrefix(title.lowercased()) }
        }
        switch command {
        case "palette-items":
            guard app.palette != nil else { return "error no command menu open" }
            try? await Task.sleep(for: .milliseconds(150))
            return CommandPalette.shownTitles.joined(separator: "|")
        case "help":
            let p = arg.split(separator: " ", maxSplits: 1).map(String.init)
            switch p.first ?? "open" {
            case "open": ui.helpQuery = ""; ui.helpOpen = true
            case "close": ui.helpOpen = false
            case "search": ui.helpOpen = true; ui.helpQuery = p.count > 1 ? p[1] : ""
            default: return "error help open|close|search <text>"
            }
            try? await Task.sleep(for: .milliseconds(150))
            return "ok open=\(ui.helpOpen) shown=\(Shortcuts.sections(matching: ui.helpQuery).flatMap(\.1).count)"
        case "shortcuts":
            return Shortcuts.sections().map { s, list in "\(s.rawValue): " + list.map { "\($0.label) \($0.title)" }.joined(separator: ", ") }.joined(separator: "; ")
        case "favorite-page":
            let p = arg.split(separator: ":").map(String.init)
            guard p.count == 2, let team = ws.team(forKey: p[0]), let page = FavoritePage.TeamPage(rawValue: p[1]) else { return "error usage: favorite-page <KEY>:<page>" }
            let target = FavoritePage.team(team.id, page).targetId
            ws.toggleFavorite(.page, target)
            try? await Task.sleep(for: .milliseconds(150))
            return ws.favorite(.page, target) != nil ? "on" : "off"
        case "favorite-folder":
            let p = arg.split(separator: " ", maxSplits: 1).map(String.init)
            let rest = p.count > 1 ? p[1] : ""
            func folder(_ name: String) -> Favorite? { ws.myFavorites.first { $0.kind == .folder && $0.name?.lowercased() == name.lowercased() } }
            switch p.first ?? "" {
            case "new":
                guard ws.createFavoriteFolder(name: rest) != nil else { return "error empty name" }
            case "rename":
                let f = rest.split(separator: "|").map(String.init)
                guard f.count == 2, let d = folder(f[0]) else { return "error usage: favorite-folder rename <old>|<new>" }
                ws.renameFavoriteFolder(d.id, to: f[1])
            case "delete":
                guard let d = folder(rest) else { return "error no folder '\(rest)'" }
                ws.deleteFavoriteFolder(d.id)
            case "file":
                // What a drag onto a folder (or onto the Favorites header, with "-") does.
                let f = rest.split(separator: "|").map(String.init)
                guard f.count == 2, let fav = favorite(f[0]) else { return "error usage: favorite-folder file <favorite>|<folder or ->" }
                if f[1] == "-" { ws.fileFavorite(fav.id, in: nil) } else {
                    guard let d = folder(f[1]) else { return "error no folder '\(f[1])'" }
                    ws.fileFavorite(fav.id, in: d.id)
                }
            case "tree": break
            default: return "error favorite-folder new|rename|delete|file|tree"
            }
            try? await Task.sleep(for: .milliseconds(150))
            return app.sidebarFavoriteTree.map { n in
                n.favorite.kind == .folder ? "[\(n.favorite.name ?? "")]{" + n.children.map(app.favoriteTitle).joined(separator: ",") + "}" : app.favoriteTitle(n.favorite)
            }.joined(separator: " | ")
        case "folder-prompt":
            let p = arg.split(separator: " ", maxSplits: 1).map(String.init)
            switch p.first ?? "" {
            case "new": ui.folderPrompt = .init(folderId: nil, name: p.count > 1 ? p[1] : "")
            case "text": ui.folderPrompt?.name = p.count > 1 ? p[1] : ""
            case "commit": FavoritesSidebarSection.commitFolderPrompt(app)
            default: return "error folder-prompt new|text|commit"
            }
            return "ok"
        case "archive-issue":
            let p = arg.split(separator: " ").map(String.init)
            guard let ident = p.first, let issue = ws.issues.values.first(where: { ws.identifier($0).lowercased() == ident.lowercased() }) else { return "error unknown issue" }
            ws.updateIssues([issue.id], ["archived_at": p.count > 1 && p[1] == "off" ? .null : .string(ISO8601DateFormatter().string(from: Date()))])
            return "ok"
        case "home":
            await app.loadHome(land: false)
            guard let h = ui.home else { return "error no home" }
            return "home=\(h.defaultHome ?? "-") welcome=\(h.welcomeMessage ?? "-") editable=\(h.editable) showWelcome=\(h.welcome != nil)"
        case "home-set":
            let f = arg.components(separatedBy: "|")
            guard let config = app.sync.config else { return "error not connected" }
            var home = f[0]
            if home.hasPrefix("team:"), let t = ws.team(forKey: String(home.dropFirst(5))) { home = "team:\(t.id)" }
            do {
                ui.home = try await WorkspaceHome.save(config, defaultHome: .some(home == "-" ? nil : home), welcomeMessage: .some(f.count > 1 && f[1] != "-" ? f[1] : nil))
            } catch { return "error \((error as? Membership.Failure)?.message ?? "\(error)")" }
            return "ok"
        case "welcome":
            await app.loadHome()
            try? await Task.sleep(for: .milliseconds(150))
            return ui.welcome.map { "welcome home=\($0.home ?? "-") message=\($0.message ?? "-")" } ?? "none"
        case "welcome-seen":
            app.dismissWelcome()
            try? await Task.sleep(for: .milliseconds(300))
            return "ok"
        default:
            return nil
        }
    }
}
#endif
