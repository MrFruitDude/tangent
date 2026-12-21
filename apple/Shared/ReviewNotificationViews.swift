import SwiftUI
import TangentKit

/// A pull request notification's detail in the inbox (REV-23): on the Mac, the pull request from
/// my reviews (macOS/ReviewViews.swift); otherwise, or when it is no longer in my list, what the
/// notification knew.
struct PullRequestNotificationDetail: View {
    @Environment(AppModel.self) private var app
    let notification: InboxNotification

    var body: some View {
        let ws = app.workspace
        let id = notification.data["pull_request"]?.string
        #if os(macOS)
        if let id, let pr = ws.pullRequests[id] {
            ReviewDetailPane(pr: pr).frame(maxWidth: .infinity)
        } else {
            fallback
        }
        #else
        let _ = (ws, id)
        fallback
        #endif
    }

    private var fallback: some View {
        PageEmpty(glyph: "git-pull-request", title: notification.pullRequestTitle ?? "Pull request",
                  detail: notification.pullRequestSentence + ".")
    }
}
