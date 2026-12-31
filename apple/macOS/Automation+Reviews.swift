#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Reviews automation (ReviewViews.swift), one verb `rev`:
///
///     rev page                                   open Reviews
///     rev state                                  tab order, tab, grouping, sort, toggles, groups `title:numbers`, badge, settings
///     rev tab awaiting|authored                  switch tab
///     rev tab-first awaiting|authored            move a tab to the front (saved)
///     rev tab-drop <tab> <onto>                  drop one tab pill on the other (saved)
///     rev range <field> <YYYY-MM-DD|-> <YYYY-MM-DD|->   the Filter menu's exact range (opened|updated|merged|closed)
///     rev range-sheet <field>|close              open the exact range sheet
///     rev saved                                  my saved display options and filters
///     rev relaunch                               defaults, then my saved options, as on launch
///     rev group <grouping> [subgrouping]         status|author|repository|team|size|priority|none
///     rev sort updated|created|size|priority|repository
///     rev show drafts|closed|snoozed|finished-last|repo|checks|labels|size|preview on|off
///     rev filter <key>=<value> ...               status, author, reviewer, repo, label, failing=1,
///                                                opened|updated|merged|closed >=|<= YYYY-MM-DD; `rev filter clear`
///     rev search <text>                          the search field
///     rev select <n>|none                        a pull request's details beside the list
///     rev snooze <n> hour|tomorrow|next-week|comment|rerequest|none
///     rev settings key=value ...                 enabled, team_requests, auto_ready, notify_comments, notify_* (saved)
///     rev settings-sheet open|close
///     rev suggest <n>                            load reviewer suggestions for a pull request: `login:working,...`
///     rev request <n> <login>                    ask someone for review on GitHub
///     rev url <url>                              open a tangent:// review link
///     rev refresh                                backfill now
///     rev row <n>                                one pull request as the list shows it
///     rev t3 <n> [send]                          what "Send to T3 Code" would send, or send it
extension Automation {
    func reviewsVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "rev" else { return nil }
        let ws = app.workspace
        let ui = ReviewsUI.shared
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: rev <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""
        let parts = rest.split(separator: " ").map(String.init)
        func settle() async { try? await Task.sleep(for: .milliseconds(250)) }
        func pr(_ n: String) -> PullRequest? {
            guard let num = Int(n.trimmingCharacters(in: CharacterSet(charactersIn: "#"))) else { return nil }
            return ws.pullRequests.values.first { $0.userId == ws.meId && $0.number == num }
        }
        func line(_ p: PullRequest) -> String {
            "#\(p.number) \(p.title) [\(p.status.title)] tab=\(ws.reviewTab(p)?.rawValue ?? "-") author=\(p.authorLogin) repo=\(p.repo) checks=\(p.checks ?? "-")"
                + " failing=\(p.failingChecks.joined(separator: ",")) labels=\(p.labels.map(\.name).joined(separator: ",")) size=\(p.sizeBucket.title)"
                + " reviewers=\(p.reviewers.map { "\($0.login):\($0.state)" }.joined(separator: ",")) team=\(p.teamRequests.map { "\($0.slug)\($0.mine ? "*" : "")" }.joined(separator: ","))"
                + " draft=\(p.draft) snooze=\(p.snoozeMode?.rawValue ?? "-") issues=\(p.issueIds.compactMap { ws.issues[$0].map(ws.identifier) }.joined(separator: ","))"
        }
        func onOff(_ s: String) -> Bool? { s == "on" || s == "true" ? true : s == "off" || s == "false" ? false : nil }

        switch sub {
        case "t3":
            guard let n = parts.first, let p = pr(n) else { return "error no such pull request" }
            guard let fix = PullRequestFix(p) else { return "ok nothing to fix" }
            if parts.last == "send" { return T3CodeLink.send(fix) ? "ok sent" : "error T3 Code did not open" }
            return "ok installed=\(T3CodeLink.isInstalled)\n\(fix.prompt)"
        case "page":
            app.go(.reviews); await ui.load(app); await settle(); return "ok"
        case "state":
            let q = ui.query
            let groups = ws.reviewGroups(q).map { g -> String in
                let subs = g.subgroups.isEmpty ? "" : "{" + g.subgroups.map { "\($0.title):\($0.items.map { "#\($0.number)" }.joined(separator: ","))" }.joined(separator: " | ") + "}"
                return "\(g.title.isEmpty ? "all" : g.title):\(g.items.map { "#\($0.number)" }.joined(separator: ","))\(subs)"
            }
            let s = ws.reviewSettings
            return "ok destination=\(app.destination == .reviews ? "reviews" : "other") order=\(s.tabOrder.map(\.rawValue).joined(separator: ",")) tab=\(q.tab.rawValue)"
                + " group=\(q.grouping.rawValue) sub=\(q.subgrouping.rawValue) sort=\(q.sort.rawValue) drafts=\(q.showDrafts) closed=\(q.showClosed) snoozed=\(q.showSnoozed) finishedLast=\(q.finishedLast)"
                + " fields=repo:\(q.showRepository),checks:\(q.showChecks),labels:\(q.showLabels),size:\(q.showSize),preview:\(q.showPreview)"
                + " badge=\(ws.reviewBadge()) enabled=\(s.enabled) teamRequests=\(s.teamRequests) autoReady=\(s.autoReady) comments=\(s.notifyComments)"
                + " selected=\(ui.selected.flatMap { ws.pullRequests[$0] }.map { "#\($0.number)" } ?? "-") notice=\(ui.notice ?? "-")"
                + " settingsRows=\(ws.reviewSettingsRows.map { "\($0.id):\($0.userId == ws.meId ? "me" : "other"):\($0.enabled)" }.joined(separator: ","))"
                + " groups=[\(groups.joined(separator: " ; "))]"
        case "row":
            return pr(rest).map { "ok " + line($0) } ?? "error no pull request #\(rest)"
        case "tab":
            guard let t = ReviewTab(rawValue: rest) else { return "error tab is awaiting or authored" }
            ui.query.tab = t; ui.selected = nil; await settle(); return "ok"
        case "tab-first":
            guard let t = ReviewTab(rawValue: rest) else { return "error tab is awaiting or authored" }
            ws.moveReviewTab(t, toFront: true); await settle()
            return "ok order=\(ws.reviewSettings.tabOrder.map(\.rawValue).joined(separator: ","))"
        case "tab-drop":
            guard parts.count == 2, let t = ReviewTab(rawValue: parts[0]), let o = ReviewTab(rawValue: parts[1]) else { return "error usage: rev tab-drop <tab> <onto>" }
            ws.dropReviewTab(t, onto: o); await settle()
            return "ok order=\(ws.reviewSettings.tabOrder.map(\.rawValue).joined(separator: ","))"
        case "range":
            guard parts.count == 3, let f = ReviewDateField(rawValue: parts[0]) else { return "error usage: rev range <field> <from|-> <to|->" }
            func day(_ s: String) -> Date?? {
                if s == "-" { return .some(nil) }
                let n = s.split(separator: "-").compactMap { Int($0) }
                guard n.count == 3, let d = Calendar.current.date(from: DateComponents(year: n[0], month: n[1], day: n[2])) else { return nil }
                return .some(d)
            }
            guard let from = day(parts[1]), let to = day(parts[2]) else { return "error bad date" }
            ui.query = ui.query.settingDateRange(f, from: from, to: to); await settle()
            let df = DateFormatter.shortDate
            return "ok filters=\(ui.query.dates.map { "\($0.field.rawValue) \($0.summary { df.string(from: $0) })" }.joined(separator: ";")) items=\(ws.reviewItems(ui.query).map { "#\($0.number)" }.joined(separator: ","))"
        case "range-sheet":
            ui.rangeField = rest == "close" ? nil : ReviewDateField(rawValue: rest); await settle(); return "ok"
        case "saved":
            guard let q = ws.reviewDisplay else { return "ok none" }
            return "ok tab=\(q.tab.rawValue) group=\(q.grouping.rawValue) sub=\(q.subgrouping.rawValue) sort=\(q.sort.rawValue) closed=\(q.showClosed) preview=\(q.showPreview)"
                + " authors=\(q.authors.sorted().joined(separator: ",")) statuses=\(q.statuses.map(\.rawValue).sorted().joined(separator: ",")) dates=\(q.dates.count)"
        case "relaunch":
            ui.relaunch(app); await settle()
            let q = ui.query
            return "ok tab=\(q.tab.rawValue) group=\(q.grouping.rawValue) authors=\(q.authors.sorted().joined(separator: ",")) dates=\(q.dates.count) search=\(q.text)"
        case "group":
            guard let g = parts.first.flatMap(ReviewGrouping.init(rawValue:)) else { return "error grouping is \(ReviewGrouping.allCases.map(\.rawValue).joined(separator: "|"))" }
            ui.query.grouping = g
            ui.query.subgrouping = parts.count > 1 ? (ReviewGrouping(rawValue: parts[1]) ?? .none) : .none
            await settle(); return "ok"
        case "sort":
            guard let s = ReviewSort(rawValue: rest) else { return "error sort is \(ReviewSort.allCases.map(\.rawValue).joined(separator: "|"))" }
            ui.query.sort = s; await settle(); return "ok"
        case "show":
            guard parts.count == 2, let on = onOff(parts[1]) else { return "error usage: rev show <what> on|off" }
            switch parts[0] {
            case "drafts": ui.query.showDrafts = on
            case "closed": ui.query.showClosed = on
            case "snoozed": ui.query.showSnoozed = on
            case "finished-last": ui.query.finishedLast = on
            case "repo": ui.query.showRepository = on
            case "checks": ui.query.showChecks = on
            case "labels": ui.query.showLabels = on
            case "size": ui.query.showSize = on
            case "preview": ui.query.showPreview = on
            default: return "error unknown option \(parts[0])"
            }
            await settle(); return "ok"
        case "filter":
            if rest == "clear" {
                let keep = ui.query
                var q = ReviewQuery()
                q.tab = keep.tab; q.grouping = keep.grouping; q.subgrouping = keep.subgrouping; q.sort = keep.sort; q.showClosed = keep.showClosed
                ui.query = q; await settle(); return "ok"
            }
            for p in parts {
                if let r = p.range(of: ">=") ?? p.range(of: "<="), let f = ReviewDateField(rawValue: String(p[..<r.lowerBound])) {
                    // Midnight where the Mac is, as the date filter menu means it.
                    let parts = String(p[r.upperBound...]).split(separator: "-").compactMap { Int($0) }
                    guard parts.count == 3, let d = Calendar.current.date(from: DateComponents(year: parts[0], month: parts[1], day: parts[2])) else { return "error bad date in \(p)" }
                    var filter = ui.query.dates.first { $0.field == f } ?? ReviewDateFilter(f)
                    if p[r] == ">=" { filter.from = d } else { filter.to = d }
                    ui.query.dates.removeAll { $0.field == f }
                    ui.query.dates.append(filter)
                    continue
                }
                let kv = p.split(separator: "=", maxSplits: 1).map(String.init)
                guard kv.count == 2 else { return "error usage: key=value" }
                switch kv[0] {
                case "status":
                    guard let s = ReviewStatus.allCases.first(where: { $0.rawValue.lowercased() == kv[1].lowercased() }) else { return "error status" }
                    ui.query.statuses.insert(s)
                case "author": ui.query.authors.insert(kv[1])
                case "reviewer": ui.query.reviewers.insert(kv[1])
                case "repo": ui.query.repositories.insert(kv[1])
                case "label": ui.query.labels.insert(kv[1])
                case "failing": ui.query.failingChecksOnly = kv[1] == "1" || kv[1] == "true"
                default: return "error unknown filter \(kv[0])"
                }
            }
            await settle(); return "ok"
        case "search":
            ui.query.text = rest; await settle(); return "ok"
        case "select":
            if rest == "none" { ui.selected = nil; return "ok" }
            guard let p = pr(rest) else { return "error no pull request #\(rest)" }
            ui.selected = p.id; await settle(); return "ok " + line(p)
        case "snooze":
            guard parts.count == 2, let p = pr(parts[0]) else { return "error usage: rev snooze <n> <choice>" }
            let choice: SnoozeChoice?
            switch parts[1] {
            case "none": choice = nil
            case "hour": choice = .hour
            case "tomorrow": choice = .tomorrow
            case "next-week": choice = .nextWeek
            case "comment": choice = .comment
            case "rerequest": choice = .rerequest
            default: return "error choice is hour|tomorrow|next-week|comment|rerequest|none"
            }
            ws.snoozeReview(p.id, choice)
            await settle()
            return "ok snooze=\(ws.pullRequests[p.id]?.snoozeMode?.rawValue ?? "-") until=\(ws.pullRequests[p.id]?.snoozedUntil.map { ISO8601DateFormatter().string(from: $0) } ?? "-")"
        case "settings":
            ws.lastError = nil
            var fields: Row = [:]
            for p in parts {
                let kv = p.split(separator: "=", maxSplits: 1).map(String.init)
                guard kv.count == 2 else { return "error usage: key=value" }
                if let b = onOff(kv[1]) { fields[kv[0]] = .bool(b) } else { fields[kv[0]] = .string(kv[1]) }
            }
            ws.setReviewSettings(fields)
            // Wait for the server's answer (a refusal comes back as lastError).
            for _ in 0..<20 where ws.pendingCount > 0 { try? await Task.sleep(for: .milliseconds(150)) }
            await settle()
            let s = ws.reviewSettings
            return "ok enabled=\(s.enabled) teamRequests=\(s.teamRequests) autoReady=\(s.autoReady) comments=\(s.notifyComments) requests=\(s.notifyRequests) team=\(s.notifyTeamRequests) checks=\(s.notifyChecks) queue=\(s.notifyQueue) error=\(ws.lastError ?? "-")"
        case "settings-sheet":
            ui.settingsOpen = rest != "close"; if ui.settingsOpen { await ui.load(app) }; await settle(); return "ok"
        case "suggest":
            guard let p = pr(rest) else { return "error no pull request #\(rest)" }
            ui.selected = p.id
            await ui.loadCandidates(app, p.id)
            return "ok " + ui.candidates.map { "\($0.login):\($0.workingNow.map { $0 ? "working" : "away" } ?? "unknown")@\($0.localTime ?? "-")" }.joined(separator: ",")
        case "request":
            guard parts.count == 2, let p = pr(parts[0]) else { return "error usage: rev request <n> <login>" }
            await ui.request(app, p.id, parts[1])
            return "ok notice=\(ui.notice ?? "-")"
        case "url":
            guard let u = URL(string: rest) else { return "error bad url" }
            app.handle(u); await settle()
            return "ok selected=\(ui.selected.flatMap { ws.pullRequests[$0] }.map { "#\($0.number)" } ?? "-") notice=\(ui.notice ?? "-")"
        case "refresh":
            await ui.refresh(app); await settle(); return "ok notice=\(ui.notice ?? "-")"
        default:
            return "error unknown rev command \(sub)"
        }
    }
}
#endif
