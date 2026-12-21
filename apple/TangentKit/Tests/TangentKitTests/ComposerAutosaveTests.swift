import Foundation
import Testing
@testable import TangentKit

/// A clock the test moves by hand: scheduled work runs only on `advance`.
@MainActor
private final class ManualClock {
    private var now: TimeInterval = 0
    private var jobs: [(id: Int, at: TimeInterval, fire: @MainActor () -> Void)] = []
    private var next = 0

    var schedule: ComposerAutosave.Schedule {
        { [unowned self] delay, fire in
            let id = self.next
            self.next += 1
            self.jobs.append((id, self.now + delay, fire))
            return { [weak self] in self?.jobs.removeAll { $0.id == id } }
        }
    }

    var waiting: Int { jobs.count }

    func advance(_ seconds: TimeInterval) {
        now += seconds
        let due = jobs.filter { $0.at <= now }
        jobs.removeAll { $0.at <= now }
        for job in due { job.fire() }
    }
}

@MainActor
private func fields(_ title: String) -> IssueFields {
    var f = IssueFields(teamId: "t1")
    f.title = title
    return f
}

@MainActor @Test func rapidEditsToTheComposerStashWriteOnce() {
    let clock = ManualClock()
    var writes: [IssueFields?] = []
    let autosave = ComposerAutosave(delay: 0.5, schedule: clock.schedule) { writes.append($0) }
    // Typing "Search" one key at a time, faster than the quiet period.
    for i in 1...6 {
        autosave.update(fields(String("Search".prefix(i))))
        clock.advance(0.1)
    }
    #expect(writes.isEmpty, "nothing reaches the disk while typing")
    #expect(autosave.hasPending)
    clock.advance(0.5)
    #expect(writes.count == 1 && writes.first??.title == "Search", "one write, of the last text, once typing pauses")
    #expect(!autosave.hasPending && clock.waiting == 0)
    // The same text again writes nothing.
    autosave.update(fields("Search"))
    clock.advance(1)
    #expect(writes.count == 1)
}

@MainActor @Test func closingTheComposerFlushesThePendingStash() {
    let clock = ManualClock()
    var writes: [IssueFields?] = []
    let autosave = ComposerAutosave(delay: 0.5, schedule: clock.schedule) { writes.append($0) }
    autosave.update(fields("Hal"))
    autosave.update(fields("Half a thought"))
    autosave.flush()  // closing, the app going to the background, or quitting
    #expect(writes.count == 1 && writes.first??.title == "Half a thought", "flushed at once, without waiting")
    clock.advance(1)
    #expect(writes.count == 1, "the cancelled timer writes nothing more")
    autosave.flush()
    #expect(writes.count == 1, "nothing waiting: nothing written")
}

@MainActor @Test func creatingOrSavingADraftClearsTheStashAndAnyPendingWrite() {
    let clock = ManualClock()
    var writes: [IssueFields?] = []
    let autosave = ComposerAutosave(delay: 0.5, schedule: clock.schedule) { writes.append($0) }
    autosave.update(fields("Ship it"))
    autosave.clear()
    #expect(writes.count == 1 && writes[0] == nil, "the stash is forgotten at once")
    clock.advance(1)
    #expect(writes.count == 1, "the pending text never comes back")
}

@MainActor @Test func aComposerLeftEmptyForgetsOnlyWhatItKept() {
    let clock = ManualClock()
    var writes: [IssueFields?] = []
    let autosave = ComposerAutosave(delay: 0.5, schedule: clock.schedule) { writes.append($0) }
    // A fresh composer that holds nothing leaves an older stash alone.
    autosave.begin()
    autosave.update(nil)
    autosave.flush()
    #expect(writes.isEmpty)
    // Typed, kept, then emptied again: what it kept goes.
    autosave.update(fields("Oops"))
    clock.advance(0.5)
    autosave.update(nil)
    autosave.flush()
    #expect(writes.count == 2 && writes[1] == nil)
}

@MainActor @Test func theCoalescedStashSurvivesARelaunch() throws {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.replaceAll(entities: ["teams": [["id": "t1", "key": "TNG", "name": "Tangent Core"]]], seq: 1)
    let clock = ManualClock()
    let autosave = ComposerAutosave(workspace: ws, delay: 0.5, schedule: clock.schedule)
    autosave.update(fields("Half a thought about search"))
    #expect(ws.stashedComposer() == nil, "not yet written")
    autosave.flush()  // the app quits
    let relaunched = Workspace(store: ws.store)
    relaunched.replaceAll(entities: ["teams": [["id": "t1", "key": "TNG", "name": "Tangent Core"]]], seq: 1)
    #expect(relaunched.stashedComposer()?.title == "Half a thought about search")
    autosave.clear()
    #expect(relaunched.stashedComposer() == nil)
}
