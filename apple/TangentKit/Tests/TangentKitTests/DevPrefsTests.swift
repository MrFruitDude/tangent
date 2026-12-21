import Foundation
import Testing
@testable import TangentKit

// Wave 19 `git-dev-prefs`: branch format (GIT-08), git attachment format (GIT-21), start on
// branch copy (GIT-30), custom tool links (REV-28), the script launcher's config (REV-29), start
// on open-in-tool / copy as prompt (REV-30) and where pull requests open (REV-31).

@MainActor
private func devFixture(settings: Row? = nil, format: String? = nil, me: Row = ["handle": "maya", "email": "maya@example.com"]) throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    var entities: [String: [Row]] = [
        "users": [me.merging(["id": "u1", "name": "Maya Chen", "color": "#E5484D"]) { a, _ in a }],
        "teams": [["id": "t1", "key": "TNG", "name": "Core", "issue_seq": 5]],
        "labels": [["id": "bug", "name": "Bug", "color": "#E5484D"]],
        "projects": [["id": "p1", "name": "Sync", "color": "#5E6AD2", "status": "started", "team_ids": ["t1"]]],
        "workflow_states": [
            ["id": "s-triage", "team_id": "t1", "name": "Triage", "type": "triage", "position": 0],
            ["id": "s-back", "team_id": "t1", "name": "Backlog", "type": "backlog", "position": 1],
            ["id": "s-todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 2],
            ["id": "s-review", "team_id": "t1", "name": "In Review", "type": "started", "position": 4],
            ["id": "s-prog", "team_id": "t1", "name": "In Progress", "type": "started", "position": 3],
            ["id": "s-done", "team_id": "t1", "name": "Done", "type": "completed", "position": 5],
            ["id": "s-cancel", "team_id": "t1", "name": "Canceled", "type": "canceled", "position": 6],
        ],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 1, "title": "Implement staging environment", "state_id": "s-todo", "priority": 2, "sort_order": 4,
             "label_ids": ["bug"], "project_id": "p1", "description": "Spin up **staging**.", "created_at": "2026-11-01T10:00:00Z"],
            ["id": "i2", "team_id": "t1", "number": 2, "title": "Already going", "state_id": "s-review", "priority": 1, "sort_order": 3, "label_ids": []],
            ["id": "i3", "team_id": "t1", "number": 3, "title": "Shipped", "state_id": "s-done", "priority": 0, "sort_order": 2, "label_ids": []],
            ["id": "i4", "team_id": "t1", "number": 4, "title": "Dropped", "state_id": "s-cancel", "priority": 0, "sort_order": 1, "label_ids": []],
            ["id": "i5", "team_id": "t1", "number": 5, "title": "Fresh report", "state_id": "s-triage", "priority": 0, "sort_order": 0, "label_ids": []],
        ],
        "workspace": [["id": "workspace", "name": "Acme", "url_key": "acme", "git_branch_format": format.map(JSON.string) ?? .null]],
    ]
    if let settings { entities["user_settings"] = [settings.merging(["id": "set-1", "user_id": "u1"]) { a, _ in a }] }
    ws.replaceAll(entities: entities, seq: 1)
    ws.meId = "u1"
    return ws
}

@Test func branchFormatExpandsVariablesAndStaysGitSafe() {
    // The default is Tangent's earlier branch name.
    #expect(BranchFormat.expand(nil, identifier: "TNG-1", title: "Sync engine: résumé on reconnect", username: "maya") == "maya/tng-1-sync-engine-resume-on-reconnect")
    #expect(BranchFormat.expand(nil, identifier: "MOB-1", title: "iOS widget", username: "") == "mob-1-ios-widget")
    // The vendor docs' example format, expanded.
    #expect(BranchFormat.expand("{{identifier}}-{{title}}/{{username}}", identifier: "MAR-10", title: "Implement staging environment", username: "quinn")
        == "mar-10-implement-staging-environment/quinn")
    #expect(BranchFormat.expand("{{identifier}}", identifier: "TNG-7", title: "Anything", username: "ada") == "tng-7")
    #expect(BranchFormat.expand("feature/{{identifier}}_{{title}}", identifier: "TNG-7", title: "Fix: login (SSO)!", username: "ada") == "feature/tng-7_fix-login-sso")
    // Empty values leave no stray separators; literal symbols become dashes; dots never double.
    #expect(BranchFormat.expand("{{username}}/{{identifier}}-{{title}}", identifier: "TNG-7", title: "", username: "") == "tng-7")
    #expect(BranchFormat.expand("{{identifier}}-{{title}}/{{username}}", identifier: "TNG-7", title: "", username: "ada") == "tng-7/ada")
    #expect(BranchFormat.expand("Team X..{{identifier}}", identifier: "TNG-7", title: "", username: "") == "team-x.tng-7")
    // The title is cut at a word to stay within 60 characters, whatever comes after it.
    let long = BranchFormat.expand("{{identifier}}-{{title}}/{{username}}", identifier: "TNG-2", title: String(repeating: "word ", count: 30), username: "maya")
    #expect(long.count <= 60 && long.hasPrefix("tng-2-word") && long.hasSuffix("/maya"))

    #expect(BranchFormat.problem("{{identifier}}-{{title}}") == nil)
    #expect(BranchFormat.problem("{{branch}}") == "Unknown variable {{branch}}.")
    #expect(BranchFormat.problem("{{identifier") != nil)
    #expect(BranchFormat.problem("identifier}}") != nil)
    #expect(BranchFormat.problem("  ") != nil)
    #expect(BranchFormat.linksToIssues("{{title}}") == false)
}

@MainActor
@Test func workspaceBranchFormatDrivesBranchNames() throws {
    let plain = try devFixture()
    #expect(plain.info?.gitBranchFormat == nil)
    #expect(plain.branchName(plain.issues["i1"]!) == "maya/tng-1-implement-staging-environment")
    let custom = try devFixture(format: "{{identifier}}-{{title}}/{{username}}")
    #expect(custom.info?.gitBranchFormat == "{{identifier}}-{{title}}/{{username}}")
    #expect(custom.branchName(custom.issues["i1"]!) == "tng-1-implement-staging-environment/maya")
}

@MainActor
@Test func copyingTheBranchStartsTheIssueUnlessSkippedOrOff() throws {
    let ws = try devFixture()
    let pb = RecordingPasteboard()
    // Defaults: on. A Todo issue moves to the team's first started status (by position).
    #expect(ws.mySettings.startOnBranchCopy)
    #expect(ws.copyBranchName("i1", to: pb) == "maya/tng-1-implement-staging-environment")
    #expect(pb.strings == ["maya/tng-1-implement-staging-environment"])
    #expect(ws.issues["i1"]?.stateId == "s-prog")
    // Started and closed issues never move; triage does.
    ws.copyBranchName("i2", to: pb)
    ws.copyBranchName("i3", to: pb)
    ws.copyBranchName("i4", to: pb)
    ws.copyBranchName("i5", to: pb)
    #expect(ws.issues["i2"]?.stateId == "s-review")
    #expect(ws.issues["i3"]?.stateId == "s-done")
    #expect(ws.issues["i4"]?.stateId == "s-cancel")
    #expect(ws.issues["i5"]?.stateId == "s-prog")
    #expect(pb.strings.count == 5)

    // ⌥ held: copied, not moved.
    let skip = try devFixture()
    let pb2 = RecordingPasteboard()
    #expect(skip.copyBranchName("i1", to: pb2, skipStart: true) != nil)
    #expect(pb2.strings.count == 1 && skip.issues["i1"]?.stateId == "s-todo")

    // Preference off: copied, not moved. Self-assign follows PREF-13 when moving.
    let off = try devFixture(settings: ["start_on_branch_copy": false])
    off.copyBranchName("i1", to: RecordingPasteboard())
    #expect(off.issues["i1"]?.stateId == "s-todo")
    let assign = try devFixture(settings: ["assign_on_start": true])
    assign.copyBranchName("i1", to: RecordingPasteboard())
    #expect(assign.issues["i1"]?.stateId == "s-prog" && assign.issues["i1"]?.assigneeId == "u1")
}

@MainActor
@Test func openingInAToolOrCopyingAsPromptStartsTheIssue() throws {
    let ws = try devFixture()
    let server = URL(string: "https://tangent.example")!
    let pb = RecordingPasteboard()
    let prompt = try #require(ws.copyPrompt("i1", to: pb, server: server))
    #expect(prompt.hasPrefix("Work on issue TNG-1: Implement staging environment\n\nSpin up **staging**."))
    #expect(prompt.contains("Issue: https://tangent.example/issue/TNG-1"))
    #expect(prompt.contains("Branch: maya/tng-1-implement-staging-environment"))
    #expect(prompt.contains("Project: Sync") && prompt.contains("Labels: Bug"))
    #expect(pb.last == prompt && ws.issues["i1"]?.stateId == "s-prog")

    // A custom link: values are percent-encoded so they can't add parameters.
    let tool = CodingToolLink(id: "zed", name: "Zed", url: "zed://open?issue={{issue.identifier}}&branch={{issue.branchName}}&p={{prompt}}")
    let off = try devFixture(settings: ["start_on_open_in_tool": false])
    let url = try #require(off.openInTool("i1", link: tool, server: server))
    #expect(url.absoluteString.hasPrefix("zed://open?issue=TNG-1&branch=maya%2Ftng-1-implement-staging-environment&p=Work%20on%20issue%20TNG-1%3A"))
    #expect(!url.absoluteString.contains("&p=Work on"))
    #expect(off.issues["i1"]?.stateId == "s-todo")   // preference off
    let on = try devFixture()
    #expect(on.openInTool("i1", link: tool, server: server, skipStart: true) != nil)
    #expect(on.issues["i1"]?.stateId == "s-todo")    // ⌥ held
    _ = on.openInTool("i1", link: tool, server: server)
    #expect(on.issues["i1"]?.stateId == "s-prog")
}

@Test func toolLinksAreChecked() {
    #expect(ToolTemplate.linkProblem(name: "Zed", url: "zed://open?i={{issue.identifier}}") == nil)
    #expect(ToolTemplate.linkProblem(name: "Web", url: "https://x.test/{{issue.url}}") == nil)
    #expect(ToolTemplate.linkProblem(name: "", url: "https://x.test") != nil)
    #expect(ToolTemplate.linkProblem(name: "X", url: "javascript:alert(1)") != nil)
    #expect(ToolTemplate.linkProblem(name: "X", url: "file:///bin/sh") != nil)
    #expect(ToolTemplate.linkProblem(name: "X", url: "no scheme") != nil)
    #expect(ToolTemplate.linkProblem(name: "X", url: "https://x.test/{{nope}}") == "Unknown variable {{nope}}.")
    // A link round-trips through the settings row.
    let link = CodingToolLink(id: "a", name: "A", url: "https://a.test")
    #expect(CodingToolLink(json: link.json) == link)
    let s = UserSettings(row: ["id": "s", "user_id": "u", "coding_tools": .array([link.json]), "pr_open_in": "graphite", "git_attachment_format": "title"])!
    #expect(s.codingTools == [link] && s.prOpenIn == .graphite && s.gitAttachmentFormat == .title)
    let d = UserSettings.defaults(userId: "u")
    #expect(d.codingTools.isEmpty && d.prOpenIn == .tangent && d.gitAttachmentFormat == .titleRepo && d.startOnBranchCopy && d.startOnOpenInTool)
}

@MainActor
@Test func scriptConfigBuildsAnArgvAndOnlyTheListedEnvironment() throws {
    let json = #"""
    {"openIssue": {"path": "/tmp/tools/run.sh", "args": ["--issue", "{{issue.identifier}}", "{{issue.branchName}}", "{{project.name}}", "{{workDir}}"],
                   "env": ["TANGENT_ISSUE_IDENTIFIER", "TANGENT_PROMPT", "TANGENT_WORK_DIR"], "workDir": "/tmp/work"}}
    """#
    let config = try CodingScriptConfig.parse(Data(json.utf8))
    #expect(config.path == "/tmp/tools/run.sh" && config.workDir == "/tmp/work")
    let ws = try devFixture(settings: ["start_on_open_in_tool": false])
    let launch = try #require(ws.scriptLaunch("i1", config: config, server: URL(string: "https://tangent.example")))
    #expect(launch.executable == "/tmp/tools/run.sh")
    #expect(launch.arguments == ["--issue", "TNG-1", "maya/tng-1-implement-staging-environment", "Sync", "/tmp/work"])
    #expect(Set(launch.environment.keys) == ["TANGENT_ISSUE_IDENTIFIER", "TANGENT_PROMPT", "TANGENT_WORK_DIR"])
    #expect(launch.environment["TANGENT_ISSUE_IDENTIFIER"] == "TNG-1" && launch.environment["TANGENT_WORK_DIR"] == "/tmp/work")
    #expect(launch.environment["TANGENT_PROMPT"]?.hasPrefix("Work on issue TNG-1") == true)
    #expect(launch.workDir == "/tmp/work")
    #expect(ws.issues["i1"]?.stateId == "s-todo")
    // A title full of shell syntax stays one argument, never interpreted.
    var shell = ws.issues["i1"]!
    shell.title = "x; rm -rf ~ $(whoami)"
    let ctx = ws.toolContext(shell, server: nil)
    #expect(ToolTemplate.argument("{{issue.title}}", ctx) == "x; rm -rf ~ $(whoami)")

    let bad: [(String, String)] = [
        (#"[]"#, "JSON object"),
        (#"{"x": {}}"#, "openIssue"),
        (#"{"openIssue": {"path": "run.sh"}}"#, "absolute"),
        (#"{"openIssue": {"path": "/bin/sh", "args": "-c 'echo hi'"}}"#, "list of strings"),
        (#"{"openIssue": {"path": "/bin/echo", "args": ["{{secret}}"]}}"#, "{{secret}}"),
        (#"{"openIssue": {"path": "/bin/echo", "env": ["HOME"]}}"#, "HOME"),
        (#"{"openIssue": {"path": "/bin/echo", "workDir": "rel"}}"#, "workDir"),
    ]
    for (text, needle) in bad {
        #expect(throws: CodingScriptConfig.Problem.self) { try CodingScriptConfig.parse(Data(text.utf8)) }
        do { _ = try CodingScriptConfig.parse(Data(text.utf8)) } catch { #expect("\(error)".contains(needle), "\(text): \(error)") }
    }
    // The starter file parses.
    #expect((try? CodingScriptConfig.parse(Data(CodingScriptConfig.starter.utf8))) != nil)
}

// Wave 19 fixes.

/// REV-29: the script gets PATH, HOME, USER, LANG and TMPDIR from the app and the TANGENT_*
/// variables its config lists; nothing else the app was started with (tokens, keys, the app's
/// own TANGENT_* settings).
@Test func scriptEnvironmentPassesOnlyTheBasicsAndTheListedVariables() {
    let launch = ScriptLaunch(executable: "/bin/echo", arguments: [], environment: ["TANGENT_ISSUE_IDENTIFIER": "TNG-1"], workDir: nil)
    let app = ["PATH": "/usr/bin:/bin", "HOME": "/Users/maya", "USER": "maya", "LANG": "en_US.UTF-8", "TMPDIR": "/var/tmp/",
               "SHELL": "/bin/zsh", "AWS_SECRET_ACCESS_KEY": "aws-secret", "GITHUB_TOKEN": "ghp_x", "TANGENT_EVIDENCE_SECRET": "evidence-only",
               "TANGENT_AUTOMATION_PORT": "7955", "DYLD_INSERT_LIBRARIES": "/tmp/x.dylib"]
    let env = launch.processEnvironment(base: app)
    #expect(Set(env.keys) == ["PATH", "HOME", "USER", "LANG", "TMPDIR", "TANGENT_ISSUE_IDENTIFIER"])
    #expect(env["PATH"] == "/usr/bin:/bin" && env["TANGENT_ISSUE_IDENTIFIER"] == "TNG-1")
    #expect(!env.values.contains("evidence-only") && !env.values.contains("aws-secret"))
    // A launch can't smuggle anything but TANGENT_* names through.
    let odd = ScriptLaunch(executable: "/bin/echo", arguments: [], environment: ["LD_PRELOAD": "x", "TANGENT_PROMPT": "p"], workDir: nil)
    #expect(Set(odd.processEnvironment(base: [:]).keys) == ["TANGENT_PROMPT"])
}

/// GIT-08: one username rule for branch names, the settings example included: my handle, else
/// my email's local part, else my first name (the server's API follows it too).
@MainActor
@Test func branchUsernameFallsBackTheSameWayForNamesAndTheExample() throws {
    let handle = try devFixture()
    #expect(handle.branchUsername == "maya")
    #expect(handle.branchName(handle.issues["i1"]!, format: "{{username}}/{{identifier}}") == "maya/tng-1")
    let email = try devFixture(me: ["email": "m.chen@example.com"])
    #expect(email.branchUsername == "m.chen")
    #expect(email.branchName(email.issues["i1"]!, format: "{{username}}/{{identifier}}") == "m-chen/tng-1", "the example uses the fallback, not an empty handle")
    #expect(email.branchName(email.issues["i1"]!) == "m-chen/tng-1-implement-staging-environment")
    let name = try devFixture(me: [:])
    #expect(name.branchUsername == "Maya")
    #expect(name.branchName(name.issues["i1"]!, format: nil) == "maya/tng-1-implement-staging-environment")
}

@Test func attachmentLabelsAndPullRequestDestinations() {
    let pr = Attachment(row: ["id": "a1", "issue_id": "i1", "kind": "pull_request", "title": "Sign payloads", "subtitle": "acme/app #144",
                              "url": "https://github.com/acme/app/pull/144", "metadata": ["repo": "acme/app", "number": 144]])!
    #expect(pr.codeLine(.titleRepo) == "acme/app #144")
    #expect(pr.codeLine(.title) == "#144")
    let commit = Attachment(row: ["id": "a2", "issue_id": "i1", "kind": "commit", "title": "Fix", "subtitle": "acme/app 1a2b3c4"])!
    #expect(commit.codeLine(.title) == "1a2b3c4")

    let gh = "https://github.com/acme/app/pull/144"
    #expect(PRLinks.destination(url: gh, repo: "acme/app", number: 144, choice: .tangent, inAppAvailable: true) == nil)
    #expect(PRLinks.destination(url: gh, repo: "acme/app", number: 144, choice: .tangent, inAppAvailable: false)?.absoluteString == gh)
    #expect(PRLinks.destination(url: gh, repo: "acme/app", number: 144, choice: .github, inAppAvailable: true)?.absoluteString == gh)
    #expect(PRLinks.destination(url: gh, repo: "acme/app", number: 144, choice: .graphite, inAppAvailable: true)?.absoluteString
        == "https://app.graphite.dev/github/pr/acme/app/144")
    // Graphite only knows github.com.
    let ghe = "https://ghe.acme.test/acme/app/pull/9"
    #expect(PRLinks.destination(url: ghe, repo: "acme/app", number: 9, choice: .graphite, inAppAvailable: false)?.absoluteString == ghe)
}
