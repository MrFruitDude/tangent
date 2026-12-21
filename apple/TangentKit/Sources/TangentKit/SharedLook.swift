import Foundation

/// The shared look's rules that are plain values and logic. The app's `Tokens` (Shared/Theme.swift)
/// read the colours from here, so the contrast tests check what the app draws.
public enum SharedLook {
    /// A light and a dark sRGB colour, as 0xRRGGBB.
    public struct Pair: Sendable, Equatable {
        public let light: UInt32
        public let dark: UInt32
        public init(_ light: UInt32, _ dark: UInt32) { self.light = light; self.dark = dark }
    }

    // MARK: Surfaces and inks

    /// Ribbon uses a brighter berry for text in dark mode. White labels need the deeper fill.
    public static let accent = Pair(0xD61D63, 0xF35E91)
    public static let accentFill = Pair(accent.light, accent.light)
    public static let panel = Pair(0xF9F9FA, 0x111113)
    public static let panelRaised = Pair(0xFFFFFF, 0x19191B)
    /// Group bands: neutral, with no status tint (round 2).
    public static let groupBand = Pair(0xEFEFF0, 0x1C1C1E)
    /// Sub-group bands: lighter than a group band, so the nesting reads without the inset alone.
    public static let subgroupBand = Pair(0xF4F4F5, 0x161618)
    public static let text = Pair(0x1C1C1D, 0xEDEDEE)
    /// Ink 2: body text, nav, values. Dark was #9E9EA1, one step from ink 3 (#8A8F98) once
    /// that was raised; it is raised toward the reference's #D0D6E0 (round 3), kept a little
    /// greyer so long body text isn't harsh on the near-black panel.
    public static let text2 = Pair(0x5A5B5D, 0xC6C9CF)
    /// Ink 3: ids, dates, counts, detail text, placeholders and disabled labels. Dark was
    /// #68686C (about 3:1 on a card); it is raised to the reference's #8A8F98.
    public static let text3 = Pair(0x8F8F92, 0x8A8F98)

    /// Menus (command menu, pickers): the active row, and the key caps beside an entry. Dark used
    /// the hover grey, which is one step off the menu's own fill and could not be seen.
    public static let menuActive = Pair(0xF0F0F1, 0x2D2D32)
    public static let keycapFill = Pair(0xF4F4F5, 0x1F1F23)
    public static let keycapBorder = Pair(0xDCDCDF, 0x3C3C42)

    /// The ink of a disabled button's label: ink 3, which stays at least 3:1 on the button's
    /// raised fill in both appearances (`contrast`). Disabled settings rows, icon buttons and
    /// chips use it too, instead of dimming themselves with an opacity (round 3).
    public static let disabledText = text3

    /// A disabled settings row: its label steps down to ink 2 and its detail stays ink 3, so the
    /// label still reads over the detail (round 4; round 3 put both in ink 3).
    public static let disabledRowLabel = text2
    public static let disabledRowDetail = text3

    /// A disabled switch, drawn flat: the knob in dark is ink 3 at this opacity (the system's
    /// disabled knob stayed near white and looked enabled), and an "on" track is the accent at
    /// this opacity.
    public static let disabledSwitchKnob = (light: 1.0, dark: 0.45)
    public static let disabledSwitchOnTrack = 0.32
    /// In a window that isn't active the system draws an "on" track grey (#DBDBDB in light);
    /// a disabled "on" track is ink 3 at this opacity there, so it never shows more colour than
    /// an enabled switch beside it (round 5).
    public static let disabledSwitchOnTrackInactive = 0.28
    /// A disabled "off" track in dark: ink at this opacity, which over the #19191B card gives the
    /// #303031 the enabled system switch's off track shows. Round 5 used the band grey (#1C1C1E,
    /// edged #232325), which could hardly be told from the card. The dim knob still says
    /// disabled. Light keeps the band grey with its edge, which already reads.
    public static let disabledSwitchOffTrackDark = 0.11

    /// The drawn switch, enabled (round 7: one drawn switch for every state), measured on the
    /// system switch over the settings card (#FFFFFF light, #19191B dark). Its "off" track is
    /// black (light) or white (dark) at `switchOffTrack`: #E6E6E6 and #303031. In a window that
    /// isn't active the "on" track is the same ink at `switchOnTrackInactive` (#DBDBDB and
    /// #3A3A3B); in an active one it is the system accent. The knob is white in light and
    /// `switchKnobDark` grey in dark (#E0E0E0 off, #E2E2E2 on).
    public static let switchOffTrack = 0.10
    public static let switchOnTrackInactive = 0.14
    public static let switchKnobDark = (off: 0xE0, on: 0xE2)
    /// The knob's shade, black at these opacities: its 1 pt ring, and a shadow 2 pt below it
    /// (light: ring #E0E0E0 at the sides and #D8D8D8 below on the #E6E6E6 track).
    public static let switchKnobRing = (light: 0.025, dark: 0.05)
    public static let switchKnobShadow = (light: 0.04, dark: 0.03)
    /// The keyboard focus ring: this wide, just outside the track, in the system's focus colour.
    public static let switchFocusRing = 3.0

    /// The settings section list on the Mac: "Back to workspace" sits 10 pt below the 42 pt top
    /// strip and is 32 pt tall, and the list starts this far below it, so the list's top edge
    /// and its hairline (drawn once the list scrolls) fall at y 86, on the page bar's hairline
    /// (42 + 44). Round 6 left 4 pt: the two hairlines sat 2 pt apart (y 88 and y 86).
    public static let settingsListTopGap = 2.0
    public static let settingsBackRowTop = 10.0
    public static let settingsBackRowHeight = 32.0

    /// The 28 pt round control face (view bar filter and display, board edge buttons). Dark used
    /// the card fill (#19191B) and the card border on a #111113 panel and could hardly be seen.
    public static let roundFaceFill = Pair(0xFFFFFF, 0x222226)
    public static let roundFaceBorder = Pair(0xE4E4E6, 0x38383E)
    /// The face of a control whose setting differs from the default: one step past the rest fill.
    public static let roundFaceOn = Pair(0xE0E1E2, 0x34343A)

    /// How wide the fade is where a list scrolls sideways (Projects board, Insights table).
    public static let edgeFadeWidth = 56.0

    /// A single blank line between two blocks (paragraphs, lists, quotes) in the reading editor:
    /// as tall as this, not a full empty line plus paragraph spacing, so the gap between blocks
    /// is the previous block's 6 pt paragraph spacing and this: about 12 pt.
    public static let blockGapLine = 6.0

    /// The scrim behind a modal (composer, command menu, dialogs): black at this opacity.
    /// Dark needs more than light to be seen at all over a near-black window.
    public static let scrimOpacity = (light: 0.18, dark: 0.5)

    // MARK: Lines

    /// A hairline one device pixel thick: half a point on Retina, one point on a 1x display
    /// (half a point rounds away to nothing there).
    public static func hairline(scale: Double) -> Double { Swift.max(0.5, 1 / Swift.max(scale, 1)) }

    // MARK: Page lists

    /// The band's inset from the panel edge, and its title's padding inside the band.
    public static let bandInset = 8.0
    public static let bandTitlePadding = 12.0
    /// Where a page row's content starts: on the band title's leading edge, so band titles and
    /// rows share one edge (round 1 left rows 12 pt left of their band title).
    public static var pageRowContentLeading: Double { bandInset + bandTitlePadding }
    /// Every page list's row height: the issue list's 44 pt.
    public static let pageRowHeight = 44.0

    // MARK: Settings

    /// A single-line settings row's height: the taste canvas's settings card rows are
    /// `min-height: 48px`. Cycle, release and review settings use the same rows.
    public static let settingsRowMinHeight = 48.0

    // MARK: Contrast

    /// WCAG 2 contrast ratio of two opaque sRGB colours, 1…21.
    public static func contrast(_ a: UInt32, _ b: UInt32) -> Double {
        let la = luminance(a), lb = luminance(b)
        return (Swift.max(la, lb) + 0.05) / (Swift.min(la, lb) + 0.05)
    }

    static func luminance(_ hex: UInt32) -> Double {
        func channel(_ v: UInt32) -> Double {
            let c = Double(v) / 255
            return c <= 0.04045 ? c / 12.92 : pow((c + 0.055) / 1.055, 2.4)
        }
        return 0.2126 * channel((hex >> 16) & 0xFF) + 0.7152 * channel((hex >> 8) & 0xFF) + 0.0722 * channel(hex & 0xFF)
    }
}
