import SwiftUI
import CoreText
import os
import TangentKit

#if os(macOS)
import AppKit
public typealias PlatformColor = NSColor
public typealias PlatformFont = NSFont
#else
import UIKit
public typealias PlatformColor = UIColor
public typealias PlatformFont = UIFont
#endif

extension PlatformColor {
    convenience init(hex: UInt32, alpha: CGFloat = 1) {
        self.init(red: CGFloat((hex >> 16) & 0xFF) / 255, green: CGFloat((hex >> 8) & 0xFF) / 255,
                  blue: CGFloat(hex & 0xFF) / 255, alpha: alpha)
    }

    convenience init(hexString: String) {
        let s = hexString.trimmingCharacters(in: CharacterSet(charactersIn: "#"))
        self.init(hex: UInt32(s, radix: 16) ?? 0x8A8F98)
    }

    /// A colour that follows the system light/dark appearance. Theme tokens take my theme's
    /// colour instead (`AccountRuntime.pick`, PREF-08).
    static func dynamic(_ pair: SharedLook.Pair, alpha: CGFloat = 1) -> PlatformColor { dynamic(pair.light, pair.dark, alpha: alpha) }

    static func dynamic(_ light: UInt32, _ dark: UInt32, alpha: CGFloat = 1) -> PlatformColor {
        #if os(macOS)
        NSColor(name: nil) { appearance in
            NSColor(hex: AccountRuntime.pick(light, dark, isDark: appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua), alpha: alpha)
        }
        #else
        UIColor { UIColor(hex: AccountRuntime.pick(light, dark, isDark: $0.userInterfaceStyle == .dark), alpha: alpha) }
        #endif
    }
}

/// Tangent design tokens. Dense rows, an
/// inset content panel and quiet chrome; the palette and drawing are Tangent's own.
enum Tokens {
    // Surfaces. Light values in sRGB (window and group band #EFEFF0, panel #F9F9FA, selected nav #E0E1E2,
    // hairline #E2E2E2): faintly cool greys.
    static let window = PlatformColor.dynamic(0xEFEFF0, 0x08080A)
    static let panel = PlatformColor.dynamic(SharedLook.panel)
    static let panelRaised = PlatformColor.dynamic(SharedLook.panelRaised)
    /// Group bands: neutral grey, no status tint (round 2, `SharedLook.groupBand`).
    static let groupHeader = PlatformColor.dynamic(SharedLook.groupBand)
    /// Sub-group bands (swimlanes in a list): lighter than a group band.
    static let subgroupHeader = PlatformColor.dynamic(SharedLook.subgroupBand)
    static let hover = PlatformColor.dynamic(0xF3F3F4, 0x18181A)
    static let selected = PlatformColor.dynamic(0xEDEDEE, 0x1F1F21)
    static let sidebarSelected = PlatformColor.dynamic(0xE0E1E2, 0x1F1F21)
    static let border = PlatformColor.dynamic(0xE4E4E6, 0x232325)
    /// Panel edge and the line under the panel header: one device pixel.
    static let separator = PlatformColor.dynamic(0xE2E2E2, 0x232325)
    /// Group-band collapse arrow: a faint lavender grey, as in the reference.
    static let chevron = PlatformColor.dynamic(0xB4B8D2, 0x4B4E63)
    static let borderStrong = PlatformColor.dynamic(0xD4D4D7, 0x2E2E31)

    /// Menus: the active row, and key caps (`SharedLook.menuActive`, `keycap…`).
    static let menuActive = PlatformColor.dynamic(SharedLook.menuActive)
    static let keycapFill = PlatformColor.dynamic(SharedLook.keycapFill)
    static let keycapBorder = PlatformColor.dynamic(SharedLook.keycapBorder)
    /// The 28 pt round control face (`RoundFace`): lighter than a card in dark, so it shows.
    static let roundFaceFill = PlatformColor.dynamic(SharedLook.roundFaceFill)
    static let roundFaceBorder = PlatformColor.dynamic(SharedLook.roundFaceBorder)
    static let roundFaceOn = PlatformColor.dynamic(SharedLook.roundFaceOn)

    // Text
    static let text = PlatformColor.dynamic(SharedLook.text)
    static let text2 = PlatformColor.dynamic(SharedLook.text2)
    /// Ink 3: also every field's placeholder and every disabled button's label.
    static let text3 = PlatformColor.dynamic(SharedLook.text3)

    // Ribbon accent
    static let accent = PlatformColor.dynamic(SharedLook.accent)
    static let accentFill = PlatformColor.dynamic(SharedLook.accentFill)
    static let accentText = PlatformColor.white
    /// Behind modals (composer, command menu, dialogs): black, stronger in dark so it still
    /// shows over the near-black window (`SharedLook.scrimOpacity`).
    static let scrim: PlatformColor = {
        let o = SharedLook.scrimOpacity
        #if os(macOS)
        return NSColor(name: nil) { a in
            NSColor.black.withAlphaComponent(a.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua ? o.dark : o.light)
        }
        #else
        return UIColor { UIColor.black.withAlphaComponent($0.userInterfaceStyle == .dark ? o.dark : o.light) }
        #endif
    }()

    // Metrics
    static let rowHeight: CGFloat = 44
    static let groupHeaderHeight: CGFloat = 40
    static let groupBandHeight: CGFloat = 36
    static let sidebarWidth: CGFloat = 244
    static let topStripHeight: CGFloat = 42
    static let headerHeight: CGFloat = 44
    static let panelRadius: CGFloat = 13
    static let panelInset: CGFloat = 8
    static let rowInset: CGFloat = 16
    /// The page content edge, from the panel: page rows, band titles, page bars, page headers
    /// and notices all start here (`SharedLook.pageRowContentLeading`, 20 pt; round 3). Tab
    /// pills and filter chips keep the panel inset, as in the view bar.
    static var pageEdge: CGFloat { CGFloat(SharedLook.pageRowContentLeading) }
    /// One device pixel: 0.5 pt on Retina, 1 pt on a 1x display, where 0.5 pt rounds away and
    /// dividers vanished (`SharedLook.hairline`). Read from the screens the app is on; views that
    /// know their own scale use `SharedLook.hairline(scale:)` with `displayScale`.
    static var hairline: CGFloat { CGFloat(SharedLook.hairline(scale: Double(DisplayScale.least))) }
}

/// The least backing scale of the displays the app can draw on, read through Core Graphics
/// (safe off the main actor) and kept for a second, since every divider asks for it.
enum DisplayScale {
    private static let cached = OSAllocatedUnfairLock<(at: TimeInterval, scale: CGFloat)>(initialState: (0, 2))

    static var least: CGFloat {
        let now = Date.timeIntervalSinceReferenceDate
        let last = cached.withLock { $0 }
        if now - last.at < 1 { return last.scale }
        #if os(macOS)
        var ids = [CGDirectDisplayID](repeating: 0, count: 16)
        var count: UInt32 = 0
        CGGetActiveDisplayList(16, &ids, &count)
        let scales = ids.prefix(Int(count)).compactMap { id -> CGFloat? in
            guard let mode = CGDisplayCopyDisplayMode(id), mode.width > 0 else { return nil }
            return CGFloat(mode.pixelWidth) / CGFloat(mode.width)
        }
        let scale = scales.min() ?? 2
        #else
        let scale: CGFloat = 2
        #endif
        cached.withLock { [scale] in $0 = (now, scale) }
        return scale
    }
}

extension Color {
    init(_ platform: PlatformColor) {
        #if os(macOS)
        self.init(nsColor: platform)
        #else
        self.init(uiColor: platform)
        #endif
    }

    init(hexString: String) { self.init(PlatformColor(hexString: hexString)) }

    static var cWindow: Color { themed(Tokens.window) }
    static var cPanel: Color { themed(Tokens.panel) }
    static var cPanelRaised: Color { themed(Tokens.panelRaised) }
    static var cGroupHeader: Color { themed(Tokens.groupHeader) }
    static var cHover: Color { themed(Tokens.hover) }
    static var cSelected: Color { themed(Tokens.selected) }
    static var cSidebarSelected: Color { themed(Tokens.sidebarSelected) }
    static var cBorder: Color { themed(Tokens.border) }
    static var cBorderStrong: Color { themed(Tokens.borderStrong) }
    static var cSeparator: Color { themed(Tokens.separator) }
    static var cText: Color { themed(Tokens.text) }
    static var cText2: Color { themed(Tokens.text2) }
    static var cText3: Color { themed(Tokens.text3) }
    static var cAccent: Color { themed(Tokens.accent) }
    static var cAccentFill: Color { themed(Tokens.accentFill) }
    static var cSubgroupHeader: Color { themed(Tokens.subgroupHeader) }
    static var cScrim: Color { themed(Tokens.scrim) }
    static var cMenuActive: Color { themed(Tokens.menuActive) }
    static var cKeycapFill: Color { themed(Tokens.keycapFill) }
    static var cKeycapBorder: Color { themed(Tokens.keycapBorder) }
    static var cRoundFaceFill: Color { themed(Tokens.roundFaceFill) }
    static var cRoundFaceBorder: Color { themed(Tokens.roundFaceBorder) }
    static var cRoundFaceOn: Color { themed(Tokens.roundFaceOn) }

    /// A token's colour as SwiftUI draws it. Reading it subscribes the view to my theme
    /// (`ThemeRevision`): a theme change re-runs those views in place, keeping their state and
    /// scroll positions, instead of rebuilding the window (PREF-08). Each revision wraps the
    /// token in a new colour so SwiftUI sees the change and resolves it again.
    private static func themed(_ token: PlatformColor) -> Color {
        let rev = ThemeRevision.shared.value
        let key = ObjectIdentifier(token)
        if let c = ThemeRevision.cache.withLock({ $0[key] }), c.rev == rev { return c.color }
        #if os(macOS)
        let color = Color(nsColor: NSColor(name: nil) { _ in token })
        #else
        let color = Color(uiColor: UIColor { token.resolvedColor(with: $0) })
        #endif
        ThemeRevision.cache.withLock { $0[key] = (rev, color) }
        return color
    }
}

/// Bumped when my theme changes (`AccountPreferencesModifier`); SwiftUI colours read it.
@Observable
final class ThemeRevision {
    nonisolated(unsafe) static let shared = ThemeRevision()
    var value = 0
    /// Locked: SwiftUI also asks for colours on its render thread.
    static let cache = OSAllocatedUnfairLock<[ObjectIdentifier: (rev: Int, color: Color)]>(initialState: [:])
}

/// Inter, bundled under the SIL Open Font License. Falls back to the system font.
enum Typeface {
    static func register() {
        for name in ["Inter-Regular", "Inter-Medium", "Inter-SemiBold", "Inter-Bold"] {
            if let url = Bundle.main.url(forResource: name, withExtension: "ttf") {
                CTFontManagerRegisterFontsForURL(url as CFURL, .process, nil)
            }
        }
    }

    enum Weight: String { case regular = "Regular", medium = "Medium", semibold = "SemiBold", bold = "Bold" }

    /// The same font with tabular (fixed-width) figures, so identifiers line up.
    static func tabular(_ font: PlatformFont) -> PlatformFont {
        let feature: [CFString: Any] = [kCTFontFeatureTypeIdentifierKey: kNumberSpacingType, kCTFontFeatureSelectorIdentifierKey: kMonospacedNumbersSelector]
        let desc = CTFontDescriptorCreateCopyWithAttributes(CTFontCopyFontDescriptor(font as CTFont),
                                                            [kCTFontFeatureSettingsAttribute: [feature]] as CFDictionary)
        return CTFontCreateWithFontDescriptor(desc, font.pointSize, nil) as PlatformFont
    }

    static func platform(_ size: CGFloat, _ weight: Weight = .regular) -> PlatformFont {
        let size = size * AccountRuntime.fontScale  // PREF-06
        if let f = PlatformFont(name: "Inter-\(weight.rawValue)", size: size) { return f }
        let w: PlatformFont.Weight = switch weight {
        case .regular: .regular
        case .medium: .medium
        case .semibold: .semibold
        case .bold: .bold
        }
        return PlatformFont.systemFont(ofSize: size, weight: w)
    }
}

extension Font {
    static func inter(_ size: CGFloat, _ weight: Typeface.Weight = .regular) -> Font {
        Font(Typeface.platform(size, weight) as CTFont)
    }
}

enum DateText {
    nonisolated(unsafe) private static let short: DateFormatter = {
        let f = DateFormatter()
        f.setLocalizedDateFormatFromTemplate("MMM d")
        return f
    }()
    nonisolated(unsafe) private static let relative: RelativeDateTimeFormatter = {
        let f = RelativeDateTimeFormatter()
        f.unitsStyle = .short
        return f
    }()

    private static let shortCache = OSAllocatedUnfairLock<[Int: String]>(initialState: [:])

    /// "Dec 7", memoised per calendar day (row models call this thousands of times).
    static func short(_ d: Date) -> String {
        let day = Int((d.timeIntervalSince1970 + Double(TimeZone.current.secondsFromGMT(for: d))) / 86_400)
        if let s = shortCache.withLock({ $0[day] }) { return s }
        let s = short.string(from: d)
        shortCache.withLock { $0[day] = s }
        return s
    }
    static func relative(_ d: Date) -> String {
        abs(d.timeIntervalSinceNow) < 60 ? "just now" : relative.localizedString(for: d, relativeTo: Date())
    }
}
