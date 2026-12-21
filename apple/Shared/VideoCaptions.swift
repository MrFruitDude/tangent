import Foundation
import SwiftUI
import TangentKit
#if os(macOS)
import AppKit
import AVFoundation
import AVKit
import Speech
#endif

/// Video captions (EDIT-26). A video uploaded into an issue's description or a comment is
/// transcribed on this Mac with Apple's on-device speech recognition (`SpeechTranscriber`;
/// nothing leaves the Mac but the captions), turned into WebVTT (TangentKit `WebVTT`) and sent
/// to the server as the video's sidecar (`PUT /api/files/{id}/captions`). The server syncs the
/// cues and their words, so the player shows them and search finds the issue by what is said.
///
/// An upload is remembered with its local copy until the video appears in an issue (the
/// editor inserts it after the upload finishes); then it is captioned once.
@MainActor
@Observable
final class VideoCaptions {
    static let shared = VideoCaptions()

    struct Pending: Equatable {
        var fileId: String
        var name: String
        var local: URL
        var since: Date
    }

    /// Uploaded videos not yet found in an issue.
    private(set) var pending: [String: Pending] = [:]
    /// What happened per video file id: transcribing, the caption count, or why not.
    private(set) var status: [String: String] = [:]
    /// The captions a video URL has (set by the app from its workspace).
    @ObservationIgnored var lookup: (String) -> MediaCaption? = { _ in nil }
    /// Turns an audio or video file into timed words. On-device speech recognition by default;
    /// automation can swap it (it never needs to).
    @ObservationIgnored var transcriber: (URL) async throws -> (segments: [SpeechSegment], language: String) = VideoCaptions.onDevice
    @ObservationIgnored private weak var app: AppModel?
    @ObservationIgnored private var watcher: Task<Void, Never>?

    /// An upload finished: keep a local copy of a video to caption once it is in an issue.
    func noteUpload(_ file: UploadedFile, data: Data, app: AppModel) {
        guard MediaFiles.isVideo(contentType: file.contentType, filename: file.filename) else { return }
        #if os(macOS)
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("tangent-captions", isDirectory: true)
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let ext = (file.filename as NSString).pathExtension
        let local = dir.appendingPathComponent(file.id).appendingPathExtension(ext.isEmpty ? "mov" : ext)
        guard (try? data.write(to: local)) != nil else { return }
        self.app = app
        pending[file.id] = Pending(fileId: file.id, name: file.filename, local: local, since: Date())
        status[file.id] = "waiting for the video to be in an issue"
        watch()
        #endif
    }

    /// Look for pending videos in issues every second for up to ten minutes after an upload.
    private func watch() {
        guard watcher == nil else { return }
        watcher = Task { [weak self] in
            while let self, !self.pending.isEmpty, !Task.isCancelled {
                await self.tick()
                try? await Task.sleep(for: .seconds(1))
            }
            self?.watcher = nil
        }
    }

    /// The issue whose description or comments embed the file.
    static func issue(embedding fileId: String, in ws: Workspace) -> String? {
        let needle = "/api/files/\(fileId)"
        if let i = ws.issues.values.first(where: { $0.description.contains(needle) }) { return i.id }
        return ws.comments.values.first { $0.issueId != nil && $0.body.contains(needle) }?.issueId
    }

    func tick() async {
        guard let app else { return }
        for p in pending.values {
            if Date().timeIntervalSince(p.since) > 600 { pending[p.fileId] = nil; status[p.fileId] = "not captioned: the video wasn't added to an issue"; continue }
            guard let issue = Self.issue(embedding: p.fileId, in: app.workspace) else { continue }
            pending[p.fileId] = nil
            _ = await caption(fileId: p.fileId, issueId: issue, local: p.local, app: app)
        }
    }

    /// Transcribe a local copy of the video and send its captions. Returns the status line.
    @discardableResult
    func caption(fileId: String, issueId: String, local: URL, app: AppModel) async -> String {
        status[fileId] = "transcribing"
        do {
            let (segments, language) = try await transcriber(local)
            let cues = WebVTT.cues(segments)
            guard !cues.isEmpty else { status[fileId] = "no speech found"; return "no speech found" }
            let vtt = WebVTT.file(cues)
            try await app.sync.putCaptions(file: fileId, issueId: issueId, language: language, vtt: vtt)
            status[fileId] = "captioned: \(cues.count) cues, \(language)"
        } catch {
            status[fileId] = "failed: \(error.localizedDescription)"
        }
        return status[fileId] ?? ""
    }

    enum CaptionError: LocalizedError {
        case unavailable(String)
        var errorDescription: String? { if case .unavailable(let s) = self { s } else { nil } }
    }

    /// On-device recognition with `SpeechTranscriber` (macOS 26 and later): the words and their
    /// times, in the language of this Mac when Speech supports it (else US English).
    nonisolated static func onDevice(_ url: URL) async throws -> (segments: [SpeechSegment], language: String) {
        #if os(macOS)
        guard #available(macOS 26, *) else { throw CaptionError.unavailable("captions need macOS 26 or later") }
        let locale = await SpeechTranscriber.supportedLocale(equivalentTo: Locale.current) ?? Locale(identifier: "en-US")
        let transcriber = SpeechTranscriber(locale: locale, transcriptionOptions: [], reportingOptions: [], attributeOptions: [.audioTimeRange])
        if await AssetInventory.status(forModules: [transcriber]) < .installed, let request = try await AssetInventory.assetInstallationRequest(supporting: [transcriber]) {
            try await request.downloadAndInstall()
        }
        let audio = try await audioFile(url)
        let analyzer = SpeechAnalyzer(modules: [transcriber])
        let collect = Task { () -> [SpeechSegment] in
            var out: [SpeechSegment] = []
            for try await result in transcriber.results {
                for run in result.text.runs {
                    guard let range = run.audioTimeRange else { continue }
                    let word = String(result.text[run.range].characters)
                    out.append(SpeechSegment(start: range.start.seconds, duration: range.duration.seconds, text: word))
                }
            }
            return out
        }
        try await analyzer.start(inputAudioFile: audio, finishAfterFile: true)
        let segments = try await collect.value
        return (segments, locale.identifier(.bcp47))
        #else
        throw CaptionError.unavailable("captions are made on the Mac")
        #endif
    }

    #if os(macOS)
    /// The video's sound as an audio file Speech reads: the file itself when it can, else its
    /// audio track exported to M4A.
    nonisolated private static func audioFile(_ url: URL) async throws -> AVAudioFile {
        if let f = try? AVAudioFile(forReading: url) { return f }
        let out = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString).appendingPathExtension("m4a")
        let asset = AVURLAsset(url: url)
        guard let export = AVAssetExportSession(asset: asset, presetName: AVAssetExportPresetAppleM4A) else { throw CaptionError.unavailable("the video's sound can't be read") }
        try await export.export(to: out, as: .m4a)
        return try AVAudioFile(forReading: out)
    }
    #endif
}

#if os(macOS)
/// The caption showing over a video player, following playback (EDIT-26).
@MainActor
enum CaptionOverlay {
    /// One periodic time observer per player view on screen. It goes when the view leaves its
    /// window (the caption label sees that) or is gone, so closed issues keep no observers.
    private struct Entry {
        weak var view: AVPlayerView?
        let player: AVPlayer
        let token: Any
    }
    private static var observers: [ObjectIdentifier: Entry] = [:]

    /// How many players have a caption observer now (automation).
    static var observerCount: Int {
        prune()
        return observers.count
    }

    /// The caption label: tells the overlay when its player view leaves the window.
    final class Label: NSTextField {
        var onLeaveWindow: (() -> Void)?
        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            if window == nil { onLeaveWindow?() }
        }
    }

    /// Remove a player view's observer.
    static func detach(_ key: ObjectIdentifier) {
        guard let e = observers.removeValue(forKey: key) else { return }
        e.player.removeTimeObserver(e.token)
    }

    /// Drop the observers of player views that are gone.
    private static func prune() {
        for (key, e) in observers where e.view == nil || e.view?.window == nil {
            detach(key)
        }
    }

    static func attach(_ pv: AVPlayerView, url: String) {
        guard let overlay = pv.contentOverlayView else { return }
        prune()
        let key = ObjectIdentifier(pv)
        let label: Label
        if let existing = overlay.subviews.compactMap({ $0 as? Label }).first(where: { $0.identifier?.rawValue == "captions" }) {
            label = existing
        } else {
            label = Label(labelWithString: "")
            label.identifier = NSUserInterfaceItemIdentifier("captions")
            label.font = .systemFont(ofSize: 13, weight: .medium)
            label.textColor = .white
            label.alignment = .center
            label.maximumNumberOfLines = 2
            label.lineBreakMode = .byWordWrapping
            label.wantsLayer = true
            label.drawsBackground = true
            label.backgroundColor = NSColor.black.withAlphaComponent(0.62)
            label.translatesAutoresizingMaskIntoConstraints = false
            overlay.addSubview(label)
            NSLayoutConstraint.activate([
                label.centerXAnchor.constraint(equalTo: overlay.centerXAnchor),
                // Above the inline controls.
                label.bottomAnchor.constraint(equalTo: overlay.bottomAnchor, constant: -54),
                label.widthAnchor.constraint(lessThanOrEqualTo: overlay.widthAnchor, constant: -40),
            ])
        }
        func show(_ t: Double) {
            let cue = VideoCaptions.shared.lookup(url)?.cue(at: t)
            label.stringValue = cue.map { " \($0.text) " } ?? ""
            label.isHidden = cue == nil
        }
        label.onLeaveWindow = { detach(key) }
        show(pv.player?.currentTime().seconds ?? 0)
        guard pv.window != nil, let player = pv.player, observers[key]?.player !== player else { return }
        detach(key)
        let token = player.addPeriodicTimeObserver(forInterval: CMTime(seconds: 0.25, preferredTimescale: 600), queue: .main) { time in
            MainActor.assumeIsolated { show(time.seconds) }
        }
        observers[key] = Entry(view: pv, player: player, token: token)
    }

    /// The text showing over the first player in a view (automation).
    static func showing(in root: NSView) -> String? {
        var stack = [root]
        while let v = stack.popLast() {
            if let pv = v as? AVPlayerView, let label = pv.contentOverlayView?.subviews.compactMap({ $0 as? NSTextField }).first(where: { $0.identifier?.rawValue == "captions" }) {
                return label.isHidden ? "" : label.stringValue.trimmingCharacters(in: .whitespaces)
            }
            stack.append(contentsOf: v.subviews)
        }
        return nil
    }
}
#endif
