import Foundation
#if canImport(Security)
import Security
#endif

// MARK: - The workspace row (TEAM-02, TEAM-03, TEAM-06)

/// The workspace's own settings, one synced row (`server/src/workspace.rs`). Read-only over
/// sync: admins change it through `/api/workspace`.
public struct WorkspaceInfo: Record {
    public static let entity = "workspace"
    public let id: String
    public var name: String
    public var urlKey: String
    public var logoUrl: String?
    /// 1-12; quarters, halves and years of fuzzy dates count from it.
    public var fiscalYearStartMonth: Int
    /// Set while the workspace is scheduled for deletion.
    public var deletionDueAt: Date?
    public var deletionRequestedBy: String?
    /// The branch format admins chose (GIT-08, `BranchFormat`); nil uses the default.
    public var gitBranchFormat: String?

    public init?(row: Row) {
        guard let id = row["id"]?.string, let name = row["name"]?.string else { return nil }
        self.id = id
        self.name = name
        self.urlKey = row["url_key"]?.string ?? ""
        self.logoUrl = row["logo_url"]?.string
        self.fiscalYearStartMonth = row["fiscal_year_start_month"]?.int ?? 1
        self.deletionDueAt = Dates.parse(row["deletion_due_at"]?.string)
        self.deletionRequestedBy = row["deletion_requested_by"]?.string
        self.gitBranchFormat = row["git_branch_format"]?.string.flatMap { $0.isEmpty ? nil : $0 }
    }

    /// One letter for the logo square when there is no logo.
    public var initials: String { String(name.trimmingCharacters(in: .whitespaces).prefix(1)).uppercased() }
}

public enum WorkspaceRules {
    /// 3-40 lower-case letters, digits and single dashes, not at either end (the server's rule).
    public static func validURLKey(_ k: String) -> Bool {
        (3...40).contains(k.count)
            && k.allSatisfy { ($0.isASCII && ($0.isLowercase || $0.isNumber)) || $0 == "-" }
            && !k.hasPrefix("-") && !k.hasSuffix("-") && !k.contains("--")
    }

    /// Domains typed into the approved-domains field: commas, spaces and new lines separate;
    /// a leading `@` is dropped; anything that is not a domain is left out.
    public static func domains(in text: String) -> [String] {
        var out: [String] = []
        for raw in text.split(whereSeparator: { ",; \n\t".contains($0) }) {
            var d = raw.lowercased()
            if d.hasPrefix("@") { d.removeFirst() }
            let ok = d.contains(".") && !d.hasPrefix(".") && !d.hasSuffix(".") && !d.contains("..")
                && d.allSatisfy { ($0.isASCII && ($0.isLetter || $0.isNumber)) || $0 == "-" || $0 == "." }
            if ok, !out.contains(d) { out.append(d) }
        }
        return out
    }

    public static let monthNames = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"]
}

/// `GET /api/workspace`: the row, what I may do, and (admins) how people join.
public struct WorkspaceAdmin: Decodable, Sendable, Equatable {
    public var role: String
    public var editable: Bool
    public var mayDelete: Bool
    public var email: Bool
    public var approvedDomains: [String]
    public var inviteLink: String?
    public var chatWebhook: Bool
    public var deletionCodeSent: Bool

    enum CodingKeys: String, CodingKey {
        case role, editable, email
        case mayDelete = "may_delete", approvedDomains = "approved_domains", inviteLink = "invite_link"
        case chatWebhook = "chat_webhook", deletionCodeSent = "deletion_code_sent"
    }

    public init(from d: Decoder) throws {
        let c = try d.container(keyedBy: CodingKeys.self)
        role = try c.decodeIfPresent(String.self, forKey: .role) ?? ""
        editable = try c.decodeIfPresent(Bool.self, forKey: .editable) ?? false
        mayDelete = try c.decodeIfPresent(Bool.self, forKey: .mayDelete) ?? false
        email = try c.decodeIfPresent(Bool.self, forKey: .email) ?? false
        approvedDomains = try c.decodeIfPresent([String].self, forKey: .approvedDomains) ?? []
        inviteLink = try c.decodeIfPresent(String.self, forKey: .inviteLink)
        chatWebhook = try c.decodeIfPresent(Bool.self, forKey: .chatWebhook) ?? false
        deletionCodeSent = try c.decodeIfPresent(Bool.self, forKey: .deletionCodeSent) ?? false
    }
}

/// One announcement as the server lists it.
public struct Announcement: Decodable, Sendable, Identifiable, Equatable {
    public var id: String
    public var title: String
    public var body: String
    public var teamIds: [String]
    public var recipients: Int
    public var emailed: Int?
    public var chat: String?
    public var createdAt: String?
    enum CodingKeys: String, CodingKey { case id, title, body, recipients, emailed, chat, teamIds = "team_ids", createdAt = "created_at" }
}

/// The workspace endpoints (`server/src/workspace.rs`).
public enum WorkspaceAPI {
    static func call(_ c: ServerConfig, _ path: String, _ method: String, _ body: [String: Any]? = nil, session: URLSession) async throws -> Data {
        let data = try body.map { try JSONSerialization.data(withJSONObject: $0) }
        return try await Membership.send(c.url, path, method: method, body: data, token: c.token, session: session)
    }

    public static func fetch(_ c: ServerConfig, session: URLSession = .shared) async throws -> WorkspaceAdmin {
        try JSONDecoder().decode(WorkspaceAdmin.self, from: try await call(c, "/api/workspace", "GET", session: session))
    }

    /// Change settings: `name`, `logo_url` (an uploaded file or null), `url_key`, `fiscal_year_start_month`,
    /// `git_branch_format` (null for the default).
    public static func update(_ c: ServerConfig, _ fields: [String: Any], session: URLSession = .shared) async throws {
        _ = try await call(c, "/api/workspace", "PATCH", fields, session: session)
    }

    /// `update` with the JSON object already encoded (sendable across tasks).
    public static func update(_ c: ServerConfig, json: Data, session: URLSession = .shared) async throws {
        _ = try await Membership.send(c.url, "/api/workspace", method: "PATCH", body: json, token: c.token, session: session)
    }

    public static func setDomains(_ c: ServerConfig, _ domains: [String], session: URLSession = .shared) async throws -> [String] {
        struct R: Decodable { var approved_domains: [String] }
        return try JSONDecoder().decode(R.self, from: try await call(c, "/api/workspace/domains", "PUT", ["domains": domains], session: session)).approved_domains
    }

    /// A new invite link; the old one stops working.
    public static func resetInviteLink(_ c: ServerConfig, session: URLSession = .shared) async throws -> String {
        struct R: Decodable { var invite_link: String }
        return try JSONDecoder().decode(R.self, from: try await call(c, "/api/workspace/invite-link", "POST", session: session)).invite_link
    }

    public static func disableInviteLink(_ c: ServerConfig, session: URLSession = .shared) async throws {
        _ = try await call(c, "/api/workspace/invite-link", "DELETE", session: session)
    }

    public static func setChatWebhook(_ c: ServerConfig, url: String?, session: URLSession = .shared) async throws {
        _ = try await call(c, "/api/workspace/chat-webhook", "PUT", ["url": url ?? NSNull()], session: session)
    }

    public struct Sent: Decodable, Sendable { public var recipients: Int; public var emailed: Int; public var chat: String }

    /// To everyone, or to the members of `teamIds`.
    public static func announce(_ c: ServerConfig, title: String, body: String, teamIds: [String], session: URLSession = .shared) async throws -> Sent {
        try JSONDecoder().decode(Sent.self, from: try await call(c, "/api/workspace/announcements", "POST", ["title": title, "body": body, "team_ids": teamIds], session: session))
    }

    public static func announcements(_ c: ServerConfig, session: URLSession = .shared) async throws -> [Announcement] {
        struct R: Decodable { var announcements: [Announcement] }
        return try JSONDecoder().decode(R.self, from: try await call(c, "/api/workspace/announcements", "GET", session: session)).announcements
    }

    /// Owners: email me the code that confirms deleting.
    public static func requestDeletion(_ c: ServerConfig, session: URLSession = .shared) async throws {
        _ = try await call(c, "/api/workspace/deletion", "POST", session: session)
    }

    public static func confirmDeletion(_ c: ServerConfig, code: String, session: URLSession = .shared) async throws {
        _ = try await call(c, "/api/workspace/deletion/confirm", "POST", ["code": code], session: session)
    }

    /// Admins: cancel a scheduled deletion.
    public static func cancelDeletion(_ c: ServerConfig, session: URLSession = .shared) async throws {
        _ = try await call(c, "/api/workspace/deletion", "DELETE", session: session)
    }

    /// Leave the workspace yourself (PREF-18). Your session ends; an admin brings you back.
    public static func leave(_ c: ServerConfig, session: URLSession = .shared) async throws {
        _ = try await call(c, "/api/me/leave", "POST", session: session)
    }
}

// MARK: - Several server accounts (TEAM-07, SEC-06)

/// Where tokens live. The app uses the Keychain; tests and automation use memory.
public protocol TokenVault: AnyObject, Sendable {
    func token(for account: String) -> String?
    /// Throws when the token could not be stored (a locked or denied Keychain): the caller
    /// must not assume it will be there after a relaunch.
    func setToken(_ token: String, for account: String) throws
    func removeToken(for account: String)
}

/// A token the vault could not store.
public struct TokenVaultError: Error, Equatable, Sendable, LocalizedError {
    /// The Security framework status (`errSec…`), or 0 when there is none.
    public var status: Int32
    public init(status: Int32) { self.status = status }
    public var errorDescription: String? {
        "The Keychain didn't save the sign-in (error \(status)). You'll have to sign in again after Tangent quits."
    }
}

public final class MemoryVault: TokenVault, @unchecked Sendable {
    private var tokens: [String: String] = [:]
    private let lock = NSLock()
    public init() {}
    public func token(for account: String) -> String? { lock.withLock { tokens[account] } }
    public func setToken(_ token: String, for account: String) throws { lock.withLock { tokens[account] = token } }
    public func removeToken(for account: String) { _ = lock.withLock { tokens.removeValue(forKey: account) } }
}

#if canImport(Security)
/// Tokens as generic passwords in the login Keychain, one per account, under one service.
public final class KeychainVault: TokenVault, @unchecked Sendable {
    public let service: String
    public init(service: String = "org.tangent.accounts") { self.service = service }

    private func query(_ account: String) -> [String: Any] {
        [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service, kSecAttrAccount as String: account]
    }

    public func token(for account: String) -> String? {
        var q = query(account)
        q[kSecReturnData as String] = true
        q[kSecMatchLimit as String] = kSecMatchLimitOne
        var out: AnyObject?
        guard SecItemCopyMatching(q as CFDictionary, &out) == errSecSuccess, let data = out as? Data else { return nil }
        return String(data: data, encoding: .utf8)
    }

    public func setToken(_ token: String, for account: String) throws {
        let data = Data(token.utf8)
        let update = SecItemUpdate(query(account) as CFDictionary, [kSecValueData as String: data] as CFDictionary)
        if update == errSecSuccess { return }
        guard update == errSecItemNotFound else { throw TokenVaultError(status: update) }
        var q = query(account)
        q[kSecValueData as String] = data
        q[kSecAttrLabel as String] = "Tangent server token"
        let added = SecItemAdd(q as CFDictionary, nil)
        guard added == errSecSuccess else { throw TokenVaultError(status: added) }
    }

    public func removeToken(for account: String) {
        SecItemDelete(query(account) as CFDictionary)
    }
}
#endif

/// One signed-in account on one server. The token is never stored here: it lives in the vault
/// under `id`.
public struct ServerAccount: Codable, Identifiable, Equatable, Sendable {
    public var id: String
    public var url: URL
    public var userId: String?
    public var userName: String?
    public var email: String?
    public var workspaceName: String?
    public var logoUrl: String?
    public var lastUsed: Date

    public func token(in vault: TokenVault) -> String? { vault.token(for: id) }

    /// The name shown in the switcher: the workspace's, else the server's host.
    public var title: String { workspaceName ?? url.host.map { h in url.port.map { "\(h):\($0)" } ?? h } ?? url.absoluteString }
}

/// The accounts this device is signed in to, and which one is open. Their list (without
/// tokens) is kept in the defaults; tokens in the vault. Switching gives back the stored token,
/// so nobody signs in again.
public struct AccountBook {
    public static let key = "tangent.accounts"
    static let legacyKey = "tangent.server"

    public private(set) var accounts: [ServerAccount] = []
    public private(set) var activeId: String?
    /// Why the last sign-in couldn't be kept for the next launch (the vault refused it).
    public private(set) var lastError: TokenVaultError?
    let defaults: UserDefaults
    let vault: TokenVault
    /// Tokens the vault refused, kept for this launch only so the account still works now.
    private var unsaved: [String: String] = [:]

    struct Saved: Codable { var accounts: [ServerAccount]; var active: String? }

    public init(defaults: UserDefaults = .standard, vault: TokenVault) {
        self.defaults = defaults
        self.vault = vault
        if let data = defaults.data(forKey: Self.key), let saved = try? JSONDecoder().decode(Saved.self, from: data) {
            // An account whose token is gone (a refused or cleared Keychain item) stays listed
            // as "sign in again" instead of disappearing (SEC-06).
            accounts = saved.accounts
            let signedIn = accounts.filter { vault.token(for: $0.id) != nil }
            if let id = saved.active, signedIn.contains(where: { $0.id == id }) {
                activeId = id
            } else {
                activeId = signedIn.max(by: { $0.lastUsed < $1.lastUsed })?.id ?? saved.active.flatMap { id in accounts.contains { $0.id == id } ? id : nil } ?? accounts.first?.id
            }
        }
        // The one server an older version remembered, token and all, in the defaults.
        if let data = defaults.data(forKey: Self.legacyKey), let old = try? JSONDecoder().decode(ServerConfig.self, from: data) {
            if accounts.isEmpty { _ = add(old) }
            defaults.removeObject(forKey: Self.legacyKey)
        }
    }

    public var active: ServerAccount? { activeId.flatMap { id in accounts.first { $0.id == id } } }

    public var activeConfig: ServerConfig? { active.flatMap(config(for:)) }

    public func config(for account: ServerAccount) -> ServerConfig? {
        token(account.id).map { ServerConfig(url: account.url, token: $0) }
    }

    private func token(_ id: String) -> String? { vault.token(for: id) ?? unsaved[id] }

    /// The account has no token on this device: it is listed, but opening it needs a sign-in.
    public func needsSignIn(_ id: String) -> Bool { token(id) == nil }

    /// Add (or find) the account for this server and token, and make it the open one. Signing
    /// in again to an account that lost its token reuses it. When the vault refuses the token,
    /// the account works for this launch and `lastError` says why it won't survive a relaunch.
    @discardableResult
    public mutating func add(_ config: ServerConfig) -> String {
        lastError = nil
        if let same = accounts.first(where: { $0.url == config.url && token($0.id) == config.token }) {
            activeId = same.id
            touch(same.id)
            return same.id
        }
        let id = accounts.first(where: { $0.url == config.url && needsSignIn($0.id) })?.id ?? "acct-" + UUID().uuidString.lowercased()
        store(config.token, for: id)
        if !accounts.contains(where: { $0.id == id }) { accounts.append(ServerAccount(id: id, url: config.url, lastUsed: Date())) }
        activeId = id
        touch(id)
        return id
    }

    private mutating func store(_ token: String, for id: String) {
        do {
            try vault.setToken(token, for: id)
            unsaved[id] = nil
        } catch {
            unsaved[id] = token
            lastError = error as? TokenVaultError ?? TokenVaultError(status: 0)
        }
    }

    /// Who the account is and which workspace it opens, once the server said. The same person
    /// signed in twice on one server is one account: the newer token wins.
    public mutating func identify(_ id: String, userId: String?, name: String?, email: String?, workspace: String?, logoUrl: String?) {
        guard let i = accounts.firstIndex(where: { $0.id == id }) else { return }
        accounts[i].userId = userId ?? accounts[i].userId
        accounts[i].userName = name ?? accounts[i].userName
        accounts[i].email = email ?? accounts[i].email
        accounts[i].workspaceName = workspace ?? accounts[i].workspaceName
        accounts[i].logoUrl = logoUrl
        if let userId, let dup = accounts.firstIndex(where: { $0.id != id && $0.url == accounts[i].url && $0.userId == userId }) {
            let old = accounts[dup].id
            vault.removeToken(for: old)
            unsaved[old] = nil
            accounts.remove(at: dup)
            if activeId == old { activeId = id }
        }
        save()
    }

    /// Open another account: its config, or nil if it is gone.
    public mutating func activate(_ id: String) -> ServerConfig? {
        guard let account = accounts.first(where: { $0.id == id }), let c = config(for: account) else { return nil }
        activeId = id
        touch(id)
        return c
    }

    /// Sign out of one account: forget it and its token. Returns the account to open next.
    @discardableResult
    public mutating func remove(_ id: String) -> ServerConfig? {
        vault.removeToken(for: id)
        unsaved[id] = nil
        accounts.removeAll { $0.id == id }
        if activeId == id {
            activeId = accounts.filter { !needsSignIn($0.id) }.max(by: { $0.lastUsed < $1.lastUsed })?.id ?? accounts.max(by: { $0.lastUsed < $1.lastUsed })?.id
        }
        save()
        return activeConfig
    }

    /// Forget every account of these servers and its token, without opening another.
    public mutating func forget(servers: Set<URL>) {
        for account in accounts where servers.contains(account.url) { remove(account.id) }
    }

    private mutating func touch(_ id: String) {
        if let i = accounts.firstIndex(where: { $0.id == id }) { accounts[i].lastUsed = Date() }
        save()
    }

    private func save() {
        defaults.set(try? JSONEncoder().encode(Saved(accounts: accounts, active: activeId)), forKey: Self.key)
    }

    /// One row of the workspace switcher.
    public struct Row: Identifiable, Equatable, Sendable {
        public var id: String
        public var title: String
        public var subtitle: String
        public var active: Bool
        public var logoUrl: String?
        /// The token is gone: choosing the row opens the sign-in screen for its server.
        public var needsSignIn: Bool = false
    }

    /// Accounts in the order they were added, the open one marked.
    public var switcherRows: [Row] {
        accounts.map { a in
            let lost = needsSignIn(a.id)
            return Row(id: a.id, title: a.title, subtitle: lost ? "Sign in again · \(a.email ?? a.url.absoluteString)" : a.email ?? a.url.absoluteString,
                       active: a.id == activeId, logoUrl: a.logoUrl, needsSignIn: lost)
        }
    }
}
