import Foundation
import TangentKit
#if os(macOS)
import AppKit
#else
import UIKit
#endif

// The composer's templates, new-issue links, saved drafts and this device's auto-draft.
// The rules live in the kit (`Workspace+Templates.swift`, `NewIssueLink.swift`); this maps
// them onto `AppModel.newIssue`.

/// What the composer carries beyond `NewIssueDraft`'s properties.
struct ComposerExtras: Equatable {
    var estimate: Int?
    var dueDate: String?
    /// Web addresses attached as links once the issue exists.
    var links: [String] = []
    var templateId: String?
    /// How the issue comes in (`IssueSource`); nil lets the server say "app".
    var source: String?
    /// A form template's answers, by input id.
    var formValues: [String: [String]] = [:]
    /// Keys of the new-issue link that matched nothing here.
    var unresolved: [String] = []
    /// The saved draft this composer reopened: saving updates it, creating the issue removes it.
    var draftId: String?
    /// What the composer held when it opened. Leaving it stashes only what changed since.
    var baseline: IssueFields?
    /// A form's required inputs still unanswered after a submit attempt.
    var missing: [String] = []
}

extension NewIssueDraft {
    init(_ f: IssueFields) {
        self.init(teamId: f.teamId)
        take(f)
    }

    var fields: IssueFields {
        var f = IssueFields(teamId: teamId)
        f.title = title
        f.description = description
        f.stateId = stateId
        f.priority = priority.rawValue
        f.assigneeId = assigneeId
        f.delegateId = delegateId
        f.labelIds = labelIds
        f.parentId = parentId
        f.projectId = projectId
        f.cycleId = cycleId
        f.milestoneId = milestoneId
        f.estimate = extras.estimate
        f.dueDate = extras.dueDate
        f.links = extras.links
        f.templateId = extras.templateId
        f.source = extras.source
        f.formValues = extras.formValues
        return f
    }

    /// Takes the issue's fields; keeps the composer's own state (baseline, draft, notices).
    mutating func take(_ f: IssueFields) {
        teamId = f.teamId
        title = f.title
        description = f.description
        stateId = f.stateId
        priority = Priority(rawValue: f.priority) ?? .none
        assigneeId = f.assigneeId
        delegateId = f.delegateId
        labelIds = f.labelIds
        parentId = f.parentId
        projectId = f.projectId
        cycleId = f.cycleId
        milestoneId = f.milestoneId
        extras.estimate = f.estimate
        extras.dueDate = f.dueDate
        extras.links = f.links
        extras.templateId = f.templateId
        extras.source = f.source
        extras.formValues = f.formValues
    }
}

extension AppModel {
    var composerTemplate: IssueTemplate? { newIssue?.extras.templateId.flatMap { workspace.templates[$0] } }
    var composerIsForm: Bool { composerTemplate?.isForm == true }

    /// The required form inputs still unanswered (empty outside forms).
    var composerMissing: [String] {
        guard let d = newIssue, let t = composerTemplate, t.isForm else { return [] }
        return workspace.composeForm(t, d.fields).missing
    }

    /// A title, or every required answer of a form.
    var composerCanSubmit: Bool {
        guard let d = newIssue else { return false }
        if composerIsForm { return composerMissing.isEmpty }
        return !d.title.trimmingCharacters(in: .whitespaces).isEmpty
    }

    // MARK: Auto-draft (ISS-09)

    /// Called whenever `newIssue` changes. Its unsent work is kept on this device: written once
    /// typing pauses (`ComposerAutosave`), and at once when the composer closes or another start
    /// replaces it. A composer that opens records what it started with.
    func composerChanged(from old: NewIssueDraft?) {
        guard let new = newIssue else {
            if let old { composerAutosave.update(unsent(old)) }
            composerAutosave.flush()
            return
        }
        guard new.extras.baseline == nil else {
            composerAutosave.update(unsent(new))
            return
        }
        if let old { composerAutosave.update(unsent(old)) }
        composerAutosave.begin()
        newIssue?.extras.baseline = new.fields
    }

    /// What is worth keeping: something typed that differs from what the composer opened with.
    private func unsent(_ d: NewIssueDraft) -> IssueFields? {
        let f = d.fields
        return f.hasContent && f != d.extras.baseline ? f : nil
    }

    /// The app going to the background or quitting writes what is waiting at once.
    func flushComposerWhenLeaving() {
        #if os(macOS)
        let names = [NSApplication.willResignActiveNotification, NSApplication.willTerminateNotification]
        #else
        let names = [UIApplication.willResignActiveNotification, UIApplication.didEnterBackgroundNotification, UIApplication.willTerminateNotification]
        #endif
        for name in names {
            _ = NotificationCenter.default.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.composerAutosave.flush() }
            }
        }
    }

    /// Reopens what was left in the composer last time on this device; false when nothing was.
    func resumeStashedComposer() -> Bool {
        guard let f = workspace.stashedComposer() else { return false }
        composerAutosave.clear()
        var d = NewIssueDraft(f)
        d.stateId = d.stateId ?? workspace.defaultState(team: d.teamId)?.id
        // Still unsent: leaving again keeps it again.
        d.extras.baseline = IssueFields(teamId: f.teamId)
        newIssue = d
        return true
    }

    // MARK: Templates (ISS-44, ISS-49)

    /// A fresh composer starts from its team's default template: members get the team's, everyone else the one for non-members.
    func applyDefaultTemplate(_ d: inout NewIssueDraft) {
        guard let t = workspace.defaultTemplate(team: d.teamId) else { return }
        d.take(workspace.apply(t, to: d.fields))
    }

    /// Picks a template in the open composer (nil: none). Whatever the previous template filled
    /// and nobody changed goes (`Workspace.unapply`): its text, so bodies don't pile up, and its
    /// properties, the agent included, so "No template" leaves none of them behind.
    func applyComposerTemplate(_ id: String?) {
        guard var d = newIssue else { return }
        if let prev = composerTemplate {
            d.take(workspace.unapply(prev, from: d.fields))
        }
        if let id, let t = workspace.templates[id] {
            d.take(workspace.apply(t, to: d.fields))
        } else {
            d.extras.templateId = nil
        }
        d.extras.missing = []
        newIssue = d
    }

    // MARK: New-issue links (ISS-07, ISS-08)

    /// `tangent://new?…` and the server's `/new` and `/team/KEY/new` addresses: a composer
    /// filled from the link. False when the URL is not a new-issue link.
    func openNewIssueLink(_ url: URL) -> Bool {
        guard let link = NewIssueLink.parse(url) else { return false }
        guard !needsConnection, let r = workspace.resolve(link, fallbackTeam: destination.teamId) else { return true }
        var d = NewIssueDraft(r.fields)
        d.stateId = d.stateId ?? workspace.defaultState(team: d.teamId)?.id
        d.extras.unresolved = r.unresolved
        newIssue = d
        return true
    }

    /// The address to share: the server's web address when connected (it opens the app), else the app's own.
    func shareable(_ link: NewIssueLink) -> String {
        if let server = sync.config?.url { return link.webURL(server: server).absoluteString }
        return link.url.absoluteString
    }

    @discardableResult
    func copyNewIssueLink(template id: String) -> String? {
        guard let link = workspace.newIssueLink(template: id) else { return nil }
        let s = shareable(link)
        copy(s)
        return s
    }

    /// A link that opens a composer with this issue's properties (never its title or text).
    @discardableResult
    func copyNewIssueLink(like issueId: String) -> String? {
        guard let link = workspace.newIssueLink(like: issueId) else { return nil }
        let s = shareable(link)
        copy(s)
        return s
    }

    /// A link that opens a composer like the one open now.
    @discardableResult
    func copyComposerLink() -> String? {
        guard let d = newIssue else { return nil }
        let s = shareable(workspace.newIssueLink(for: d.fields))
        copy(s)
        return s
    }

    // MARK: Submitting (ISS-38, ISS-48)

    /// Forms put their answers into the issue first; false, with the unanswered inputs marked, when some are missing.
    func prepareComposerSubmit() -> Bool {
        guard let d = newIssue, let t = composerTemplate, t.isForm else { return true }
        let r = workspace.composeForm(t, d.fields)
        guard r.missing.isEmpty else {
            newIssue?.extras.missing = r.missing
            return false
        }
        newIssue?.take(r.fields)
        return true
    }

    /// The issue to create for one title of the composer (several pasted titles make several).
    func composerFields(_ d: NewIssueDraft, title: String, first: Bool) -> IssueFields {
        var f = d.fields
        f.title = title
        if !first {
            f.description = ""
            f.links = []
        }
        return f
    }

    func composerChildren(_ d: NewIssueDraft) -> [TemplateChild] {
        d.extras.templateId.flatMap { workspace.templates[$0]?.children } ?? []
    }

    /// "Create more": what the next composer keeps. Same values keep the properties, template
    /// and its text; otherwise the template starts over. Answers and links never carry over.
    func composerForNext(_ next: inout NewIssueDraft, after d: NewIssueDraft) {
        let template = d.extras.templateId.flatMap { workspace.templates[$0] }
        if d.reuseValues {
            next.extras = d.extras
            if let template, !template.isForm {
                next.title = template.title ?? ""
                next.description = template.body
            }
        } else {
            next.extras = ComposerExtras()
            if let template { next.take(workspace.apply(template, to: next.fields)) }
        }
        next.extras.formValues = [:]
        next.extras.links = []
        next.extras.missing = []
        next.extras.unresolved = []
        next.extras.draftId = nil
        next.extras.baseline = next.fields
    }

    /// After creating: a reopened draft is done with, and nothing is left to resume here.
    func composerFinished(_ d: NewIssueDraft) {
        if let id = d.extras.draftId { workspace.deleteDraft(id) }
        composerAutosave.clear()
    }

    // MARK: Saved drafts (ISS-10)

    /// Saves the composer as a draft that follows me to my other devices, and closes it.
    @discardableResult
    func saveComposerDraft() -> String? {
        guard let d = newIssue, d.fields.hasContent || d.extras.draftId != nil else { return nil }
        let id = workspace.saveIssueDraft(d.fields, id: d.extras.draftId)
        newIssue = nil
        composerAutosave.clear()
        return id
    }

    /// An issue draft reopens the composer; a comment draft opens its issue, where the comment box holds it.
    func openDraft(_ draft: Draft) {
        switch draft.kind {
        case .issue:
            guard let f = workspace.fields(of: draft) else { return }
            var d = NewIssueDraft(f)
            d.stateId = d.stateId ?? workspace.defaultState(team: d.teamId)?.id
            d.extras.draftId = draft.id
            newIssue = d
        case .comment:
            guard let issue = draft.issueId, workspace.issues[issue] != nil else { return }
            open(issue)
        }
    }
}
