import Foundation

// Desktop look pass round 5.

/// The system switch's geometry, so the drawn switch (every switch on the Mac since round 7)
/// takes exactly the place and size the system switch takes. Measured with `r5 nsswitch`:
/// SwiftUI lays a `.switch` toggle out at its NSSwitch's frame, and the NSSwitch fills that frame
/// with its track. Round 4 sized the drawn switch from a hidden system switch, which came out
/// 45 × 21 pt at x 1124 beside the system's 44 × 20 pt at x 1125.
public enum SwitchMetrics {
    public enum Size: Sendable, CaseIterable { case mini, small, regular, large }

    /// The track, which is also the switch's whole frame.
    public static func track(_ size: Size) -> (width: Double, height: Double) {
        switch size {
        case .mini: (36, 16)
        case .small: (44, 20)
        case .regular: (54, 24)
        case .large: (64, 28)
        }
    }

    /// The knob is a capsule (macOS 26 and later), inset from the track on every side: 1 pt in
    /// the mini track, 2 pt in the others. Measured on the system switch in the round 7 gallery
    /// (`r7 gallery`, every size and state, light and dark): 21 × 14, 26 × 16 and 32 × 20 pt.
    /// Round 5 read 28 × 18 pt at 1 pt for the small one, which is the knob with its 1 pt ring
    /// (`knobRing`).
    public static func knobInset(_ size: Size) -> Double { size == .mini ? 1 : 2 }

    public static func knob(_ size: Size) -> (width: Double, height: Double) {
        switch size {
        case .mini: (21, 14)
        case .small: (26, 16)
        case .regular: (32, 20)
        case .large: (38, 24)
        }
    }

    /// The ring of shade around the knob (its edge and soft shadow), outside the knob.
    public static let knobRing = 1.0

    /// The knob's leading edge from the track's: at the start when off, at the end when on.
    public static func knobX(_ size: Size, on: Bool) -> Double {
        on ? track(size).width - knobInset(size) - knob(size).width : knobInset(size)
    }

    /// Where a drag that ends lets the switch rest: past the middle of its travel it lands on
    /// the other side; a press that hardly moves flips it, as a click does.
    public static func dragEnd(_ size: Size, on: Bool, translation: Double) -> Bool {
        guard abs(translation) >= 4 else { return !on }
        let travel = track(size).width - 2 * knobInset(size) - knob(size).width
        let x = knobX(size, on: on) + translation
        return x - knobInset(size) > travel / 2
    }
}

extension NotificationChannel {
    /// The notice a channel's settings page shows above its switches: what the server can't
    /// deliver yet, or where it delivers. It depends on the server and Slack only, never on
    /// whether the channel is switched on (round 4 lost Mobile's notice while the channel was
    /// off; the view stopped updating, not this text).
    public func serverNotice(status: DeliveryStatus?, slackLinked: Bool) -> String? {
        switch self {
        case .email:
            guard let s = status else { return nil }
            if !s.emailReady { return "Email isn't set up on this server yet: an admin sets TANGENT_SMTP_URL. Your choices are saved and apply once it is." }
            return s.emailAddress.map { "Sent to \($0)." }
        case .mobile:
            guard let s = status else { return nil }
            if !s.pushReady { return "Push isn't set up on this server yet: an admin adds an APNs key (TANGENT_APNS_KEY_FILE). Your choices are saved and apply once it is." }
            return s.pushDevices == 0 ? "No phone yet. Sign in with the Tangent app on your iPhone and allow notifications." : "\(s.pushDevices) phone\(s.pushDevices == 1 ? "" : "s") get push alerts."
        case .slack:
            return slackLinked ? nil : "Link your Slack account under Settings › Advanced › Other services to get notifications as direct messages."
        case .desktop:
            return nil
        }
    }
}
