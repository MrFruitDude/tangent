import AppKit
import TangentKit

/// Starts Claude Code or Codex for an issue (ISS-39): writes the `.command` file TangentKit
/// built (`TerminalLaunch`, the prompt one single-quoted shell word) into a private folder and
/// has the chosen terminal open it: Ghostty, Warp or iTerm, or whatever opens `.command` files.
/// Automated runs write the file but never open an app; `last` says what would have opened.
@MainActor
enum TerminalLauncher {
    struct Record: Equatable {
        var file: URL
        var terminal: CodingTerminal
        /// The app that opens it; nil: the system's handler for `.command` files.
        var app: URL?
        var opened: Bool
        var problem: String?
    }

    static private(set) var last: Record?

    /// `~/Library/Caches/<bundle>/coding-tools`, private to the person (0700).
    static var folder: URL {
        let base = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask).first ?? FileManager.default.temporaryDirectory
        return base.appendingPathComponent(Bundle.main.bundleIdentifier ?? "org.tangent.Tangent", isDirectory: true).appendingPathComponent("coding-tools", isDirectory: true)
    }

    @discardableResult
    static func open(_ t: TerminalLaunch) -> Record {
        var record = Record(file: folder.appendingPathComponent(t.fileName), terminal: t.terminal, app: nil, opened: false, problem: nil)
        do {
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
            try Data(t.script.utf8).write(to: record.file, options: .atomic)
            try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: record.file.path)
        } catch {
            record.problem = "Couldn't write \(record.file.path): \(error.localizedDescription)"
            last = record
            return record
        }
        if let id = t.terminal.bundleIdentifier {
            record.app = NSWorkspace.shared.urlForApplication(withBundleIdentifier: id)
            if record.app == nil { record.problem = "\(t.terminal.title) isn't installed; opening with the system default." }
        }
        last = record
        guard !AppModel.automated else { return record }
        if let app = record.app {
            NSWorkspace.shared.open([record.file], withApplicationAt: app, configuration: NSWorkspace.OpenConfiguration())
        } else {
            NSWorkspace.shared.open(record.file)
        }
        record.opened = true
        last = record
        return record
    }
}
