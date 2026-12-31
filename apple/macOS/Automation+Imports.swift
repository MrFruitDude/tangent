#if DEBUG
import Foundation
import TangentKit

/// Automation verbs for Settings › Import (`ImportViews.swift`). They set the same plan fields
/// the page's fields, menus and checkboxes do and call the same model methods its buttons do.
///
///   imports                                 open Settings › Import; the recent imports, one per line
///   import-start <source>                   jira, jira_csv, github, asana, shortcut, linear or csv
///   import-field <key>|<value>              a connect field (base_url / uploads_url point at a self-hosted source)
///   import-file <absolute path>             the CSV file (what "Choose file…" reads)
///   import-next / import-back               Continue (Connect, Start import) and Back, with the step's checks
///   import-repo <owner/name>                GitHub: pick or unpick a repository the installed App covers
///   import-team new|<name>|<KEY>  or  import-team <KEY>   a new team or an existing one
///   import-include open|all / import-stale archive|skip|keep / import-closed archive|keep
///   import-toggle <source key or title>     leave an issue out, or put it back
///   import-map <name>|member|<member email>  /  <name>|invite|<email>  /  <name>|skip
///   import-option numbers|label|invites on|off   keep source numbers, the Imported label, invite nobody
///   import-undo [latest|<import id>]        Undo on a recent import (or the finished one)
///   import-state                            step, counts and choices of the open import
///   import-cancel                           Cancel
extension Automation {
    func importsVerb(_ command: String, _ arg: String) async -> String? {
        let model = app.imports
        let ws = app.workspace
        func outcome(_ ok: Bool) -> String { ok ? "ok \(model.plan?.step.title.lowercased() ?? "")" : "error \(model.error ?? "failed")" }
        switch command {
        case "imports":
            model.cancel()
            app.go(.settings(.imports))
            await model.load(app)
            return model.imports.map { "\($0.sourceName)|\($0.team?.key ?? "-")|\($0.status)|\($0.resultParts.joined(separator: ", "))|undo \($0.canUndo)" }.joined(separator: "\n").ifEmpty("none")
        case "import-start":
            guard let s = ImportSource(rawValue: arg) else { return "error unknown source '\(arg)'" }
            app.go(.settings(.imports))
            model.start(s)
            return "ok connect"
        case "import-field":
            let f = arg.split(separator: "|", maxSplits: 1).map(String.init)
            guard f.count == 2, model.plan != nil else { return "error usage: import-field <key>|<value> (after import-start)" }
            model.plan?.values[f[0]] = f[1]
            return "ok"
        case "import-file":
            guard model.plan != nil, let text = try? String(contentsOfFile: arg, encoding: .utf8) else { return "error cannot read '\(arg)'" }
            model.plan?.file = text
            model.plan?.filename = (arg as NSString).lastPathComponent
            return "ok \(text.split(whereSeparator: \.isNewline).count - 1) rows"
        case "import-next":
            return outcome(await model.next(app))
        case "import-back":
            model.back()
            return outcome(true)
        case "import-team":
            let f = arg.split(separator: "|").map(String.init)
            guard model.plan != nil else { return "error no import open" }
            if f.first == "extra", f.count == 4, model.plan?.extraDestinations[f[1]] != nil {
                model.plan?.extraDestinations[f[1]]?.name = f[2]
                model.plan?.extraDestinations[f[1]]?.key = f[3].uppercased()
                return "ok extra \(f[1])"
            }
            if f.first == "new" {
                model.plan?.teamId = nil
                if f.count > 1 { model.plan?.newTeamName = f[1] }
                if f.count > 2 { model.plan?.newTeamKey = f[2].uppercased() }
                return "ok new \(model.plan?.newTeamName ?? "") (\(model.plan?.newTeamKey ?? ""))"
            }
            guard let t = ws.team(forKey: arg) else { return "error unknown team '\(arg)'" }
            model.plan?.teamId = t.id
            return "ok \(t.key)"
        case "import-repo":
            guard model.plan?.source == .github else { return "error start a GitHub import first" }
            model.plan?.toggleRepo(arg)
            return "ok \(model.plan?.repos.joined(separator: ",") ?? "")"
        case "import-include":
            guard let v = ImportPlan.Include(rawValue: arg) else { return "error open|all" }
            model.plan?.include = v
            return "ok \(model.plan?.chosen.count ?? 0) chosen"
        case "import-stale":
            guard let v = ImportPlan.Stale(rawValue: arg) else { return "error archive|skip|keep" }
            model.plan?.stale = v
            return "ok \(model.plan?.chosen.count ?? 0) chosen"
        case "import-closed":
            model.plan?.archiveClosed = arg == "archive"
            return "ok"
        case "import-toggle":
            guard let issue = model.plan?.review?.issues.first(where: { $0.key == arg || $0.title == arg }) else { return "error no such issue" }
            if model.plan?.excluded.contains(issue.id) == true { model.plan?.excluded.remove(issue.id) } else { model.plan?.excluded.insert(issue.id) }
            return "ok \(model.plan?.chosen.count ?? 0) chosen"
        case "import-map":
            let f = arg.split(separator: "|").map(String.init)
            guard f.count >= 2, let p = model.plan?.review?.people.first(where: { $0.name == f[0] || $0.id == f[0] }) else { return "error no such person" }
            switch f[1] {
            case "member":
                guard f.count == 3, let u = ws.users.values.first(where: { $0.email?.lowercased() == f[2].lowercased() }) else { return "error no member with that email" }
                model.plan?.mapping[p.id] = ImportReview.Mapping(action: "member", userId: u.id)
            case "invite": model.plan?.mapping[p.id] = ImportReview.Mapping(action: "invite", email: f.count == 3 ? f[2] : p.email)
            case "skip": model.plan?.mapping[p.id] = .skip
            default: return "error member|invite|skip"
            }
            return "ok"
        case "import-option":
            let f = arg.split(separator: " ").map(String.init)
            guard f.count == 2 else { return "error usage: import-option numbers|label|invites on|off" }
            let on = f[1] == "on"
            switch f[0] {
            case "numbers":
                guard let plan = model.plan else { return "error no import open" }
                if on && !plan.canKeepNumbers(emptyTeam: model.teamIsEmpty(app, plan.teamId)) { return "error numbers can be kept only in a new or empty team" }
                model.plan?.keepNumbers = on
            case "label": model.plan?.migrationLabel = on
            case "invites":
                if on { model.plan?.inviteAgain() } else { model.plan?.inviteNobody() }
                return "ok \(ImportPlan.invitationLine(model.plan?.invitations.count ?? 0))"
            default: return "error numbers|label|invites"
            }
            return "ok"
        case "import-undo":
            let id: String? = arg.isEmpty || arg == "latest" ? (model.plan?.review?.id ?? model.imports.first { $0.canUndo }?.id) : arg
            guard let id else { return "error nothing to undo" }
            return await model.undo(id, app) ? "ok undone" : "error \(model.error ?? "failed")"
        case "import-state":
            guard let p = model.plan else { return "none" }
            var out = ["step=\(p.step.title.lowercased())", "source=\(p.source.rawValue)"]
            if let r = p.review {
                out.append("status=\(r.status)")
                out.append("issues=\(r.count("issues")) open=\(r.count("open")) closed=\(r.count("closed")) stale=\(r.count("stale")) people=\(r.count("people")) already=\(r.count("already_imported"))")
                out.append("chosen=\(p.chosen.compactMap { $0.key ?? $0.title }.joined(separator: ","))")
                out.append("archive=\(p.chosen.filter(p.archives).compactMap { $0.key ?? $0.title }.joined(separator: ","))")
                out.append("mapping=" + (r.people.map { "\($0.name):\(p.mapping[$0.id]?.action ?? "skip")" }.joined(separator: ",")))
                if r.status != "review" { out.append("summary=\(String(data: (try? JSONEncoder().encode(r.summary)) ?? Data(), encoding: .utf8) ?? "")") }
            }
            out.append("team=\(p.teamId.flatMap { ws.teams[$0]?.key } ?? "new \(p.newTeamKey)") numbers=\(p.keepNumbers) label=\(p.migrationLabel)")
            if let e = model.error { out.append("error=\(e)") }
            return out.joined(separator: "\n")
        case "import-cancel":
            model.cancel()
            return "ok"
        default:
            return nil
        }
    }
}

private extension String {
    func ifEmpty(_ s: String) -> String { isEmpty ? s : self }
}
#endif
