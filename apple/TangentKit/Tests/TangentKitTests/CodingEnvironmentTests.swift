import Foundation
import Testing
@testable import TangentKit

@Test func codingImportIsLiteral() throws {
    let vars = try CodingVariable.parse("# ignored\r\n export URL = 'a=b#c' # ok\r\nEMPTY=\nRAW=$(false) # literal\nJSON=\"abc  \"", existing: [])
    #expect(vars.map(\.name) == ["URL", "EMPTY", "RAW", "JSON"])
    #expect(vars.compactMap(\.value) == ["a=b#c", "", "$(false)", "abc  "])
}

@Test func codingImportRejectsAmbiguityWithoutEchoingValues() {
    for input in ["", "# comment", "A=private", "1bad=private", "HELLO='private", "B=private\nB=private", "C=\"x\"private"] {
        do {
            _ = try CodingVariable.parse(input, existing: [.init(name: "A")])
            Issue.record("Invalid paste accepted")
        } catch { #expect(!error.localizedDescription.contains("private")) }
    }
}

@Test func codingSecretRoundTripAndArchive() throws {
    let data = Data(#"{"name":"KEY","value":null,"secret":true}"#.utf8)
    let v = try JSONDecoder().decode(CodingVariable.self, from: data)
    #expect(v.secret && v.value == nil)
    #expect(try JSONDecoder().decode(CodingVariable.self, from: JSONEncoder().encode(v)) == v)
    var settings = CodingSettings()
    settings.repositories = ["studio/web", "studio/api"]
    settings.environments = [.init(repo: "studio/web", runtime: "node:22-alpine")]
    #expect(settings.available == ["studio/api"])
    settings.environments[0].archived = true
    #expect(settings.available == settings.repositories)
}

@Test func detectedRuntimeFollowsTheProjectAndKeepsCompatibleSelections() throws {
    let json = #"""
    {"plans":[{"manifest":"requirements.txt","runtimes":["py12","py13"],"command":"pip install"},
              {"manifest":"Cargo.lock","runtimes":["rust"],"command":"cargo fetch --locked"}]}
    """#
    let detection = try JSONDecoder().decode(CodingDetection.self, from: Data(json.utf8))
    #expect(detection.recommended(current: "node", available: ["py13", "rust"]) == "py13")
    #expect(detection.recommended(current: "rust", available: ["py13", "rust"]) == "rust")
    #expect(detection.problem(for: "node") != nil)
    #expect(detection.plan(for: "py12")?.manifest == "requirements.txt")
    let empty = try JSONDecoder().decode(CodingDetection.self, from: Data(#"{"plans":[]}"#.utf8))
    #expect(empty.problem(for: "node") == nil)
    #expect(empty.recommended(current: "node", available: ["node"]) == "node")
}

@Test func autoInstallPreservesLegacyScriptOnlyConfigurations() throws {
    var row = CodingEnvironment(repo: "studio/api", runtime: "py12")
    let encoded = try JSONEncoder().encode(row.config)
    var legacy = try #require(JSONSerialization.jsonObject(with: encoded) as? [String: Any])
    #expect(legacy.removeValue(forKey: "auto_install") as? Bool == true)
    let decoded = try JSONDecoder().decode(CodingEnvironment.Config.self, from: JSONSerialization.data(withJSONObject: legacy))
    #expect(decoded.autoInstall == nil)
    row.config.autoInstall = false
    let manual = try JSONDecoder().decode(CodingEnvironment.Config.self, from: JSONEncoder().encode(row.config))
    #expect(manual.autoInstall == false)
}

@Test func pinnedVersionsRecommendTheMatchingImageAndExplainDrift() throws {
    let json = #"""
    {"plans":[{"manifest":"package.json","runtimes":["node:24-alpine"],"command":"npm install","version":"24","source":".nvmrc"}]}
    """#
    let detection = try JSONDecoder().decode(CodingDetection.self, from: Data(json.utf8))
    let images = ["node:22-alpine", "node:24-alpine"]
    #expect(detection.recommended(current: images[0], available: images) == images[1])
    #expect(detection.problem(for: images[0])?.contains(".nvmrc requires version 24") == true)
    #expect(detection.problem(for: images[1]) == nil)
    #expect(detection.plan(for: images[1])?.runtimeRequirement?.contains(".nvmrc") == true)
    #expect(detection.problem(for: "python:3.12-alpine")?.contains(".nvmrc") == false)
}

@Test func repositorySkillsAreOptInAndSlashCommandsKeepTheirRepository() throws {
    var row = CodingEnvironment(repo: "studio/web", runtime: "node:22-alpine")
    #expect(row.config.repositorySkills == false)
    row.config.repositorySkills = true
    let encoded = try JSONEncoder().encode(row.config)
    #expect(String(decoding: encoded, as: UTF8.self).contains(#""repository_skills":true"#))
    let skill = AgentSkill(id: "repository/123/check", name: "check", command: "check@studio/web",
                           description: "studio/web", scope: "repository", canEdit: false)
    #expect(skill.isRepository && !skill.canEdit && !skill.isTeam)
    #expect(AgentSkillRules.suggestions([skill], typed: "check") == [skill])
    #expect(AgentSkillRules.pick(skill) == "/check@studio/web ")
}

@Test func restrictedCodingAccessCannotSilentlyBecomeWorkspaceWide() throws {
    let json = #"""
    {"revision":3,"organizations":[{"id":"github.com/studio","connected":true,"mode":"teams","teams":[]}],"teams":[]}
    """#
    let access = try JSONDecoder().decode(CodingAccess.self, from: Data(json.utf8))
    var org = try #require(access.organizations.first)
    #expect(org.name == "studio")
    #expect(!org.canSave)
    org.teams = ["tng", "app"]
    #expect(org.canSave)
    let body = try #require(JSONSerialization.jsonObject(with: org.requestBody(revision: access.revision)) as? [String: Any])
    #expect(body["revision"] as? Int == 3)
    #expect(body["teams"] as? [String] == ["app", "tng"])
    org.mode = .enabled
    let all = try #require(JSONSerialization.jsonObject(with: org.requestBody(revision: 3)) as? [String: Any])
    #expect(all["teams"] as? [String] == [])
    #expect(all["mode"] as? String == "enabled")
}

@Test func disconnectedCodingGrantCanStillBeRevoked() throws {
    let json = #"{"id":"example.ghe.com/org","connected":false,"mode":"enabled","teams":[]}"#
    var org = try JSONDecoder().decode(CodingAccess.Organization.self, from: Data(json.utf8))
    #expect(org.name == "example.ghe.com/org")
    #expect(!org.canSave)
    org.mode = .disabled
    #expect(org.canSave)
}

@Test func browserVerificationRequiresOptInAndResolvesLocalEvidence() throws {
    let data = CodingAccess.draftRequest(issue: "issue-id", repository: "studio/web",
                                         instructions: "Check task creation", verifyBrowser: true)
    let body = try #require(JSONSerialization.jsonObject(with: data) as? [String: Any])
    #expect(body["verify_browser"] as? Bool == true)
    #expect(body["draft_pull_request"] as? Bool == true)
    let server = try #require(URL(string: "http://localhost:8650"))
    let links = [AgentLink(label: "Draft pull request", url: "https://github.com/studio/web/pull/9"),
                 AgentLink(label: "Screenshot.png", url: "/api/files/verification-id")]
    let files = ReviewEvidence.collect(links: links, markdown: [], server: server)
    #expect(files.count == 1)
    let file = try #require(files.first)
    #expect(ReviewEvidence.uploadPath(file.url, server: server) == "/api/files/verification-id")
    let other = try #require(URL(string: "http://localhost:8651"))
    #expect(ReviewEvidence.uploadPath(file.url, server: other) == nil)
}

@Test func readOnlySessionsCannotRequestDraftsOrBrowserRuns() throws {
    for mode in [CodingAccess.TaskMode.plan, .investigate] {
        let data = CodingAccess.draftRequest(issue: "issue-id", repository: "studio/web", instructions: "Explain",
                                             verifyBrowser: true, mode: mode)
        let body = try #require(JSONSerialization.jsonObject(with: data) as? [String: Any])
        #expect(body["mode"] as? String == mode.rawValue)
        #expect(body["draft_pull_request"] as? Bool == false)
        #expect(body["verify_browser"] == nil)
    }
}

@Test func codingLaunchScopesDraftToOneIssueAndRepository() throws {
    let data = CodingAccess.draftRequest(issue: "issue-id", repository: " studio/web ", instructions: "  Fix the export.\n")
    let body = try #require(JSONSerialization.jsonObject(with: data) as? [String: Any])
    #expect(body["issue"] as? String == "issue-id")
    #expect(body["repository"] as? String == "studio/web")
    #expect(body["instructions"] as? String == "Fix the export.")
    #expect(body["draft_pull_request"] as? Bool == true)
    #expect(body.count == 4)
}

@Test func steeringIsLimitedToTheRequesterBeforePublication() throws {
    var session = try #require(AgentSession(row: ["id":"c", "app_user_id":"agent", "creator_id":"alex", "source":"coding", "status":"active"]))
    let publishing = try #require(AgentActivity(row: ["id":"a", "session_id":"c", "type":"thought", "signal":"publishing"]))
    for state in [AgentSessionStatus.active, .pending, .awaitingInput] {
        session.status = state
        #expect(AgentSessionRules.canPrompt(session, me: "alex"))
        #expect(!AgentSessionRules.canPrompt(session, me: "maya"))
        #expect(!AgentSessionRules.canPrompt(session, me: "alex", activities: [publishing]))
    }
    for state in [AgentSessionStatus.complete, .error, .stale] {
        session.status = state
        #expect(!AgentSessionRules.canPrompt(session, me: "alex"))
    }
    #expect(NotificationKind(rawValue: "coding_input")?.title == "Tangent Code needs your input")
}

@Test func restartRequiresTheRequestersOwnEndedFastSession() throws {
    var session = try #require(AgentSession(row: ["id":"c", "app_user_id":"agent", "creator_id":"alex", "source":"coding", "status":"complete"]))
    let fast = try #require(AgentActivity(row: ["id":"a", "session_id":"c", "type":"action", "signal":"fast_model"]))
    #expect(AgentSessionRules.canRestartOnDefault(session, me: "alex", activities: [fast]))
    let readOnly = try #require(AgentActivity(row: ["id":"r", "session_id":"c", "type":"thought", "signal":"read_only"]))
    #expect(!AgentSessionRules.canRestartOnDefault(session, me: "alex", activities: [fast, readOnly]))
    #expect(!AgentSessionRules.canRestartOnDefault(session, me: "maya", activities: [fast]))
    #expect(!AgentSessionRules.canRestartOnDefault(session, me: "alex", activities: []))
    session.status = .active
    #expect(!AgentSessionRules.canRestartOnDefault(session, me: "alex", activities: [fast]))
    session.status = .error
    #expect(AgentSessionRules.canRestartOnDefault(session, me: "alex", activities: [fast]))
    session.dismissedAt = Date()
    #expect(!AgentSessionRules.canRestartOnDefault(session, me: "alex", activities: [fast]))
}

@Test func ownershipChangesAreIndependentOfConfiguration() throws {
    let data = Data(#"""
    {"environments":[{"id":"e","repo":"studio/web","revision":4,"archived":false,"state":"Ready","owners":["zoe","alex"],
      "config":{"runtime":"node","agent":"auto","model":"","size":"small","services":[],"variables":[],
                "files":[{"path":".npmrc","contents":"private-canary"}],"prepare":"echo hello","guidance":""}}],
      "repositories":["studio/web","studio/docs"],"runner":true,"runtimes":["node"],"services":[],"sizes":["small"],
      "models":{"test":"Test model"}}
    """#.utf8)
    let settings = try JSONDecoder().decode(CodingSettings.self, from: data)
    #expect(settings.models?["test"] == "Test model")
    #expect(settings.available == ["studio/docs"])
    let row = try #require(settings.environments.first)
    let update = CodingSettings.ownershipRequest(row, ["maya","alex"])
    let body = try #require(JSONSerialization.jsonObject(with: update) as? [String: Any])
    #expect(body.count == 3)
    #expect(body["revision"] as? Int == 4)
    #expect(body["expected"] as? [String] == ["alex","zoe"])
    #expect(body["owners"] as? [String] == ["alex","maya"])
    #expect(!String(decoding: update, as: UTF8.self).contains("private-canary"))
}

@Test func mixedToolchainsKeepOneVersionPerLanguageAndValidateEveryPin() throws {
    #expect(CodingSettings.toolName("postgres:16-alpine") == "PostgreSQL 16")
    #expect(CodingSettings.toolName("mcr.microsoft.com/dotnet/sdk:9.0-alpine") == ".NET 9.0")
    #expect(CodingSettings.toolName("denoland/deno:alpine") == "Deno")
    let node = "node:22-alpine", python = "python:3.12-alpine", wrong = "python:3.13-alpine"
    let available = [node, "node:24-alpine", wrong, python, "golang:1.24-alpine"]
    let detection = try JSONDecoder().decode(CodingDetection.self, from: Data(#"""
    {"plans":[{"manifest":"package-lock.json","runtimes":["node:22-alpine"],"command":"npm ci"},
              {"manifest":"requirements.txt","runtimes":["python:3.12-alpine"],"command":"pip install","version":"3.12","source":".python-version"}]}
    """#.utf8))
    var row = CodingEnvironment(repo: "sample/web", runtime: node)
    #expect(detection.suggestedExtras(for: row.config, available: available) == [python])
    row.config.addRuntime("node:24-alpine", available: available)
    row.config.addRuntime("unsupported", available: available)
    #expect(row.config.selectedRuntimes == [node])
    row.config.addRuntime(wrong, available: available)
    #expect(detection.problem(for: row.config.selectedRuntimes)?.contains(".python-version requires version 3.12") == true)
    #expect(row.config.availableRuntimes(available, replacing: wrong) == [wrong, python, "golang:1.24-alpine"])
    row.config.extraRuntimes = [python]
    row.config.addRuntime("golang:1.24-alpine", available: available)
    #expect(detection.problem(for: row.config.selectedRuntimes) == nil)
    #expect(detection.suggestedExtras(for: row.config, available: available).isEmpty)
    let data = try JSONEncoder().encode(row)
    #expect(String(decoding: data, as: UTF8.self).contains("extra_runtimes"))
    let decoded = try JSONDecoder().decode(CodingEnvironment.self, from: data)
    #expect(decoded.config.selectedRuntimes == [node, python, "golang:1.24-alpine"])
    row.config.extraRuntimes = []
    let empty = try JSONEncoder().encode(row.config)
    #expect(try JSONDecoder().decode(CodingEnvironment.Config.self, from: empty).extraRuntimes == [])
}

@Test func nativeCodexRequiresAnAdvertisedEditorAndOpenAIModels() throws {
    let old = CodingSettings()
    #expect(!old.agents().contains("codex_cli"))
    #expect(old.agents(including: "codex_cli").contains("codex_cli"))
    let data = Data(#"{"environments":[],"repositories":[],"runner":true,"sizes":["medium"],"services":[],"runtimes":[],"codex_cli":true,"codex_models":["gpt-5-codex","disabled"],"models":{"gpt-5-codex":"GPT-5 Codex","other":"Claude"}}"#.utf8)
    let configured = try JSONDecoder().decode(CodingSettings.self, from: data)
    #expect(configured.agents().contains("codex_cli"))
    #expect(configured.models(for: "codex_cli") == ["gpt-5-codex":"GPT-5 Codex"])
    #expect(configured.models(for: "auto").count == 2)
    #expect(old.models(for: "codex_cli", fallback: ["other":"Claude"]).isEmpty)
}
