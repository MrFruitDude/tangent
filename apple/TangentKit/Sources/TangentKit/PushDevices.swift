import Foundation

/// This phone's push registrations (INBOX-18), so a phone gets alerts only for the account
/// signed in on it (server/src/notify_delivery.rs):
///
/// - **Signing out or switching accounts** removes this phone's registration for that session
///   (`DELETE /api/push/devices/<token>`). The removal is remembered before it is tried, so when
///   the network is down it is tried again on the next launch, before anything is registered.
/// - **Registering** first retries those removals. While one for the same server is still
///   waiting, nothing is registered there.
/// - **The device check**: a registration that would take the phone from another account still
///   signed in is pending until the phone proves it holds the token. The server sends a silent
///   push with a one-time code; `answerCheck` echoes it (`POST …/verify`).
///
/// The session tokens of waiting removals are kept in the vault (the Keychain in the apps), the
/// rest in `defaults`.
@MainActor
public final class PushDevices {
    /// A removal still to do: this phone's registration with `server`, made by the session whose
    /// token is in the vault under `id`.
    public struct Removal: Codable, Equatable, Sendable {
        public var id: String
        public var server: URL
        public var device: String
    }

    /// What a registration came to.
    public enum Registration: Equatable, Sendable {
        /// The phone gets this account's alerts.
        case active
        /// Waiting for the device check (the silent push and its answer).
        case pendingVerification
        /// Not tried: removing an earlier registration with this server is still waiting.
        case deferred
        /// The server refused it, with its reason (another account still holds the phone and
        /// the server has no push service to check it).
        case refused(String)
    }

    /// One HTTP exchange: the body and status, or a thrown error when the server can't be reached.
    public typealias Transport = @Sendable (URLRequest) async throws -> (Data, Int)

    public nonisolated static let urlSession: Transport = { req in
        let (data, response) = try await URLSession.shared.data(for: req)
        return (data, (response as? HTTPURLResponse)?.statusCode ?? 0)
    }

    /// The key of the silent push's code (the server's `tangent_device_check`).
    public nonisolated static let checkKey = "tangent_device_check"

    private let defaults: UserDefaults
    private let vault: TokenVault
    private let transport: Transport
    private static let removalsKey = "push.pendingRemovals"
    private static let deviceKey = "push.deviceToken"

    public init(defaults: UserDefaults = .standard, vault: TokenVault, transport: @escaping Transport = PushDevices.urlSession) {
        self.defaults = defaults
        self.vault = vault
        self.transport = transport
    }

    /// The APNs token Apple last gave this phone (hex), once it registered.
    public private(set) var deviceToken: String? {
        get { defaults.string(forKey: Self.deviceKey) }
        set { defaults.set(newValue, forKey: Self.deviceKey) }
    }

    /// Removals still to do, oldest first.
    public private(set) var pendingRemovals: [Removal] {
        get { defaults.data(forKey: Self.removalsKey).flatMap { try? JSONDecoder().decode([Removal].self, from: $0) } ?? [] }
        set { defaults.set(try? JSONEncoder().encode(newValue), forKey: Self.removalsKey) }
    }

    /// Before signing out of `config` or switching away from it: remember to remove this phone's
    /// registration there. Synchronous, so it is saved before the account is forgotten; then
    /// call `retryRemovals`. Nothing to do when this phone never registered.
    public func noteSigningOut(of config: ServerConfig) {
        guard let device = deviceToken else { return }
        let removals = pendingRemovals
        if removals.contains(where: { $0.server == config.url && $0.device == device && vault.token(for: $0.id) == config.token }) { return }
        let id = UUID().uuidString
        // A removal whose token could not be kept can't be retried: try it once, now.
        guard (try? vault.setToken(config.token, for: "push-removal-\(id)")) != nil else {
            let once = Removal(id: id, server: config.url, device: device)
            Task { _ = await self.remove(once, token: config.token) }
            return
        }
        pendingRemovals = removals + [Removal(id: id, server: config.url, device: device)]
    }

    /// `noteSigningOut`, then try the removals.
    public func signingOut(of config: ServerConfig) async {
        noteSigningOut(of: config)
        await retryRemovals()
    }

    /// Try each waiting removal. One is done when the server answers 2xx, 404 (nothing of this
    /// session's there) or 401 (that session already ended, and its registration with it). It
    /// stays when the server can't be reached or answers anything else. Returns what still waits.
    @discardableResult
    public func retryRemovals() async -> [Removal] {
        for removal in pendingRemovals {
            guard let token = vault.token(for: "push-removal-\(removal.id)") else {
                forget(removal)
                continue
            }
            if await remove(removal, token: token) { forget(removal) }
        }
        return pendingRemovals
    }

    private func remove(_ removal: Removal, token: String) async -> Bool {
        let req = Self.request(ServerConfig(url: removal.server, token: token), path: "/api/push/devices/\(removal.device)", method: "DELETE")
        guard let req, let (_, status) = try? await transport(req) else { return false }
        return (200..<300).contains(status) || status == 404 || status == 401
    }

    private func forget(_ removal: Removal) {
        vault.removeToken(for: "push-removal-\(removal.id)")
        pendingRemovals = pendingRemovals.filter { $0.id != removal.id }
    }

    /// Register this phone for `config`'s alerts. Waiting removals are tried first; while one
    /// for the same server still waits, nothing is registered (`.deferred`).
    public func register(_ config: ServerConfig, device: String, sandbox: Bool, topic: String?, name: String?) async throws -> Registration {
        deviceToken = device
        let waiting = await retryRemovals()
        if waiting.contains(where: { $0.server == config.url }) { return .deferred }
        var body: [String: Any] = ["token": device, "environment": sandbox ? "sandbox" : "production"]
        if let topic { body["topic"] = topic }
        if let name { body["name"] = name }
        guard let req = Self.request(config, path: "/api/push/devices", method: "POST", body: try JSONSerialization.data(withJSONObject: body)) else { throw URLError(.badURL) }
        let (data, status) = try await transport(req)
        switch status {
        case 201, 200: return .active
        case 202: return .pendingVerification
        case 409: return .refused(Self.message(data) ?? "The server refused this phone.")
        default: throw URLError(.badServerResponse)
        }
    }

    /// The code in a silent device-check push, if `userInfo` is one.
    public nonisolated static func checkCode(in userInfo: [AnyHashable: Any]) -> String? {
        guard let code = userInfo[checkKey] as? String, code.count == 32, code.allSatisfy(\.isHexDigit) else { return nil }
        return code
    }

    /// Answer a device check for the signed-in `config`: echo the push's code. True when the
    /// phone now gets this account's alerts. A check made for another account on this phone
    /// (signed out since) is refused by the server and comes to false.
    public func answerCheck(_ userInfo: [AnyHashable: Any], config: ServerConfig?) async -> Bool {
        guard let code = Self.checkCode(in: userInfo), let config, let device = deviceToken else { return false }
        let body = try? JSONSerialization.data(withJSONObject: ["code": code])
        guard let req = Self.request(config, path: "/api/push/devices/\(device)/verify", method: "POST", body: body),
              let (_, status) = try? await transport(req) else { return false }
        return status == 200
    }

    static func request(_ config: ServerConfig, path: String, method: String, body: Data? = nil) -> URLRequest? {
        guard let url = URL(string: path, relativeTo: config.url) else { return nil }
        var req = URLRequest(url: url)
        req.httpMethod = method
        req.setValue("Bearer \(config.token)", forHTTPHeaderField: "Authorization")
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.httpBody = body
        req.timeoutInterval = 30
        return req
    }

    private static func message(_ data: Data) -> String? {
        struct E: Decodable { struct Inner: Decodable { var message: String }; var error: Inner }
        return (try? JSONDecoder().decode(E.self, from: data))?.error.message
    }
}
