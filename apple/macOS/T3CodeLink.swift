import AppKit
import TangentKit

/// Opens drafts in the T3 Code app on this Mac (PullRequestFix.swift).
@MainActor enum T3CodeLink {
    /// Whether an app on this Mac answers T3 Code's links.
    static var isInstalled: Bool {
        URL(string: "t3code://new").flatMap { NSWorkspace.shared.urlForApplication(toOpen: $0) } != nil
    }

    /// False when nothing opened it.
    @discardableResult static func send(_ fix: PullRequestFix) -> Bool {
        guard isInstalled, let url = fix.link() else { return false }
        return NSWorkspace.shared.open(url)
    }
}
