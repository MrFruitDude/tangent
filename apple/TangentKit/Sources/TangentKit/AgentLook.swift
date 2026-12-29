import Foundation

/// How an agent's avatar is drawn (`agent_identities.avatar`, server/src/agent_look.rs): a small
/// character in the agent's colour. The agent picks the parts, every app draws the same picture.
public struct AgentLook: Hashable, Sendable {
    public enum Eyes: String, CaseIterable, Sendable { case hearts, sleepy, squint, happy, round, tall, calm, dots, wink }
    public enum Mouth: String, CaseIterable, Sendable { case smile, grin, laugh, shy, kiss }

    public var eyes = Eyes.round
    public var mouth = Mouth.smile
    /// Behind the character, "#RRGGBB". Nil: a tint of its own colour.
    public var background: String?
    /// Degrees, clockwise.
    public var tilt = 0.0
    /// How far the eyes are apart, 0 (close) to 3 (wide).
    public var spacing = 1.0
    /// Where the face looks: -1 (left, up) to 1 (right, down).
    public var lookX = 0.0
    public var lookY = 0.0

    public init() {}

    /// Nil when the agent has none. A part this app doesn't know keeps its plain form.
    init?(_ json: JSON?) {
        guard let o = json?.object else { return nil }
        eyes = o["eyes"]?.string.flatMap(Eyes.init) ?? eyes
        mouth = o["mouth"]?.string.flatMap(Mouth.init) ?? mouth
        background = o["background"]?.string
        tilt = min(20, max(-20, o["tilt"]?.double ?? 0))
        spacing = ["close": 0, "normal": 1, "wide": 3][o["eye_spacing"]?.string ?? ""] ?? spacing
        let look = o["look"]?.string ?? ""
        lookX = look.hasSuffix("left") ? -1 : look.hasSuffix("right") ? 1 : 0
        lookY = look.hasPrefix("up") ? -1 : look.hasPrefix("down") ? 1 : 0
    }

    /// Black or white, whichever is easier to see on `color`.
    public static func darkInk(on color: String) -> Bool { luminance(color) > 0.179 }

    /// WCAG relative luminance, 0 to 1.
    static func luminance(_ hex: String) -> Double {
        guard let v = Int(hex.dropFirst(hex.hasPrefix("#") ? 1 : 0), radix: 16) else { return 0 }
        let part = { (shift: Int) -> Double in
            let c = Double((v >> shift) & 0xFF) / 255
            return c <= 0.04045 ? c / 12.92 : pow((c + 0.055) / 1.055, 2.4)
        }
        return 0.2126 * part(16) + 0.7152 * part(8) + 0.0722 * part(0)
    }
}
