import Foundation

// Developer preferences (wave 19, `git-dev-prefs`): the workspace branch format (GIT-08), the
// personal Code & reviews preferences (GIT-21, GIT-30, REV-30, REV-31), custom tool links
// (REV-28) and the local script launcher's config (REV-29). The server keeps the same rules in
// `server/src/git_branch.rs` and `server/src/account.rs`.

// MARK: - Branch format (GIT-08)

/// The pattern branch names are made from. Text with `{{identifier}}`, `{{title}}` and
/// `{{username}}`; the result is lower case and git-safe, separators collapse (to `/` when a run
/// holds one) and never start or end it, and the title is cut at a word to stay within
/// `maxLength`.
public enum BranchFormat {
    public static let variables = ["identifier", "title", "username"]
    /// What a workspace without a format uses.
    public static let defaultFormat = "{{username}}/{{identifier}}-{{title}}"
    public static let maxLength = 60
    public static let formatMax = 120
    /// The picker's ready-made formats.
    public static let presets: [(title: String, format: String)] = [
        ("Username, key and title", "{{username}}/{{identifier}}-{{title}}"),
        ("Key and title", "{{identifier}}-{{title}}"),
        ("Key, title and username", "{{identifier}}-{{title}}/{{username}}"),
        ("Key only", "{{identifier}}"),
    ]

    /// Why `format` can't be saved (the server's rule), or nil.
    public static func problem(_ format: String) -> String? {
        let f = format.trimmingCharacters(in: .whitespacesAndNewlines)
        if f.isEmpty { return "Enter a format, or choose the default." }
        if f.count > formatMax { return "A format is at most \(formatMax) characters." }
        var rest = Substring(f)
        while let open = rest.range(of: "{{") {
            let after = rest[open.upperBound...]
            guard let close = after.range(of: "}}") else { return "A {{ has no closing }}." }
            let name = after[..<close.lowerBound].trimmingCharacters(in: .whitespaces)
            if !variables.contains(name) { return "Unknown variable {{\(name)}}." }
            rest = after[close.upperBound...]
        }
        if rest.contains("}}") || f.components(separatedBy: "}}").count != f.components(separatedBy: "{{").count { return "A }} has no opening {{." }
        return nil
    }

    /// True when branches made from `format` carry the issue key, so pull requests link back.
    public static func linksToIssues(_ format: String) -> Bool { format.contains("{{identifier}}") }

    /// The branch name. `format` nil or empty uses `defaultFormat`.
    public static func expand(_ format: String?, identifier: String, title: String, username: String) -> String {
        let f = format.map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }.flatMap { $0.isEmpty ? nil : $0 } ?? defaultFormat
        let ident = identifier.lowercased()
        let user = slug(username)
        let words = slug(title).split(separator: "-").map(String.init)
        var best = clean(fill(f, ident, "", user))
        if !words.isEmpty {
            for n in 1...words.count {
                let candidate = clean(fill(f, ident, words[..<n].joined(separator: "-"), user))
                if candidate.count > maxLength { break }
                best = candidate
            }
        }
        if best.count > maxLength {
            best = String(best.prefix(maxLength))
            while let last = best.last, isSeparator(last) { best.removeLast() }
        }
        return best
    }

    /// Letters and digits, lower case and without accents, words joined by dashes.
    public static func slug(_ s: String) -> String {
        let folded = s.folding(options: [.diacriticInsensitive, .caseInsensitive], locale: Locale(identifier: "en_US_POSIX")).lowercased()
        var out = ""
        var dash = false
        for ch in folded.unicodeScalars {
            if CharacterSet.alphanumerics.contains(ch) && ch.isASCII {
                out.unicodeScalars.append(ch)
                dash = false
            } else if !dash && !out.isEmpty {
                out += "-"
                dash = true
            }
        }
        return out.hasSuffix("-") ? String(out.dropLast()) : out
    }

    static func isSeparator(_ c: Character) -> Bool { c == "-" || c == "/" || c == "_" || c == "." }

    static func fill(_ format: String, _ identifier: String, _ title: String, _ username: String) -> String {
        var out = ""
        var rest = Substring(format)
        while let open = rest.range(of: "{{") {
            out += rest[..<open.lowerBound]
            let after = rest[open.upperBound...]
            guard let close = after.range(of: "}}") else { out += rest[open.lowerBound...]; return out }
            switch after[..<close.lowerBound].trimmingCharacters(in: .whitespaces) {
            case "identifier": out += identifier
            case "title": out += title
            case "username": out += username
            default: break
            }
            rest = after[close.upperBound...]
        }
        return out + rest
    }

    static func clean(_ raw: String) -> String {
        let folded = raw.folding(options: [.diacriticInsensitive, .caseInsensitive], locale: Locale(identifier: "en_US_POSIX")).lowercased()
        var out = ""
        var run = ""
        for ch in folded {
            let c: Character = (ch.isASCII && (ch.isLetter || ch.isNumber)) || isSeparator(ch) ? ch : "-"
            if isSeparator(c) { run.append(c); continue }
            if !run.isEmpty {
                if !out.isEmpty { out.append(run.contains("/") ? "/" : run.first!) }
                run = ""
            }
            out.append(c)
        }
        return out
    }
}

// MARK: - Code & reviews preferences

/// How pull request and commit attachments are labelled (GIT-21).
public enum GitAttachmentFormat: String, CaseIterable, Sendable {
    case title
    case titleRepo = "title_repo"
    public var title: String {
        switch self {
        case .title: "Title"
        case .titleRepo: "Title and repository"
        }
    }
}

/// Where a pull request opens (REV-31).
public enum PROpenIn: String, CaseIterable, Sendable {
    case tangent, github, graphite
    public var title: String {
        switch self {
        case .tangent: "Tangent"
        case .github: "GitHub"
        case .graphite: "Graphite"
        }
    }
}

extension Attachment {
    /// The pull request's or commit's second line for a format: `acme/app #144` with the
    /// repository, `#144` without it.
    public func codeLine(_ format: GitAttachmentFormat) -> String? {
        let base = subtitle.map { CodeHostReference.line($0, host: codeHost, number: prNumber) } ?? prReference
        guard format == .title, let base else { return base }
        if let repo = metadata["repo"]?.string, base.hasPrefix(repo + " ") { return String(base.dropFirst(repo.count + 1)) }
        if let space = base.firstIndex(of: " "), base[..<space].contains("/") { return String(base[base.index(after: space)...]) }
        return base
    }
}

public enum PRLinks {
    /// Graphite's page for a GitHub pull request.
    public static func graphite(repo: String, number: Int) -> URL? {
        let parts = repo.split(separator: "/")
        guard parts.count == 2 else { return nil }
        return URL(string: "https://app.graphite.dev/github/pr/\(parts[0])/\(parts[1])/\(number)")
    }

    /// Where a click on a pull request goes: nil opens Tangent's own view (only offered when the
    /// view can show it), otherwise GitHub or Graphite. Graphite only knows github.com, so pull
    /// requests on other hosts open on their host.
    public static func destination(url: String?, repo: String?, number: Int?, choice: PROpenIn, inAppAvailable: Bool) -> URL? {
        let github = url.flatMap(URL.init(string:))
        switch choice {
        case .tangent: return inAppAvailable ? nil : github
        case .github: return github
        case .graphite:
            guard github?.host?.lowercased() == "github.com", let repo, let number else { return github }
            return graphite(repo: repo, number: number) ?? github
        }
    }
}

// MARK: - Coding tools (REV-28, REV-29, REV-30)

/// What a tool is given about an issue. Variables: `{{prompt}}`, `{{issue.identifier}}`,
/// `{{issue.title}}`, `{{issue.url}}`, `{{issue.branchName}}`, `{{project.name}}`, `{{workDir}}`.
public struct IssueToolContext: Sendable, Equatable {
    public var identifier: String
    public var title: String
    public var url: String
    public var branchName: String
    public var projectName: String?
    public var prompt: String
    public var workDir: String?

    public init(identifier: String, title: String, url: String, branchName: String, projectName: String?, prompt: String, workDir: String?) {
        self.identifier = identifier; self.title = title; self.url = url; self.branchName = branchName
        self.projectName = projectName; self.prompt = prompt; self.workDir = workDir
    }

    /// Each variable's value; nil when the issue has none (no project, no work dir).
    public func value(_ variable: String) -> String? {
        switch variable {
        case "prompt": prompt
        case "issue.identifier": identifier
        case "issue.title": title
        case "issue.url": url
        case "issue.branchName": branchName
        case "project.name": projectName
        case "workDir": workDir
        default: nil
        }
    }
}

public enum ToolTemplate {
    public static let variables = ["prompt", "issue.identifier", "issue.title", "issue.url", "issue.branchName", "project.name", "workDir"]
    static let refusedSchemes: Set<String> = ["javascript", "data", "file", "vbscript", "about", "blob"]

    /// Unknown `{{variables}}` in a template, in order.
    public static func unknownVariables(_ template: String) -> [String] {
        var out: [String] = []
        var rest = Substring(template)
        while let open = rest.range(of: "{{") {
            let after = rest[open.upperBound...]
            guard let close = after.range(of: "}}") else { out.append(String(after)); break }
            let name = after[..<close.lowerBound].trimmingCharacters(in: .whitespaces)
            if !variables.contains(name) { out.append(name) }
            rest = after[close.upperBound...]
        }
        return out
    }

    /// Why a custom tool link can't be saved (the server's rule), or nil.
    public static func linkProblem(name: String, url: String) -> String? {
        let n = name.trimmingCharacters(in: .whitespaces), u = url.trimmingCharacters(in: .whitespaces)
        if n.isEmpty || n.count > 60 { return "Give the tool a name (up to 60 characters)." }
        guard let colon = u.firstIndex(of: ":") else { return "The URL must start with https://, http:// or an app's scheme (cursor://)." }
        let scheme = u[..<colon].lowercased()
        let ok = scheme.first.map { $0.isASCII && $0.isLetter } == true
            && scheme.allSatisfy { ($0.isASCII && ($0.isLetter || $0.isNumber)) || "+-.".contains($0) }
            && !refusedSchemes.contains(scheme)
        if !ok || u.count > 2000 { return "The URL must start with https://, http:// or an app's scheme (cursor://)." }
        if let bad = unknownVariables(u).first { return "Unknown variable {{\(bad)}}." }
        return nil
    }

    /// Characters a substituted value keeps as they are: everything else is percent-encoded, so
    /// a value can never add query parameters or change the path.
    static let valueAllowed: CharacterSet = {
        var s = CharacterSet.alphanumerics.intersection(CharacterSet(charactersIn: Unicode.Scalar(0)...Unicode.Scalar(127)))
        s.insert(charactersIn: "-._~")
        return s
    }()

    /// A link template filled in, each value percent-encoded. Nil when the result isn't a URL.
    public static func url(_ template: String, _ ctx: IssueToolContext) -> URL? {
        URL(string: substitute(template, ctx) { $0.addingPercentEncoding(withAllowedCharacters: valueAllowed) ?? "" })
    }

    /// A script argument filled in, values as they are (each argument stays one argv entry).
    public static func argument(_ template: String, _ ctx: IssueToolContext) -> String {
        substitute(template, ctx) { $0 }
    }

    static func substitute(_ template: String, _ ctx: IssueToolContext, _ encode: (String) -> String) -> String {
        var out = ""
        var rest = Substring(template)
        while let open = rest.range(of: "{{") {
            out += rest[..<open.lowerBound]
            let after = rest[open.upperBound...]
            guard let close = after.range(of: "}}") else { out += rest[open.lowerBound...]; return out }
            out += encode(ctx.value(after[..<close.lowerBound].trimmingCharacters(in: .whitespaces)) ?? "")
            rest = after[close.upperBound...]
        }
        return out + rest
    }
}

/// One custom tool link (REV-28), kept in `user_settings.coding_tools`.
public struct CodingToolLink: Hashable, Sendable, Identifiable {
    public let id: String
    public var name: String
    public var url: String

    public init(id: String = UUID().uuidString.lowercased(), name: String, url: String) {
        self.id = id; self.name = name; self.url = url
    }

    public init?(json: JSON) {
        guard let o = json.object, let id = o["id"]?.string, let name = o["name"]?.string, let url = o["url"]?.string else { return nil }
        self.init(id: id, name: name, url: url)
    }

    public var json: JSON { .object(["id": .string(id), "name": .string(name), "url": .string(url)]) }
}

/// The local script launcher's config (REV-29), read from the person's own
/// `~/.tangent/coding-tools.json`:
///
///     { "openIssue": { "path": "/abs/exe", "args": ["{{issue.identifier}}"],
///                      "env": ["TANGENT_ISSUE_BRANCH_NAME"], "workDir": "/abs/dir" } }
///
/// `path` must be absolute; `args` is an argv array (never a shell string) using the link
/// variables; `env` names which `TANGENT_*` variables the script receives; `workDir` (optional,
/// absolute) is where it runs and what `{{workDir}}` holds.
public struct CodingScriptConfig: Sendable, Equatable {
    public var path: String
    public var args: [String]
    public var env: [String]
    public var workDir: String?

    /// Environment variable → the tool variable it carries.
    public static let environment: [(name: String, variable: String)] = [
        ("TANGENT_PROMPT", "prompt"),
        ("TANGENT_ISSUE_IDENTIFIER", "issue.identifier"),
        ("TANGENT_ISSUE_TITLE", "issue.title"),
        ("TANGENT_ISSUE_URL", "issue.url"),
        ("TANGENT_ISSUE_BRANCH_NAME", "issue.branchName"),
        ("TANGENT_PROJECT_NAME", "project.name"),
        ("TANGENT_WORK_DIR", "workDir"),
    ]

    /// The file Tangent writes the first time someone turns the script on, for them to edit.
    public static let starter = """
    {
      "openIssue": {
        "path": "/usr/bin/open",
        "args": ["-a", "Terminal", "{{workDir}}"],
        "env": ["TANGENT_ISSUE_IDENTIFIER", "TANGENT_ISSUE_BRANCH_NAME", "TANGENT_PROMPT"],
        "workDir": "\(NSHomeDirectory())"
      }
    }

    """

    public struct Problem: Error, Equatable, CustomStringConvertible {
        public let description: String
        public init(_ d: String) { description = d }
    }

    public init(path: String, args: [String] = [], env: [String] = [], workDir: String? = nil) {
        self.path = path; self.args = args; self.env = env; self.workDir = workDir
    }

    /// The config in `data`, or what is wrong with it.
    public static func parse(_ data: Data) throws -> CodingScriptConfig {
        guard let root = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { throw Problem("The file isn't a JSON object.") }
        guard let open = root["openIssue"] as? [String: Any] else { throw Problem("Add an \"openIssue\" object.") }
        guard let path = open["path"] as? String, path.hasPrefix("/") else { throw Problem("\"path\" must be the absolute path of the program to run.") }
        let args: [String]
        switch open["args"] {
        case nil: args = []
        case let list as [Any]:
            guard let strings = list as? [String] else { throw Problem("\"args\" must be a list of strings.") }
            args = strings
        default: throw Problem("\"args\" must be a list of strings (each one argument, no shell).")
        }
        if let bad = args.lazy.flatMap(ToolTemplate.unknownVariables).first { throw Problem("Unknown variable {{\(bad)}} in \"args\".") }
        let env: [String]
        switch open["env"] {
        case nil: env = []
        case let list as [String]: env = list
        default: throw Problem("\"env\" must be a list of TANGENT_* names.")
        }
        let known = Set(environment.map(\.name))
        if let bad = env.first(where: { !known.contains($0) }) { throw Problem("Unknown variable \(bad) in \"env\"; use \(environment.map(\.name).joined(separator: ", ")).") }
        var workDir: String?
        if let w = open["workDir"] {
            guard let s = w as? String, s.hasPrefix("/") else { throw Problem("\"workDir\" must be an absolute path.") }
            workDir = s
        }
        return CodingScriptConfig(path: path, args: args, env: env, workDir: workDir)
    }

    /// What to run for an issue: the program, its argv (after the program), the variables added
    /// to the environment and the directory it starts in.
    public func launch(_ ctx: IssueToolContext) -> ScriptLaunch {
        var ctx = ctx
        ctx.workDir = workDir ?? ctx.workDir
        var vars: [String: String] = [:]
        for (name, variable) in Self.environment where env.contains(name) {
            if let v = ctx.value(variable) { vars[name] = v }
        }
        return ScriptLaunch(executable: path, arguments: args.map { ToolTemplate.argument($0, ctx) }, environment: vars, workDir: ctx.workDir)
    }
}

/// One run of the script launcher, ready for `Process` (macOS).
public struct ScriptLaunch: Sendable, Equatable {
    public var executable: String
    public var arguments: [String]
    /// The `TANGENT_*` variables the config asked for.
    public var environment: [String: String]
    public var workDir: String?

    /// What the app passes on from its own environment: enough to find programs and write
    /// temporary files, nothing else (no tokens, keys or test settings the app was started with).
    public static let inherited = ["PATH", "HOME", "USER", "LANG", "TMPDIR"]

    /// The script's whole environment: `inherited` from `base` (the app's), then `environment`.
    public func processEnvironment(base: [String: String]) -> [String: String] {
        var out = base.filter { Self.inherited.contains($0.key) }
        for (k, v) in environment where k.hasPrefix("TANGENT_") { out[k] = v }
        return out
    }
}

// MARK: - Clipboard

/// Where copied text goes. The apps pass the system pasteboard; tests and automated runs pass a
/// `RecordingPasteboard`, so nothing ever reaches the real clipboard there.
@MainActor
public protocol TextPasteboard: AnyObject {
    func setString(_ text: String)
}

/// A pasteboard that only remembers what it was given.
@MainActor
public final class RecordingPasteboard: TextPasteboard {
    public private(set) var strings: [String] = []
    public init() {}
    public func setString(_ text: String) { strings.append(text) }
    public var last: String? { strings.last }
}

// MARK: - Starting work

/// What started the work (GIT-30 or REV-30).
public enum StartTrigger: String, Sendable {
    case branchCopy = "branch"
    case codingTool = "tool"
}

extension Workspace {
    /// The username in branch names: my handle, else my email's local part, else my first name.
    /// The server's API uses the same rule (`git_branch::username_from`).
    public var branchUsername: String {
        guard let user = me else { return "" }
        if let h = user.handle, !h.isEmpty { return h }
        return user.email.flatMap { $0.split(separator: "@").first.map(String.init) } ?? user.name.split(separator: " ").first.map(String.init) ?? ""
    }

    /// The status starting `issue` moves it to: its team's first started status, when it hasn't
    /// started and isn't closed (triage, backlog and unstarted issues move).
    public func startTarget(for issue: Issue) -> WorkflowState? {
        guard let type = states[issue.stateId]?.type, [.triage, .backlog, .unstarted].contains(type) else { return nil }
        return teamStates(issue.teamId).first { $0.type == .started }
    }

    /// Moves the issue to started when my preference for `trigger` is on, unless `skip` (⌥ held).
    /// Self-assigning follows "When I start an issue" (PREF-13). Returns the new status.
    @discardableResult
    public func startWork(on issueId: String, trigger: StartTrigger, skip: Bool = false) -> WorkflowState? {
        guard !skip, let issue = issues[issueId] else { return nil }
        let settings = mySettings
        guard trigger == .branchCopy ? settings.startOnBranchCopy : settings.startOnOpenInTool, let target = startTarget(for: issue) else { return nil }
        setState([issueId], target.id)
        return target
    }

    /// GIT-07 and GIT-30: the branch name on `pasteboard`, then the issue started when I asked.
    @discardableResult
    public func copyBranchName(_ issueId: String, to pasteboard: TextPasteboard, skipStart: Bool = false) -> String? {
        guard let issue = issues[issueId] else { return nil }
        let name = branchName(issue)
        pasteboard.setString(name)
        startWork(on: issueId, trigger: .branchCopy, skip: skipStart)
        return name
    }

    /// The prompt a coding tool gets for an issue (Copy as prompt, `{{prompt}}`): the issue's
    /// context in my standing prompt template (ISS-39, `AIAgents.swift`).
    public func issuePrompt(_ issue: Issue, url: String) -> String {
        PromptTemplate.expand(mySettings.codingPrompt, values: promptValues(issue, url: url))
    }

    /// The issue's web address on `server`.
    public func issueWebURL(_ issue: Issue, server: URL?) -> String {
        let key = identifier(issue)
        guard let server else { return "tangent://issue/\(key)" }
        return server.appendingPathComponent("issue").appendingPathComponent(key).absoluteString
    }

    /// Everything a coding tool gets about an issue.
    public func toolContext(_ issue: Issue, server: URL?, workDir: String? = nil) -> IssueToolContext {
        let url = issueWebURL(issue, server: server)
        return IssueToolContext(identifier: identifier(issue), title: issue.title, url: url, branchName: branchName(issue),
                                projectName: issue.projectId.flatMap { projects[$0]?.name }, prompt: issuePrompt(issue, url: url), workDir: workDir)
    }

    /// REV-30: Copy as prompt counts as opening the issue in a coding tool.
    @discardableResult
    public func copyPrompt(_ issueId: String, to pasteboard: TextPasteboard, server: URL?, skipStart: Bool = false) -> String? {
        guard let issue = issues[issueId] else { return nil }
        let prompt = issuePrompt(issue, url: issueWebURL(issue, server: server))
        pasteboard.setString(prompt)
        startWork(on: issueId, trigger: .codingTool, skip: skipStart)
        return prompt
    }

    /// REV-28 and REV-30: a custom tool link filled in for the issue, and the issue started
    /// when I asked. The caller opens the URL.
    public func openInTool(_ issueId: String, link: CodingToolLink, server: URL?, skipStart: Bool = false) -> URL? {
        guard let issue = issues[issueId], let url = ToolTemplate.url(link.url, toolContext(issue, server: server)) else { return nil }
        startWork(on: issueId, trigger: .codingTool, skip: skipStart)
        return url
    }

    /// REV-29 and REV-30: what to run for the issue with my script config, and the issue
    /// started when I asked. The caller runs it.
    public func scriptLaunch(_ issueId: String, config: CodingScriptConfig, server: URL?, skipStart: Bool = false) -> ScriptLaunch? {
        guard let issue = issues[issueId] else { return nil }
        let launch = config.launch(toolContext(issue, server: server, workDir: config.workDir))
        startWork(on: issueId, trigger: .codingTool, skip: skipStart)
        return launch
    }
}
