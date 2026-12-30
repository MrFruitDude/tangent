import SwiftUI
import TangentKit

/// My commit signing key. Not listed in Settings: the coding session that needs a key links here.
struct CodeReviewsSettingsPage: View {
    var body: some View {
        Text("Commit signing").font(.inter(22, .semibold)).foregroundStyle(Color.cText).padding(.bottom, 24)
        CommitSigningSection().id("code-signing")  // REV-27 (AgentReviewViews.swift)
    }
}
