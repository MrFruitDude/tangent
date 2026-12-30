import SwiftUI
import TangentKit

// Places in Settings for parts that are built elsewhere. Each is swapped in one line, here, and
// nothing around it changes.

#if os(macOS)
/// Preferences › This Mac: keep Tangent running in the background.
struct BackgroundModePlace: View {
    var body: some View {
        BackgroundModeSettings()  // macOS/BackgroundMode.swift
    }
}
#endif
