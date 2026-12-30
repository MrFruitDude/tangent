import Foundation

// Wave 31 `ai-agents`: opening an issue in a built-in coding tool with a standing prompt
// (ISS-39), the AI filter (VIEW-38), resolved thread summaries (ISS-30) and video captions
// (EDIT-26). Server side: `server/src/account.rs`, `ai_filter.rs`, `thread_summaries.rs`,
// `captions.rs`.

// MARK: - ISS-39: built-in coding tools

/// The coding tools Tangent knows how to open an issue in. Cursor takes the prompt through its
/// prompt link; Claude Code and Codex are command-line tools started in a terminal on the Mac.
public enum BuiltinCodingTool: String, CaseIterable, Sendable, Identifiable {
    case cursor
    case claudeCode = "claude_code"
    case codex

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .cursor: "Cursor"
        case .claudeCode: "Claude Code"
        case .codex: "Codex"
        }
    }

    /// Started in a terminal (Mac only).
    public var runsInTerminal: Bool { self != .cursor }

    /// The program a terminal tool runs.
    public var program: String? {
        switch self {
        case .cursor: nil
        case .claudeCode: "claude"
        case .codex: "codex"
        }
    }

    /// A one-line description for settings.
    public var detail: String {
        switch self {
        case .cursor: "Opens Cursor's agent with the prompt filled in."
        case .claudeCode: "Starts `claude` in your terminal with the prompt."
        case .codex: "Starts `codex` in your terminal with the prompt."
        }
    }
}

/// Where Claude Code and Codex open on the Mac.
public enum CodingTerminal: String, CaseIterable, Sendable, Identifiable {
    case systemDefault = "default"
    case ghostty, warp, iterm

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .systemDefault: "System default"
        case .ghostty: "Ghostty"
        case .warp: "Warp"
        case .iterm: "iTerm"
        }
    }

    /// The app that opens the `.command` file; nil: whatever handles `.command` files.
    public var bundleIdentifier: String? {
        switch self {
        case .systemDefault: nil
        case .ghostty: "com.mitchellh.ghostty"
        case .warp: "dev.warp.Warp-Stable"
        case .iterm: "com.googlecode.iterm2"
        }
    }
}

/// The standing prompt template (`user_settings.coding_prompt`).
public enum PromptTemplate {
    public static let variables = ["issue.context", "issue.identifier", "issue.title", "issue.url", "issue.description", "issue.branchName", "project.name"]
    public static let limit = 4000
    /// What a new template starts from in settings.
    public static let starter = "{{issue.context}}\n\nBefore changing any code, write a short plan and wait for my go-ahead."

    /// Why a template can't be saved (the server's rule), or nil.
    public static func problem(_ template: String) -> String? {
        if template.count > limit { return "Keep the prompt under \(limit) characters." }
        var rest = Substring(template)
        while let open = rest.range(of: "{{") {
            let after = rest[open.upperBound...]
            guard let close = after.range(of: "}}") else { return "A {{ has no closing }}." }
            let name = after[..<close.lowerBound].trimmingCharacters(in: .whitespaces)
            if !variables.contains(name) { return "Unknown variable {{\(name)}}." }
            rest = after[close.upperBound...]
        }
        return nil
    }

    /// The template filled in. A template without `{{issue.context}}` gets the context first,
    /// so standing instructions alone still carry the issue.
    public static func expand(_ template: String?, values: [String: String]) -> String {
        let context = values["issue.context"] ?? ""
        guard let template, !template.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return context }
        var out = ""
        var rest = Substring(template)
        while let open = rest.range(of: "{{") {
            out += rest[..<open.lowerBound]
            let after = rest[open.upperBound...]
            guard let close = after.range(of: "}}") else { out += rest[open.lowerBound...]; rest = ""; break }
            out += values[after[..<close.lowerBound].trimmingCharacters(in: .whitespaces)] ?? ""
            rest = after[close.upperBound...]
        }
        out += rest
        return template.contains("{{issue.context}}") ? out : context + "\n\n" + out
    }
}

/// A shell word: single-quoted, with `'` written as `'"'"'`. The prompt is never interpreted.
public enum ShellQuote {
    public static func quote(_ s: String) -> String {
        "'" + s.replacingOccurrences(of: "'", with: "'\"'\"'") + "'"
    }
}

/// A terminal tool started for an issue: the `.command` file the terminal runs, and which
/// terminal opens it.
public struct TerminalLaunch: Sendable, Equatable {
    public var tool: BuiltinCodingTool
    public var terminal: CodingTerminal
    /// The command line, as the file runs it.
    public var command: String
    /// The whole `.command` file.
    public var script: String
    public var fileName: String
}

/// What opening an issue in a built-in tool does.
public enum BuiltinToolLaunch: Sendable, Equatable {
    case url(URL)
    case terminal(TerminalLaunch)

    public var summary: String {
        switch self {
        case .url(let u): u.absoluteString
        case .terminal(let t): "\(t.terminal.rawValue): \(t.command)"
        }
    }
}

public enum CursorLink {
    /// Cursor's prompt link caps the whole URL at 10,000 characters.
    public static let limit = 10_000
    static let base = "cursor://anysphere.cursor-deeplink/prompt?text="

    /// The link with `prompt` filled in, cut (at a line, with an ellipsis) to fit.
    public static func url(prompt: String) -> URL? {
        var text = prompt
        func encoded(_ s: String) -> String { s.addingPercentEncoding(withAllowedCharacters: ToolTemplate.valueAllowed) ?? "" }
        while (base + encoded(text)).count > limit, !text.isEmpty {
            let cut = text.index(text.endIndex, offsetBy: -max(1, text.count / 10))
            text = String(text[..<cut]).trimmingCharacters(in: .whitespacesAndNewlines) + "\n…"
            if text.count < 3 { break }
        }
        return URL(string: base + encoded(text))
    }
}

extension Workspace {
    /// Everything a coding tool gets about an issue (`{{issue.context}}`): the title and key,
    /// the description, its properties, link and branch, and the discussion.
    public func issueContext(_ issue: Issue, url: String) -> String {
        var lines = ["Work on issue \(identifier(issue)): \(issue.title)", ""]
        let body = issue.description.trimmingCharacters(in: .whitespacesAndNewlines)
        lines.append(body.isEmpty ? "No description." : body)
        lines.append("")
        lines.append("Issue: \(url)")
        lines.append("Branch: \(branchName(issue))")
        if let p = issue.projectId.flatMap({ projects[$0] }) { lines.append("Project: \(p.name)") }
        let labelNames = issue.labelIds.compactMap { labels[$0]?.name }
        if !labelNames.isEmpty { lines.append("Labels: \(labelNames.joined(separator: ", "))") }
        if let state = states[issue.stateId] { lines.append("Status: \(state.name)") }
        if issue.priority != .none { lines.append("Priority: \(issue.priority.title)") }
        if let a = issue.assigneeId.flatMap({ users[$0] }) { lines.append("Assignee: \(a.name)") }
        let thread = comments.values.filter { $0.issueId == issue.id }.sorted { $0.createdAt < $1.createdAt }
        if !thread.isEmpty {
            lines.append("")
            lines.append("Comments:")
            for c in thread.prefix(30) {
                let who = author(c.userId, agent: c.agentId)?.signature ?? c.createdAs?.name ?? "Someone"
                let text = c.body.trimmingCharacters(in: .whitespacesAndNewlines).replacingOccurrences(of: "\n", with: " ")
                lines.append("- \(who)\(c.parentId == nil ? "" : " (reply)"): \(text)")
            }
        }
        return lines.joined(separator: "\n")
    }

    /// The standing template's values for an issue.
    func promptValues(_ issue: Issue, url: String) -> [String: String] {
        [
            "issue.context": issueContext(issue, url: url),
            "issue.identifier": identifier(issue),
            "issue.title": issue.title,
            "issue.url": url,
            "issue.description": issue.description,
            "issue.branchName": branchName(issue),
            "project.name": issue.projectId.flatMap { projects[$0]?.name } ?? "",
        ]
    }

    /// The built-in tools I switched on, in Tangent's order.
    public var enabledBuiltinTools: [BuiltinCodingTool] {
        let on = Set(mySettings.codingBuiltin)
        return BuiltinCodingTool.allCases.filter { on.contains($0.rawValue) }
    }

    /// ISS-39: what opening `issueId` in `tool` does, with my standing prompt; the issue is
    /// started when I asked (REV-30), unless ⌥ (`skipStart`). The caller opens the link or the
    /// terminal. Claude Code and Codex start in `workDir` (else the home folder).
    public func builtinLaunch(_ issueId: String, tool: BuiltinCodingTool, server: URL?, workDir: String? = nil, skipStart: Bool = false) -> BuiltinToolLaunch? {
        guard let issue = issues[issueId] else { return nil }
        let prompt = issuePrompt(issue, url: issueWebURL(issue, server: server))
        let launch: BuiltinToolLaunch
        if let program = tool.program {
            let dir = workDir.map(ShellQuote.quote) ?? "~"
            let command = "\(program) \(ShellQuote.quote(prompt))"
            let key = identifier(issue)
            let script = "#!/bin/zsh -l\n# Opened from Tangent: \(tool.title) on \(key)\ncd \(dir) || exit 1\n\(command)\n"
            let terminal = CodingTerminal(rawValue: mySettings.codingTerminal) ?? .systemDefault
            launch = .terminal(TerminalLaunch(tool: tool, terminal: terminal, command: command, script: script,
                                              fileName: "tangent-\(key.lowercased())-\(tool.rawValue).command"))
        } else {
            guard let url = CursorLink.url(prompt: prompt) else { return nil }
            launch = .url(url)
        }
        startWork(on: issueId, trigger: .codingTool, skip: skipStart)
        return launch
    }

    /// Switch a built-in tool on or off in my settings.
    public func setBuiltinTool(_ tool: BuiltinCodingTool, on: Bool) {
        var list = mySettings.codingBuiltin.filter { $0 != tool.rawValue }
        if on { list.append(tool.rawValue) }
        let ordered = BuiltinCodingTool.allCases.map(\.rawValue).filter(list.contains)
        updateSettings(["coding_builtin": .array(ordered.map(JSON.string))])
    }
}

// MARK: - VIEW-38: AI filter

/// The server's answer to a plain-language filter request.
public struct AIFilterResult: Decodable, Sendable, Equatable {
    public struct Dropped: Decodable, Sendable, Equatable {
        public var reason: String
    }
    public var filter: ViewFilter
    public var dropped: [Dropped]
    public var model: String?
    public var text: String?
}

public enum AIFilterRules {
    public static let limit = 500

    /// The request as sent, or why it can't be.
    public static func problem(_ text: String) -> String? {
        let t = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if t.isEmpty { return "Describe the issues you want to see." }
        if t.count > limit { return "Keep it under \(limit) characters." }
        return nil
    }

    /// The view's filter with the AI's conditions added (both must hold). An empty filter
    /// takes the AI's as it is.
    public static func merge(_ current: ViewFilter, _ ai: ViewFilter) -> ViewFilter {
        if current.isEmpty { return ai }
        if current.match == .all && ai.match == .all {
            var out = current
            out.conditions += ai.conditions
            out.groups += ai.groups
            out.timeZone = current.timeZone ?? ai.timeZone
            return out
        }
        var a = current, b = ai
        a.timeZone = nil
        b.timeZone = nil
        return ViewFilter(match: .all, conditions: [], groups: [a, b], timeZone: current.timeZone ?? ai.timeZone)
    }

    /// A line about what was left out, or nil.
    /// Whether an answer applies: only to the view the request started from (the person may
    /// have switched views while the model answered).
    public static func lands(startedOn: String, now: String) -> Bool { startedOn == now }

    /// What the bar says when the view changed before the answer came back.
    public static let movedOn = "The view changed before the filter came back, so it wasn't applied."

    public static func droppedNote(_ r: AIFilterResult) -> String? {
        guard !r.dropped.isEmpty else { return nil }
        return r.dropped.count == 1 ? "Left out one condition: \(r.dropped[0].reason)." : "Left out \(r.dropped.count) conditions it couldn't match to this workspace."
    }
}

extension SyncEngine {
    /// VIEW-38: `POST /api/views/ai-filter`.
    public func aiFilter(_ text: String, teamId: String?, timeZone: String = TimeZone.current.identifier) async throws -> AIFilterResult {
        var body: [String: Any] = ["text": text, "time_zone": timeZone]
        if let teamId { body["team_id"] = teamId }
        guard let req = request("/api/views/ai-filter", method: "POST", body: try JSONSerialization.data(withJSONObject: body)) else { throw SyncError.badResponse(0) }
        return try JSONDecoder().decode(AIFilterResult.self, from: try await send(req))
    }
}

// MARK: - ISS-30: resolved thread summaries

/// The recap written when a thread is resolved (`comments.thread_summary`).
public struct ThreadSummary: Sendable, Hashable {
    public enum Status: String, Sendable { case pending, ready, failed }
    public var status: Status
    public var text: String?
    public var model: String?
    public var error: String?

    public init?(_ json: JSON?) {
        guard let o = json?.object, let s = o["status"]?.string.flatMap(Status.init(rawValue:)) else { return nil }
        status = s
        text = o["text"]?.string
        model = o["model"]?.string
        error = o["error"]?.string
    }

    /// What the thread shows: the recap, "Summarizing…", or why there is none.
    public var line: String {
        switch status {
        case .pending: "Summarizing…"
        case .ready: text ?? ""
        case .failed: "No summary: \(error ?? "the model didn't answer")."
        }
    }
}

extension Workspace {
    public func setResolvedThreadSummaries(team teamId: String, _ on: Bool) {
        guard let team = teams[teamId], team.resolvedThreadSummaries != on else { return }
        updateTeam(teamId, ["resolved_thread_summaries": .bool(on)])
    }
}

// MARK: - EDIT-26: video captions

public struct CaptionCue: Sendable, Hashable {
    public var start: Double
    public var end: Double
    public var text: String
    public init(start: Double, end: Double, text: String) { self.start = start; self.end = end; self.text = text }
}

/// Captions of one video in one issue (`media_captions`: one row per video and issue; rows
/// written before that have id = the video's file id and no `file_id`).
public struct MediaCaption: Sendable, Hashable, Identifiable {
    public static let entity = "media_captions"
    public let id: String
    /// The video's file id.
    public var fileId: String
    public var issueId: String
    public var vttFileId: String?
    public var language: String
    public var cues: [CaptionCue]
    public var text: String

    public init?(row: Row) {
        guard let id = row["id"]?.string, let issue = row["issue_id"]?.string else { return nil }
        self.id = id
        fileId = row["file_id"]?.string ?? id
        issueId = issue
        vttFileId = row["vtt_file_id"]?.string
        language = row["language"]?.string ?? "en"
        cues = (row["cues"]?.array ?? []).compactMap { c in
            guard let o = c.object, let s = o["start"]?.double, let e = o["end"]?.double, let t = o["text"]?.string else { return nil }
            return CaptionCue(start: s, end: e, text: t)
        }
        text = row["text"]?.string ?? ""
    }

    /// The cue showing at `time`, if any.
    public func cue(at time: Double) -> CaptionCue? {
        cues.first { time >= $0.start && time < $0.end }
    }
}

/// A recognized word or phrase with its time in the video (Speech framework segments).
public struct SpeechSegment: Sendable, Hashable {
    public var start: Double
    public var duration: Double
    public var text: String
    public init(start: Double, duration: Double, text: String) { self.start = start; self.duration = duration; self.text = text }
}

public enum WebVTT {
    /// Cues of at most `maxWords` words or `maxSeconds`, broken at pauses of `gap` seconds.
    public static func cues(_ segments: [SpeechSegment], maxWords: Int = 8, maxSeconds: Double = 4, gap: Double = 0.8) -> [CaptionCue] {
        var out: [CaptionCue] = []
        var words: [String] = []
        var start = 0.0, end = 0.0
        func flush() {
            if !words.isEmpty { out.append(CaptionCue(start: start, end: max(end, start + 0.5), text: words.joined(separator: " "))) }
            words = []
        }
        for s in segments.sorted(by: { $0.start < $1.start }) {
            let t = s.text.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !t.isEmpty else { continue }
            if !words.isEmpty && (words.count >= maxWords || s.start + s.duration - start > maxSeconds || s.start - end > gap) { flush() }
            if words.isEmpty { start = s.start }
            words.append(t)
            end = s.start + s.duration
        }
        flush()
        return out
    }

    static func stamp(_ t: Double) -> String {
        let ms = Int((max(0, t) * 1000).rounded())
        return String(format: "%02d:%02d:%02d.%03d", ms / 3_600_000, (ms / 60_000) % 60, (ms / 1000) % 60, ms % 1000)
    }

    /// A WebVTT file of the cues.
    public static func file(_ cues: [CaptionCue]) -> String {
        var out = "WEBVTT\n"
        for c in cues {
            let text = c.text.replacingOccurrences(of: "-->", with: "→").replacingOccurrences(of: "\n\n", with: "\n")
            out += "\n\(stamp(c.start)) --> \(stamp(c.end))\n\(text)\n"
        }
        return out
    }
}

extension Workspace {
    public var mediaCaptions: [String: MediaCaption] {
        indexed("mediaCaptions", on: [MediaCaption.entity]) { rawRows(MediaCaption.entity).compactMapValues(MediaCaption.init(row:)) }
    }

    /// Captions of a video by its file URL (`/api/files/<id>` or absolute): that issue's, when
    /// one is given and has them, else any issue's I can see (the same video in another issue).
    public func captions(forFileURL url: String, issue: String? = nil) -> MediaCaption? {
        guard let id = MediaFiles.fileId(url) else { return nil }
        let rows = mediaCaptions.values.filter { $0.fileId == id }.sorted { $0.id < $1.id }
        return rows.first { $0.issueId == issue } ?? rows.first
    }

    /// The spoken words of an issue's videos (what search reads).
    public func captionText(issue issueId: String) -> String {
        mediaCaptions.values.filter { $0.issueId == issueId }.sorted { $0.id < $1.id }.map(\.text).joined(separator: "\n")
    }
}

public enum MediaFiles {
    static let videoExtensions: Set<String> = ["mp4", "mov", "m4v", "webm"]

    /// The server file id of a `/api/files/<id>` link.
    public static func fileId(_ url: String) -> String? {
        guard let r = url.range(of: "/api/files/") else { return nil }
        let id = url[r.upperBound...].prefix { $0.isLetter || $0.isNumber || $0 == "-" }
        return id.isEmpty ? nil : String(id)
    }

    /// Videos embedded in Markdown: (file id, name).
    public static func videos(in markdown: String) -> [(id: String, name: String)] {
        MarkdownMedia.find(in: markdown).compactMap { m in
            let ext = ((m.name as NSString).pathExtension.isEmpty ? (URL(string: m.url)?.pathExtension ?? "") : (m.name as NSString).pathExtension).lowercased()
            guard videoExtensions.contains(ext), let id = fileId(m.url) else { return nil }
            return (id, m.name)
        }
    }

    public static func isVideo(contentType: String, filename: String) -> Bool {
        contentType.hasPrefix("video/") || videoExtensions.contains((filename as NSString).pathExtension.lowercased())
    }
}

extension SyncEngine {
    /// EDIT-26: `PUT /api/files/{video}/captions`.
    @discardableResult
    public func putCaptions(file: String, issueId: String, language: String, vtt: String) async throws -> Row {
        let body = try JSONSerialization.data(withJSONObject: ["issue_id": issueId, "language": language, "vtt": vtt])
        guard let req = request("/api/files/\(file)/captions", method: "PUT", body: body) else { throw SyncError.badResponse(0) }
        let data = try await send(req)
        return (try? JSONDecoder().decode(Row.self, from: data)) ?? [:]
    }
}
