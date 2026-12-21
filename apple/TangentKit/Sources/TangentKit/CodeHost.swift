import Foundation

// Pull request and commit details the code-host connector records (`server/src/codehost.rs`):
// how a PR links to an issue, its reviewers, deploy previews and checks; per-branch status
// rules; and the workspace's code-host settings.

/// How a pull request or commit refers to an issue (`metadata.link`).
public enum PRLink: String, Sendable {
    /// "Fixes TNG-12": completes the issue on merge.
    case closes
    /// "Part of TNG-12": follows the pre-merge rules, never completes.
    case contributes
    /// Named in the branch or title.
    case mentions
    /// "Relates to TNG-12": linked, no status change.
    case references
    /// Guessed from similar wording; waiting for someone to accept or dismiss it.
    case suggested
    /// A dismissed suggestion (kept so it is not suggested again; not shown).
    case dismissed

    /// The short phrase the attachment row shows after the repository.
    public var phrase: String? {
        switch self {
        case .closes: "closes this issue"
        case .contributes: "contributes to this issue"
        case .references: "references this issue"
        case .suggested: "suggested match"
        case .mentions, .dismissed: nil
        }
    }
}

/// Someone asked to review a pull request, or who reviewed it.
public struct PRReviewer: Equatable, Sendable, Identifiable {
    public enum State: String, Sendable { case requested, approved, changesRequested = "changes_requested", commented, dismissed }
    public var login: String
    public var avatarURL: URL?
    /// A team request: shown with a generic badge, no avatar.
    public var isTeam: Bool
    public var state: State
    public var id: String { (isTeam ? "team:" : "") + login }

    init?(json: JSON) {
        guard let o = json.object, let login = o["login"]?.string, let state = o["state"]?.string.flatMap(State.init(rawValue:)) else { return nil }
        self.login = login
        self.avatarURL = o["avatar_url"]?.string.flatMap(URL.init(string:))
        self.isTeam = o["team"]?.bool ?? false
        self.state = state
    }

    /// The words a tooltip or automation readout uses.
    public var stateTitle: String {
        switch state {
        case .requested: "Review requested"
        case .approved: "Approved"
        case .changesRequested: "Changes requested"
        case .commented: "Commented"
        case .dismissed: "Review dismissed"
        }
    }
}

/// A deploy preview of a pull request.
public struct PRPreview: Equatable, Sendable, Identifiable {
    public var label: String
    public var url: URL
    /// vercel, netlify, cloudflare, amplify or custom.
    public var provider: String
    public var seenAt: Date?
    public var id: String { url.absoluteString }

    /// Previews nobody refreshed for this many days are gone (the server drops them too).
    public static let expiryDays = 30

    init?(json: JSON) {
        guard let o = json.object, let raw = o["url"]?.string, let url = URL(string: raw) else { return nil }
        self.label = o["label"]?.string ?? "Preview"
        self.url = url
        self.provider = o["provider"]?.string ?? "custom"
        self.seenAt = Dates.parse(o["seen_at"]?.string)
    }

    public var providerName: String {
        switch provider {
        case "vercel": "Vercel"
        case "netlify": "Netlify"
        case "cloudflare": "Cloudflare"
        case "amplify": "Amplify"
        default: "Custom"
        }
    }

    public func isExpired(at now: Date) -> Bool {
        guard let seenAt else { return false }
        return now.timeIntervalSince(seenAt) > Double(Self.expiryDays) * 86_400
    }
}

extension Attachment {
    public var prLink: PRLink? { metadata["link"]?.string.flatMap(PRLink.init(rawValue:)) }
    public var isSuggestion: Bool { prLink == .suggested }
    public var isDismissed: Bool { prLink == .dismissed }
    /// Linked to its issue: not a suggestion waiting for an answer, nor a dismissed one. Only
    /// these count in chips and the has-pull-request filter.
    public var isLinked: Bool { !isSuggestion && !isDismissed }
    /// People and teams asked to review, with their latest review.
    public var reviewers: [PRReviewer] { (metadata["reviewers"]?.array ?? []).compactMap(PRReviewer.init(json:)) }
    /// Deploy previews still within their 30 idle days.
    public func previews(at now: Date = Date()) -> [PRPreview] {
        (metadata["previews"]?.array ?? []).compactMap(PRPreview.init(json:)).filter { !$0.isExpired(at: now) }
    }
    /// success, failure or pending, once a check suite reported.
    public var checks: String? { metadata["checks"]?.string }
    /// A custom merge queue merged it (closed with the merge-queue label).
    public var mergedByQueue: Bool { metadata["merged_by_queue"]?.bool ?? false }
    public var targetBranch: String? { metadata["base"]?.string }
    /// The short commit sha a commit attachment shows.
    public var shortSha: String? { metadata["sha"]?.string.map { String($0.prefix(7)) } }
}

/// A status-rule override for pull requests into matching target branches. `pattern` is a
/// regular expression matched against the whole branch name; `states` maps a stage to a
/// status id, or nil for "no action". Stages it leaves out use the team's rule.
public struct PRBranchRule: Hashable, Sendable {
    public var pattern: String
    public var states: [String: String?]

    public init(pattern: String, states: [String: String?] = [:]) {
        self.pattern = pattern
        self.states = states
    }

    init?(json: JSON) {
        guard let o = json.object, let pattern = o["pattern"]?.string else { return nil }
        self.pattern = pattern
        self.states = (o["states"]?.object ?? [:]).mapValues { $0.string }
    }

    var json: JSON {
        var s: [String: JSON] = [:]
        for (k, v) in states { s[k] = v.map(JSON.string) ?? .null }
        return .object(["pattern": .string(pattern), "states": .object(s)])
    }

    /// Whether the pattern is a valid regular expression for both this app (ICU) and the server
    /// (Rust's `regex` crate), which is the one that applies it to pull requests.
    public var isValid: Bool { problem == nil }

    /// Why the pattern can't be used, or nil when it can.
    public var problem: String? {
        if pattern.trimmingCharacters(in: .whitespaces).isEmpty { return "Enter a pattern." }
        if let c = Self.unsupportedConstruct(pattern) { return "The server doesn't support \(c)." }
        if (try? NSRegularExpression(pattern: "^(?:\(pattern))$")) == nil { return "Not a valid regular expression." }
        return nil
    }

    /// The first construct ICU accepts but the server's Rust `regex` crate rejects:
    /// lookarounds, backreferences, atomic groups, conditionals, possessive quantifiers and the
    /// `\Z`, `\G`, `\Q…\E` escapes. Nil when there is none.
    static func unsupportedConstruct(_ pattern: String) -> String? {
        let c = Array(pattern)
        var i = 0, inClass = false, afterQuantifier = false
        while i < c.count {
            let ch = c[i]
            if ch == "\\" {
                guard i + 1 < c.count else { return nil }
                let n = c[i + 1]
                if !inClass {
                    if let d = n.wholeNumberValue, d > 0 { return "backreferences" }
                    if n == "k" { return "backreferences" }
                    if n == "Z" || n == "G" || n == "Q" { return "\\\(n)" }
                }
                i += 2; afterQuantifier = false; continue
            }
            if inClass {
                if ch == "]" { inClass = false }
                i += 1; continue
            }
            switch ch {
            case "[":
                inClass = true
                i += 1
                if i < c.count, c[i] == "^" { i += 1 }
                if i < c.count, c[i] == "]" { i += 1 }  // a leading ] is literal
                afterQuantifier = false
                continue
            case "(":
                if i + 1 < c.count, c[i + 1] == "?" {
                    let rest = String(c[(i + 2)...].prefix(2))
                    if rest.hasPrefix("=") || rest.hasPrefix("!") || rest == "<=" || rest == "<!" { return "lookarounds" }
                    if rest.hasPrefix(">") { return "atomic groups" }
                    if rest.hasPrefix("(") { return "conditionals" }
                }
                afterQuantifier = false
            case "*", "?", "}":
                afterQuantifier = !(ch == "?" && afterQuantifier)  // `+?` and `*?` are lazy, fine
            case "+":
                if afterQuantifier { return "possessive quantifiers" }
                afterQuantifier = true
            default:
                afterQuantifier = false
            }
            i += 1
        }
        return nil
    }

    /// Whether this rule applies to pull requests into `branch`.
    public func matches(_ branch: String) -> Bool {
        guard let re = try? NSRegularExpression(pattern: "^(?:\(pattern))$") else { return false }
        return re.firstMatch(in: branch, range: NSRange(branch.startIndex..., in: branch)) != nil
    }
}

extension Workspace {
    /// A team's `github_pr_states` as the server stores it, with `replacing` swapped for `with`
    /// in branch rules.
    static func prRulesJSON(_ team: Team, replacing old: String? = nil, with new: String? = nil) -> [String: JSON] {
        var rules: [String: JSON] = [:]
        for (k, v) in team.githubPRStates { rules[k] = v.map(JSON.string) ?? .null }
        if !team.prBranchRules.isEmpty {
            rules["branches"] = .array(team.prBranchRules.map { r in
                var r = r
                if let old { r.states = r.states.mapValues { $0 == old ? new : $0 } }
                return r.json
            })
        }
        return rules
    }

    /// Replace a team's target-branch overrides. Invalid patterns are dropped.
    public func setPRBranchRules(team teamId: String, _ rules: [PRBranchRule]) {
        guard var team = teams[teamId] else { return }
        team.prBranchRules = rules.filter(\.isValid)
        var json = Self.prRulesJSON(team)
        if team.prBranchRules.isEmpty { json["branches"] = .array([]) }
        updateTeam(teamId, ["github_pr_states": .object(json)])
    }

    /// Add an override for `pattern`, or change one stage of an existing one (`stateId` nil is
    /// "no action"; `useTeamRule` removes the stage so the team's rule applies).
    public func setPRBranchRule(team teamId: String, pattern: String, stage: String, stateId: String?, useTeamRule: Bool = false) {
        guard let team = teams[teamId] else { return }
        var rules = team.prBranchRules
        let i = rules.firstIndex { $0.pattern == pattern } ?? { rules.append(PRBranchRule(pattern: pattern)); return rules.count - 1 }()
        if useTeamRule { rules[i].states[stage] = nil } else { rules[i].states[stage] = .some(stateId) }
        setPRBranchRules(team: teamId, rules)
    }

    public func removePRBranchRule(team teamId: String, pattern: String) {
        guard let team = teams[teamId] else { return }
        setPRBranchRules(team: teamId, team.prBranchRules.filter { $0.pattern != pattern })
    }

    /// Accept a suggested pull request match: it links like a mention from now on.
    public func acceptSuggestion(_ attachmentId: String) { setPRLink(attachmentId, .mentions) }

    /// Dismiss a suggested match: it disappears and is not suggested again.
    public func dismissSuggestion(_ attachmentId: String) { setPRLink(attachmentId, .dismissed) }

    private func setPRLink(_ attachmentId: String, _ link: PRLink) {
        guard var a = attachments[attachmentId] else { return }
        a.metadata["link"] = .string(link.rawValue)
        submit([Mutation(entity: Attachment.entity, id: attachmentId, kind: "update", data: ["metadata": .object(a.metadata)])])
    }

    /// Attachments the issue shows: dismissed suggestions are left out.
    public func visibleAttachments(for issueId: String) -> [Attachment] {
        attachments(for: issueId).filter { !$0.isDismissed }
    }
}

/// Workspace-wide code-host settings (`/api/codehost/settings`).
public struct CodeHostSettings: Codable, Sendable, Equatable {
    /// Suggest, and link when confident, issues for pull requests that name none.
    public var autoLink: Bool
    /// File a completed issue in this team when a pull request with no issue merges.
    public var autoCreateTeamId: String?
    /// Repositories (owner/name or *) whose PR activity is kept for automations.
    public var automationRepos: [String]
    /// The label a custom merge queue adds to a PR it merged.
    public var mergeLabel: String
    public var editable: Bool

    enum CodingKeys: String, CodingKey {
        case autoLink = "auto_link", autoCreateTeamId = "auto_create_team_id", automationRepos = "automation_repos", mergeLabel = "merge_label", editable
    }

    public init(autoLink: Bool = false, autoCreateTeamId: String? = nil, automationRepos: [String] = [], mergeLabel: String = "tangent-merged", editable: Bool = false) {
        self.autoLink = autoLink; self.autoCreateTeamId = autoCreateTeamId; self.automationRepos = automationRepos; self.mergeLabel = mergeLabel; self.editable = editable
    }

    public static func fetch(_ c: ServerConfig, session: URLSession = .shared) async throws -> CodeHostSettings {
        let data = try await Membership.send(c.url, "/api/codehost/settings", method: "GET", body: nil, token: c.token, session: session)
        return try JSONDecoder().decode(CodeHostSettings.self, from: data)
    }

    /// The body `save` sends: every setting.
    public var body: [String: Any] {
        ["auto_link": autoLink, "auto_create_team_id": autoCreateTeamId ?? NSNull(), "automation_repos": automationRepos, "merge_label": mergeLabel]
    }

    public static func save(_ c: ServerConfig, _ s: CodeHostSettings, session: URLSession = .shared) async throws -> CodeHostSettings {
        let data = try await Membership.send(c.url, "/api/codehost/settings", method: "PUT", body: try JSONSerialization.data(withJSONObject: s.body), token: c.token, session: session)
        return try JSONDecoder().decode(CodeHostSettings.self, from: data)
    }

    /// Parse the comma- or newline-separated repository list a person types.
    public static func repos(from text: String) -> [String] {
        text.split(whereSeparator: { $0 == "," || $0.isNewline || $0 == " " }).map { $0.trimmingCharacters(in: .whitespaces) }.filter { $0 == "*" || $0.split(separator: "/").count == 2 }
    }
}
