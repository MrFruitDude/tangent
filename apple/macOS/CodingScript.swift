import AppKit
import TangentKit

/// The custom script launcher (REV-29, Mac only). Runs the one command in the person's own
/// `~/.tangent/coding-tools.json` (TangentKit `CodingScriptConfig`) with the issue's context:
///
/// - Only that file is read: never a path from the server, an issue or a link. Tangent refuses a
///   file that isn't a regular file owned by the person, or that others can write to (the way
///   ssh treats its config), and a program that isn't an executable file.
/// - The program starts directly (`Process`, argv array): no shell, so nothing in an issue's
///   title or description is ever interpreted. Its environment is PATH, HOME, USER, LANG and
///   TMPDIR from the app's plus the `TANGENT_*` variables the file lists, nothing else
///   (`ScriptLaunch.processEnvironment`).
@MainActor
@Observable
final class CodingScript {
    static let shared = CodingScript()

    /// The config file: `~/.tangent/coding-tools.json`. Automated runs point it at a temp
    /// folder (`devprefs script-config`), so evidence never touches the real home folder.
    var configPath: String = (NSHomeDirectory() as NSString).appendingPathComponent(".tangent/coding-tools.json")

    /// "Custom script" in Settings › Code & reviews › Coding tools. Kept on this Mac (the file
    /// is local too); automated runs keep it in memory only.
    var enabled: Bool {
        didSet { if !AppModel.automated { UserDefaults.standard.set(enabled, forKey: Self.enabledKey) } }
    }
    private static let enabledKey = "codingScriptEnabled"

    /// What reading the file last gave: the config, or why it can't be used.
    var problem: String?

    init() {
        enabled = AppModel.automated ? false : UserDefaults.standard.bool(forKey: Self.enabledKey)
    }

    /// Turning the script on writes the starter file the first time, for the person to edit.
    func setEnabled(_ on: Bool) {
        enabled = on
        guard on, !FileManager.default.fileExists(atPath: configPath) else { _ = load(); return }
        let dir = (configPath as NSString).deletingLastPathComponent
        do {
            try FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
            try Data(CodingScriptConfig.starter.utf8).write(to: URL(fileURLWithPath: configPath))
            try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: configPath)
            problem = nil
        } catch {
            problem = "Couldn't write \(configPath): \(error.localizedDescription)"
        }
    }

    /// The config, checked; sets `problem` when it can't be used.
    func load() -> CodingScriptConfig? {
        let fm = FileManager.default
        guard let attrs = try? fm.attributesOfItem(atPath: configPath) else { problem = "No config at \(configPath)."; return nil }
        guard (attrs[.type] as? FileAttributeType) == .typeRegular else { problem = "\(configPath) isn't a regular file."; return nil }
        guard (attrs[.ownerAccountID] as? NSNumber)?.uint32Value == getuid() else { problem = "\(configPath) isn't yours."; return nil }
        if let mode = (attrs[.posixPermissions] as? NSNumber)?.intValue, mode & 0o022 != 0 {
            problem = "Others can change \(configPath); run chmod go-w on it."
            return nil
        }
        do {
            let config = try CodingScriptConfig.parse(try Data(contentsOf: URL(fileURLWithPath: configPath)))
            var isDir: ObjCBool = false
            guard fm.fileExists(atPath: config.path, isDirectory: &isDir), !isDir.boolValue, fm.isExecutableFile(atPath: config.path) else {
                problem = "\(config.path) isn't an executable file."
                return nil
            }
            problem = nil
            return config
        } catch {
            problem = "\(error)"
            return nil
        }
    }

    /// Runs the script for the focused or open issue, which moves to started when I asked
    /// (REV-30). Returns what happened ("started pid 123" or the problem).
    @discardableResult
    func run(_ app: AppModel, skipStart: Bool? = nil) -> String {
        guard let id = app.targetIssueIds.first else { return "error no issue" }
        guard enabled else { return "error turn on Custom script in Settings › Code & reviews" }
        guard let config = load() else { return "error \(problem ?? "no config")" }
        let skip = skipStart ?? AppModel.skipStartHeld
        guard app.workspace.isAtHand(.issue(id)) else {
            // The script gets the issue's text: run once that is here.
            app.sync.whenReady([.issue(id)]) { if app.workspace.issues[id]?.isTextMissing == false { _ = self.run(app, skipStart: skip) } }
            return "ok waiting for the text"
        }
        app.workspace.summon(.issue(id))
        guard let launch = app.workspace.scriptLaunch(id, config: config, server: app.sync.config?.url, skipStart: skip) else {
            return "error no issue"
        }
        let p = Process()
        p.executableURL = URL(fileURLWithPath: launch.executable)
        p.arguments = launch.arguments
        p.environment = launch.processEnvironment(base: ProcessInfo.processInfo.environment)
        if let dir = launch.workDir { p.currentDirectoryURL = URL(fileURLWithPath: dir) }
        p.standardInput = FileHandle.nullDevice
        p.standardOutput = FileHandle.nullDevice
        p.standardError = FileHandle.nullDevice
        let result: String
        do {
            try p.run()
            result = "started pid \(p.processIdentifier)"
        } catch {
            result = "error \(error.localizedDescription)"
        }
        DevPrefsUI.shared.lastScript = (launch, result)
        DevPrefsUI.shared.lastTool = "script"
        DevPrefsUI.shared.notice = (id, result.hasPrefix("error") ? result : "Ran your custom script")
        return result
    }
}
