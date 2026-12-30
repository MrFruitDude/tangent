import Foundation
import Security
import TangentKit

/// Clears what the retired Linear tab kept on this Mac, once: the read-only keys in the Keychain,
/// and the workspaces whose local server only that tab started, which would never connect again.
/// The copies' own folder stays (Application Support/Tangent/Linear): an edit that had not
/// reached Linear may exist only there, so deleting it is the person's decision.
@MainActor
enum RetiredLinearCopies {
    private struct Manifest: Decodable {
        struct Profile: Decodable { let port: Int }
        let profiles: [Profile]
    }

    private static let done = "retiredLinearCopies"

    static func forget(_ accounts: inout AccountBook) {
        guard !UserDefaults.standard.bool(forKey: done) else { return }
        SecItemDelete([kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: "org.tangent.linear.read"] as CFDictionary)
        let file = URL.applicationSupportDirectory.appending(path: "Tangent/linear.json")
        if let data = try? Data(contentsOf: file), let manifest = try? JSONDecoder().decode(Manifest.self, from: data) {
            accounts.forget(servers: Set(manifest.profiles.compactMap { URL(string: "http://127.0.0.1:\($0.port)") }))
        }
        UserDefaults.standard.removeObject(forKey: "nativeLinearPrepared")
        UserDefaults.standard.set(true, forKey: done)
    }
}
