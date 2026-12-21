import SwiftUI
import TangentKit
#if os(macOS)
import AppKit
#else
import UIKit
#endif

/// How a pull request's state reads and which colour marks it.
enum PRState {
    static func title(_ state: String?) -> String {
        switch state {
        case "draft": "Draft"
        case "review_requested": "Review requested"
        case "changes_requested": "Changes requested"
        case "approved": "Approved"
        case "merged": "Merged"
        case "closed": "Closed"
        default: "Open"
        }
    }

    static func color(_ state: String?) -> Color {
        switch state {
        case "draft", "closed": Color(hexString: "#8A8F98")
        case "merged": Color(hexString: "#8E6CEF")
        case "approved": Color(hexString: "#2F9E6E")
        case "changes_requested": Color(hexString: "#E5484D")
        default: Color(hexString: "#3FA66B")
        }
    }

    static func symbol(_ state: String?) -> String {
        switch state {
        case "merged": "arrow.triangle.merge"
        case "closed": "xmark.circle"
        default: "arrow.triangle.pull"
        }
    }
}

/// Pull requests, links and files on an issue, each opening on click and removable from its
/// menu. Pull requests show their live state as the connector reports it.
struct AttachmentsSection: View {
    @Environment(AppModel.self) private var app
    let issueId: String

    var body: some View {
        let items = app.workspace.visibleAttachments(for: issueId)
        let editable = app.workspace.issues[issueId]?.archivedAt == nil
        if items.isEmpty {
            if editable { AddLinkRow(issueId: issueId).padding(.top, 14) }
        } else {
            VStack(alignment: .leading, spacing: 4) {
                ForEach(items) { a in
                    AttachmentRow(attachment: a)
                    // A pull request's changes, for repositories with code access (GitHubAppViews.swift).
                    if GitHubUI.shared.diffOpen == a.id { PRDiffPanel().padding(.bottom, 4) }
                }
                if editable { AddLinkRow(issueId: issueId).padding(.top, 2) }
            }
            .padding(.top, 18)
            // Which repositories have code access, for the pull requests' changes buttons.
            .task(id: app.workspace.meId) {
                if GitHubUI.shared.state == nil && items.contains(where: { $0.kind == .pullRequest }) { await GitHubUI.shared.load(app) }
            }
            // Attachments with messages or attributes open their detail (AttachmentDetailSheet.swift).
            .sheet(item: Binding(
                get: { AttachmentDetailPresenter.shared.attachmentId.flatMap { id in items.first { $0.id == id } } },
                set: { if $0 == nil { AttachmentDetailPresenter.shared.attachmentId = nil } }
            )) { a in
                AttachmentDetailSheet(attachment: a) { AttachmentDetailPresenter.shared.attachmentId = nil }
            }
        }
    }
}

struct AttachmentRow: View {
    @Environment(AppModel.self) private var app
    @Environment(\.openURL) private var openURL
    let attachment: Attachment
    @State private var hovering = false

    var body: some View {
        let a = attachment
        let editable = app.workspace.issues[a.issueId]?.archivedAt == nil
        Button { open() } label: {
            HStack(spacing: 10) {
                icon
                    .frame(width: 18)
                VStack(alignment: .leading, spacing: 1) {
                    Text(a.title ?? a.url ?? "Attachment").font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                    if let sub = subtitle { Text(sub).font(.inter(11.5)).foregroundStyle(Color.cText3).lineLimit(1) }
                }
                Spacer(minLength: 8)
                if a.kind == .pullRequest {
                    // Reviewers, previews and checks (CodeHostViews.swift).
                    if editable && a.isSuggestion { PRSuggestionActions(attachmentId: a.id) }
                    let previews = a.previews()
                    if !previews.isEmpty { PRPreviewButton(previews: previews) { openURL($0) } }
                    if !a.reviewers.isEmpty { PRReviewerStack(reviewers: a.reviewers) }
                    if hasCode {
                        Button { Task { await GitHubUI.shared.toggleDiff(app, a) } } label: {
                            Image(systemName: "plus.forwardslash.minus").font(.system(size: 11, weight: .semibold)).foregroundStyle(Color.cText3)
                                .frame(width: 22, height: 20).background(Color.cPanel, in: RoundedRectangle(cornerRadius: 5))
                        }
                        .buttonStyle(.plain).help(GitHubUI.shared.diffOpen == a.id ? "Hide changes" : "Show changes")
                    }
                    PRChecksMark(checks: a.checks).font(.system(size: 12))
                    Text(PRState.title(a.prState)).font(.inter(11.5, .medium)).foregroundStyle(PRState.color(a.prState))
                        .padding(.horizontal, 7).frame(height: 20)
                        .background(PRState.color(a.prState).opacity(0.12), in: Capsule())
                }
            }
            .padding(.horizontal, 10).frame(height: 44)
            .background(RoundedRectangle(cornerRadius: 8).fill(hovering ? Color.cHover : Color.clear))
            .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hovering = $0 }
        .contextMenu {
            Button("Open") { open() }
            if a.kind == .pullRequest, let u = app.pullRequestDestination(a, inAppAvailable: false) {
                // REV-31: GitHub, or Graphite when I chose it.
                Button(app.workspace.mySettings.prOpenIn == .graphite && u.host == "app.graphite.dev" ? "Open on Graphite" : "Open on \(a.codeHostName)") { DevPrefsUI.shared.openExternal(u) }
            }
            if !a.detail.isEmpty { Button("Show details") { AttachmentDetailPresenter.shared.attachmentId = a.id } }
            if editable && a.isSuggestion {
                Button("Link to this issue") { app.workspace.acceptSuggestion(a.id) }
                Button("Dismiss suggestion") { app.workspace.dismissSuggestion(a.id) }
            }
            ForEach(a.previews()) { p in Button("Open \(p.label)") { openURL(p.url) } }
            if hasCode { Button(GitHubUI.shared.diffOpen == a.id ? "Hide changes" : "Show changes") { Task { await GitHubUI.shared.toggleDiff(app, a) } } }
            if let url = a.url, a.kind != .file { Button("Copy link") { app.copy(url) } }
            if editable {
                Divider()
                Button(a.kind == .pullRequest ? "Remove pull request" : "Remove", role: .destructive) { app.workspace.deleteAttachment(a.id) }
            }
        }
        .accessibilityLabel([a.title, subtitle, a.kind == .pullRequest ? PRState.title(a.prState) : nil].compactMap { $0 }.joined(separator: ", "))
    }

    /// A GitHub pull request in a repository with code access: its changes can open.
    private var hasCode: Bool {
        attachment.kind == .pullRequest && attachment.prRepo.map { GitHubUI.shared.state?.codeAccess($0) ?? false } ?? false
    }

    /// The second line as the row shows it.
    var subtitle: String? { Self.subtitle(attachment, channelNames: app.slackChannelNames, format: app.workspace.mySettings.gitAttachmentFormat) }

    /// The second line for an attachment (automation reads it too). Pull requests and commits
    /// name their repository unless I chose titles alone (GIT-21).
    static func subtitle(_ a: Attachment, channelNames: [String: String], format: GitAttachmentFormat = .titleRepo) -> String? {
        switch a.kind {
        case .pullRequest, .commit:
            let base = a.codeLine(format)
            let target = a.kind == .pullRequest ? a.targetBranch.flatMap { $0 == "main" || $0 == "master" ? nil : "into \($0)" } : nil
            return ([base, target, a.prLink?.phrase].compactMap { $0 }).joined(separator: " · ")
        case .link:
            // An external link names its product first ("Zendesk #4512 · Open"); a Slack
            // message its channel ("#support · Slack message"), TangentKit `externalLinkLine`.
            return a.externalLinkLine(detail: a.displaySubtitle(), channelNames: channelNames)
        case .file: return a.displaySubtitle()
        }
    }

    @ViewBuilder private var icon: some View {
        switch attachment.kind {
        case .pullRequest:
            Image(systemName: PRState.symbol(attachment.prState)).font(.system(size: 13, weight: .medium)).foregroundStyle(PRState.color(attachment.prState))
        case .commit: Image(systemName: "circle.and.line.horizontal").font(.system(size: 12.5)).foregroundStyle(Color.cText2)
        case .link: Image(systemName: "link").font(.system(size: 12.5)).foregroundStyle(Color.cText2)
        case .file: Image(systemName: "doc").font(.system(size: 12.5)).foregroundStyle(Color.cText2)
        }
    }

    /// A GitHub pull request in a repository with code access opens in the PR view (the Mac
    /// app for now; iOS opens GitHub).
    private var prRef: PRRef? {
        #if os(macOS)
        hasCode ? PRRef(attachment: attachment) : nil
        #else
        nil
        #endif
    }

    private func open() {
        // REV-31: a pull request opens where I chose; Tangent's own view when it can show it.
        if attachment.kind == .pullRequest, let url = app.pullRequestDestination(attachment, inAppAvailable: prRef != nil) {
            DevPrefsUI.shared.openExternal(url)
            return
        }
        if let ref = prRef { Task { await PRDetailUI.shared.open(ref, app) }; return }
        AttachmentActions.activate(attachment) { openURL($0) }
    }
}

/// "Add link": paste an address (a Slack message, a doc, a ticket) and it becomes a link on the
/// issue. The server works out where it points (`external_links.rs`); nothing is sent there.
struct AddLinkRow: View {
    @Environment(AppModel.self) private var app
    let issueId: String
    @State private var editing = false
    @State private var url = ""
    @FocusState private var focused: Bool

    var body: some View {
        if ChatConnectorsUI.shared.discordLinkIssue == issueId {
            // Add link › Discord message (ChatConnectorViews.swift, INT-76).
            DiscordLinkField(issueId: issueId)
        } else if editing {
            HStack(spacing: 6) {
                Glyph(name: "link", size: 13).foregroundStyle(Color.cText3)
                TextField("Paste a link, then press Return", text: $url).textFieldStyle(.plain).font(.inter(12.5))
                    .focused($focused)
                    .onSubmit { if app.addIssueLink(issueId, url) != nil { url = ""; editing = false } }
                #if os(macOS)
                    .onExitCommand { url = ""; editing = false }
                #endif
            }
            .padding(.horizontal, 10).frame(height: 30)
            .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 7))
            .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
            .onAppear { focused = true }
        } else {
            Menu {
                Button("Link…") { editing = true }
                Button("Discord message…") { ChatConnectorsUI.shared.discordLinkIssue = issueId }
            } label: {
                Label("Add link", systemImage: "plus").font(.inter(12.5, .medium)).foregroundStyle(Color.cText3)
            }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        }
    }
}

extension AppModel {
    /// Add an http(s) address as a link on an issue. Returns the attachment id, or nil when the
    /// text isn't a web address.
    @discardableResult
    func addIssueLink(_ issueId: String, _ text: String, title: String? = nil) -> String? {
        let t = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let u = URL(string: t), ["http", "https"].contains(u.scheme?.lowercased() ?? ""), u.host != nil else { return nil }
        return workspace.addLink(issueId: issueId, url: t, title: title)
    }
}
