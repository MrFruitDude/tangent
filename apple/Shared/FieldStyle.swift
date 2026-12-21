import SwiftUI

// The shared field style (desktop look pass round 2): every text field's placeholder is drawn in
// ink 3. SwiftUI draws a field's title as its placeholder in the field's own foreground, so a
// field styled `.foregroundStyle(Color.cText)` showed its placeholder in near-ink and it read
// as a value already filled in (look-settings.md, S6).
//
// These two types shadow SwiftUI's `TextField` and `SecureField` inside the app's modules, so
// every existing `TextField("Title", text: $value)` gets the placeholder ink without a change at
// its call site. Each keeps SwiftUI's field underneath (the title stays its accessibility label)
// and only adds the prompt. `SwiftUI.TextField` still reaches the original where one is needed.

/// The placeholder text of every field: the title, in ink 3.
enum FieldPlaceholder {
    static func text(_ title: String) -> Text { Text(title).foregroundStyle(Color.cText3) }
}

/// SwiftUI's `TextField` with its placeholder in ink 3 (`FieldPlaceholder`).
struct TextField<Label: View>: View {
    private let field: SwiftUI.TextField<Label>
    var body: some View { field }
}

extension TextField where Label == Text {
    init(_ title: String, text: Binding<String>) {
        field = SwiftUI.TextField(title, text: text, prompt: FieldPlaceholder.text(title))
    }

    init(_ title: String, text: Binding<String>, axis: Axis) {
        field = SwiftUI.TextField(title, text: text, prompt: FieldPlaceholder.text(title), axis: axis)
    }

    /// A field whose placeholder differs from its title (an explicit prompt is kept as given).
    init(_ title: String, text: Binding<String>, prompt: Text?) {
        field = SwiftUI.TextField(title, text: text, prompt: prompt)
    }

    init(_ title: String, text: Binding<String>, prompt: Text?, axis: Axis) {
        field = SwiftUI.TextField(title, text: text, prompt: prompt, axis: axis)
    }

    init<F: ParseableFormatStyle>(_ title: String, value: Binding<F.FormatInput>, format: F) where F.FormatOutput == String {
        field = SwiftUI.TextField(title, value: value, format: format, prompt: FieldPlaceholder.text(title))
    }
}

/// SwiftUI's `SecureField` with its placeholder in ink 3 (`FieldPlaceholder`).
struct SecureField<Label: View>: View {
    private let field: SwiftUI.SecureField<Label>
    var body: some View { field }
}

extension SecureField where Label == Text {
    init(_ title: String, text: Binding<String>) {
        field = SwiftUI.SecureField(title, text: text, prompt: FieldPlaceholder.text(title))
    }

    init(_ title: String, text: Binding<String>, prompt: Text?) {
        field = SwiftUI.SecureField(title, text: text, prompt: prompt)
    }
}
