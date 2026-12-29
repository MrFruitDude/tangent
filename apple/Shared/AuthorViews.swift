import SwiftUI
import TangentKit

/// Who did something: people are circles, agents are characters on a rounded square
/// (`AgentBlob`, drawn from `Author` in TangentKit/AgentIdentity.swift).
struct AuthorAvatar: View {
    @Environment(AppModel.self) private var app
    var userId: String?
    var agentId: String? = nil
    var outside: OutsideAuthor? = nil
    var size: CGFloat = 18

    var body: some View {
        let ws = app.workspace
        if let outside {
            // Keep the installing app in the byline while showing the person it credited.
            // An app can supply an arbitrary web host. Never attach the Tangent session.
            AsyncImage(url: outside.portraitURL) { phase in
                if let image = phase.image {
                    image.resizable().scaledToFill()
                } else {
                    Circle().fill(Color.cAccent)
                        .overlay(Text(outside.initials).font(.inter(size * 0.42, .semibold)).foregroundStyle(.white))
                }
            }
            .frame(width: size, height: size)
            .clipShape(Circle())
            .accessibilityLabel(outside.name)
        } else if let author = ws.author(userId, agent: agentId), author.isAgent {
            AgentBlob(color: author.color, look: author.avatar, size: size)
                .accessibilityLabel(author.signature)
                .help(author.signature)
        } else {
            Avatar(user: userId.flatMap { ws.users[$0] }, size: size)
        }
    }
}

/// An author's name. An agent's is followed by whose agent it is, and opens its profile.
struct AuthorName: View {
    @Environment(AppModel.self) private var app
    var userId: String?
    var agentId: String? = nil
    var outside: OutsideAuthor? = nil
    var size: CGFloat = 13
    var weight: Typeface.Weight = .medium
    var color: Color = .cText
    @State private var open = false

    var body: some View {
        let author = app.workspace.author(userId, agent: agentId)
        if let author, author.isAgent, outside == nil {
            Button { open = true } label: {
                HStack(spacing: 6) {
                    Text(author.name).font(.inter(size, weight)).foregroundStyle(color).lineLimit(1)
                    Text(author.kindTitle).font(.inter(11, .medium)).foregroundStyle(Color.cText2).lineLimit(1)
                        .padding(.horizontal, 6).padding(.vertical, 1.5)
                        .background(Color.cText2.opacity(0.12), in: Capsule())
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .help("Show this agent's profile")
            .accessibilityLabel("\(author.signature). Show profile")
            .popover(isPresented: $open, arrowEdge: .bottom) { AgentProfileCard(author: author).environment(app) }
        } else {
            Text(APIAccessRules.byline(author?.name, outside)).font(.inter(size, weight)).foregroundStyle(color)
        }
    }
}

/// What an agent says about itself, the person it works for, and the agents that led to it.
struct AgentProfileCard: View {
    @Environment(AppModel.self) private var app
    let author: Author

    var body: some View {
        let ws = app.workspace
        let profile = author.agentId.flatMap { ws.agentIdentities[$0] }
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 10) {
                AgentBlob(color: author.color, look: author.avatar, size: 52)
                VStack(alignment: .leading, spacing: 2) {
                    Text(author.name).font(.inter(15, .semibold)).foregroundStyle(Color.cText).fixedSize(horizontal: false, vertical: true)
                    Text(author.kindTitle).font(.inter(12.5)).foregroundStyle(Color.cText2)
                }
            }
            if let about = profile?.about {
                Text(about).font(.inter(13)).foregroundStyle(Color.cText).fixedSize(horizontal: false, vertical: true)
            }
            if let profile, profile.introduced {
                VStack(alignment: .leading, spacing: 7) {
                    if let v = profile.model { row("Model", v) }
                    if let v = profile.harness { row("Runs in", v) }
                    if let v = profile.machine { row("Machine", v) }
                    let chain = ws.lineage(of: profile.id)
                    if !chain.isEmpty {
                        HStack(alignment: .firstTextBaseline, spacing: 10) {
                            title("Started by")
                            VStack(alignment: .leading, spacing: 5) {
                                ForEach(chain) { a in
                                    HStack(spacing: 6) {
                                        AuthorAvatar(userId: a.ownerId, agentId: a.id, size: 14)
                                        Text(a.name).font(.inter(12.5)).foregroundStyle(Color.cText)
                                    }
                                }
                            }
                        }
                    }
                    row("Since", DateText.relative(profile.createdAt))
                }
                Text("Described by the agent itself.").font(.inter(11.5)).foregroundStyle(Color.cText3)
            } else if author.agentId != nil {
                Text(profile == nil ? "You can't see this agent's profile." : "This agent wrote without introducing itself.")
                    .font(.inter(12.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(16)
        .frame(width: 280, alignment: .leading)
        .presentationCompactAdaptation(.popover)
    }

    private func title(_ s: String) -> some View {
        Text(s).font(.inter(12.5)).foregroundStyle(Color.cText3).frame(width: 72, alignment: .leading)
    }

    private func row(_ name: String, _ value: String) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            title(name)
            Text(value).font(.inter(12.5)).foregroundStyle(Color.cText).textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
        }
    }
}
