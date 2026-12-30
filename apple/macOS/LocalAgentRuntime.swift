import Darwin
import Foundation
import TangentKit

// Finding and running a coding agent on this Mac. What is said to it is in TangentKit
// (LocalAgentProtocol.swift). Ported in design from T3 Code, MIT License,
// Copyright (c) 2026 T3 Tools Inc. (Resources/LICENSE-t3code.txt).

/// One running program that reads and prints lines.
final class LocalAgentProcess: @unchecked Sendable {
    private let process = Process()
    private let input = Pipe(), output = Pipe(), errors = Pipe()
    /// Everything below is touched on this queue only.
    private let queue = DispatchQueue(label: "tangent.agent.process")
    private var buffer = LineBuffer()
    private var tail = Data()
    private var ended = false
    private var open = 2
    private var status: Int32?
    private let onLines: @Sendable ([String]) -> Void
    private let onExit: @Sendable (Int32, String) -> Void

    init(path: String, arguments: [String], environment: [String: String], directory: URL,
         onLines: @escaping @Sendable ([String]) -> Void, onExit: @escaping @Sendable (Int32, String) -> Void) {
        self.onLines = onLines
        self.onExit = onExit
        process.executableURL = URL(fileURLWithPath: path)
        process.arguments = arguments
        process.environment = environment
        process.currentDirectoryURL = directory
        process.standardInput = input
        process.standardOutput = output
        process.standardError = errors
    }

    func start() throws {
        // Writing to a program that has just ended must fail, not end Tangent.
        _ = fcntl(input.fileHandleForWriting.fileDescriptor, F_SETNOSIGPIPE, 1)
        output.fileHandleForReading.readabilityHandler = { [weak self] h in
            let data = h.availableData
            self?.queue.async { self?.read(data, from: h) }
        }
        errors.fileHandleForReading.readabilityHandler = { [weak self] h in
            let data = h.availableData
            self?.queue.async { self?.readError(data, from: h) }
        }
        process.terminationHandler = { [weak self] p in
            let code = p.terminationStatus
            self?.queue.async {
                self?.status = code
                self?.settle()
            }
            // A child of the program can hold its output open after it is gone.
            self?.queue.asyncAfter(deadline: .now() + 1) { self?.open = 0; self?.settle() }
        }
        try process.run()
    }

    private func read(_ data: Data, from h: FileHandle) {
        guard !data.isEmpty else { h.readabilityHandler = nil; open -= 1; settle(); return }
        let lines = buffer.add(data)
        if !lines.isEmpty { onLines(lines) }
    }

    private func readError(_ data: Data, from h: FileHandle) {
        guard !data.isEmpty else { h.readabilityHandler = nil; open -= 1; settle(); return }
        tail = Data((tail + data).suffix(2000))
    }

    /// Say it ended once, after its last line was read.
    private func settle() {
        guard let status, open <= 0, !ended else { return }
        ended = true
        output.fileHandleForReading.readabilityHandler = nil
        errors.fileHandleForReading.readabilityHandler = nil
        onExit(status, String(decoding: tail, as: UTF8.self))
    }

    func write(_ line: String) {
        queue.async { [input] in try? input.fileHandleForWriting.write(contentsOf: Data((line + "\n").utf8)) }
    }

    /// End it: close its input, then ask, then insist.
    func end() {
        queue.async { [input, process] in
            try? input.fileHandleForWriting.close()
            guard process.isRunning else { return }
            process.terminate()
        }
        queue.asyncAfter(deadline: .now() + 3) { [process] in
            if process.isRunning { kill(process.processIdentifier, SIGKILL) }
        }
    }
}

/// Where programs are, as the person's own shell sees it. Asked once, and again on "Check again".
actor LocalAgentFinder {
    static let shared = LocalAgentFinder()
    private var known: Task<[String: String], Never>?

    func environment(fresh: Bool = false) async -> [String: String] {
        if fresh { known = nil }
        if let known { return await known.value }
        let task = Task.detached { () -> [String: String] in
            let mine = ProcessInfo.processInfo.environment
            let home = FileManager.default.homeDirectoryForCurrentUser.path
            let user = getpwuid(getuid()).flatMap { $0.pointee.pw_shell.map { String(cString: $0) } }
            var shell: [String: String] = [:]
            for s in LocalAgentEnvironment.shells(mine, user: user) {
                shell = LocalAgentEnvironment.parse(await Self.output(of: s, LocalAgentEnvironment.captureArguments(), within: 6))
                if shell["PATH"] != nil { break }
            }
            return LocalAgentEnvironment.make(inherited: mine, shell: shell, home: home)
        }
        known = task
        return await task.value
    }

    func locate(_ kind: LocalAgentKind) async -> (path: String, environment: [String: String])? {
        let env = await environment()
        guard let path = LocalAgentEnvironment.find(kind.commands, path: env["PATH"] ?? "", isExecutable: Self.isProgram) else { return nil }
        return (path, env.merging(LocalAgentDrivers.environment(kind)) { $1 })
    }

    private static func isProgram(_ path: String) -> Bool {
        var dir: ObjCBool = false
        return FileManager.default.fileExists(atPath: path, isDirectory: &dir) && !dir.boolValue && FileManager.default.isExecutableFile(atPath: path)
    }

    /// What a short command prints. A slow shell profile is given up on after `within` seconds.
    private static func output(of path: String, _ arguments: [String], within seconds: Double) async -> String {
        final class Kept: @unchecked Sendable {
            let lock = NSLock()
            var text = "", done = false
        }
        let kept = Kept()
        return await withCheckedContinuation { (go: CheckedContinuation<String, Never>) in
            let finish: @Sendable () -> Void = {
                kept.lock.lock()
                let first = !kept.done
                kept.done = true
                let text = kept.text
                kept.lock.unlock()
                if first { go.resume(returning: text) }
            }
            let p = LocalAgentProcess(path: path, arguments: arguments, environment: ProcessInfo.processInfo.environment, directory: FileManager.default.homeDirectoryForCurrentUser,
                                      onLines: { lines in
                                          kept.lock.lock()
                                          kept.text += lines.joined(separator: "\n") + "\n"
                                          kept.lock.unlock()
                                      }, onExit: { _, _ in finish() })
            do { try p.start() } catch { finish(); return }
            DispatchQueue.global().asyncAfter(deadline: .now() + seconds) { finish(); p.end() }
        }
    }
}

/// A program and what was agreed with it. Lives on the main actor, where the chat is.
@MainActor
final class LocalAgentRun {
    private var driver: any LocalAgentDriver
    private var process: LocalAgentProcess?
    private let onEvent: (LocalAgentEvent) -> Void
    private let onEnd: (String) -> Void
    private(set) var alive = false

    init(_ kind: LocalAgentKind, _ setup: LocalAgentSetup, path: String, environment: [String: String],
         onEvent: @escaping (LocalAgentEvent) -> Void, onEnd: @escaping (String) -> Void) throws {
        driver = LocalAgentDrivers.make(kind, setup)
        self.onEvent = onEvent
        self.onEnd = onEnd
        var env = environment
        // ACP takes the token over standard input, so only the others find it in their environment.
        if kind.wire != .acp, let token = setup.token { env[LocalAgentSetup.tokenVariable] = token }
        let p = LocalAgentProcess(path: path, arguments: LocalAgentDrivers.arguments(kind, setup), environment: env, directory: URL(fileURLWithPath: setup.directory),
                                  onLines: { [weak self] lines in DispatchQueue.main.async { MainActor.assumeIsolated { self?.take(lines) } } },
                                  onExit: { [weak self] _, text in DispatchQueue.main.async { MainActor.assumeIsolated { self?.ended(text) } } })
        process = p
        try p.start()
        alive = true
        act(driver.open())
    }

    private func take(_ lines: [String]) {
        for line in lines where alive { act(driver.receive(line)) }
    }

    private func ended(_ text: String) {
        guard alive else { return }
        alive = false
        onEnd(text)
    }

    private func act(_ actions: [LocalAgentAction]) {
        for a in actions {
            switch a {
            case .write(let line): process?.write(line)
            case .event(let e): onEvent(e)
            }
        }
    }

    func send(_ prompt: LocalAgentPrompt) { act(driver.send(prompt)) }
    func stop() { act(driver.stop()) }

    func end() {
        alive = false
        process?.end()
        process = nil
    }
}

/// Looks at one agent: is it there, signed in, and what does it offer?
@MainActor
enum LocalAgentProbe {
    static func look(at kind: LocalAgentKind) async -> LocalAgentStatus {
        guard let found = await LocalAgentFinder.shared.locate(kind) else { return LocalAgentStatus(.missing) }
        guard let folder = LocalAgentFolder.work(kind.id) else { return LocalAgentStatus(.broken("Tangent couldn't make a folder for it")) }
        var run: LocalAgentRun?
        var waiting: CheckedContinuation<LocalAgentStatus, Never>?
        func answer(_ s: LocalAgentStatus) {
            waiting?.resume(returning: s)
            waiting = nil
        }
        let status = await withCheckedContinuation { (go: CheckedContinuation<LocalAgentStatus, Never>) in
            waiting = go
            do {
                run = try LocalAgentRun(kind, LocalAgentSetup(directory: folder.path), path: found.path, environment: found.environment, onEvent: { event in
                    if case .status(let s) = event { answer(s) }
                }, onEnd: { _ in answer(LocalAgentStatus(.broken("\(kind.program) is too old to work with Tangent"))) })
            } catch {
                answer(LocalAgentStatus(.broken("\(kind.program) didn't start")))
            }
            Task { @MainActor in
                try? await Task.sleep(for: .seconds(kind.wire == .acp ? 45 : 20))
                answer(LocalAgentStatus(.broken("\(kind.program) didn't answer")))
            }
        }
        run?.end()
        return status
    }
}

/// Tangent's private folders for agents: where they work (empty), and the chats.
enum LocalAgentFolder {
    private static func make(_ path: String) -> URL? {
        let url = URL.applicationSupportDirectory.appending(path: "Tangent/Agent/\(path)", directoryHint: .isDirectory)
        let made: ()? = try? FileManager.default.createDirectory(at: url, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        return made == nil ? nil : url
    }
    static func work(_ kind: String) -> URL? { make("Work/\(kind)") }
    static func chats(_ account: String) -> URL? { make("Chats/\(account)") }
}
