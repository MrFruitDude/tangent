import Foundation
import Testing
@testable import TangentKit

private let sessionsJSON = #"""
{"sessions": [
  {"id": "aaaa1111bbbb2222", "current": false, "method": "email", "device_name": null, "client": "Safari on macOS",
   "user_agent": "Mozilla/5.0", "ip": "198.51.100.20", "country": null,
   "created_at": "2027-01-15T08:01:00.000Z", "last_used_at": "2027-01-15T08:01:00.000Z", "expires_at": "2027-02-14T08:01:00.000Z"},
  {"id": "cccc3333dddd4444", "current": true, "method": "passkey", "device_name": "Olive's Mac mini", "client": "Tangent for macOS",
   "user_agent": "Tangent-macOS/1.0 (macOS 27.0)", "ip": "203.0.113.10", "country": "CH",
   "created_at": "2027-01-15T08:00:00.000Z", "last_used_at": "2027-01-15T08:10:00.000Z", "expires_at": "2027-02-14T08:10:00.000Z"}
], "idle_days": 30}
"""#

@Test func sessionsDecodeAndListThisDeviceFirst() throws {
    struct R: Decodable { var sessions: [SessionInfo] }
    let list = SecurityRules.sorted(try JSONDecoder().decode(R.self, from: Data(sessionsJSON.utf8)).sessions)
    #expect(list.map(\.id) == ["cccc3333dddd4444", "aaaa1111bbbb2222"])
    let mac = list[0], web = list[1]
    #expect(SecurityRules.title(mac) == "Olive's Mac mini")
    #expect(SecurityRules.detail(mac) == "Tangent for macOS · CH · 203.0.113.10 · This device")
    #expect(SecurityRules.title(web) == "Safari on macOS")
    let now = ISO8601DateFormatter.flexibleDate("2027-01-15T10:01:00.000Z")!
    #expect(SecurityRules.detail(web, now: now).hasPrefix("198.51.100.20 · Last seen 2 hr"))
    let facts = Dictionary(uniqueKeysWithValues: SecurityRules.facts(mac))
    #expect(facts["Signed in with"] == "Passkey" && facts["IP address"] == "203.0.113.10" && facts["Expires if unused"] != nil)
}

@Test func allowlistEntriesAreCheckedLikeTheServerChecksThem() {
    #expect(SecurityRules.ranges(in: "203.0.113.0/24, 10.0.0.1\n2001:db8::/32") == ["203.0.113.0/24", "10.0.0.1", "2001:db8::/32"])
    for ok in ["203.0.113.7", "10.0.0.0/8", "0.0.0.0/0", "2001:db8::1", "2001:db8::/32", "::ffff:10.0.0.1"] { #expect(SecurityRules.isRange(ok), "\(ok)") }
    for bad in ["10.0.0.0/33", "10.0.0/8", "300.1.1.1", "example.com", "10.0.0.1/", "2001:db8::/129", "1.2.3.4/8/9", ""] { #expect(!SecurityRules.isRange(bad), "\(bad)") }
}

@Test func signInMethodsDecodeAndPagesResolveAgainstTheServer() throws {
    let m = try JSONDecoder().decode(SignInMethods.self, from: Data(#"{"email":true,"google":true,"passkey":true,"passkey_page":"/auth/passkey","google_start":"/auth/google/start"}"#.utf8))
    #expect(m.google && m.passkey && m.googleStart == "/auth/google/start")
    let server = URL(string: "https://tangent.example.com")!
    #expect(SecurityAPI.page(server: server, path: m.passkeyPage!)?.absoluteString == "https://tangent.example.com/auth/passkey")
    let none = try JSONDecoder().decode(SignInMethods.self, from: Data(#"{"email":true,"google":false,"passkey":true,"passkey_page":"/auth/passkey","google_start":null}"#.utf8))
    #expect(!none.google && none.googleStart == nil)
}

@Test func theDeviceNamesItselfToTheServer() {
    #expect(DeviceIdentity.userAgent.hasPrefix("Tangent-macOS/") || DeviceIdentity.userAgent.hasPrefix("Tangent-iOS/"))
    #expect(!DeviceIdentity.name.isEmpty)
}
