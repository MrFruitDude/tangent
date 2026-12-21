import SwiftUI
import TangentKit

/// My saved issue drafts and unsent comments (ISS-10). They are mine alone, follow me to every
/// device, and the server removes each one six months after its last edit.
struct DraftsPage: View {
    @Environment(AppModel.self) private var app
    var compact = false

    var body: some View {
        let ws = app.workspace
        let drafts = ws.myDrafts
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                if !compact {
                    Text("Drafts").font(.inter(22, .semibold)).foregroundStyle(Color.cText).padding(.bottom, 6)
                }
                Text("Issues you saved for later and comments you have not sent. Only you see them, on each of your devices. A draft is removed \(Draft.expiryDays / 30) months after you last edit it.")
                    .font(.inter(12.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                    .padding(.bottom, 18)
                if drafts.isEmpty {
                    VStack(spacing: 8) {
                        Glyph(name: "square-pen", size: 24).foregroundStyle(Color.cText3)
                        Text("No drafts").font(.inter(14, .medium)).foregroundStyle(Color.cText)
                        Text("Use Save draft in the new-issue window (⌘S), or start a comment and leave it.")
                            .font(.inter(12.5)).foregroundStyle(Color.cText3).multilineTextAlignment(.center)
                    }
                    .frame(maxWidth: .infinity).padding(.vertical, 48)
                } else {
                    VStack(spacing: 0) {
                        ForEach(Array(drafts.enumerated()), id: \.element.id) { i, d in
                            DraftRow(draft: d, last: i == drafts.count - 1)
                        }
                    }
                    .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
                    .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
                }
            }
            .padding(.horizontal, compact ? 16 : 40).padding(.vertical, compact ? 16 : 32)
            .frame(maxWidth: 820, alignment: .leading)
            .frame(maxWidth: .infinity)
        }
        .background(Color.cPanel)
    }
}

struct DraftRow: View {
    @Environment(AppModel.self) private var app
    let draft: Draft
    var last = false

    var body: some View {
        let ws = app.workspace
        let issue = draft.issueId.flatMap { ws.issues[$0] }
        HStack(alignment: .top, spacing: 12) {
            Glyph(name: draft.kind == .issue ? "square-pen" : "message-square", size: 15).foregroundStyle(Color.cText2).padding(.top, 2)
            VStack(alignment: .leading, spacing: 3) {
                switch draft.kind {
                case .issue:
                    Text(draft.title.isEmpty ? "Untitled issue" : draft.title).font(.inter(13.5, .medium))
                        .foregroundStyle(draft.title.isEmpty ? Color.cText3 : Color.cText).lineLimit(1)
                case .comment:
                    HStack(spacing: 6) {
                        Text("Comment on").foregroundStyle(Color.cText3)
                        if let issue {
                            Text(ws.identifier(issue)).foregroundStyle(Color.cText2)
                            Text(issue.title).foregroundStyle(Color.cText).lineLimit(1)
                        }
                    }
                    .font(.inter(13.5, .medium))
                }
                let preview = (draft.kind == .issue ? Placeholders.strip(draft.body) : draft.body)
                    .replacingOccurrences(of: #"(?m)^\s*(#{1,6}|[-*+]|\d+\.)\s+"#, with: "", options: .regularExpression)
                    .split(separator: "\n").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }.joined(separator: " · ")
                if !preview.isEmpty {
                    Text(preview).font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(1)
                }
                Text(meta(ws)).font(.inter(12)).foregroundStyle(Color.cText3)
            }
            Spacer(minLength: 8)
            Button { app.openDraft(draft) } label: {
                Text("Open").font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                    .padding(.horizontal, 10).frame(height: 26)
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
            }
            .buttonStyle(.plain)
            Button { ws.deleteDraft(draft.id) } label: {
                Glyph(name: "trash-2", size: 14).foregroundStyle(Color.cText3).frame(width: 26, height: 26)
            }
            .buttonStyle(.plain).help("Delete draft")
        }
        .padding(.horizontal, 14).padding(.vertical, 12)
        .contentShape(Rectangle())
        .onTapGesture(count: 2) { app.openDraft(draft) }
        .overlay(alignment: .bottom) { if !last { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline).padding(.leading, 14) } }
    }

    private func meta(_ ws: Workspace) -> String {
        var parts: [String] = []
        if draft.kind == .issue, let team = draft.teamId.flatMap({ ws.teams[$0] }) { parts.append(team.key) }
        if draft.kind == .issue, let t = IssueFields(json: draft.fields)?.templateId.flatMap({ ws.templates[$0] }) { parts.append(t.name) }
        parts.append("Edited \(DateText.relative(draft.updatedAt))")
        let days = max(0, Int(draft.expires().timeIntervalSinceNow / 86_400))
        parts.append(days > 60 ? "kept until \(DateText.short(draft.expires()))" : "removed in \(days) day\(days == 1 ? "" : "s")")
        return parts.joined(separator: " · ")
    }
}
