import Foundation

// Connecting GitHub with the sign-in this Mac already has. T3 Code does the same
// (`packages/source-control-github/src/server/GitHubCredentials.ts` and `gitHubAuthStatus.ts`,
// MIT License, Copyright (c) 2026 T3 Tools Inc.): ask the GitHub CLI which accounts it holds and
// for the chosen one's token. The token goes to my Tangent server once, which seals it.

/// A GitHub account the GitHub CLI is signed in to on this Mac.
public struct GitHubCLIAccount: Equatable, Sendable, Identifiable {
    public var login: String
    public var active: Bool
    public var id: String { login }

    public init(login: String, active: Bool) { self.login = login; self.active = active }

    /// The usable github.com accounts in `gh auth status --json hosts`, the active one first.
    public static func parse(status data: Data) -> [GitHubCLIAccount]? {
        struct Status: Decodable {
            struct Account: Decodable { var state: String?; var active: Bool?; var login: String? }
            var hosts: [String: [Account]]
        }
        guard let s = try? JSONDecoder().decode(Status.self, from: data) else { return nil }
        let usable = (s.hosts["github.com"] ?? []).filter { $0.state == "success" }.compactMap { a in
            a.login.flatMap { isLogin($0) ? GitHubCLIAccount(login: $0, active: a.active ?? false) : nil }
        }
        return usable.filter(\.active) + usable.filter { !$0.active }
    }

    /// Letters, digits, dashes and underscores, at most 39: never a token, which is longer.
    static func isLogin(_ s: String) -> Bool {
        (1...39).contains(s.count) && s.allSatisfy { $0.isASCII && ($0.isLetter || $0.isNumber || $0 == "-" || $0 == "_") } && s.first != "-"
    }
}

/// The GitHub CLI (`gh`) on this Mac. Nothing it prints is logged or written to disk.
public enum GitHubCLI {
    #if os(macOS)
    private static var folders: [String] { ["/opt/homebrew/bin", "/usr/local/bin", NSHomeDirectory() + "/.local/bin", "/run/current-system/sw/bin", "/opt/local/bin", "/usr/bin"] }
    private static var binary: String? { folders.map { $0 + "/gh" }.first(where: FileManager.default.isExecutableFile) }

    /// The accounts it holds for github.com; empty without `gh` or a sign-in.
    public static func accounts() async -> [GitHubCLIAccount] {
        guard let out = await run(["auth", "status", "--hostname", "github.com", "--json", "hosts"]) else { return [] }
        if let found = GitHubCLIAccount.parse(status: out.text) { return found }
        // Older versions have no JSON: the login in its settings, which needs no request.
        guard let config = await run(["config", "get", "user", "--host", "github.com"]), config.ok else { return [] }
        let login = String(decoding: config.text, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
        return GitHubCLIAccount.isLogin(login) ? [GitHubCLIAccount(login: login, active: true)] : []
    }

    /// The token of one of its accounts.
    public static func token(for account: GitHubCLIAccount) async -> String? {
        func read(_ args: [String]) async -> String? {
            guard let out = await run(args), out.ok else { return nil }
            let t = String(decoding: out.text, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
            return t.isEmpty ? nil : t
        }
        // Asking for the active account by name can stall on a locked keyring.
        if account.active { return await read(["auth", "token", "--hostname", "github.com"]) }
        return await read(["auth", "token", "--hostname", "github.com", "--user", account.login])
    }

    private struct Output: Sendable { var ok: Bool; var text: Data }

    private static func run(_ arguments: [String]) async -> Output? {
        guard let binary else { return nil }
        return await Task.detached(priority: .userInitiated) { () -> Output? in
            let p = Process(), pipe = Pipe()
            p.executableURL = URL(fileURLWithPath: binary)
            p.arguments = arguments
            var env = ["HOME": NSHomeDirectory(), "PATH": folders.joined(separator: ":") + ":/bin", "LANG": "en_US.UTF-8", "GH_PROMPT_DISABLED": "1", "GH_NO_UPDATE_NOTIFIER": "1"]
            for k in ["GH_CONFIG_DIR", "XDG_CONFIG_HOME", "USER", "TMPDIR"] { env[k] = ProcessInfo.processInfo.environment[k] }
            p.environment = env  // No GH_DEBUG: it would print the token.
            p.standardInput = FileHandle.nullDevice
            p.standardOutput = pipe
            p.standardError = FileHandle.nullDevice
            guard (try? p.run()) != nil else { return nil }
            let stop = DispatchWorkItem { if p.isRunning { p.terminate() } }
            DispatchQueue.global().asyncAfter(deadline: .now() + 10, execute: stop)
            let text = pipe.fileHandleForReading.readDataToEndOfFile()
            p.waitUntilExit()
            stop.cancel()
            return Output(ok: p.terminationStatus == 0, text: text)
        }.value
    }
    #endif
}

/// Where my GitHub connection stands, and what the app says and offers for it.
public struct GitHubConnectionState: Equatable, Sendable {
    public enum Phase: Equatable, Sendable {
        /// Nothing loaded yet: the card shows its resting text, never a spinner.
        case unknown
        case notConnected
        case connected(login: String)
        /// GitHub refused the saved sign-in, or this server never kept one.
        case reconnect(login: String)
        /// The server is too old to take a sign-in, and has no browser sign-in either.
        case serverTooOld
    }

    public var phase: Phase
    /// The browser way: a person's sign-in through the workspace's GitHub App.
    public var browser: Bool
    public var takesToken: Bool

    public init(identities: AccountAPI.Identities?, admin: Bool) {
        guard let identities else { (phase, browser, takesToken) = (.unknown, false, true); return }
        let provider = identities.providers?.first { $0.provider == "github" }
        takesToken = provider?.token == true
        browser = provider?.available == true || (takesToken && admin)
        if let me = identities.identities.first(where: { $0.provider == "github" }) {
            phase = me.status == "reconnect" && takesToken ? .reconnect(login: me.login) : .connected(login: me.login)
        } else {
            phase = takesToken || browser ? .notConnected : .serverTooOld
        }
    }

    public static let serverTooOldText = "Your Tangent server is too old to connect GitHub. Ask whoever runs it to update it, then come back here."

    /// A token leaves this device only over an encrypted connection: https, this Mac itself (an SSH
    /// tunnel ends here) or a Tailscale address.
    public static func maySendSecret(to url: URL) -> Bool {
        if url.scheme?.lowercased() == "https" { return true }
        guard let host = url.host?.lowercased() else { return false }
        if ["localhost", "127.0.0.1", "::1"].contains(host) || host.hasSuffix(".ts.net") { return true }
        let p = host.split(separator: ".").compactMap { Int($0) }
        return p.count == 4 && p[0] == 100 && (64...127).contains(p[1])
    }

    public static let plainHTTPText = "This server’s address isn’t encrypted, so Tangent won’t send your GitHub sign-in to it. Use an https address or a tunnel."
}

extension AccountAPI {
    public struct GitHubConnected: Decodable, Equatable, Sendable {
        public var identities: [Identity]
        public var login: String
    }

    /// Hands my GitHub sign-in to my server, which checks and seals it. `cli`: it came from `gh`.
    public static func connectGitHub(_ c: ServerConfig, token: String, cli: Bool, session: URLSession = .shared) async throws -> GitHubConnected {
        guard GitHubConnectionState.maySendSecret(to: c.url) else { throw Membership.Failure(status: 0, message: GitHubConnectionState.plainHTTPText) }
        do {
            return try JSONDecoder().decode(GitHubConnected.self, from: try await Membership.send(c.url, "/api/account/identities/github/token", method: "POST",
                                                                                                 body: try body(["token": token, "via": cli ? "gh" : "token"]), token: c.token, session: session))
        } catch let f as Membership.Failure where f.serverTooOld {
            throw Membership.Failure(status: f.status, message: GitHubConnectionState.serverTooOldText)
        }
    }
}
