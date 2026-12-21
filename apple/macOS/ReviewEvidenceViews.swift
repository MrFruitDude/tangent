import SwiftUI
import AVKit
import TangentKit

/// Keep the verification panel mounted when moving between the conversation and the diff.
struct ReviewEvidencePanel: View {
    @Environment(AppModel.self) private var app
    let detail: PullRequestDetail
    let sessions: [AgentSession]
    @State private var selected: ReviewEvidence?

    var body: some View {
        let ui = PRDetailUI.shared
        let files = ui.reviewFiles(detail, sessions, app)
        VStack(spacing: 0) {
            HStack {
                Text("Verification").font(.inter(13, .semibold)).foregroundStyle(Color.cText)
                if !files.isEmpty { Text("\(files.count)").font(.inter(12)).foregroundStyle(Color.cText3) }
                Spacer()
                Button { ui.evidenceOpen = false } label: { Glyph(name: "x", size: 14).frame(width: 22, height: 22) }
                    .buttonStyle(.plain).help("Close verification")
            }.padding(.horizontal, 16).frame(height: 44)
            Divider()
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 12) {
                    if files.isEmpty {
                        Text("No screenshots or recordings yet").font(.inter(12.5)).foregroundStyle(Color.cText3)
                    }
                    ForEach(files) { file in
                        Button { selected = file } label: {
                            HStack(spacing: 9) {
                                Image(systemName: MediaEmbed.kind(name: file.label, url: file.id) == .video ? "play.rectangle" : "photo")
                                    .font(.system(size: 14)).frame(width: 20)
                                VStack(alignment: .leading, spacing: 3) {
                                    Text(file.label).lineLimit(1).font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                                    Text(file.url.host ?? "").font(.inter(11.5)).foregroundStyle(Color.cText3).lineLimit(1)
                                }
                                Spacer()
                                Glyph(name: "chevron-right", size: 12)
                            }
                            .foregroundStyle(Color.cText2).padding(10).contentShape(Rectangle())
                            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 7))
                            .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
                        }.buttonStyle(.plain).accessibilityIdentifier("review-evidence-" + file.label)
                            .pointTarget("review|file|" + file.label)
                    }
                    ForEach(sessions) { session in
                        sessionSection(session)
                    }
                }
                .padding(16)
            }
        }.background(Color.cPanel)
        .sheet(item: $selected) { file in ReviewMediaPreview(file: file) }
    }

    @ViewBuilder private func sessionSection(_ session: AgentSession) -> some View {
        let ws = app.workspace
        let agent = ws.users[session.appUserId]
        Divider()
        HStack {
            Text(agent?.name ?? "Agent").font(.inter(13, .semibold)).foregroundStyle(Color.cText)
            Spacer()
            Text(session.status.label).font(.inter(12)).foregroundStyle(Color.cText3)
        }
        if let issue = session.issueId.flatMap({ ws.issues[$0] }) {
            Button {
                PRDetailUI.shared.close()
                app.open(issue.id)
            } label: {
                Text(ws.identifier(issue) + "  " + issue.title).font(.inter(12.5, .medium))
                    .foregroundStyle(Color.cText2).lineLimit(2).multilineTextAlignment(.leading)
            }.buttonStyle(.plain)
        }
        if let summary = session.summary {
            Text(summary).font(.inter(12.5)).foregroundStyle(Color.cText2).textSelection(.enabled)
        }
        ForEach(AgentSessionRules.visible(ws.agentActivities(session: session.id))) { activity in
            AgentActivityRow(activity: activity, agent: agent)
        }
    }
}

extension PRDetailUI {
    #if DEBUG
    static weak var previewPlayer: AVPlayer?
    static var playbackSeconds: Double { previewPlayer?.currentTime().seconds ?? 0 }
    #endif

    func reviewFiles(_ d: PullRequestDetail, _ sessions: [AgentSession], _ app: AppModel) -> [ReviewEvidence] {
        guard let server = app.sync.serverURL else { return [] }
        var markdown = [d.body ?? ""] + d.visibleActivity.map(\.body) + d.threads.flatMap { $0.comments.map(\.body) }
        for session in sessions {
            markdown += AgentSessionRules.visible(app.workspace.agentActivities(session: session.id)).map(\.body)
        }
        return ReviewEvidence.collect(links: sessions.flatMap(\.externalLinks), markdown: markdown, server: server)
    }
}

/// Never send a workspace credential to an external host or a redirect target.
private final class ReviewDownload: NSObject, URLSessionTaskDelegate {
    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest, completionHandler: @escaping @Sendable (URLRequest?) -> Void) {
        completionHandler(task.originalRequest?.value(forHTTPHeaderField: "Authorization") == nil &&
                          request.url?.scheme == "https" ? request : nil)
    }
}

struct ReviewMediaPreview: View {
    @Environment(AppModel.self) private var app
    @Environment(\.dismiss) private var dismiss
    let file: ReviewEvidence
    @State private var image: NSImage?
    @State private var movie: URL?
    @State private var player: AVPlayer?
    @State private var poster: NSImage?
    @State private var failed = false

    var body: some View {
        VStack(spacing: 14) {
            HStack {
                Text(file.label).lineLimit(1).font(.inter(14, .semibold)).foregroundStyle(Color.cText)
                Spacer()
                BarButton(title: "Done") { dismiss() }.keyboardShortcut(.cancelAction).pointTarget("review|preview|close")
            }
            Group {
                if let image {
                    Image(nsImage: image).resizable().scaledToFit()
                } else if let player {
                    if let poster {
                        Button {
                            self.poster = nil
                            player.play()
                        } label: {
                            Image(nsImage: poster).resizable().scaledToFit()
                                .overlay {
                                    Image(systemName: "play.circle.fill").font(.system(size: 54))
                                        .symbolRenderingMode(.palette).foregroundStyle(.white, .black.opacity(0.7))
                                }
                        }.buttonStyle(.plain).accessibilityLabel("Play recording").pointTarget("review|preview|play")
                    } else {
                        VideoPlayer(player: player)
                    }
                } else if failed {
                    VStack(spacing: 12) {
                        Text("Couldn’t preview this file.").font(.inter(13)).foregroundStyle(Color.cText2)
                        Link("Open in browser", destination: file.url)
                    }
                } else { ProgressView().controlSize(.small) }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .padding(18).frame(width: 800, height: 540).background(Color.cPanel)
        .task(id: file.id) { await load() }
        .onDisappear {
            player?.pause()
            player = nil
            if let movie { try? FileManager.default.removeItem(at: movie) }
        }
    }

    private func load() async {
        guard let server = app.sync.serverURL else { failed = true; return }
        let request: URLRequest
        if let path = ReviewEvidence.uploadPath(file.url, server: server), let local = app.sync.fileRequest(path) {
            request = local
        } else if file.url.scheme == "https" {
            request = URLRequest(url: file.url)
        } else { failed = true; return }
        let session = URLSession(configuration: .ephemeral, delegate: ReviewDownload(), delegateQueue: nil)
        defer { session.invalidateAndCancel() }
        do {
            let (temp, response) = try await session.download(for: request)
            defer { try? FileManager.default.removeItem(at: temp) }
            try Task.checkCancellation()
            guard let http = response as? HTTPURLResponse, http.statusCode == 200 else { failed = true; return }
            let type = response.mimeType ?? ""
            if type.hasPrefix("image/"), let decoded = NSImage(contentsOf: temp) {
                image = decoded
            } else if type.hasPrefix("video/") {
                let ext = type == "video/quicktime" ? "mov" : type == "video/webm" ? "webm" : "mp4"
                let url = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString).appendingPathExtension(ext)
                try FileManager.default.moveItem(at: temp, to: url)
                movie = url
                let asset = AVURLAsset(url: url)
                guard try await asset.load(.isPlayable), !Task.isCancelled else { failed = true; return }
                let generator = AVAssetImageGenerator(asset: asset)
                generator.appliesPreferredTrackTransform = true
                generator.maximumSize = CGSize(width: 1600, height: 1000)
                if let (frame, _) = try? await generator.image(at: .zero) {
                    poster = NSImage(cgImage: frame, size: .zero)
                }
                try Task.checkCancellation()
                player = AVPlayer(playerItem: AVPlayerItem(asset: asset))
                #if DEBUG
                PRDetailUI.previewPlayer = player
                #endif
            } else { failed = true }
        } catch { failed = true }
    }
}
