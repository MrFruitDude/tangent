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
                .agentHoverCard(author)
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
            .accessibilityLabel("\(author.signature). Show profile")
            .agentHoverCard(author)
            .popover(isPresented: $open, arrowEdge: .bottom) { AgentProfileCard(author: author).environment(app) }
        } else {
            Text(APIAccessRules.byline(author?.name, outside)).font(.inter(size, weight)).foregroundStyle(color)
        }
    }
}

/// What an agent says about itself and runs on, the person it works for, and the agents that led
/// to it. Shown on hover (AgentHoverCard.swift) and on a click or tap on its name.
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
            if let profile, let model = profile.modelTitle {
                HStack(spacing: 6) {
                    if let provider = profile.runsOn { AgentProviderLogo(provider: provider) }
                    Text(model).font(.inter(13.5, .medium)).foregroundStyle(Color.cText)
                    if let effort = profile.effortTitle { Text(effort).font(.inter(13.5, .medium)).foregroundStyle(Color.cText2) }
                }
                .lineLimit(1)
                .accessibilityElement(children: .ignore)
                .accessibilityLabel([profile.runsOn?.title, model, profile.effortTitle.map { "\($0) reasoning" }].compactMap { $0 }.joined(separator: ", "))
            }
            if let profile, profile.introduced {
                VStack(alignment: .leading, spacing: 7) {
                    HStack(spacing: 14) {
                        if let machine = profile.machine { fact("monitor", "Machine", machine) }
                        fact("clock", "Since", DateText.relative(profile.createdAt)).layoutPriority(1)
                    }
                    let chain = ws.lineage(of: profile.id)
                    if !chain.isEmpty {
                        HStack(alignment: .firstTextBaseline, spacing: 10) {
                            Text("Started by").font(.inter(12.5)).foregroundStyle(Color.cText3)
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
                }
                Text(profile.model == nil ? "Described by the agent itself. It hasn't said which model it runs on." : "Described by the agent itself.").fixedSize(horizontal: false, vertical: true).font(.inter(11.5)).foregroundStyle(Color.cText3)
            } else if author.agentId != nil {
                Text(profile == nil ? "You can't see this agent's profile." : "This agent wrote without introducing itself.")
                    .font(.inter(12.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(16)
        .frame(width: 280, alignment: .leading)
        .environment(\.showsAgentCards, false)
        .presentationCompactAdaptation(.popover)
    }

    /// An icon in place of a label; the label is its tooltip and what VoiceOver says.
    private func fact(_ icon: String, _ label: String, _ value: String) -> some View {
        HStack(spacing: 6) {
            Glyph(name: icon, size: 13).foregroundStyle(Color.cText3)
            Text(value).font(.inter(12.5)).foregroundStyle(Color.cText).lineLimit(1).truncationMode(.middle)
        }
        .help("\(label): \(value)")
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(label): \(value)")
    }
}

/// The logo of what an agent runs on.
struct AgentProviderLogo: View {
    let provider: AgentProvider
    var size: CGFloat = 15

    var body: some View {
        // The asset says whether a logo keeps its own colours or takes the text's.
        Image(provider.hasLogo ? "provider.\(provider.id)" : "lucide.cpu").resizable().interpolation(.high).scaledToFit()
            .frame(width: size, height: size)
            .foregroundStyle(provider.hasLogo ? Color.cText : Color.cText2)
            .accessibilityHidden(true)
    }
}
