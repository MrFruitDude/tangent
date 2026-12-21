import Foundation

/// This device's composer auto-draft (ISS-09, `Workspace.stashComposer`), written once typing
/// pauses instead of on every key. Each `update` replaces what is waiting and restarts the
/// quiet period; `flush` writes what is waiting at once (the composer closing, the app going to
/// the background or quitting); `clear` forgets the stash at once (the issue was created or
/// saved as a draft). The clock is injectable so tests can move it by hand.
@MainActor
public final class ComposerAutosave {
    /// Runs `fire` after `delay` seconds on the main actor; the returned closure cancels it.
    public typealias Schedule = @MainActor (_ delay: TimeInterval, _ fire: @escaping @MainActor () -> Void) -> @MainActor () -> Void

    /// How long typing must pause before the stash is written.
    public static let quiet: TimeInterval = 0.5

    /// The real clock: a main-actor task that sleeps for the delay.
    public static let timer: Schedule = { delay, fire in
        let task = Task { @MainActor in
            try? await Task.sleep(for: .seconds(delay))
            if !Task.isCancelled { fire() }
        }
        return { task.cancel() }
    }

    private let delay: TimeInterval
    private let schedule: Schedule
    private let write: @MainActor (IssueFields?) -> Void
    /// What the next write stores: `.some(nil)` forgets the stash.
    private var pending: IssueFields??
    private var cancelTimer: (@MainActor () -> Void)?
    /// What was last written, so the same text is not written twice.
    private var written: IssueFields??
    /// This composer put something in the stash (or is about to), so emptying it must forget it.
    private var keeps = false

    public init(delay: TimeInterval = ComposerAutosave.quiet, schedule: Schedule? = nil, write: @escaping @MainActor (IssueFields?) -> Void) {
        self.delay = delay
        self.schedule = schedule ?? Self.timer
        self.write = write
    }

    /// Writes into the workspace's store, where a relaunch finds it.
    public convenience init(workspace: Workspace, delay: TimeInterval = ComposerAutosave.quiet, schedule: Schedule? = nil) {
        self.init(delay: delay, schedule: schedule) { [weak workspace] in workspace?.stashComposer($0) }
    }

    /// A write is waiting for typing to pause.
    public var hasPending: Bool { pending != nil }

    /// What the open composer holds now; nil when it holds nothing worth keeping. Written after
    /// the quiet period unless another update comes first.
    public func update(_ fields: IssueFields?) {
        let next = fields.flatMap { $0.hasContent ? $0 : nil }
        if next == nil, !keeps {
            // Nothing of this composer's is in the stash: leave an older one alone.
            cancel()
            return
        }
        keeps = next != nil || keeps
        cancel()
        if let written, written == next { return }
        pending = .some(next)
        cancelTimer = schedule(delay) { [weak self] in
            self?.cancelTimer = nil
            self?.flush()
        }
    }

    /// Writes what is waiting now.
    public func flush() {
        cancelTimer?()
        cancelTimer = nil
        guard let next = pending else { return }
        pending = nil
        written = .some(next)
        if next == nil { keeps = false }
        write(next)
    }

    /// Forgets the stash now and drops any waiting write.
    public func clear() {
        cancel()
        keeps = false
        written = .some(nil)
        write(nil)
    }

    /// Another composer opened: writes what the last one left waiting, and starts over.
    public func begin() {
        flush()
        keeps = false
    }

    private func cancel() {
        cancelTimer?()
        cancelTimer = nil
        pending = nil
    }
}
