import AppKit
import Observation
import Sparkle
import TangentKit

/// Background app updates (MOB-06), through Sparkle. Tangent checks its update feed every few
/// hours, downloads a new version quietly and installs it when the app quits; Settings ›
/// Preferences › Desktop app shows the state and offers "Restart to update". Nothing here ever
/// opens a window: Sparkle's own interface is replaced by `SilentDriver`, which reports to this
/// model.
///
/// Turning it off (TangentKit `AppUpdatePolicy`): `defaults write org.tangent.Tangent
/// AutoUpdateDisabled -bool YES` for one person (quit and reopen Tangent), or the same key in a
/// configuration profile pushed by MDM, which the settings row shows as managed. Manual checks
/// stay available either way. The feed is the bundle's `SUFeedURL` or an admin's
/// `UpdateFeedURL`; archives must carry an EdDSA signature matching the bundle's `SUPublicEDKey`.
@MainActor
@Observable
final class AppUpdates: NSObject {
    static let shared = AppUpdates()

    enum Phase: Equatable {
        /// This build has no feed or signing key: nothing to check.
        case notConfigured(String)
        case idle
        case checking
        case upToDate
        case downloading(String)
        /// Downloaded and verified; installs when Tangent quits.
        case ready(String)
        case failed(String)
    }

    private(set) var phase: Phase = .idle
    private(set) var lastCheck: Date?
    /// What happened, newest last (automation and the notes read it).
    private(set) var log: [String] = []
    @ObservationIgnored private var updater: SPUUpdater?
    @ObservationIgnored private var driver: SilentDriver?
    @ObservationIgnored private var installNow: (() -> Void)?

    var policy: AppUpdatePolicy { AppUpdatePolicy(defaults: .standard) }
    var automatic: Bool { policy.automatic }
    var managed: Bool { policy.managed }
    var feedURL: URL? { policy.feedURL(bundleFeed: ProcessInfo.processInfo.environment["TANGENT_UPDATE_FEED"].flatMap { $0.isEmpty ? nil : $0 } ?? Bundle.main.object(forInfoDictionaryKey: "SUFeedURL") as? String) }
    var publicKey: String? { (Bundle.main.object(forInfoDictionaryKey: "SUPublicEDKey") as? String).flatMap { $0.isEmpty ? nil : $0 } }
    var version: String {
        let i = Bundle.main.infoDictionary ?? [:]
        return "\(i["CFBundleShortVersionString"] as? String ?? "?") (\(i["CFBundleVersion"] as? String ?? "?"))"
    }

    /// Starts the updater once at launch. With automatic updates off it still starts, so a
    /// manual check works, but never checks or downloads on its own.
    func start() {
        guard updater == nil else { return }
        // Automated runs leave updates alone unless a test feed is given (tools/tangentctl).
        if AppModel.automated, (ProcessInfo.processInfo.environment["TANGENT_UPDATE_FEED"] ?? "").isEmpty {
            return note(.notConfigured("Updates are off in automated runs."))
        }
        guard feedURL != nil else { return note(.notConfigured("No update feed is set for this build.")) }
        guard publicKey != nil else { return note(.notConfigured("This build has no update signing key.")) }
        let driver = SilentDriver(model: self)
        let updater = SPUUpdater(hostBundle: .main, applicationBundle: .main, userDriver: driver, delegate: self)
        self.driver = driver
        self.updater = updater
        do {
            try updater.start()
        } catch {
            return note(.notConfigured("Updates couldn't start: \(error.localizedDescription)"))
        }
        applyPolicy()
        note(.idle, "started: automatic=\(automatic) managed=\(managed) feed=\(feedURL?.absoluteString ?? "-")")
    }

    /// The person's own switch (Settings › Preferences). A managed value can't be changed here.
    func setAutomatic(_ on: Bool) {
        guard !managed else { return }
        UserDefaults.standard.set(!on, forKey: AppUpdatePolicy.disabledKey)
        applyPolicy()
        note(phase, "automatic set to \(on)")
    }

    private func applyPolicy() {
        updater?.automaticallyChecksForUpdates = automatic
        updater?.automaticallyDownloadsUpdates = automatic
    }

    /// "Check for Updates…": checks now even with automatic updates off.
    func checkNow() {
        guard let updater else { return }
        lastCheck = Date()
        note(.checking, "check")
        updater.checkForUpdatesInBackground()
    }

    /// "Restart to update": installs the downloaded version. Automation quits instead of
    /// relaunching (`installOnQuit`), so the app never comes forward.
    func restartToUpdate() {
        installNow?()
    }

    /// Quits Tangent; Sparkle installs a downloaded update as the app terminates.
    func installOnQuit() {
        NSApp.terminate(nil)
    }

    fileprivate func note(_ phase: Phase, _ line: String? = nil) {
        self.phase = phase
        if let line { log.append(line); if log.count > 50 { log.removeFirst() } }
        if case .notConfigured(let why) = phase, line == nil { log.append("not configured: \(why)") }
    }

    fileprivate func found(_ item: SUAppcastItem) {
        let version = "\(item.displayVersionString) (\(item.versionString))"
        if phase != .downloading(version) { note(.downloading(version), "found \(version)") }
    }

    fileprivate func readyToInstall(_ version: String? = nil, _ install: @escaping () -> Void) {
        let v = version ?? {
            switch phase {
            case .downloading(let v), .ready(let v): return v
            default: return ""
            }
        }()
        // Sparkle may report the same download twice (resumed, then scheduled): keep the version.
        if version == nil, case .ready(let known) = phase, !known.isEmpty { installNow = install; return }
        installNow = install
        note(.ready(v), "ready to install \(v) on quit")
    }

    var statusText: String {
        switch phase {
        case .notConfigured(let why): why
        case .idle: lastCheck == nil ? "Tangent \(version)" : "Tangent \(version) is up to date"
        case .checking: "Checking for updates…"
        case .upToDate: "Tangent \(version) is up to date"
        case .downloading(let v): "Downloading Tangent \(v)…"
        case .ready(let v): "Tangent \(v) is ready. It installs when you quit, or restart now."
        case .failed(let why): "Couldn't update: \(why)"
        }
    }
}

extension AppUpdates: SPUUpdaterDelegate {
    nonisolated func feedURLString(for updater: SPUUpdater) -> String? {
        MainActor.assumeIsolated { feedURL?.absoluteString }
    }

    nonisolated func updater(_ updater: SPUUpdater, didFindValidUpdate item: SUAppcastItem) {
        let version = "\(item.displayVersionString) (\(item.versionString))"
        MainActor.assumeIsolated { note(.downloading(version), "found \(version)") }
    }

    nonisolated func updaterDidNotFindUpdate(_ updater: SPUUpdater) {
        MainActor.assumeIsolated { note(.upToDate, "no update") }
    }

    nonisolated func updater(_ updater: SPUUpdater, didFinishUpdateCycleFor updateCheck: SPUUpdateCheck, error: (any Error)?) {
        MainActor.assumeIsolated {
            if let error = error as NSError?, error.code != Int(SUError.noUpdateError.rawValue), phase == .checking || { if case .downloading = phase { return true }; return false }() {
                note(.failed(error.localizedDescription), "error \(error.code): \(error.localizedDescription)")
            }
        }
    }

    nonisolated func updater(_ updater: SPUUpdater, willInstallUpdateOnQuit item: SUAppcastItem, immediateInstallationBlock immediateInstallHandler: @escaping () -> Void) -> Bool {
        let install = Unchecked(immediateInstallHandler)
        let version = "\(item.displayVersionString) (\(item.versionString))"
        MainActor.assumeIsolated { readyToInstall(version) { install.value() } }
        return true
    }
}

/// Sparkle's callbacks are main-thread blocks; this carries one to the main actor.
private struct Unchecked<T>: @unchecked Sendable {
    let value: T
    init(_ value: T) { self.value = value }
}

/// Sparkle's interface without windows: every question is answered the quiet way (check and
/// download automatically, install on quit) and progress goes to `AppUpdates`.
private final class SilentDriver: NSObject, SPUUserDriver {
    private weak var model: AppUpdates?

    init(model: AppUpdates) { self.model = model }

    private func on(_ f: @escaping @MainActor (AppUpdates) -> Void) {
        DispatchQueue.main.async { [weak self] in MainActor.assumeIsolated { if let m = self?.model { f(m) } } }
    }

    func show(_ request: SPUUpdatePermissionRequest, reply: @escaping (SUUpdatePermissionResponse) -> Void) {
        // Asked once on the first launch: follow the policy, never a dialog.
        let auto = AppUpdatePolicy(defaults: .standard).automatic
        reply(SUUpdatePermissionResponse(automaticUpdateChecks: auto, automaticUpdateDownloading: NSNumber(value: auto), sendSystemProfile: false))
    }

    func showUserInitiatedUpdateCheck(cancellation: @escaping () -> Void) { on { $0.note(.checking) } }

    func showUpdateFound(with appcastItem: SUAppcastItem, state: SPUUserUpdateState, reply: @escaping (SPUUserUpdateChoice) -> Void) {
        let item = appcastItem
        on { $0.found(item) }
        // Downloaded already (stage .downloaded) or not: install it; Sparkle downloads first.
        reply(.install)
    }

    func showUpdateReleaseNotes(with downloadData: SPUDownloadData) {}
    func showUpdateReleaseNotesFailedToDownloadWithError(_ error: any Error) {}

    func showUpdateNotFoundWithError(_ error: any Error, acknowledgement: @escaping () -> Void) {
        on { $0.note(.upToDate, "no update") }
        acknowledgement()
    }

    func showUpdaterError(_ error: any Error, acknowledgement: @escaping () -> Void) {
        let text = (error as NSError).localizedDescription
        on { $0.note(.failed(text), "error: \(text)") }
        acknowledgement()
    }

    func showDownloadInitiated(cancellation: @escaping () -> Void) {}
    func showDownloadDidReceiveExpectedContentLength(_ expectedContentLength: UInt64) {}
    func showDownloadDidReceiveData(ofLength length: UInt64) {}
    func showDownloadDidStartExtractingUpdate() { on { $0.note($0.phase, "extracting") } }
    func showExtractionReceivedProgress(_ progress: Double) {}

    func showReady(toInstallAndRelaunch reply: @escaping (SPUUserUpdateChoice) -> Void) {
        // No answer yet: it installs when Tangent quits, or sooner with "Restart to update",
        // which gives this answer (Sparkle installs on termination either way).
        let answer = Unchecked(reply)
        on { m in m.readyToInstall { answer.value(.install) } }
    }

    func showInstallingUpdate(withApplicationTerminated applicationTerminated: Bool, retryTerminatingApplication: @escaping () -> Void) {}

    func showUpdateInstalledAndRelaunched(_ relaunched: Bool, acknowledgement: @escaping () -> Void) {
        on { $0.note(.upToDate, "installed, relaunched=\(relaunched)") }
        acknowledgement()
    }

    func dismissUpdateInstallation() {}
}
