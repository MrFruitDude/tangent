import Foundation

/// A team server of its own (server `launch/`, docs/self-hosting.md): where "On a server of its
/// own" opens the launch wizard, and the `tangent://connect` links its Ready screen and sign-in
/// pages hand to the app.
public enum LaunchLink {
    /// The self-hosting guide, opened when neither the server (`GET /api/auth/methods` →
    /// `launch_url`) nor the `TangentLaunchHost` default names a launch host.
    public static let guide = URL(string: "https://github.com/MrFruitDude/tangent/blob/main/docs/self-hosting.md")!

    /// The wizard's address: the server's own `launch_url`, else `override` (the
    /// `TangentLaunchHost` default), else the self-hosting `guide`. Only http(s).
    public static func wizardURL(serverLaunchURL: String?, override: String? = nil) -> URL {
        for candidate in [serverLaunchURL, override.map { $0.hasSuffix("/launch") ? $0 : $0.trimmingCharacters(in: CharacterSet(charactersIn: "/")) + "/launch" }] {
            if let s = candidate?.trimmingCharacters(in: .whitespaces), let u = URL(string: s), u.scheme == "https" || u.scheme == "http", u.host != nil { return u }
        }
        return guide
    }

    /// What a `tangent://connect` link asks for.
    public enum Connect: Equatable, Sendable {
        /// Add the server signed in with this token (an invite, an emailed link, a browser sign-in).
        case token(server: URL, token: String)
        /// Add the server and sign in to it there: `google` goes through the server's Google page
        /// (a launched team's sign-in relay); `email` opens the sign-in screen with the server in it.
        case signIn(server: URL, method: SignInMethod)
    }

    public enum SignInMethod: String, Sendable { case google, email }

    /// Reads `tangent://connect?server=…&token=…` or `tangent://connect?server=…&signin=google|email`.
    /// The server must be an http(s) address with a host; anything else is not a connect link.
    public static func parse(_ url: URL) -> Connect? {
        guard url.scheme == "tangent", url.host == "connect",
              let items = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems,
              let server = items.first(where: { $0.name == "server" })?.value.flatMap(URL.init(string:)),
              server.scheme == "http" || server.scheme == "https", server.host != nil, server.user == nil else { return nil }
        if let token = items.first(where: { $0.name == "token" })?.value, !token.isEmpty { return .token(server: server, token: token) }
        if let method = items.first(where: { $0.name == "signin" })?.value.flatMap(SignInMethod.init(rawValue:)) { return .signIn(server: server, method: method) }
        return nil
    }

    /// The browser page that starts `method` on `server`: its Google page, or nothing for email
    /// (the app's own sign-in screen handles it).
    public static func signInPage(server: URL, method: SignInMethod) -> URL? {
        method == .google ? URL(string: "/auth/google/start", relativeTo: server)?.absoluteURL : nil
    }

    /// Whether a token link is the answer to a sign-in this app started for `server` within the
    /// last 15 minutes: then it connects without asking again.
    public static func answers(_ link: Connect, startedFor server: URL?, at started: Date?, now: Date = Date()) -> Bool {
        guard case .token(let to, _) = link, let server, let started, now.timeIntervalSince(started) < 15 * 60 else { return false }
        return same(to, server)
    }

    /// Same scheme, host and port.
    public static func same(_ a: URL, _ b: URL) -> Bool {
        a.scheme?.lowercased() == b.scheme?.lowercased() && a.host?.lowercased() == b.host?.lowercased() && (a.port ?? defaultPort(a)) == (b.port ?? defaultPort(b))
    }

    private static func defaultPort(_ u: URL) -> Int { u.scheme == "https" ? 443 : 80 }
}
