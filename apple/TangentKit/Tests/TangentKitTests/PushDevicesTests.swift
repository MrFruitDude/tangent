import Foundation
import Testing
@testable import TangentKit

/// A stand-in server: records each request and answers with the status `answer` gives, or
/// fails as if offline.
private final class FakeServer: @unchecked Sendable {
    private let lock = NSLock()
    private var _seen: [(method: String, path: String, auth: String, body: [String: String])] = []
    private var _offline = false
    private var _answer: @Sendable (String, String) -> Int = { _, _ in 204 }

    var offline: Bool { get { lock.withLock { _offline } } set { lock.withLock { _offline = newValue } } }
    var seen: [(method: String, path: String, auth: String, body: [String: String])] { lock.withLock { _seen } }
    func answer(_ f: @escaping @Sendable (String, String) -> Int) { lock.withLock { _answer = f } }

    var transport: PushDevices.Transport {
        { [self] req in
            try lock.withLock {
                if _offline { throw URLError(.notConnectedToInternet) }
                let body = req.httpBody.flatMap { try? JSONSerialization.jsonObject(with: $0) as? [String: String] } ?? [:]
                let method = req.httpMethod ?? "GET", path = req.url?.path ?? ""
                _seen.append((method, path, req.value(forHTTPHeaderField: "Authorization") ?? "", body))
                return (Data(), _answer(method, path))
            }
        }
    }
}

@MainActor
struct PushDevicesTests {
    let server = URL(string: "http://tangent.test")!
    let phone = String(repeating: "ab", count: 32)

    private func make(_ fake: FakeServer, defaults: UserDefaults? = nil, vault: TokenVault = MemoryVault()) -> (PushDevices, UserDefaults) {
        let d = defaults ?? UserDefaults(suiteName: "push-devices-\(UUID().uuidString)")!
        return (PushDevices(defaults: d, vault: vault, transport: fake.transport), d)
    }

    @Test func signingOutRemovesThisPhonesRegistrationWithThatSession() async throws {
        let fake = FakeServer()
        fake.answer { m, _ in m == "POST" ? 201 : 204 }
        let (push, _) = make(fake)
        let mia = ServerConfig(url: server, token: "mia-session")
        #expect(try await push.register(mia, device: phone, sandbox: false, topic: nil, name: nil) == .active)
        await push.signingOut(of: mia)
        let last = try #require(fake.seen.last)
        #expect(last.method == "DELETE" && last.path == "/api/push/devices/\(phone)" && last.auth == "Bearer mia-session")
        #expect(push.pendingRemovals.isEmpty)
    }

    @Test func anOfflineRemovalIsRetriedOnTheNextLaunchBeforeRegistering() async throws {
        let fake = FakeServer()
        fake.answer { m, _ in m == "POST" ? 201 : 204 }
        let vault = MemoryVault()
        let (push, defaults) = make(fake, vault: vault)
        let mia = ServerConfig(url: server, token: "mia-session")
        _ = try await push.register(mia, device: phone, sandbox: false, topic: nil, name: nil)
        fake.offline = true
        await push.signingOut(of: mia)
        #expect(push.pendingRemovals.count == 1, "kept while offline")
        // Still offline when Pia signs in on this server: nothing is registered for her yet.
        let pia = ServerConfig(url: server, token: "pia-session")
        #expect(try await push.register(pia, device: phone, sandbox: false, topic: nil, name: nil) == .deferred)
        // The next launch (a new object over the same storage), back online: the removal goes
        // first, with Mia's session, then Pia's registration.
        fake.offline = false
        let relaunched = PushDevices(defaults: defaults, vault: vault, transport: fake.transport)
        let waiting = try #require(relaunched.pendingRemovals.first)
        #expect(relaunched.pendingRemovals.count == 1)
        #expect(vault.token(for: "push-removal-\(waiting.id)") == "mia-session", "the session token waits in the vault")
        let before = fake.seen.count
        #expect(try await relaunched.register(pia, device: phone, sandbox: false, topic: nil, name: nil) == .active)
        let after = Array(fake.seen.dropFirst(before))
        #expect(after.map(\.method) == ["DELETE", "POST"])
        #expect(after[0].auth == "Bearer mia-session" && after[1].auth == "Bearer pia-session")
        #expect(relaunched.pendingRemovals.isEmpty)
        #expect(vault.token(for: "push-removal-\(waiting.id)") == nil, "and leaves the vault once done")
    }

    @Test func aRemovalEndsWhenTheSessionIsAlreadyGoneButStaysOnServerErrors() async throws {
        let fake = FakeServer()
        fake.answer { m, _ in m == "POST" ? 201 : 503 }
        let (push, _) = make(fake)
        let mia = ServerConfig(url: server, token: "mia-session")
        _ = try await push.register(mia, device: phone, sandbox: false, topic: nil, name: nil)
        await push.signingOut(of: mia)
        #expect(push.pendingRemovals.count == 1, "a 503 is tried again")
        fake.answer { _, _ in 401 }
        #expect(await push.retryRemovals().isEmpty, "a session that ended took its registration with it")
        // Another server's waiting removal doesn't hold up this one.
        fake.answer { m, _ in m == "POST" ? 201 : 503 }
        let other = ServerConfig(url: URL(string: "http://other.test")!, token: "x")
        push.noteSigningOut(of: other)
        #expect(try await push.register(mia, device: phone, sandbox: false, topic: nil, name: nil) == .active)
    }

    @Test func theDeviceCheckEchoesTheCodeForTheSignedInSession() async throws {
        let fake = FakeServer()
        fake.answer { m, p in m == "POST" && p.hasSuffix("/verify") ? 200 : 202 }
        let (push, _) = make(fake)
        let pia = ServerConfig(url: server, token: "pia-session")
        #expect(try await push.register(pia, device: phone, sandbox: true, topic: nil, name: nil) == .pendingVerification)
        let code = String(repeating: "7f", count: 16)
        // Only a well-formed check push is answered.
        #expect(PushDevices.checkCode(in: ["aps": ["content-available": 1], "tangent_device_check": code]) == code)
        #expect(PushDevices.checkCode(in: ["aps": ["alert": "hi"]]) == nil)
        #expect(PushDevices.checkCode(in: ["tangent_device_check": "not hex at all, not hex at all!!"]) == nil)
        #expect(await push.answerCheck(["aps": ["alert": "hi"]], config: pia) == false)
        #expect(await push.answerCheck(["tangent_device_check": code], config: nil) == false, "signed out: nothing to answer for")
        let before = fake.seen.count
        #expect(await push.answerCheck(["tangent_device_check": code], config: pia))
        let echo = try #require(fake.seen.last)
        #expect(fake.seen.count == before + 1)
        #expect(echo.method == "POST" && echo.path == "/api/push/devices/\(phone)/verify")
        #expect(echo.auth == "Bearer pia-session" && echo.body == ["code": code])
        // A wrong or stale code: the server refuses, the app reports false.
        fake.answer { _, _ in 403 }
        #expect(await push.answerCheck(["tangent_device_check": code], config: pia) == false)
    }

    @Test func aRefusedTakeoverCarriesTheServersReason() async throws {
        let fake = FakeServer()
        fake.answer { _, _ in 409 }
        let (push, _) = make(fake)
        let result = try await push.register(ServerConfig(url: server, token: "pia"), device: phone, sandbox: false, topic: nil, name: nil)
        #expect(result == .refused("The server refused this phone."))
    }
}
