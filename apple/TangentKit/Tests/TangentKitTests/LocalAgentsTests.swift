import XCTest
@testable import TangentKit

/// The Tangent agent on a person's own subscription, against what the programs really print:
/// Claude Code 2.1.358, Codex 0.180.0 and OpenCode 2.6.7, shortened and without private details.
final class LocalAgentsTests: XCTestCase {
    private let server = URL(string: "https://tangent.example/mcp")!
    private func setup(_ change: (inout LocalAgentSetup) -> Void = { _ in }) -> LocalAgentSetup {
        var s = LocalAgentSetup(server: server, system: "Be brief.", model: "opus", effort: "medium", directory: "/tmp/agent", token: "secret-token")
        change(&s)
        return s
    }
    private func written(_ actions: [LocalAgentAction]) -> [[String: Any]] {
        actions.compactMap { if case .write(let l) = $0 { Wire.object(l) } else { nil } }
    }
    private func events(_ actions: [LocalAgentAction]) -> [LocalAgentEvent] {
        actions.compactMap { if case .event(let e) = $0 { e } else { nil } }
    }
    private func feed(_ d: inout some LocalAgentDriver, _ lines: String) -> [LocalAgentAction] {
        lines.split(separator: "\n").flatMap { d.receive(String($0)) }
    }

    // MARK: Lines

    func testLinesArriveInAnyPieces() {
        var b = LineBuffer()
        XCTAssertEqual(b.add(Data("{\"a\":".utf8)), [])
        let accent = Data("\"é\"}\r\n\n{\"b\":1}\n{".utf8)
        // Cut inside the two bytes of "é".
        XCTAssertEqual(b.add(accent.prefix(2)), [])
        XCTAssertEqual(b.add(accent.dropFirst(2)), ["{\"a\":\"é\"}", "{\"b\":1}"])
        XCTAssertEqual(b.add(Data("}\n".utf8)), ["{}"])
    }

    // MARK: Claude Code

    func testClaudeStartsWithTangentsToolsOnlyAndNoSecretInItsArguments() {
        let kind = LocalAgentKind.named("claude")!
        let a = LocalAgentDrivers.arguments(kind, setup { $0.resume = "abc" })
        let value = { (flag: String) in a.firstIndex(of: flag).map { a[$0 + 1] } }
        XCTAssertEqual(value("--tools"), "")
        XCTAssertEqual(value("--allowedTools"), "mcp__tangent")
        XCTAssertEqual(value("--permission-mode"), "dontAsk")
        XCTAssertEqual(value("--resume"), "abc")
        XCTAssertEqual(value("--model"), "opus")
        XCTAssertEqual(value("--effort"), "medium")
        XCTAssertTrue(a.contains("--strict-mcp-config"))
        XCTAssertTrue(value("--mcp-config")!.contains("Bearer ${TANGENT_AGENT_TOKEN}"))
        XCTAssertFalse(a.joined(separator: " ").contains("secret-token"))
        for k in LocalAgentKind.all { XCTAssertFalse(LocalAgentDrivers.arguments(k, setup()).joined().contains("secret-token"), k.id) }
    }

    func testClaudeSaysItsModelsAndWhoPays() {
        var d = ClaudeDriver(setup { $0.server = nil })
        XCTAssertEqual((written(d.open()).first?["request"] as? [String: Any])?["subtype"] as? String, "initialize")
        func answer(_ account: String) -> LocalAgentStatus? {
            let line = #"{"type":"control_response","response":{"subtype":"success","request_id":"tangent-1","response":{"models":[{"value":"default","resolvedModel":"claude-opus-5-6","displayName":"Default (recommended)","description":"Use the default model","supportsEffort":true,"supportedEffortLevels":["low","medium","high"]},{"value":"opus","resolvedModel":"claude-opus-5-6","displayName":"Opus","description":"Opus 5.6 · For complex work and everyday tasks","supportsEffort":true,"supportedEffortLevels":["low","medium","high","xhigh","max"]},{"value":"haiku","resolvedModel":"claude-haiku-5-5","displayName":"Haiku","description":"Haiku 5.5 · Fastest for quick answers"},{"value":"claude-opus-5-6","resolvedModel":"claude-opus-5-6","displayName":"Claude Opus 5.6","description":"From gateway"},{"value":"claude-fable-5-2","displayName":"Claude Fable 5.2","description":"From gateway"},{"value":"x-gpt","displayName":"GPT 6.0 Sol","description":"From gateway"}],"account":ACCOUNT}}}"#
            guard case .status(let s)? = events(d.receive(line.replacingOccurrences(of: "ACCOUNT", with: account))).first else { return nil }
            return s
        }
        let gateway = answer(#"{"tokenSource":"ANTHROPIC_AUTH_TOKEN","apiProvider":"firstParty"}"#)
        XCTAssertEqual(gateway?.state, .ready)
        XCTAssertEqual(gateway?.plan, "Gateway")
        XCTAssertEqual(gateway?.models.map(\.title), ["Opus 5.6", "Haiku 5.5", "Fable 5.2"], "no other maker's models, and none twice")
        XCTAssertEqual(gateway?.models.map(\.isDefault), [true, false, false])
        XCTAssertEqual(gateway?.models.first?.efforts, ["low", "medium", "high", "xhigh", "max"])
        XCTAssertEqual(gateway?.models.last?.efforts, [])
        XCTAssertEqual(answer(#"{"email":"a@example.com","subscriptionType":"Claude Max","tokenSource":"claude.ai"}"#)?.plan, "Max")
        XCTAssertEqual(answer(#"{"tokenSource":"none","apiProvider":"firstParty"}"#)?.state, .signedOut)
    }

    private let claudeTurn = """
    {"type":"system","subtype":"init","session_id":"s-1","tools":["mcp__tangent__create_issue"],"model":"claude-opus-5-6"}
    {"type":"stream_event","session_id":"s-1","parent_tool_use_id":null,"event":{"type":"message_start","message":{"id":"m1"}}}
    {"type":"stream_event","session_id":"s-1","parent_tool_use_id":null,"event":{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}}
    {"type":"stream_event","session_id":"s-1","parent_tool_use_id":null,"event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"They want an issue."}}}
    {"type":"stream_event","session_id":"s-1","parent_tool_use_id":null,"event":{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"I'll file it."}}}
    {"type":"stream_event","session_id":"s-1","parent_tool_use_id":null,"event":{"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"t1","name":"mcp__tangent__create_issue","input":{}}}}
    {"type":"stream_event","session_id":"s-1","parent_tool_use_id":null,"event":{"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\\"title\\""}}}
    {"type":"assistant","session_id":"s-1","parent_tool_use_id":null,"message":{"id":"m1","content":[{"type":"text","text":"I'll file it."}]}}
    {"type":"assistant","session_id":"s-1","parent_tool_use_id":null,"message":{"id":"m1","content":[{"type":"tool_use","id":"t1","name":"mcp__tangent__create_issue","input":{"title":"Probe"}}]}}
    {"type":"user","session_id":"s-1","parent_tool_use_id":null,"message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"Created DES-1"}]}}
    {"type":"stream_event","session_id":"s-1","parent_tool_use_id":null,"event":{"type":"message_start","message":{"id":"m2"}}}
    {"type":"stream_event","session_id":"s-1","parent_tool_use_id":null,"event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Created "}}}
    {"type":"stream_event","session_id":"s-1","parent_tool_use_id":null,"event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"DES-1"}}}
    {"type":"assistant","session_id":"s-1","parent_tool_use_id":null,"message":{"id":"m2","content":[{"type":"text","text":"Created DES-1"}]}}
    {"type":"result","subtype":"success","is_error":false,"result":"Created DES-1","session_id":"s-1"}
    """

    func testAClaudeTurnBecomesStepsAndOneAnswer() {
        var d = ClaudeDriver(setup())
        var chat = LocalAgentChat(kind: "claude", choice: .init())
        chat.ask("File a probe\nplease", context: "issue:1")
        let sent = written(d.send(.init("File a probe", images: [.init(path: "/a.png", mime: "image/png", base64: "AA")])))
        let content = (sent[0]["message"] as? [String: Any])?["content"] as? [[String: Any]]
        XCTAssertEqual(content?.map { $0["type"] as? String }, ["image", "text"])
        for e in events(feed(&d, claudeTurn)) { chat.apply(e) }
        XCTAssertEqual(chat.session, "s-1")
        XCTAssertFalse(chat.working)
        XCTAssertEqual(chat.title, "File a probe")
        XCTAssertEqual(chat.rows.map(\.role), ["user", "progress", "progress", "progress", "assistant"])
        XCTAssertEqual(chat.rows.map(\.tool), [nil, "thinking", "note", "create_issue", nil])
        XCTAssertEqual(chat.rows.map(\.text), ["File a probe\nplease", "They want an issue.", "I'll file it.", "Create issue", "Created DES-1"])
        XCTAssertEqual(chat.rows[3].detail, "Probe")
        XCTAssertEqual(chat.rows.compactMap(\.state), ["done", "done", "done"])
        let turns = AgentRules.turns(chat.messages)
        XCTAssertEqual(turns.count, 1)
        XCTAssertEqual(turns[0].answer?.content, "Created DES-1")
        XCTAssertEqual(turns[0].steps.count, 3)
    }

    func testClaudeSignedOutStoppedAndFailed() {
        var d = ClaudeDriver(setup())
        _ = d.send(.init("hi"))
        let out = """
        {"type":"assistant","error":"authentication_failed","message":{"id":"x","content":[{"type":"text","text":"Not logged in · Please run /login"}]}}
        {"type":"result","subtype":"success","is_error":true,"result":"Not logged in · Please run /login","session_id":"s"}
        """
        XCTAssertEqual(events(feed(&d, out)), [.session("s"), .finished(.signedOut)])
        _ = d.send(.init("hi"))
        XCTAssertEqual((written(d.stop())[0]["request"] as? [String: Any])?["subtype"] as? String, "interrupt")
        XCTAssertEqual(events(d.receive(#"{"type":"result","subtype":"error_during_execution","is_error":true}"#)), [.finished(.stopped)])
        _ = d.send(.init("hi"))
        XCTAssertEqual(events(d.receive(#"{"type":"result","subtype":"error","is_error":true,"result":"Usage limit reached"}"#)), [.finished(.failed("Usage limit reached"))])
    }

    func testClaudeIsToldNoWhenItAsks() {
        var d = ClaudeDriver(setup())
        let a = written(d.receive(#"{"type":"control_request","request_id":"q","request":{"subtype":"can_use_tool","tool_name":"Bash"}}"#))
        let r = (a[0]["response"] as? [String: Any])?["response"] as? [String: Any]
        XCTAssertEqual(r?["behavior"] as? String, "deny")
    }

    // MARK: Codex

    func testCodexSaysItsPlanAndModels() {
        var d = CodexDriver(setup { $0.server = nil })
        XCTAssertEqual(written(d.open())[0]["method"] as? String, "initialize")
        XCTAssertEqual(written(d.receive(#"{"id":1,"result":{"userAgent":"tangent"}}"#)).map { $0["method"] as? String }, ["initialized", "account/read"])
        XCTAssertEqual(written(d.receive(#"{"id":2,"result":{"account":{"type":"chatgpt","email":"a@example.com","planType":"pro"},"requiresOpenaiAuth":true}}"#))[0]["method"] as? String, "model/list")
        let s = events(d.receive(#"{"id":3,"result":{"data":[{"id":"gpt-6.3-astra","model":"gpt-6.3-astra","displayName":"GPT-6.3-Astra","isDefault":true,"hidden":false,"defaultReasoningEffort":"medium","supportedReasoningEfforts":[{"reasoningEffort":"low"},{"reasoningEffort":"medium"}]},{"id":"old","model":"old","displayName":"Old","hidden":true}],"nextCursor":null}}"#))
        XCTAssertEqual(s, [.status(LocalAgentStatus(.ready, plan: "Pro", models: [.init(id: "gpt-6.3-astra", title: "GPT-6.3 Astra", efforts: ["low", "medium"], defaultEffort: "medium", isDefault: true)]))])
    }

    func testCodexSignedOut() {
        var d = CodexDriver(setup { $0.server = nil })
        _ = d.open()
        _ = d.receive(#"{"id":1,"result":{}}"#)
        _ = d.receive(#"{"id":2,"result":{"account":null,"requiresOpenaiAuth":true}}"#)
        guard case .status(let s)? = events(d.receive(#"{"id":3,"result":{"data":[]}}"#)).first else { return XCTFail() }
        XCTAssertEqual(s.state, .signedOut)
    }

    private func codexReady(_ s: LocalAgentSetup) -> (CodexDriver, [[String: Any]]) {
        var d = CodexDriver(s)
        _ = d.open()
        _ = d.send(.init("File a probe"))
        _ = d.receive(#"{"id":1,"result":{}}"#)
        let sent = written(d.receive(#"{"id":2,"result":{"config":{"mcp_servers":{"figma":{"url":"x"},"a.b":{}}}}}"#))
        return (d, sent)
    }

    func testCodexThreadHasOnlyTangentsTools() {
        let (_, sent) = codexReady(setup())
        XCTAssertEqual(sent[0]["method"] as? String, "thread/start")
        let p = sent[0]["params"] as! [String: Any], c = p["config"] as! [String: Any]
        XCTAssertEqual(p["sandbox"] as? String, "read-only")
        XCTAssertEqual(p["approvalPolicy"] as? String, "never")
        XCTAssertEqual(c["mcp_servers.figma.enabled"] as? Bool, false)
        XCTAssertNil(c["mcp_servers.a.b.enabled"], "Codex splits the key at every dot")
        XCTAssertEqual(c["features.shell_tool"] as? Bool, false)
        XCTAssertEqual(c["agents.enabled"] as? Bool, false)
        XCTAssertEqual((p["environments"] as? [Any])?.count, 0, "nowhere to run or write")
        XCTAssertEqual((c["mcp_servers.tangent"] as? [String: Any])?["bearer_token_env_var"] as? String, "TANGENT_AGENT_TOKEN")
        XCTAssertFalse("\(sent)".contains("secret-token"))
    }

    func testACodexTurn() {
        var (d, _) = codexReady(setup { $0.model = "gpt-6-luna"; $0.effort = "low" })
        let turn = d.receive(#"{"id":3,"result":{"thread":{"id":"th"}}}"#)
        XCTAssertEqual(events(turn), [.session("th")])
        let p = written(turn)[0]["params"] as! [String: Any]
        XCTAssertEqual(p["model"] as? String, "gpt-6-luna")
        XCTAssertEqual(p["effort"] as? String, "low")
        XCTAssertEqual((p["environments"] as? [Any])?.count, 0)
        let out = """
        {"method":"thread/started","params":{"thread":{"id":"th"}}}
        {"method":"turn/started","params":{"threadId":"th","turn":{"id":"tu","status":"inProgress"}}}
        {"method":"item/started","params":{"threadId":"th","turnId":"tu","item":{"type":"userMessage","id":"u1","content":[]}}}
        {"method":"item/reasoning/summaryTextDelta","params":{"threadId":"th","turnId":"tu","itemId":"r1","summaryIndex":0,"delta":"Filing"}}
        {"method":"item/started","params":{"threadId":"th","turnId":"tu","item":{"type":"mcpToolCall","id":"c1","server":"tangent","tool":"create_issue","status":"inProgress","arguments":{"title":"Probe"}}}}
        {"method":"item/completed","params":{"threadId":"th","turnId":"tu","item":{"type":"mcpToolCall","id":"c1","server":"tangent","tool":"create_issue","status":"completed","arguments":{"title":"Probe"}}}}
        {"method":"item/agentMessage/delta","params":{"threadId":"th","turnId":"tu","itemId":"a1","delta":"Created "}}
        {"method":"item/agentMessage/delta","params":{"threadId":"other","turnId":"zz","itemId":"a9","delta":"Not mine"}}
        {"method":"item/agentMessage/delta","params":{"threadId":"th","turnId":"tu","itemId":"a1","delta":"DES-1"}}
        {"method":"item/completed","params":{"threadId":"th","turnId":"tu","item":{"type":"agentMessage","id":"a1","text":"Created DES-1"}}}
        {"method":"turn/completed","params":{"threadId":"th","turn":{"id":"tu","status":"completed","error":null}}}
        """
        XCTAssertEqual(events(feed(&d, out)), [
            .thinking("Filing", block: "r1:0"), .tool(id: "c1", name: "create_issue", detail: "Probe", state: .running), .tool(id: "c1", name: "create_issue", detail: "Probe", state: .done),
            .text("Created ", block: "a1"), .text("DES-1", block: "a1"), .finished(.done),
        ])
        // The next question goes to the same thread.
        XCTAssertEqual(written(d.send(.init("And now?")))[0]["method"] as? String, "turn/start")
    }

    func testCodexStopsATurnThatHasNoIdYet() {
        var (d, _) = codexReady(setup())
        _ = d.receive(#"{"id":3,"result":{"thread":{"id":"th"}}}"#)
        XCTAssertEqual(d.stop(), [])
        let a = written(d.receive(#"{"method":"turn/started","params":{"threadId":"th","turn":{"id":"tu"}}}"#))
        XCTAssertEqual(a[0]["method"] as? String, "turn/interrupt")
        XCTAssertEqual((a[0]["params"] as? [String: Any])?["turnId"] as? String, "tu")
        XCTAssertEqual(events(d.receive(#"{"method":"turn/completed","params":{"threadId":"th","turn":{"id":"tu","status":"interrupted"}}}"#)), [.finished(.stopped)])
    }

    func testCodexIsToldNoAndSaysWhyItFailed() {
        var (d, _) = codexReady(setup())
        _ = d.receive(#"{"id":3,"result":{"thread":{"id":"th"}}}"#)
        XCTAssertEqual((written(d.receive(#"{"id":7,"method":"item/commandExecution/requestApproval","params":{}}"#))[0]["result"] as? [String: Any])?["decision"] as? String, "decline")
        XCTAssertEqual(d.receive(#"{"method":"error","params":{"threadId":"th","willRetry":true,"error":{"message":"again"}}}"#), [])
        XCTAssertEqual(events(d.receive(#"{"method":"turn/completed","params":{"threadId":"th","turn":{"id":"tu","status":"failed","error":{"message":"You've hit your usage limit."}}}}"#)), [.finished(.failed("You've hit your usage limit."))])
    }

    func testCodexContinuesAChat() {
        var (d, sent) = codexReady(setup { $0.resume = "th-old" })
        XCTAssertEqual(sent[0]["method"] as? String, "thread/resume")
        XCTAssertEqual((sent[0]["params"] as? [String: Any])?["threadId"] as? String, "th-old")
        XCTAssertEqual(events(d.receive(#"{"id":3,"error":{"code":-32600,"message":"no rollout found"}}"#)), [.finished(.failed("Codex can't continue this chat. Start a new one."))])
    }

    // MARK: ACP

    private let openCode = #"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true,"mcpCapabilities":{"http":true,"sse":false},"sessionCapabilities":{"list":{}}},"authMethods":[{"id":"opencode-login","name":"Login with opencode"}]}}"#
    private let openCodeSession = #"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"ses","configOptions":[{"id":"model","name":"Model","category":"model","type":"select","currentValue":"go/flash","options":[{"value":"go/flash","name":"Go / Flash"},{"value":"go/pro","name":"Go / Pro"}]},{"id":"effort","name":"Effort","category":"thought_level","type":"select","currentValue":"low","options":[{"value":"low","name":"Low"},{"value":"high","name":"High"}]}]}}"#

    func testAnACPTurn() {
        var d = ACPDriver(setup { $0.model = "go/pro"; $0.effort = "high" })
        let hello = written(d.open())[0]
        XCTAssertEqual(((hello["params"] as? [String: Any])?["clientCapabilities"] as? [String: Any])?["terminal"] as? Bool, false)
        _ = d.send(.init("Which teams?"))
        let new = written(d.receive(openCode))[0]
        XCTAssertEqual(new["method"] as? String, "session/new")
        XCTAssertTrue("\(new)".contains("Bearer secret-token"), "it goes over standard input")
        let ready = d.receive(openCodeSession)
        guard case .status(let s) = events(ready)[1] else { return XCTFail() }
        XCTAssertEqual(s.models.map(\.title), ["Go / Flash", "Go / Pro"])
        XCTAssertEqual(s.models[0].efforts, ["low", "high"])
        XCTAssertEqual(written(ready).map { $0["method"] as? String }, ["session/set_config_option", "session/set_config_option"], "the question waits for the model")
        XCTAssertEqual(d.receive(#"{"jsonrpc":"2.0","id":3,"result":{"configOptions":[]}}"#), [])
        let ask = written(d.receive(#"{"jsonrpc":"2.0","id":4,"result":{"configOptions":[]}}"#))[0]
        XCTAssertEqual(ask["method"] as? String, "session/prompt")
        XCTAssertTrue("\(ask)".contains("Be brief."), "the first message carries the instructions")
        let out = """
        {"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"Hm"}}}}
        {"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses","update":{"sessionUpdate":"tool_call","toolCallId":"c","title":"tangent_list_teams","kind":"other","status":"pending","rawInput":{}}}}
        {"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses","update":{"sessionUpdate":"tool_call_update","toolCallId":"c","status":"completed"}}}
        {"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Design"}}}}
        {"jsonrpc":"2.0","id":5,"result":{"stopReason":"end_turn"}}
        """
        XCTAssertEqual(events(feed(&d, out)), [
            .thinking("Hm", block: "2"), .tool(id: "c", name: "list_teams", detail: nil, state: .running), .tool(id: "c", name: "list_teams", detail: nil, state: .done),
            .text("Design", block: "3"), .finished(.done),
        ])
        XCTAssertFalse("\(written(d.send(.init("More"))))".contains("Be brief."))
    }

    func testACPAllowsTangentsToolsAndNothingElse() {
        var d = ACPDriver(setup())
        func ask(_ title: String, _ kind: String) -> String? {
            let line = #"{"jsonrpc":"2.0","id":9,"method":"session/request_permission","params":{"sessionId":"s","toolCall":{"toolCallId":"z","title":"TITLE","kind":"KIND"},"options":[{"optionId":"yes","kind":"allow_once","name":"Yes"},{"optionId":"no","kind":"reject_once","name":"No"}]}}"#
            let a = written(d.receive(line.replacingOccurrences(of: "TITLE", with: title).replacingOccurrences(of: "KIND", with: kind)))
            return ((a[0]["result"] as? [String: Any])?["outcome"] as? [String: Any])?["optionId"] as? String
        }
        XCTAssertEqual(ask("tangent_create_issue", "other"), "yes")
        XCTAssertEqual(ask("mcp__tangent__create_issue", "other"), "yes")
        XCTAssertEqual(ask("rm -rf tangent_", "execute"), "no")
        XCTAssertEqual(ask("tangent_x", "execute"), "no")
        XCTAssertEqual(ask("Edit tangent_notes.md", "other"), "no")
        XCTAssertNotNil(written(d.receive(#"{"jsonrpc":"2.0","id":10,"method":"fs/read_text_file","params":{"path":"/etc/passwd"}}"#))[0]["error"])
    }

    func testACPSignedOutAndContinued() {
        var d = ACPDriver(setup())
        _ = d.open(); _ = d.send(.init("hi")); _ = d.receive(openCode)
        XCTAssertEqual(events(d.receive(#"{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"Authentication required"}}"#)).last, .finished(.signedOut))

        var again = ACPDriver(setup { $0.resume = "ses"; $0.model = nil; $0.effort = nil })
        _ = again.open(); _ = again.send(.init("hi"))
        XCTAssertEqual(written(again.receive(openCode))[0]["method"] as? String, "session/load")
        XCTAssertEqual(again.receive(#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Old answer"}}}}"#), [], "what is repeated is on screen already")
        XCTAssertEqual(written(again.receive(#"{"jsonrpc":"2.0","id":2,"result":{}}"#))[0]["method"] as? String, "session/prompt")
        XCTAssertEqual(written(again.stop())[0]["method"] as? String, "session/cancel")
        XCTAssertEqual(events(again.receive(#"{"jsonrpc":"2.0","id":3,"result":{"stopReason":"cancelled"}}"#)), [.finished(.stopped)])
    }

    // MARK: The chat

    func testAQuestionAskedMeanwhileWaitsBelowTheAnswer() {
        var chat = LocalAgentChat(kind: "codex", choice: .init())
        chat.ask("One")
        chat.apply(.text("A", block: "1"))
        chat.ask("Two", queued: true)
        chat.apply(.text("B", block: "1"))
        chat.apply(.finished(.done))
        XCTAssertEqual(chat.rows.map(\.text), ["One", "AB", "Two"])
        XCTAssertEqual(AgentRules.queueNote(chat.messages), "1 message queued. It goes out when the current reply is done.")
        chat.release()
        XCTAssertTrue(chat.working)
        chat.apply(.text("C", block: "2"))
        XCTAssertEqual(AgentRules.turns(chat.messages).map { $0.answer?.content }, ["AB", "C"])
        chat.ask("Three", queued: true)
        chat.apply(.finished(.failed("Usage limit reached")))
        chat.release(working: false)
        XCTAssertFalse(chat.working)
        XCTAssertNil(AgentRules.queueNote(chat.messages), "after a failure nothing is said to wait")
    }

    func testEndsReadPlainlyAndTheChatIsKept() throws {
        var chat = LocalAgentChat(kind: "claude", choice: .init(model: "opus", effort: "high"))
        chat.ask("Hi", selection: "words", files: ["notes.txt"])
        chat.apply(.tool(id: "t", name: "search", detail: nil, state: .running))
        chat.apply(.finished(.signedOut))
        XCTAssertEqual(chat.rows.last?.role, "error")
        XCTAssertTrue(chat.rows.last!.text.contains("claude auth login"))
        XCTAssertEqual(chat.rows[1].state, "failed")
        chat.ask("Again")
        let kept = try JSONDecoder().decode(LocalAgentChat.self, from: JSONEncoder().encode(chat))
        XCTAssertEqual(kept.rows, chat.rows)
        XCTAssertFalse(kept.working, "nothing runs after a restart")
        XCTAssertTrue(kept.messages[0].content.contains("notes.txt"))
        XCTAssertTrue(kept.matches("hi WORDS") == false && kept.matches("again"))
        XCTAssertTrue(LocalAgentChat.isLocal(kept.id) && !LocalAgentChat.isLocal("8f1c") && !LocalAgentChat.isLocal(nil))
    }

    func testWhatIsSentKeepsFilesAndSelectionsApart() {
        let skill = AgentSkill(id: "1", name: "Weekly summary", command: "weekly-summary", instructions: "Group by project.")
        let found = LocalAgentWords.skill(in: "/weekly-summary for design", [skill])
        XCTAssertEqual(found?.rest, "for design")
        XCTAssertEqual(LocalAgentWords.skill(in: "/weekly-summary", [skill])?.rest, "Do it now.")
        XCTAssertNil(LocalAgentWords.skill(in: "/other", [skill]))
        let text = LocalAgentWords.message("Why?", page: "the inbox", selection: "a\nb", skill: skill, files: [("x.md", "```\nhi\n```")])
        XCTAssertTrue(text.contains("I am looking at: the inbox") && text.contains("> a\n> b") && text.contains("Group by project.") && text.hasSuffix("Why?"))
        XCTAssertTrue(text.contains("````\n```\nhi\n```\n````"), "a file can't close its own fence")
        XCTAssertEqual(try? LocalAgentFile.read(name: "a.PNG", data: Data([1])).get(), .image(mime: "image/png"))
        XCTAssertEqual(try? LocalAgentFile.read(name: "a.csv", data: Data("a,b".utf8)).get(), .text("a,b"))
        XCTAssertNil(try? LocalAgentFile.read(name: "a.zip", data: Data([0x50, 0x4B, 0, 0xFF])).get())
    }

    // MARK: Finding programs

    func testPathComesFromTheLoginShell() {
        let printed = "Welcome!\n__TANGENT_ENV_PATH_START__\n/opt/homebrew/bin:/usr/bin\n__TANGENT_ENV_PATH_END__\n__TANGENT_ENV_CODEX_HOME_START__\n__TANGENT_ENV_CODEX_HOME_END__\n"
        let shell = LocalAgentEnvironment.parse(printed)
        XCTAssertEqual(shell, ["PATH": "/opt/homebrew/bin:/usr/bin"])
        let env = LocalAgentEnvironment.make(inherited: ["PATH": "/usr/bin:/bin", "USER": "ada", "ANTHROPIC_API_KEY": "k", "CLAUDECODE": "1"], shell: shell, home: "/Users/ada")
        XCTAssertTrue(env["PATH"]!.hasPrefix("/opt/homebrew/bin:/usr/bin:/bin:/Users/ada/.local/bin"))
        XCTAssertNil(env["ANTHROPIC_API_KEY"], "the subscription pays, not a key")
        XCTAssertNil(env["CLAUDECODE"])
        XCTAssertEqual(env["USER"], "ada")
        XCTAssertEqual(LocalAgentEnvironment.shells(["SHELL": "/bin/bash"], user: "/bin/zsh"), ["/bin/bash", "/bin/zsh"])
        XCTAssertEqual(LocalAgentEnvironment.find(["claude"], path: env["PATH"]!) { $0 == "/Users/ada/.local/bin/claude" }, "/Users/ada/.local/bin/claude")
        XCTAssertNil(LocalAgentEnvironment.find(["claude"], path: "/usr/bin") { _ in false })
    }

    // MARK: Choices

    func testConnectingChoosingAndLeaving() {
        let d = UserDefaults(suiteName: "local-agents-test")!
        d.removePersistentDomain(forName: "local-agents-test")
        var p = LocalAgentPrefs.load(d)
        XCTAssertNil(p.defaultKind)
        p.connect("claude"); p.connect("codex")
        XCTAssertEqual(p.defaultKind?.id, "claude")
        p.setOn("claude", false)
        XCTAssertEqual(p.defaultKind?.id, "codex", "one that is off is never used")
        p.setOn("claude", true)
        p.seen["codex"] = LocalAgentStatus(.ready, plan: "Pro", models: [.init(id: "a", title: "A", efforts: ["low", "high"], defaultEffort: "low"), .init(id: "b", title: "B", efforts: ["low", "medium"], isDefault: true)])
        XCTAssertEqual(p.resolved("codex"), .init(model: "b", effort: "medium"))
        p.choices["codex"] = .init(model: "a", effort: "medium")
        XCTAssertEqual(p.resolved("codex"), .init(model: "a", effort: "low"), "a level the model lacks falls back")
        p.save(d)
        XCTAssertEqual(LocalAgentPrefs.load(d), p)
        p.disconnect("claude")
        XCTAssertEqual(p.preferred, "codex")
    }

    func testEveryAgentSaysHowToGetIt() {
        XCTAssertEqual(Set(LocalAgentKind.all.map(\.id)).count, LocalAgentKind.all.count)
        let known = Set(AgentProvider.all.map(\.id))
        for k in LocalAgentKind.all {
            XCTAssertTrue(known.contains(k.id), "\(k.id) has a logo")
            XCTAssertEqual(LocalAgentText.fix(k, .init(.missing))?.command, k.install)
            XCTAssertEqual(LocalAgentText.fix(k, .init(.signedOut))?.command, k.signIn)
            XCTAssertEqual(LocalAgentText.ownTools(k) == nil, k.id == "claude" || k.id == "codex")
        }
        let claude = LocalAgentKind.named("claude")!
        XCTAssertEqual(LocalAgentText.detail(claude, .init(.ready, plan: "Max")), "Your Claude plan, through Claude Code (Max)")
        XCTAssertEqual(LocalAgentText.detail(claude, .init(.ready, plan: "Gateway")), "Claude Code, signed in through a gateway")
        XCTAssertEqual(LocalAgentText.effort("xhigh"), "Extra high")
        XCTAssertEqual(LocalAgentText.model("GPT-6-Luna"), "GPT-6 Luna")
    }

    func testAccessIsRenewedInTime() throws {
        let d = JSONDecoder(); d.keyDecodingStrategy = .convertFromSnakeCase
        let a = try d.decode(LocalAgentAccess.self, from: Data(#"{"token":"t","agent":"a","name":"Claude for Sam","expires_at":"2026-12-29T12:00:00.000Z"}"#.utf8))
        XCTAssertFalse(a.isEnding(now: AgentRules.parseDate("2026-12-29T11:00:00Z")!))
        XCTAssertTrue(a.isEnding(now: AgentRules.parseDate("2026-12-29T11:45:00Z")!))
    }

    func testThePanelKeepsItsSizeInsideTheWindow() {
        let room = CGSize(width: 900, height: 700), start = CGSize(width: 420, height: 560)
        XCTAssertEqual(AgentPanelSize.dragged(from: start, by: CGSize(width: -80, height: 40), left: true, top: true, room: room), CGSize(width: 500, height: 520))
        XCTAssertEqual(AgentPanelSize.dragged(from: start, by: CGSize(width: -80, height: 40), left: true, top: false, room: room), CGSize(width: 500, height: 560))
        XCTAssertEqual(AgentPanelSize.dragged(from: start, by: CGSize(width: 900, height: 900), left: true, top: true, room: room), AgentPanelSize.least)
        XCTAssertEqual(AgentPanelSize.fitted(CGSize(width: 2000, height: 2000), in: room), room)
        XCTAssertEqual(AgentPanelSize.fitted(start, in: CGSize(width: 200, height: 200)), CGSize(width: 200, height: 200))
    }
}
