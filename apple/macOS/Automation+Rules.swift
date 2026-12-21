#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Automation verbs for triage rules, triage responsibility and SLAs, through the same
/// Workspace calls and `RulesUI` drafts as Team settings › Triage rules / SLAs.
///
///     rules <KEY>|triage|sla                         the list in order, with clash warnings
///     rule-add <KEY>|triage|sla|<name>|<if>|<then>   add a rule; <if>: field=v1,v2;field=…
///                                                    (priority, label, status, assignee, creator,
///                                                    project, origin, source, title~text, the Salesforce case
///                                                    fields salesforceCaseOrigin and so on; "any:" first
///                                                    for OR), <then>: team=KEY;status=Name;priority=Urgent;
///                                                    assignee=email;labels=A,B;project=Name or sla=24 hours|sla=remove
///     rule-edit <KEY>|triage|sla|<name or new>[|<if>|<then>]  open the inline editor (prefilled)
///     rule-save <KEY>|triage|sla                     press its Create / Save button
///     rule-move <KEY>|triage|sla|<name>|up|down   rule-toggle …|<name>   rule-delete …|<name>
///     rules-scroll triage-rules|slas|triage-duty     bring a Team settings section into view
///     sla <KEY>[|on|off|mon_fri|sun_thu|from-creation|from-triage]   SLA settings and readout
///     sla-set <ISSUE>|<hours>   sla-remove <ISSUE>   sla-show <ISSUE>   (manual SLA, status)
///     duty <KEY>[|assign|alert|owners|me,<email>…]   who is on duty, next up, the mode, shifts
///     away <hours>|back                              mark me away (round robin skips me)
extension Automation {
    func rulesVerb(_ command: String, _ arg: String) async -> String? {
        let verbs: Set<String> = ["rules", "rule-add", "rule-edit", "rule-save", "rule-move", "rule-toggle", "rule-delete", "rules-scroll",
                                  "sla", "sla-set", "sla-remove", "sla-show", "duty", "away"]
        guard verbs.contains(command) else { return nil }
        let ws = app.workspace
        let f = arg.split(separator: "|", omittingEmptySubsequences: false).map { $0.trimmingCharacters(in: .whitespaces) }
        let settle = { try? await Task.sleep(for: .milliseconds(600)) }
        func team() -> Team? { f.first.flatMap { ws.team(forKey: $0) } }
        func kind() -> RuleKind? { f.count > 1 ? RuleKind(rawValue: f[1]) : nil }
        func named(_ t: Team, _ k: RuleKind, _ name: String) -> TeamRule? {
            ws.rules(team: t.id, kind: k).first { $0.name.lowercased() == name.lowercased() }
        }
        switch command {
        case "rules":
            guard let t = team(), let k = kind() else { return "error usage: rules <KEY>|triage|sla" }
            let conflicts = k == .triage ? ws.triageRuleConflicts(team: t.id) : [:]
            let lines = ws.rules(team: t.id, kind: k).enumerated().map { i, r in
                "\(i + 1). \(r.name.isEmpty ? "-" : r.name)\(r.enabled ? "" : " (off)") :: \(ws.ruleActionsText(r))" + (conflicts[r.id].map { " !! \($0)" } ?? "")
            }
            return "ok " + (lines.isEmpty ? "none" : lines.joined(separator: " | "))
        case "rule-add", "rule-edit":
            guard let t = team(), let k = kind(), f.count >= 3 else { return "error usage: \(command) <KEY>|triage|sla|<name>|<if>|<then>" }
            let existing = named(t, k, f[2])
            var draft = existing.map(RuleDraft.init(rule:)) ?? RuleDraft(kind: k)
            if existing == nil, f[2] != "new" { draft.name = f[2] }
            if f.count > 3 {
                switch parseConditions(f[3], ws) {
                case .success(let (match, conds)): draft.match = match; draft.conditions = conds
                case .failure(let e): return "error \(e.message)"
                }
            }
            if f.count > 4 {
                switch parseActions(f[4], kind: k, team: t, ws) {
                case .success(let (actions, duration)): draft.actions = actions; draft.duration = duration
                case .failure(let e): return "error \(e.message)"
                }
            }
            RulesUI.shared.drafts[RulesUI.key(t.id, k)] = draft
            if command == "rule-add" { RulesUI.shared.save(ws, team: t.id, kind: k) }
            await settle()
            return "ok " + ws.rules(team: t.id, kind: k).map { $0.name }.joined(separator: ",")
        case "rule-save":
            guard let t = team(), let k = kind(), RulesUI.shared.drafts[RulesUI.key(t.id, k)] != nil else { return "error no rule editor open" }
            RulesUI.shared.save(ws, team: t.id, kind: k)
            await settle()
            return "ok " + ws.rules(team: t.id, kind: k).map { $0.name }.joined(separator: ",")
        case "rule-move", "rule-toggle", "rule-delete":
            guard let t = team(), let k = kind(), f.count >= 3, let r = named(t, k, f[2]) else { return "error unknown rule" }
            switch command {
            case "rule-move": ws.moveRule(r.id, by: f.count > 3 && f[3] == "up" ? -1 : 1)
            case "rule-toggle": ws.updateRule(r.id, enabled: !r.enabled)
            default: ws.deleteRule(r.id)
            }
            await settle()
            return "ok " + ws.rules(team: t.id, kind: k).map { $0.name + ($0.enabled ? "" : "(off)") }.joined(separator: ",")
        case "rules-scroll":
            app.settingsScrollTarget = arg
            await settle()
            return "ok"
        case "sla":
            guard let t = team() else { return "error usage: sla <KEY>[|on|off|mon_fri|sun_thu|from-creation|from-triage]" }
            for opt in f.dropFirst() {
                switch opt {
                case "on": ws.setSLAEnabled(team: t.id, true)
                case "off": ws.setSLAEnabled(team: t.id, false)
                case "mon_fri", "sun_thu": ws.setSLAWorkWeek(team: t.id, SLAWorkWeek(rawValue: opt)!)
                case "from-creation": ws.setSLAStartsAtCreation(team: t.id, true)
                case "from-triage": ws.setSLAStartsAtCreation(team: t.id, false)
                default: return "error unknown SLA option '\(opt)'"
                }
            }
            if f.count > 1 { await settle() }
            let tm = ws.teams[t.id]
            return "ok enabled=\(tm?.slaEnabled ?? false) week=\(tm?.slaWorkWeek.rawValue ?? "-") from-creation=\(tm?.slaStartAtCreation ?? false) rules=\(ws.rules(team: t.id, kind: .sla).map { ws.ruleActionsText($0) }.joined(separator: ";"))"
        case "sla-set", "sla-remove", "sla-show":
            guard let issue = ws.issues.values.first(where: { ws.identifier($0).lowercased() == (f.first ?? "").lowercased() }) else { return "error unknown issue" }
            if command == "sla-set" {
                guard f.count > 1, let h = Double(f[1]) else { return "error usage: sla-set <ISSUE>|<hours>" }
                ws.setManualSLA(issue.id, breachesAt: Date().addingTimeInterval(h * 3_600))
                await settle()
            } else if command == "sla-remove" {
                ws.removeSLA(issue.id)
                await settle()
            }
            let i = ws.issues[issue.id] ?? issue
            return "ok status=\(ws.slaStatus(i)?.rawValue ?? "none") left=\(ws.slaShortText(i) ?? "-") rule=\(i.slaRuleId ?? "-") due=\(i.dueDate ?? "-") focus=\(ws.focusBucket(i).rawValue)"
        case "duty":
            guard let t = team() else { return "error usage: duty <KEY>[|assign|alert]" }
            if f.count > 1, let mode = TriageDutyMode(rawValue: f[1]) {
                ws.setTriageDutyMode(team: t.id, mode)
                await settle()
            } else if f.count > 2, f[1] == "owners" {
                // "me" for the signed-in person (who may have no email), else emails.
                var ids: [String] = []
                for e in f[2].split(separator: ",").map({ $0.trimmingCharacters(in: .whitespaces).lowercased() }) {
                    guard let id = e == "me" ? ws.meId : ws.triageCandidates(t.id).first(where: { $0.email?.lowercased() == e })?.id else { return "error \(e) is not an active member of \(t.key)" }
                    ids.append(id)
                }
                ws.setTriageOwners(team: t.id, ids)
                await settle()
            }
            let shifts = ws.triageShifts(team: t.id).map { "\(ws.users[$0.userId]?.name ?? "?")@\(ISO8601DateFormatter().string(from: $0.startsAt))" }
            return "ok mode=\(ws.teams[t.id]?.triageDutyMode.rawValue ?? "-") on-duty=\(ws.onTriageDuty(t.id).map(\.name).joined(separator: ",")) next=\(ws.nextTriageAssignee(t.id)?.name ?? "-") last=\(ws.teams[t.id]?.triageRotationLast.flatMap { ws.users[$0]?.name } ?? "-") shifts=\(shifts.joined(separator: ",")) notice=\(ws.triageDutyNotice(t.id) ?? "-")"
        case "away":
            if arg == "back" { ws.setAway(until: nil) } else if let h = Double(arg) { ws.setAway(until: Date().addingTimeInterval(h * 3_600)) } else { return "error usage: away <hours>|back" }
            await settle()
            return "ok away-until=\(ws.me?.awayUntil.map { ISO8601DateFormatter().string(from: $0) } ?? "-")"
        default:
            return nil
        }
    }

    struct VerbError: Error { let message: String }

    /// `field=v1,v2;field=…`, values by name (priority titles, label names, status names, user
    /// emails or names, project names, team keys); `title~text`; a leading `any:` matches any.
    private func parseConditions(_ s: String, _ ws: Workspace) -> Result<(ViewFilter.Match, [FilterCondition]), VerbError> {
        var text = s
        var match = ViewFilter.Match.all
        if text.hasPrefix("any:") { match = .any; text.removeFirst(4) }
        var out: [FilterCondition] = []
        for part in text.split(separator: ";").map({ $0.trimmingCharacters(in: .whitespaces) }) where !part.isEmpty {
            if let r = part.range(of: "~"), part[..<r.lowerBound] == "title" {
                out.append(FilterCondition(.title, .contains, [String(part[r.upperBound...])]))
                continue
            }
            let kv = part.split(separator: "=", maxSplits: 1).map(String.init)
            guard kv.count == 2, let field = FilterCondition.Field(rawValue: kv[0]) else { return .failure(VerbError(message: "bad condition '\(part)'")) }
            var values: [String?] = []
            for name in kv[1].split(separator: ",").map({ $0.trimmingCharacters(in: .whitespaces) }) {
                guard let v = resolve(field, name, ws) else { return .failure(VerbError(message: "unknown \(field.rawValue) '\(name)'")) }
                values.append(v)
            }
            out.append(FilterCondition(field, .in, values))
        }
        return .success((match, out))
    }

    private func resolve(_ field: FilterCondition.Field, _ name: String, _ ws: Workspace) -> String? {
        let n = name.lowercased()
        switch field {
        case .priority: return Priority.menuOrder.first { $0.title.lowercased() == n }.map { String($0.rawValue) }
        case .label: return ws.labels.values.first { $0.name.lowercased() == n && !$0.isGroup }?.id
        case .status: return ws.states.values.first { $0.name.lowercased() == n }?.name
        case .assignee, .creator: return ws.users.values.first { $0.email?.lowercased() == n || $0.name.lowercased() == n }?.id
        case .project: return ws.projects.values.first { $0.name.lowercased() == n }?.id
        default: return name
        }
    }

    private func parseActions(_ s: String, kind: RuleKind, team: Team, _ ws: Workspace) -> Result<(Row, SLADuration?), VerbError> {
        var row: Row = [:]
        var duration: SLADuration? = SLADuration(24, .hours)
        var target = team.id
        for part in s.split(separator: ";").map({ $0.trimmingCharacters(in: .whitespaces) }) where !part.isEmpty {
            let kv = part.split(separator: "=", maxSplits: 1).map { $0.trimmingCharacters(in: .whitespaces) }
            guard kv.count == 2 else { return .failure(VerbError(message: "bad action '\(part)'")) }
            let (k, v) = (kv[0], kv[1])
            switch k {
            case "sla" where kind == .sla:
                if v == "remove" { duration = nil; continue }
                let bits = v.split(separator: " ", maxSplits: 1).map(String.init)
                guard bits.count == 2, let n = Int(bits[0]),
                      let unit = SLAUnit.allCases.first(where: { $0.title(n) == bits[1] || $0.rawValue == bits[1] }) else { return .failure(VerbError(message: "bad SLA '\(v)'")) }
                duration = SLADuration(n, unit)
            case "team":
                guard let t = ws.team(forKey: v) else { return .failure(VerbError(message: "unknown team \(v)")) }
                row["team_id"] = .string(t.id); target = t.id
            case "status":
                guard let st = ws.teamStates(target).first(where: { $0.name.lowercased() == v.lowercased() }) else { return .failure(VerbError(message: "unknown status \(v)")) }
                row["state_id"] = .string(st.id)
            case "priority":
                guard let p = Priority.menuOrder.first(where: { $0.title.lowercased() == v.lowercased() }) else { return .failure(VerbError(message: "unknown priority \(v)")) }
                row["priority"] = .from(p.rawValue)
            case "assignee":
                guard let id = resolve(.assignee, v, ws) else { return .failure(VerbError(message: "unknown person \(v)")) }
                row["assignee_id"] = .string(id)
            case "labels":
                var ids: [JSON] = []
                for name in v.split(separator: ",") {
                    guard let id = resolve(.label, name.trimmingCharacters(in: .whitespaces), ws) else { return .failure(VerbError(message: "unknown label \(name)")) }
                    ids.append(.string(id))
                }
                row["label_ids"] = .array(ids)
            case "project":
                guard let id = resolve(.project, v, ws) else { return .failure(VerbError(message: "unknown project \(v)")) }
                row["project_id"] = .string(id)
            case "delegate":
                guard let u = AgentSessionRules.agents(Array(ws.users.values), team: target).first(where: { $0.name.lowercased() == v.lowercased() }) else { return .failure(VerbError(message: "no agent \(v) can be delegated here")) }
                row["delegate_id"] = .string(u.id)
            default:
                return .failure(VerbError(message: "unknown action \(k)"))
            }
        }
        return .success((row, duration))
    }
}
#endif
