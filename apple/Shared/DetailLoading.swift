import SwiftUI
import TangentKit

// Showing an issue or page whose text and comments the server keeps (TangentKit
// `Workspace+Details.swift`). Almost always they are here before the click: rows on screen, under
// the pointer and under the keyboard are fetched ahead. When not, the page opens at once with
// what is known, and quiet lines stand in for the rest.

extension View {
    /// Keeps the text and comments of `ref` in memory while this view is on screen, and fetches
    /// them when they aren't on this device. Put it on whatever shows them.
    func holdsDetail(_ ref: DetailRef) -> some View { modifier(DetailHolder(ref: ref)) }
}

private struct DetailHolder: ViewModifier {
    @Environment(AppModel.self) private var app
    let ref: DetailRef
    @State private var holder = UUID()

    func body(content: Content) -> some View {
        content
            .onAppear { app.workspace.hold(ref, by: holder) }
            .onChange(of: ref) { old, new in
                app.workspace.hold(new, by: holder)
                app.workspace.release(old, by: holder)
            }
            .onDisappear { app.workspace.release(ref, by: holder) }
    }
}

/// Stands in for text that is on its way: faint lines, or a sentence when it can't be read.
struct DetailPlaceholder: View {
    @Environment(AppModel.self) private var app
    let ref: DetailRef
    var lines = 3

    var body: some View {
        Group {
            if case .unavailable(let reason) = app.workspace.detailState(ref) {
                HStack(spacing: 8) {
                    Text(reason).font(.inter(13)).foregroundStyle(Color.cText3)
                    Button("Try again") { app.workspace.summon(ref) }.buttonStyle(.plain).font(.inter(13, .medium)).foregroundStyle(Color.cText2)
                }
            } else {
                QuietLines(count: lines)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// Faint lines where something isn't known yet, such as a field an updated server just gained
/// (`Workspace.rowsAreCurrent`).
struct QuietLines: View {
    var count = 1
    var width: CGFloat = 460
    @State private var visible = false

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            ForEach(0..<count, id: \.self) { n in
                RoundedRectangle(cornerRadius: 3).fill(Color.cHover)
                    .frame(maxWidth: count > 1 && n == count - 1 ? width / 2 : width - CGFloat(n % 2) * 60).frame(height: 9)
            }
        }
        // Most loads finish sooner than this: nothing flashes.
        .opacity(visible ? 1 : 0)
        .task { try? await Task.sleep(for: .milliseconds(200)); visible = true }
        .accessibilityElement().accessibilityLabel("Loading")
    }
}

extension AppModel {
    /// Copying an issue copies its text (and with `children`, its sub-issues'): run `action` once
    /// they are here.
    func withFullText(_ id: String, children: Bool = false, _ action: @escaping @MainActor () -> Void) {
        sync.whenReady(workspace.duplicationPlan(id, includeChildren: children).map { .issue($0.id) }, action)
    }

    /// Runs `work`, which reads the text of issue `id`, once that is here: at once when it is on
    /// this device (the result is returned), else by itself as soon as it arrives (nil).
    func withText<T>(of id: String, _ work: @escaping @MainActor () -> T?) -> T? {
        var result: T?
        sync.whenReady([.issue(id)]) { result = work() }
        return result
    }
}
