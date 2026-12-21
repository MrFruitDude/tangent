#if DEBUG
import Foundation
import TangentKit

/// Releases (`Shared/ReleaseViews.swift`), driven through the same calls the pages, menus and
/// sheets make. One verb, `rls <sub> <args>`:
///
///     rls page                                  the sidebar's Releases page
///     rls settings [<pipeline>][|deleted|limit|stages]   Settings › Releases (stages of <pipeline>), scrolled to a section
///     rls pipeline-add <name>|continuous|scheduled[|staging]   "New pipeline" sheet's Create
///     rls pipeline <name>[|releases|changelog]  open a pipeline on a tab
///     rls pipeline-set <name>|production=0|1|auto=0|1|name=…|branch=…|repository=…   Settings › Releases row controls
///                                               (branch/repository: the Branch and owner/name fields; empty clears)
///     rls pipeline-delete <name>  rls pipeline-restore <name>  rls pipeline-purge <name>
///     rls pipelines                             active pipelines, then `deleted:` ones
///     rls limit <n>|none                        Settings › Releases › Pipeline limit (admins)
///     rls limit-show                            `limit=… active=…` from the server
///     rls stage-add <pipeline>|<name>[|frozen]  "Add started stage" (then rename)
///     rls freeze <pipeline>|<stage>|on|off      the stage's Frozen box
///     rls stages <pipeline>                     `name:type[:frozen]` in order
///     rls release-add <pipeline>|<name>[|version|sha|target]   "New release" sheet
///     rls release <name>                        open a release (its page with its issues)
///     rls stage <release>|<stage>               the release's stage menu
///     rls releases <pipeline>                   `name:stage:issues` in list order
///     rls add <KEY-n>|<release>  rls remove <KEY-n>|<release>  the issue sidebar's Release menu
///     rls issue <KEY-n>                         the issue's releases, newest first (its chip first)
///     rls note-add <pipeline>|<release,release>|<title or ->|<content>   the note sheet's "Add to changelog"
///     rls changelog <pipeline>                  `date title [auto]` newest first
///     rls filter <release|releasePipeline|releaseStage>|<name>|clear   the filter menu's Release options
///     rls pipeline-delete-ask <name>            "Delete pipeline…": opens the confirmation; prints its title and message
///     rls confirm yes|no                        the confirmation's Delete pipeline / Cancel
///     rls manage                                `manage=… admin=… permission=…`: whether the manage actions show
///     rls describe <release>|<text>             the release page's description field (⏎ for a line break)
///   Permissions and automations (ReleaseAutomationViews.swift, RLS-04/05/10/15/16):
///     rls teams <pipeline>|<KEY,KEY or ->       the pipeline's Teams menu (toggles each team to match)
///     rls can-edit <pipeline>                   `edit=…`: whether I may change the pipeline (and see its settings)
///     rls carry <pipeline>|on|off               "Carry unfinished work forward"
///     rls can-create                            `create=… manage=… teams=…`: whether New pipeline shows, and its Teams menu
///     rls pipeline-new <name>|continuous|scheduled[|<KEY,KEY or ->]   the New pipeline sheet with its Teams menu (defaults when omitted)
///     rls suggest <KEY-n>                       the issue's Release menu: `suggested=…;others=…` pipeline names
///     rls paths <pipeline>|<patterns>           the Path filters field (commas between patterns)
///     rls pipeline-info <pipeline>              `teams=… carry=… paths=…`
///     rls key-add <pipeline>|<name>|<file>      "Generate key"; writes the shown-once secret to <file>, prints its prefix
///     rls keys <pipeline>                       `name:prefix:used|never` per key, from the server
///     rls key-revoke <pipeline>|<name>          the key's Revoke
///     rls team-settings <KEY>[|<section id>]    Settings › <team>, scrolled to a section (release-automation)
///     rls rule-add <KEY>|<status>|<pipeline,pipeline or any>   "Add automation", then its menus
///     rls rules <KEY>                           each rule's summary
extension Automation {
    func releasesVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "rls" else { return nil }
        let ws = app.workspace
        let ui = ReleasesUI.shared
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: rls <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""
        let f = rest.components(separatedBy: "|")
        func fv(_ i: Int) -> String { i < f.count ? f[i] : "" }
        func pipeline(_ n: String) -> ReleasePipeline? { ws.releasePipelines.values.first { $0.name.lowercased() == n.lowercased() } }
        func release(_ n: String, in p: String? = nil) -> Release? {
            ws.releases.values.filter { p == nil || $0.pipelineId == p }.first { $0.name.lowercased() == n.lowercased() || $0.version?.lowercased() == n.lowercased() }
        }
        func issue(_ k: String) -> Issue? { ws.issues.values.first { ws.identifier($0).lowercased() == k.lowercased() } }
        func settle() async { try? await Task.sleep(nanoseconds: 200_000_000) }

        switch sub {
        case "page":
            app.go(.releases); return "ok"
        case "settings":
            if let p = pipeline(fv(0)) { ui.editingPipeline = p.id }
            app.go(.settings(.releases)); await ui.load(app)
            if !fv(1).isEmpty { await settle(); app.settingsScrollTarget = "release-" + fv(1) }  // deleted | limit | stages
            return "ok"
        case "pipeline-add":
            guard let type = ReleasePipelineType(rawValue: fv(1).isEmpty ? "continuous" : fv(1)) else { return "error type is continuous or scheduled" }
            let id = ws.createPipeline(name: fv(0), type: type, isProduction: fv(2) != "staging")
            app.go(.pipeline(id)); return "ok \(id)"
        case "pipeline":
            guard let p = pipeline(fv(0)) else { return "error unknown pipeline" }
            ui.tab = fv(1) == "changelog" ? .changelog : .releases
            app.go(.pipeline(p.id)); return "ok"
        case "pipeline-set":
            guard let p = pipeline(fv(0)) else { return "error unknown pipeline" }
            var fields: Row = [:]
            for kv in f.dropFirst() {
                let parts = kv.split(separator: "=", maxSplits: 1).map(String.init)
                guard parts.count == 2 else { continue }
                switch parts[0] {
                case "production": fields["is_production"] = .bool(parts[1] == "1")
                case "auto": fields["auto_changelog"] = .bool(parts[1] == "1")
                case "name": fields["name"] = .string(parts[1])
                case "branch":
                    if let e = ws.setPipelineSource(p.id, branch: parts[1]) { return "error \(e.message)" }
                case "repository":
                    if let e = ws.setPipelineSource(p.id, repository: parts[1]) { return "error \(e.message)" }
                default: return "error unknown setting \(parts[0])"
                }
            }
            ws.updatePipeline(p.id, fields)
            for _ in 0..<20 where ws.pendingCount > 0 { try? await Task.sleep(for: .milliseconds(150)) }
            let now = ws.releasePipelines[p.id]
            return "ok branch=\(now?.branch ?? "-") repository=\(now?.repository ?? "-") error=\(ws.lastError ?? "-")"
        case "pipeline-delete":
            guard let p = pipeline(rest) else { return "error unknown pipeline" }
            ws.deletePipeline(p.id); return "ok"
        case "pipeline-delete-ask":
            guard let p = pipeline(rest), let prompt = ws.pipelineDeletePrompt(p.id) else { return "error unknown or deleted pipeline" }
            ui.confirmingDelete = p.id; await settle()
            return "ok asking title=\(prompt.title) message=\(prompt.message)"
        case "confirm":
            guard let id = ui.confirmingDelete else { return "error no confirmation open" }
            if rest == "yes" { ws.deletePipeline(id) }
            ui.confirmingDelete = nil; await settle()
            return "ok deleted=\(ws.releasePipelines[id]?.deletedAt != nil)"
        case "manage":
            await app.memberAdmin.refresh(app)
            let level = app.memberAdmin.permissions?.permissions["manage_release_pipelines"] ?? "-"
            return "manage=\(ui.canManage(app)) admin=\(ws.me?.isAdmin == true) permission=\(level)"
        case "describe":
            guard let r = release(fv(0)) else { return "error unknown release" }
            let sent = ws.setReleaseDescription(r.id, fv(1).replacingOccurrences(of: "⏎", with: "\n")); await settle()
            return "ok sent=\(sent) description=\(ws.releases[r.id]?.description.replacingOccurrences(of: "\n", with: "⏎") ?? "-")"
        case "pipeline-restore":
            guard let p = pipeline(rest) else { return "error unknown pipeline" }
            ws.restorePipeline(p.id); return "ok"
        case "pipeline-purge":
            guard let p = pipeline(rest) else { return "error unknown pipeline" }
            ws.purgePipeline(p.id); return "ok"
        case "pipelines":
            return ws.activePipelines.map { "\($0.name):\($0.type.rawValue)\($0.isProduction ? ":production" : "")\($0.autoChangelog ? ":auto" : "")" }.joined(separator: ",")
                + " deleted:" + ws.deletedPipelines.map(\.name).joined(separator: ",")
        case "limit":
            await ui.setLimit(rest == "none" ? nil : Int(rest), app)
            return ui.lastError.map { "error \($0)" } ?? "ok limit=\(ui.settings.pipelineLimit.map(String.init) ?? "none") active=\(ui.settings.activePipelines)"
        case "limit-show":
            await ui.load(app)
            return "limit=\(ui.settings.pipelineLimit.map(String.init) ?? "none") active=\(ui.settings.activePipelines)"
        case "stage-add":
            guard let p = pipeline(fv(0)) else { return "error unknown pipeline" }
            guard ws.createStage(pipeline: p.id, name: fv(1), frozen: fv(2) == "frozen") != nil else { return "error only scheduled pipelines add stages" }
            return "ok"
        case "freeze":
            guard let p = pipeline(fv(0)), let s = ws.stages(of: p.id).first(where: { $0.name.lowercased() == fv(1).lowercased() }) else { return "error unknown stage" }
            let on = fv(2) != "off"
            guard on ? ws.canFreeze(s.id) : ws.canUnfreeze(s.id) else { return "error refused (only started stages freeze, and one stays open)" }
            ws.setFrozen(s.id, on); return "ok"
        case "stages":
            guard let p = pipeline(rest) else { return "error unknown pipeline" }
            return ws.stages(of: p.id).map { "\($0.name):\($0.type.rawValue)\($0.frozen ? ":frozen" : "")" }.joined(separator: ",")
        case "release-add":
            guard let p = pipeline(fv(0)) else { return "error unknown pipeline" }
            let id = ws.createRelease(pipeline: p.id, name: fv(1), version: fv(2).isEmpty ? nil : fv(2), commitSha: fv(3).isEmpty ? nil : fv(3), targetDate: fv(4).isEmpty ? nil : fv(4))
            return "ok \(id)"
        case "release":
            guard let r = release(rest) else { return "error unknown release" }
            app.go(.release(r.id)); return "ok"
        case "stage":
            guard let r = release(fv(0)), let s = ws.stages(of: r.pipelineId).first(where: { $0.name.lowercased() == fv(1).lowercased() }) else { return "error unknown release or stage" }
            ws.setReleaseStage(r.id, s.id); return "ok"
        case "releases":
            guard let p = pipeline(rest) else { return "error unknown pipeline" }
            return ws.releases(in: p.id).map { r in
                "\(r.name):\(r.stageId.flatMap { ws.releaseStages[$0]?.name } ?? "-"):\(ws.issues(inRelease: r.id).count)\(r.commitSha.map { ":" + String($0.prefix(7)) } ?? "")"
            }.joined(separator: ",")
        case "add", "remove":
            guard let i = issue(fv(0)), let r = release(fv(1)) else { return "error unknown issue or release" }
            if sub == "add" { ws.addIssues([i.id], toRelease: r.id) } else { ws.removeIssue(i.id, fromRelease: r.id) }
            return "ok"
        case "issue":
            guard let i = issue(rest) else { return "error unknown issue" }
            return ws.releases(ofIssue: i.id).map { "\(ws.releasePipelines[$0.pipelineId]?.name ?? "?") · \($0.name)" }.joined(separator: ",")
        case "note-add":
            guard let p = pipeline(fv(0)) else { return "error unknown pipeline" }
            let ids = fv(1).split(separator: ",").compactMap { release(String($0), in: p.id)?.id }
            guard !ids.isEmpty else { return "error name at least one release" }
            ws.createNote(pipeline: p.id, title: fv(2) == "-" ? nil : fv(2), content: fv(3), releaseIds: ids)
            return "ok"
        case "changelog":
            guard let p = pipeline(rest) else { return "error unknown pipeline" }
            return ws.changelog(of: p.id).map { "\(String(ISO8601DateFormatter().string(from: ws.noteDate($0)).prefix(10))) \(ws.noteTitle($0))\($0.generated ? " [auto]" : "")" }.joined(separator: " | ")
        case "filter":
            guard let field = FilterCondition.Field(rawValue: fv(0)), [.release, .releasePipeline, .releaseStage].contains(field) else { return "error unknown field" }
            var vf = app.viewFilter
            vf.conditions.removeAll { $0.field == field }
            if fv(1) != "clear" {
                guard let o = app.releaseFilterOptions(field).first(where: { $0.title.lowercased() == fv(1).lowercased() || $0.title.lowercased().hasSuffix("· " + fv(1).lowercased()) }) else { return "error no such option" }
                vf.conditions.append(FilterCondition(field, o.value == nil ? .empty : .in, o.value == nil ? [] : [o.value]))
            }
            app.viewFilter = vf; await settle(); return "ok"
        case "teams":
            guard let p = pipeline(fv(0)) else { return "error unknown pipeline" }
            let want = fv(1) == "-" ? [] : fv(1).split(separator: ",").compactMap { k in ws.teams.values.first { $0.key.lowercased() == k.lowercased() }?.id }
            // The menu toggles one team at a time, offering only linkable teams.
            let offered = Set(ws.linkableTeams(for: p.id).map(\.id))
            for t in want where !p.teamIds.contains(t) { guard offered.contains(t) else { return "error not offered: you don't own that team" } }
            ws.setPipelineTeams(p.id, want)
            for _ in 0..<20 where ws.pendingCount > 0 { try? await Task.sleep(for: .milliseconds(150)) }
            return "ok teams=\(ws.pipelineTeamNames(p.id)) error=\(ws.lastError ?? "-")"
        case "can-edit":
            guard let p = pipeline(rest) else { return "error unknown pipeline" }
            await app.memberAdmin.refresh(app)
            return "edit=\(ws.canEditPipeline(p.id, permissions: app.memberAdmin.permissions)) teams=\(ws.pipelineTeamNames(p.id))"
        case "can-create":
            await app.memberAdmin.refresh(app)
            let perms = app.memberAdmin.permissions
            return "create=\(ui.canCreate(app)) manage=\(ui.canManage(app)) teams=\(ws.pipelineCreationTeams(permissions: perms).map(\.key).joined(separator: ",")) default=\(ws.defaultPipelineTeams(permissions: perms).compactMap { ws.teams[$0]?.key }.joined(separator: ","))"
        case "pipeline-new":
            await app.memberAdmin.refresh(app)
            let perms = app.memberAdmin.permissions
            guard ui.canCreate(app) else { return "error New pipeline isn't shown to you" }
            guard let type = ReleasePipelineType(rawValue: fv(1).isEmpty ? "continuous" : fv(1)) else { return "error type is continuous or scheduled" }
            let offered = ws.pipelineCreationTeams(permissions: perms)
            let teams: [String] = f.count > 2
                ? (fv(2) == "-" ? [] : fv(2).split(separator: ",").compactMap { k in offered.first { $0.key.lowercased() == k.lowercased() }?.id })
                : ws.defaultPipelineTeams(permissions: perms)
            guard ws.mayCreatePipeline(teamIds: teams, permissions: perms) else { return "error Create pipeline is disabled for those teams" }
            let id = ws.createPipeline(name: fv(0), type: type, teamIds: teams)
            for _ in 0..<20 where ws.pendingCount > 0 { try? await Task.sleep(for: .milliseconds(150)) }
            app.go(.pipeline(id))
            return "ok teams=\(ws.pipelineTeamNames(id)) error=\(ws.lastError ?? "-")"
        case "suggest":
            guard let i = issue(rest) else { return "error unknown issue" }
            let g = ws.pipelinesForAdding(issue: i.id)
            return "suggested=\(g.suggested.map(\.name).joined(separator: ","));others=\(g.others.map(\.name).joined(separator: ","))"
        case "carry":
            guard let p = pipeline(fv(0)) else { return "error unknown pipeline" }
            ws.setCarryOver(p.id, fv(1) != "off")
            for _ in 0..<20 where ws.pendingCount > 0 { try? await Task.sleep(for: .milliseconds(150)) }
            return "ok carry=\(ws.releasePipelines[p.id]?.carryOver == true) error=\(ws.lastError ?? "-")"
        case "paths":
            guard let p = pipeline(fv(0)) else { return "error unknown pipeline" }
            ws.setPathFilters(p.id, f.dropFirst().joined(separator: "|"))
            for _ in 0..<20 where ws.pendingCount > 0 { try? await Task.sleep(for: .milliseconds(150)) }
            return "ok paths=\(ws.releasePipelines[p.id]?.pathFilters.joined(separator: ",") ?? "-") error=\(ws.lastError ?? "-")"
        case "pipeline-info":
            guard let p = pipeline(rest) else { return "error unknown pipeline" }
            return "teams=\(ws.pipelineTeamNames(p.id)) carry=\(p.carryOver) paths=\(p.pathFilters.joined(separator: ","))"
        case "key-add":
            guard let p = pipeline(fv(0)) else { return "error unknown pipeline" }
            guard let made = await ReleaseKeysUI.shared.generate(p.id, name: fv(1).isEmpty ? "CI" : fv(1), app) else { return "error \(ReleaseKeysUI.shared.error ?? "refused")" }
            if !fv(2).isEmpty { try? made.key.write(toFile: fv(2), atomically: true, encoding: .utf8) }
            return "ok prefix=\(made.row.prefix) shown-once=\(ReleaseKeysUI.shared.fresh?.secret == made.key)"
        case "keys":
            guard let p = pipeline(rest) else { return "error unknown pipeline" }
            await ReleaseKeysUI.shared.load(p.id, app)
            if let e = ReleaseKeysUI.shared.error { return "error \(e)" }
            return (ReleaseKeysUI.shared.keys[p.id] ?? []).map { "\($0.name):\($0.prefix):\($0.lastUsedAt == nil ? "never" : "used")" }.joined(separator: ",")
        case "key-revoke":
            guard let p = pipeline(fv(0)) else { return "error unknown pipeline" }
            await ReleaseKeysUI.shared.load(p.id, app)
            guard let k = ReleaseKeysUI.shared.keys[p.id]?.first(where: { $0.name.lowercased() == fv(1).lowercased() }) else { return "error unknown key" }
            await ReleaseKeysUI.shared.revoke(p.id, key: k.id, app)
            return "ok keys=\(ReleaseKeysUI.shared.keys[p.id]?.count ?? 0)"
        case "team-settings":
            guard let t = ws.teams.values.first(where: { $0.key.lowercased() == fv(0).lowercased() }) else { return "error unknown team" }
            app.go(.settings(.team(t.id)))
            if !fv(1).isEmpty { await settle(); app.settingsScrollTarget = fv(1) }
            return "ok"
        case "rule-add":
            guard let t = ws.teams.values.first(where: { $0.key.lowercased() == fv(0).lowercased() }) else { return "error unknown team" }
            guard let st = ws.workflowStates(t.id).first(where: { $0.name.lowercased() == fv(1).lowercased() }) else { return "error unknown status" }
            let pipes = fv(2) == "any" || fv(2).isEmpty ? [] : fv(2).split(separator: ",").compactMap { pipeline(String($0))?.id }
            guard ws.createReleaseRule(team: t.id, stateId: st.id, pipelineIds: pipes) != nil else { return "error refused" }
            for _ in 0..<20 where ws.pendingCount > 0 { try? await Task.sleep(for: .milliseconds(150)) }
            return "ok error=\(ws.lastError ?? "-")"
        case "rules":
            guard let t = ws.teams.values.first(where: { $0.key.lowercased() == rest.lowercased() }) else { return "error unknown team" }
            return ws.releaseStatusRules(team: t.id).map { ws.releaseRuleSummary($0) + ($0.enabled ? "" : " (paused)") }.joined(separator: " | ")
        default:
            return "error unknown rls command '\(sub)'"
        }
    }
}
#endif
