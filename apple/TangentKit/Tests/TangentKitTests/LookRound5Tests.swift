import XCTest
@testable import TangentKit

/// Desktop look pass round 5.
final class LookRound5Tests: XCTestCase {
    /// The drawn disabled switch takes the system switch's frame for each control size (as
    /// `r5 nsswitch` measured SwiftUI's switch), with the system's capsule knob inside it.
    func testSwitchMetricsMatchTheSystemSwitch() {
        XCTAssertEqual(SwitchMetrics.track(.small).width, 44)
        XCTAssertEqual(SwitchMetrics.track(.small).height, 20)
        XCTAssertEqual(SwitchMetrics.track(.mini).width, 36)
        XCTAssertEqual(SwitchMetrics.track(.mini).height, 16)
        XCTAssertEqual(SwitchMetrics.track(.regular).width, 54)
        XCTAssertEqual(SwitchMetrics.track(.regular).height, 24)
        XCTAssertEqual(SwitchMetrics.track(.large).width, 64)
        XCTAssertEqual(SwitchMetrics.track(.large).height, 28)
        // The small knob, re-measured in round 7's gallery: 26 × 16 pt, 2 pt in from the track
        // (round 5's 28 × 18 at 1 pt took in the knob's ring).
        XCTAssertEqual(SwitchMetrics.knob(.small).width, 26)
        XCTAssertEqual(SwitchMetrics.knob(.small).height, 16)
        XCTAssertEqual(SwitchMetrics.knobX(.small, on: false), 2)
        XCTAssertEqual(SwitchMetrics.knobX(.small, on: true), 16)
        for size in SwitchMetrics.Size.allCases {
            let t = SwitchMetrics.track(size), k = SwitchMetrics.knob(size)
            // A capsule knob, wider than tall, that stays inside the track at both ends.
            XCTAssertGreaterThan(k.width, k.height)
            XCTAssertEqual(SwitchMetrics.knobX(size, on: true) + k.width + SwitchMetrics.knobInset(size), t.width)
            XCTAssertEqual(k.height + 2 * SwitchMetrics.knobInset(size), t.height)
        }
    }

    /// A channel's notice depends on the server, never on the channel's own switch: Mobile shows
    /// "Push isn't set up" whether it is on or off (round 4 lost it while Mobile was off).
    func testChannelNoticeIgnoresTheChannelSwitch() {
        let bare = DeliveryStatus(email: "not_configured", emailAddress: nil, push: "not_configured", pushDevices: 0)
        XCTAssertEqual(NotificationChannel.mobile.serverNotice(status: bare, slackLinked: false)?.hasPrefix("Push isn't set up on this server yet"), true)
        XCTAssertEqual(NotificationChannel.email.serverNotice(status: bare, slackLinked: false)?.hasPrefix("Email isn't set up on this server yet"), true)
        XCTAssertNil(NotificationChannel.mobile.serverNotice(status: nil, slackLinked: false), "nothing until the status loads")
        XCTAssertNil(NotificationChannel.desktop.serverNotice(status: bare, slackLinked: true))
        XCTAssertNil(NotificationChannel.slack.serverNotice(status: bare, slackLinked: true))
        XCTAssertNotNil(NotificationChannel.slack.serverNotice(status: nil, slackLinked: false))
        let ready = DeliveryStatus(email: "smtp", emailAddress: "me@example.com", push: "apns", pushDevices: 2)
        XCTAssertEqual(NotificationChannel.mobile.serverNotice(status: ready, slackLinked: false), "2 phones get push alerts.")
        XCTAssertEqual(NotificationChannel.email.serverNotice(status: ready, slackLinked: false), "Sent to me@example.com.")
    }
}
