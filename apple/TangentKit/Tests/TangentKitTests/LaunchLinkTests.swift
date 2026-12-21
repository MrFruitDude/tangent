import XCTest
@testable import TangentKit

/// The Mac app's side of launching a team server: the wizard's address and the connect links the
/// Ready screen and sign-in pages hand over.
final class LaunchLinkTests: XCTestCase {
    func testTheReadyScreensLinkAddsTheServerAndSignsInWithGoogle() throws {
        let link = try XCTUnwrap(URL(string: "tangent://connect?server=https%3A%2F%2Fnorthwind-tangent.example.com&signin=google"))
        let server = try XCTUnwrap(URL(string: "https://northwind-tangent.example.com"))
        XCTAssertEqual(LaunchLink.parse(link), .signIn(server: server, method: .google))
        XCTAssertEqual(LaunchLink.signInPage(server: server, method: .google)?.absoluteString, "https://northwind-tangent.example.com/auth/google/start")
        XCTAssertNil(LaunchLink.signInPage(server: server, method: .email), "email sign-in happens in the app")
        XCTAssertEqual(LaunchLink.parse(URL(string: "tangent://connect?server=https://t.example&signin=email")!), .signIn(server: URL(string: "https://t.example")!, method: .email))
    }

    func testATokenLinkStillConnects() {
        let link = URL(string: "tangent://connect?server=https%3A%2F%2Ft.example&token=tangent_abc")!
        XCTAssertEqual(LaunchLink.parse(link), .token(server: URL(string: "https://t.example")!, token: "tangent_abc"))
    }

    func testLinksThatAreNotConnectLinksAreRefused() {
        for s in [
            "tangent://connect?server=ftp%3A%2F%2Ft.example&signin=google",  // not http(s)
            "tangent://connect?server=https%3A%2F%2Ft.example&signin=sms",  // unknown method
            "tangent://connect?server=https%3A%2F%2Ft.example",  // neither token nor sign-in
            "tangent://connect?signin=google",  // no server
            "tangent://connect?server=https%3A%2F%2Fme%40evil.example&signin=google",  // credentials in the address
            "https://connect?server=https%3A%2F%2Ft.example&signin=google",  // not tangent://
            "tangent://issue/ENG-1",
        ] {
            XCTAssertNil(LaunchLink.parse(URL(string: s)!), s)
        }
    }

    func testTheTokenAfterAGoogleSignInTheAppStartedConnectsWithoutAskingAgain() {
        let server = URL(string: "https://t.example")!
        let started = Date(timeIntervalSince1970: 1_000_000)
        let answer = LaunchLink.Connect.token(server: URL(string: "https://T.example:443")!, token: "tangent_x")
        XCTAssertTrue(LaunchLink.answers(answer, startedFor: server, at: started, now: started.addingTimeInterval(60)))
        XCTAssertFalse(LaunchLink.answers(answer, startedFor: server, at: started, now: started.addingTimeInterval(16 * 60)), "too late: ask")
        XCTAssertFalse(LaunchLink.answers(.token(server: URL(string: "https://other.example")!, token: "t"), startedFor: server, at: started, now: started), "another server: ask")
        XCTAssertFalse(LaunchLink.answers(answer, startedFor: nil, at: nil), "nothing started: ask")
        XCTAssertFalse(LaunchLink.answers(.signIn(server: server, method: .google), startedFor: server, at: started, now: started))
    }

    func testTheWizardOpensWhereTheServerSays() {
        XCTAssertEqual(LaunchLink.wizardURL(serverLaunchURL: "https://launch.example.com/launch").absoluteString, "https://launch.example.com/launch")
        XCTAssertEqual(LaunchLink.wizardURL(serverLaunchURL: nil, override: "https://mine.example/").absoluteString, "https://mine.example/launch")
        XCTAssertEqual(LaunchLink.wizardURL(serverLaunchURL: "javascript:alert(1)").absoluteString, LaunchLink.guide.absoluteString)
        XCTAssertEqual(LaunchLink.wizardURL(serverLaunchURL: nil).absoluteString, LaunchLink.guide.absoluteString)
    }

    func testTheServersMethodsNameItsLaunchHost() throws {
        let json = #"{"email":true,"google":true,"passkey":true,"launch_url":"https://launch.example.com/launch"}"#
        let m = try JSONDecoder().decode(SignInMethods.self, from: Data(json.utf8))
        XCTAssertEqual(m.launchUrl, "https://launch.example.com/launch")
    }
}
