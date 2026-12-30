import SwiftUI

extension View {
    /// Text that can be selected and copied, but is read as `label` ("Project identifier P-TNG-1").
    ///
    /// Use this wherever selectable text needs its own label. Never put `.accessibilityLabel` on text with
    /// `.textSelection(.enabled)`, on a plain stack around it, or on text in a view that turns selection
    /// on: on macOS (seen on 27.2) AppKit draws the text, and when a client such as a window manager, a
    /// dictation app or VoiceOver is already reading the window as the text appears, SwiftUI asks AppKit
    /// for the label, AppKit asks SwiftUI, and the app dies of a stack overflow. Here clients
    /// read a stand-in text instead, so nothing overrides the label of the AppKit view.
    /// A label on an element of its own (`.accessibilityElement(children:)`, a button) is safe.
    /// tools/check-accessibility.sh reads the main pages this way.
    func selectableText(readAs label: String) -> some View {
        #if os(macOS)
        textSelection(.enabled).accessibilityRepresentation { Text(label).textSelection(.disabled) }
        #else
        textSelection(.enabled).accessibilityLabel(label)
        #endif
    }
}
