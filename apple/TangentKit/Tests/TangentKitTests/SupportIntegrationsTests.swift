import Foundation
import Testing
@testable import TangentKit

// INT-46 to INT-59: what Settings › Integrations reads from `GET /api/support/{provider}/settings`
// (shape from server/src/support/mod.rs `settings_answer`), and the template limit the form keeps.

@Test func supportStateDecodesASettingsAnswer() throws {
    let served = """
    {"provider": "zendesk", "name": "Zendesk", "connected": true, "links": 3, "max_templates": 10, "supports_templates": true,
     "app_url": "http://127.0.0.1:8003/support/zendesk/app",
     "connection": {"id": "c1", "provider": "zendesk", "scope": "workspace", "account": "acme.zendesk.com", "status": "active", "last_error": null},
     "settings": {"reopen_on_completed": true, "reopen_on_canceled": false, "reopen_on_comment": true, "note_on_created": false,
                  "note_on_closed": false, "note_on_status": false, "note_on_comment": false, "ai_drafting": true,
                  "routing_notes": "Sync bugs go to TNG.", "template_ids": ["t1"]},
     "templates": [{"id": "t1", "name": "Bug report", "team_id": "x", "team_key": "TNG"}, {"id": "t2", "name": "Feature request", "team_id": null, "team_key": null}]}
    """
    let s = try SupportState.decode(Data(served.utf8), provider: .zendesk)
    #expect(s.connected && s.account == "acme.zendesk.com" && s.status == "active")
    #expect(s.settings.reopenOnCompleted && !s.settings.reopenOnCanceled && s.settings.reopenOnComment && s.settings.aiDrafting)
    #expect(s.settings.routingNotes == "Sync bugs go to TNG." && s.settings.templateIds == ["t1"])
    #expect(s.templates.map(\.name) == ["Bug report", "Feature request"] && s.templates[0].teamKey == "TNG")
    #expect(s.summary == "3 tickets linked to issues")
    #expect(s.templatesLine == "1 of 10 templates in the form")
    #expect(s.appURL == "http://127.0.0.1:8003/support/zendesk/app")
}

@Test func supportStateShowsNotConnectedAndErrors() throws {
    let off = try SupportState.decode(Data(#"{"connected": false, "connection": null, "links": 1, "settings": {"reopen_on_completed": true}}"#.utf8), provider: .intercom)
    #expect(!off.connected && off.account == nil && off.summary == "1 conversation linked to issues")
    #expect(off.settings.reopenOnCompleted, "missing keys keep their defaults")
    let failing = try SupportState.decode(Data(#"{"connected": true, "links": 0, "connection": {"account": "Acme Co", "status": "error", "last_error": "HTTP 401 after 1 attempt(s)"}}"#.utf8), provider: .front)
    #expect(failing.summary == "Needs attention: HTTP 401 after 1 attempt(s)")
}

@Test func supportFormsKeepAtMostTenTemplates() {
    let nine = (1...9).map { "t\($0)" }
    let ten = SupportRules.toggling("t10", in: nine, max: 10)
    #expect(ten?.count == 10)
    #expect(SupportRules.toggling("t11", in: ten ?? [], max: 10) == nil, "an eleventh is refused")
    #expect(SupportRules.toggling("t3", in: ten ?? [], max: 10)?.contains("t3") == false, "unticking always works")
    #expect(!SupportProvider.front.supportsTemplates && SupportProvider.zendesk.supportsTemplates && SupportProvider.intercom.supportsTemplates)
}

@Test func supportProvidersAskForTheirOwnCredentials() {
    #expect(SupportProvider.zendesk.fields.map(\.key) == ["subdomain", "email", "api_token", "app_secret"])
    #expect(SupportProvider.intercom.fields.map(\.key) == ["access_token", "client_secret"])
    #expect(SupportProvider.front.fields.map(\.key) == ["api_token"])
    #expect(SupportProvider.zendesk.noun == "ticket" && SupportProvider.front.noun == "conversation")
    #expect(SupportSettings.key(\.reopenOnComment) == "reopen_on_comment" && SupportSettings.key(\.noteOnStatus) == "note_on_status")
}

// INT-46, INT-47, INT-53, INT-58: where each vendor's app is set up, and the Zendesk package.
@Test func supportStateKnowsWhereEachAppIsSetUp() throws {
    let z = try SupportState.decode(Data(#"{"connected": true, "setup": {"package_url": "http://h/api/support/zendesk/app-package"}}"#.utf8), provider: .zendesk)
    #expect(z.packageURL == "http://h/api/support/zendesk/app-package" && z.initializeURL == nil)
    let i = try SupportState.decode(Data(#"{"connected": true, "setup": {"initialize_url": "http://h/i", "submit_url": "http://h/s"}}"#.utf8), provider: .intercom)
    #expect(i.initializeURL == "http://h/i" && i.submitURL == "http://h/s")
    let f = try SupportState.decode(Data(#"{"connected": true, "setup": {"plugin_url": "http://h/support/front/app"}}"#.utf8), provider: .front)
    #expect(f.pluginURL == "http://h/support/front/app")
}

@Test func supportPackageListsItsFiles() {
    // Two stored entries, as the server writes them (local headers, then the central directory).
    func entry(_ name: String, _ body: String) -> [UInt8] {
        var h: [UInt8] = [0x50, 0x4b, 0x03, 0x04, 20, 0, 0, 0, 0, 0, 0, 0, 0x21, 0, 0, 0, 0, 0]
        let n = UInt32(body.utf8.count)
        h += withUnsafeBytes(of: n.littleEndian, Array.init) + withUnsafeBytes(of: n.littleEndian, Array.init)
        h += withUnsafeBytes(of: UInt16(name.utf8.count).littleEndian, Array.init) + [0, 0]
        return h + Array(name.utf8) + Array(body.utf8)
    }
    let zip = Data(entry("manifest.json", "{}") + entry("assets/logo.png", "png") + [0x50, 0x4b, 0x01, 0x02])
    #expect(SupportPackage.entries(zip) == ["manifest.json", "assets/logo.png"])
    #expect(SupportPackage.entries(Data("not a zip".utf8)).isEmpty)
}
