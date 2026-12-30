import Foundation
import Testing
@testable import TangentKit

// Wave 28 verifier defects: guests kept off workspace-wide places in one check, settings
// requests made before the person's row loads, owner-only security and the Usage page.

private func person(_ id: String, role: String, active: Bool = true) -> User {
    User(row: ["id": .string(id), "name": .string(id.capitalized), "role": .string(role), "active": .bool(active), "kind": "person"])!
}

private let owner = person("olga", role: "owner")
private let admin = person("adam", role: "admin")
private let member = person("mia", role: "member")
private let guest = person("gus", role: "guest")

/// Every chord a guest can type lands somewhere allowed: either the place itself is open to
/// guests, or `AppModel.go` sends it to a fallback that is.
@Test func everyChordAGuestTypesLandsSomewhereAllowed() {
    for action in ChordAction.allCases {
        guard let l = action.landing else { continue }
        let access = MemberRules.access(l.place, settingsPage: l.settingsPage, me: guest)
        #expect(access != .wait, "\(action): a known guest is never left undecided")
        if access == .redirect {
            let f = MemberRules.fallback(for: l.place)
            #expect(MemberRules.access(f.place, settingsPage: f.settingsPage, me: guest) == .open, "\(action) → \(f)")
        }
    }
    // G then V: the workspace Views page (New view, Dashboards) is refused. G then S opens Preferences, which everyone has.
    #expect(MemberRules.access(ChordAction.goViews.landing!.place, me: guest) == .redirect)
    #expect(MemberRules.access(.settings, settingsPage: ChordAction.goSettings.landing!.settingsPage, me: guest) == .open)
    #expect(MemberRules.fallback(for: .views).place == .inbox && MemberRules.fallback(for: .views).settingsPage == nil)
    #expect(MemberRules.fallback(for: .settings).place == .settings && MemberRules.fallback(for: .settings).settingsPage == "preferences")
    // Their own and their team's places stay open.
    for p: PlaceKind in [.inbox, .myIssues, .team, .item, .drafts, .search, .documents] {
        #expect(MemberRules.access(p, me: guest) == .open, "\(p)")
    }
    // Every workspace-wide place is refused to guests and open to members.
    for p in MemberRules.guestClosedPlaces {
        #expect(MemberRules.access(p, me: guest) == .redirect && MemberRules.access(p, me: member) == .open, "\(p)")
    }
    #expect(MemberRules.access(.settings, settingsPage: "account", me: guest) == .open)
    #expect(MemberRules.access(.settings, settingsPage: "members", me: guest) == .open, "Who are the admins? (MEM-06)")
}

/// Settings asked for before the person's row loads are opened as asked and decided when it
/// arrives: a member keeps Teams, a guest is moved to Preferences.
@Test func settingsAskedBeforeMyRowLoadsWaitForIt() {
    #expect(MemberRules.access(.settings, settingsPage: "teams", me: nil) == .wait)
    #expect(MemberRules.access(.views, me: nil) == .wait)
    #expect(MemberRules.access(.settings, settingsPage: "preferences", me: nil) == .open)
    #expect(MemberRules.access(.inbox, me: nil) == .open)
    #expect(MemberRules.access(.settings, settingsPage: "teams", me: member) == .open)
    #expect(MemberRules.access(.settings, settingsPage: "teams", me: guest) == .redirect)
}

/// MEM-07: admins read sign-in security but only owners change it.
@Test func onlyOwnersChangeSignInSecurity() {
    #expect(MemberRules.changesSecurity(owner))
    #expect(!MemberRules.changesSecurity(admin) && !MemberRules.changesSecurity(member) && !MemberRules.changesSecurity(guest) && !MemberRules.changesSecurity(nil))
    #expect(!MemberRules.changesSecurity(person("x", role: "owner", active: false)))
    #expect(SecurityPages.workspace(isAdmin: admin.isAdmin) == [.authentication, .ipRestrictions], "admins still see the sections, read-only")
    #expect(MemberRules.ownersOnlyNote == "Only owners can change this.")
}

/// Settings › Usage opened by address: only an owner gets the menus and Export.
@Test func usagePageShowsControlsOnlyToOwners() {
    #expect(UsagePageMode.of(owner) == .controls)
    #expect(UsagePageMode.of(admin) == .ownersOnly && UsagePageMode.of(member) == .ownersOnly && UsagePageMode.of(guest) == .ownersOnly)
    #expect(UsagePageMode.of(nil) == .loading)
}

/// EDIT-12: the diagram renderer never starts without its network-blocking rule, and then every
/// diagram's source shows instead of a diagram that never comes.
@Test func mermaidFailsClosedAndShowsTheSource() {
    #expect(MermaidOffline.start(blockingRuleCompiled: true) == .render)
    guard case .failClosed(let why) = MermaidOffline.start(blockingRuleCompiled: false) else { Issue.record("must fail closed"); return }
    #expect(why.contains("source shows"))
    let text = "Intro\n```mermaid\ngraph TD\nA-->B\n```\nAfter"
    let far = NSRange(location: 0, length: 0)
    #expect(MarkdownBlocks.mermaidSourceShown(in: text, selection: far, focused: false) == [false], "drawn diagrams hide their source")
    #expect(MarkdownBlocks.mermaidSourceShown(in: text, selection: far, focused: false, diagramsAvailable: false) == [true])
}

/// EDIT-17: a page preview (GitHub, Google Docs) whose fetch failed is a plain link card, not an
/// error box; a video or frame that failed still says why.
@Test func failedPagePreviewsAreAPlainLinkCard() throws {
    func embed(_ json: String) throws -> RichEmbed { try JSONDecoder().decode(RichEmbed.self, from: Data(json.utf8)) }
    let failed = try embed(#"{"url":"u","provider":"google_docs","kind":"link","status":"error","error":{"code":"unavailable","message":"Google Docs answered HTTP 500."},"fetchedAt":"x","refreshes":0}"#)
    #expect(failed.isPlainCard)
    let blocked = try embed(#"{"url":"u","provider":"github","kind":"link","status":"error","error":{"code":"rate_limited","message":"m"},"fetchedAt":"x","refreshes":0}"#)
    #expect(blocked.isPlainCard)
    let video = try embed(#"{"url":"u","provider":"codepen","kind":"frame","status":"error","error":{"code":"blocked","message":"m"},"fetchedAt":"x","refreshes":0}"#)
    #expect(!video.isPlainCard, "a frame keeps its message")
    let stale = try embed(#"{"url":"u","provider":"github","kind":"link","title":"PR","image":"/api/embeds/images/a","status":"stale","error":{"code":"unavailable"},"fetchedAt":"x","refreshes":1}"#)
    #expect(!stale.isPlainCard, "a kept card stays when a refresh fails")
    #expect(RichEmbed.pagePreviewIsPlainCard(problem: "The server could not be reached"))
}
