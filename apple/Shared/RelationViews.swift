import SwiftUI
import TangentKit

/// An issue's relations, grouped the way people read them: what blocks it, what it blocks,
/// related issues and duplicates. Each row opens the other issue; the menu adds one more.
struct IssueRelationsSection: View {
    @Environment(AppModel.self) private var app
    let issueId: String

    var body: some View {
        let ws = app.workspace
        let links = ws.links(of: issueId)
        // People the issue reached only through a share view its relations (TEAM-17).
        let edits = IssueSharingRules.mayRestructure(ws, [issueId]) && ws.issues[issueId]?.archivedAt == nil
        let groups: [(String, String, [IssueRelation])] = [
            ("Blocked by", "octagon-x", links.blockedBy),
            ("Blocking", "flag", links.blocking),
            ("Related", "git-compare-arrows", links.related),
            ("Duplicate of", "copy", links.duplicateOf),
            ("Duplicated by", "copy", links.duplicates),
        ].filter { !$0.2.isEmpty }

        if edits || !groups.isEmpty {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text("Relations").font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                Spacer()
                if edits { addMenu }
            }
            .padding(.bottom, groups.isEmpty ? 0 : 4)
            ForEach(groups, id: \.0) { title, glyph, rels in
                VStack(alignment: .leading, spacing: 0) {
                    HStack(spacing: 6) {
                        Glyph(name: glyph, size: 12).foregroundStyle(title == "Blocked by" ? Color(hexString: "#EB5757") : Color.cText3)
                        Text(title).font(.inter(12)).foregroundStyle(Color.cText3)
                    }
                    .padding(.top, 8).padding(.bottom, 2)
                    ForEach(rels) { r in row(r, edits: edits) }
                }
            }
        }
        .padding(.top, 22)
        }
    }

    private var addMenu: some View {
        Menu {
            ForEach(RelationPick.allCases, id: \.self) { kind in
                Button(kind.command) { app.palette = .relate(kind, issueId) }
            }
            Divider()
            Button("New related issue") { app.startRelatedIssue(of: issueId) }
        } label: {
            Image(systemName: "plus").font(.system(size: 12, weight: .medium)).foregroundStyle(Color.cText3)
                .frame(width: 22, height: 22).contentShape(Rectangle())
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("Add relation").accessibilityLabel("Add relation")
    }

    @ViewBuilder private func row(_ r: IssueRelation, edits: Bool) -> some View {
        let ws = app.workspace
        if let other = ws.other(r, from: issueId) {
            HStack(spacing: 6) {
                Button { app.open(other.id) } label: {
                    // The sub-issue rows' order and height just above: identifier, status, title.
                    HStack(spacing: 10) {
                        Text(ws.identifier(other)).font(.inter(12.5)).foregroundStyle(Color.cText3).monospacedDigit()
                            .lineLimit(1).frame(width: IssueIdentifierColumn.width(issue: issueId, in: ws), alignment: .leading)
                        StatusIcon(state: ws.states[other.stateId])
                        Text(other.title).font(.inter(13.5, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                        Spacer(minLength: 8)
                        Avatar(user: other.assigneeId.flatMap { ws.users[$0] })
                    }
                    .frame(height: 34).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                if edits {
                    Button { ws.removeRelation(r.id) } label: {
                        Glyph(name: "x", size: 12).foregroundStyle(Color.cText3).frame(width: 24, height: 24).contentShape(Rectangle())
                    }
                    .buttonStyle(.plain).help("Remove relation").accessibilityLabel("Remove relation")
                }
            }
            .contextMenu { if edits { Button("Remove relation", role: .destructive) { ws.removeRelation(r.id) } } }
        }
    }
}
