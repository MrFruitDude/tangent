import SwiftUI
import PhotosUI
import UIKit
import TangentKit

/// The phone composer's touch format bar: photos from the library, inline styles and line
/// blocks, all acting on a named Markdown editor.
struct ComposerFormatBar: View {
    let editor: String
    @State private var picks: [PhotosPickerItem] = []

    private var controller: MarkdownEditorController? { MarkdownEditorController.named(editor) }

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 2) {
                PhotosPicker(selection: $picks, maxSelectionCount: 6, matching: .images, photoLibrary: .shared()) {
                    ToolGlyph(symbol: "photo.on.rectangle")
                }
                .accessibilityLabel("Add photos")
                separator
                tool("bold", "Bold") { controller?.wrap("**") }
                tool("italic", "Italic") { controller?.wrap("*") }
                tool("underline", "Underline") { controller?.underline() }
                tool("strikethrough", "Strikethrough") { controller?.wrap("~~") }
                tool("chevron.left.forwardslash.chevron.right", "Code") { controller?.wrap("`") }
                tool("link", "Link") { controller?.link() }
                separator
                tool("list.bullet", "Bulleted list") { controller?.toggleLine(.bulleted) }
                tool("list.number", "Numbered list") { controller?.toggleLine(.numbered) }
                tool("checklist", "Checklist") { controller?.toggleLine(.checklist) }
                tool("text.quote", "Quote") { controller?.toggleLine(.quote) }
            }
            .padding(.horizontal, 12)
        }
        .onChange(of: picks) { _, items in
            guard !items.isEmpty else { return }
            picks = []
            Task { await attach(items) }
        }
    }

    /// Library photos arrive as HEIC or PNG; JPEG keeps them small and readable everywhere.
    private func attach(_ items: [PhotosPickerItem]) async {
        for (n, item) in items.enumerated() {
            guard let data = try? await item.loadTransferable(type: Data.self) else { continue }
            let jpeg = UIImage(data: data)?.jpegData(compressionQuality: 0.85) ?? data
            controller?.attachAtCaretOrEnd(jpeg, filename: items.count == 1 ? "Photo.jpg" : "Photo \(n + 1).jpg")
        }
    }

    private var separator: some View {
        Rectangle().fill(Color.cBorder).frame(width: 1, height: 18).padding(.horizontal, 4)
    }

    private func tool(_ symbol: String, _ label: String, action: @escaping () -> Void) -> some View {
        Button(action: action) { ToolGlyph(symbol: symbol) }
            .buttonStyle(.plain)
            .accessibilityLabel(label)
    }

}

private struct ToolGlyph: View {
    let symbol: String

    var body: some View {
        Image(systemName: symbol)
            .font(.system(size: 15, weight: .medium))
            .foregroundStyle(Color.cText2)
            .frame(width: 38, height: 36)
            .contentShape(Rectangle())
    }
}

/// The central compose button at the bottom of the phone's lists.
struct ComposeButton: ToolbarContent {
    let action: () -> Void

    var body: some ToolbarContent {
        ToolbarItemGroup(placement: .bottomBar) {
            Spacer()
            Button(action: action) {
                Label("New issue", systemImage: "square.and.pencil")
                    .labelStyle(.titleAndIcon)
                    .font(.inter(15, .semibold))
            }
            .buttonStyle(.borderedProminent)
            .buttonBorderShape(.capsule)
            .tint(Color.cAccent)
            Spacer()
        }
    }
}
