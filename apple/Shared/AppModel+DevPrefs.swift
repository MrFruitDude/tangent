import SwiftUI
import TangentKit
#if os(macOS)
import AppKit
#else
import UIKit
#endif

/// The system clipboard, for interactive use. Automated runs use a `RecordingPasteboard`
/// instead (AppModel.pasteboard), so they never write to it.
@MainActor
final class SystemPasteboard: TextPasteboard {
    func setString(_ text: String) {
        #if os(macOS)
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
        #else
        UIPasteboard.general.string = text
        #endif
    }
}

/// Opening coding tools and pull requests (wave 19, `git-dev-prefs`: GIT-21, GIT-30, REV-28 to
/// REV-31). URLs open through `openExternal`, which automated runs only record.
@MainActor
@Observable
final class DevPrefsUI {
    static let shared = DevPrefsUI()
    /// The last URL a tool link or pull request would open, for automation.
    var lastOpened: URL?
    /// The last script run: its launch and what happened.
    var lastScript: (launch: ScriptLaunch, result: String)?
    /// The last tool used from the Work on issue menu (`link:<id>`, `prompt` or `script`).
    var lastTool: String?
    /// What the last action reported, shown under that issue's Work on issue button.
    var notice: (issueId: String, text: String)?
    /// The last built-in tool opened (ISS-39): the link, or the terminal command (AIAgentsViews.swift).
    var lastBuiltin: BuiltinToolLaunch?
    /// Automated runs keep the terminal tools' folder here instead of UserDefaults.
    var automationWorkDir: String?

    func openExternal(_ url: URL) {
        lastOpened = url
        guard !AppModel.automated else { return }
        #if os(macOS)
        NSWorkspace.shared.open(url)
        #else
        UIApplication.shared.open(url)
        #endif
    }
}

extension AppModel {
    /// True while ⌥ is held: the action this time doesn't move the issue to started (GIT-30,
    /// REV-30). Automated runs never read the real keyboard; their verbs say `skip`.
    static var skipStartHeld: Bool {
        #if os(macOS)
        guard !automated else { return false }
        return NSEvent.modifierFlags.contains(.option)
        #else
        return false
        #endif
    }

    /// Copy as prompt (REV-30) for the focused or open issue.
    @discardableResult
    func copyIssuePrompt(skipStart: Bool? = nil) -> String? {
        guard let id = targetIssueIds.first else { return nil }
        let skip = skipStart ?? Self.skipStartHeld
        return withText(of: id) { [self] in
            let prompt = workspace.copyPrompt(id, to: pasteboard, server: sync.config?.url, skipStart: skip)
            if prompt != nil { DevPrefsUI.shared.lastTool = "prompt"; DevPrefsUI.shared.notice = (id, "Copied the issue as a prompt") }
            return prompt
        }
    }

    /// A custom tool link (REV-28) for the focused or open issue.
    @discardableResult
    func openIssue(in link: CodingToolLink, skipStart: Bool? = nil) -> URL? {
        guard let id = targetIssueIds.first else { return nil }
        let skip = skipStart ?? Self.skipStartHeld
        return withText(of: id) { [self] in
            guard let url = workspace.openInTool(id, link: link, server: sync.config?.url, skipStart: skip) else { return nil }
            DevPrefsUI.shared.lastTool = "link:\(link.id)"
            DevPrefsUI.shared.notice = (id, "Opened in \(link.name)")
            DevPrefsUI.shared.openExternal(url)
            return url
        }
    }

    /// Where a click on a pull request attachment goes (REV-31): nil opens Tangent's own view.
    func pullRequestDestination(_ a: Attachment, inAppAvailable: Bool) -> URL? {
        PRLinks.destination(url: a.url, repo: a.prRepo, number: a.prNumber, choice: workspace.mySettings.prOpenIn, inAppAvailable: inAppAvailable)
    }
}
