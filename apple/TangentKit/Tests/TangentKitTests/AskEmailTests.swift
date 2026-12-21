import Foundation
import Testing
@testable import TangentKit

/// Email Asks and the portal as Settings › Asks reads them (server/src/ask_email.rs, ask_portal.rs).
@Suite struct AskEmailTests {
    private func decode<T: Decodable>(_ t: T.Type, _ json: String) throws -> T {
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        return try d.decode(t, from: Data(json.utf8))
    }

    /// The shape `GET /api/asks/email` answers (copied from a server run).
    static let listJSON = """
    {"channels":[{"alias":"it-help-3f9a1c","address":"it-help-3f9a1c@intake.tangent.test","sync_replies":true,"customer_requests":false,
      "auto_replies":{"created":{"enabled":true,"text":"Hi {requester_name}","custom":true,"default_text":"Hi"},
                      "completed":{"enabled":true,"text":"Done","custom":false,"default_text":"Done"},
                      "canceled":{"enabled":false,"text":"Closed","custom":false,"default_text":"Closed"}},
      "sender_address":"help@acme.test","forwarding_address":null,"forwarding_confirmation":{"provider":"gmail","code":"482913376","subject":"(#482913376)","received_at":"x"},
      "created_at":"2027-01-15T10:01:00.000Z","channel_id":"c9","name":"IT help","team_id":"t1","template_id":null,
      "sender_domain":{"domain":"acme.test","verified":false,"checked_at":null,"records":[
        {"kind":"ownership","type":"TXT","name":"_tangent-asks.acme.test","value":"tangent-asks-verification=abc","status":"verified","found":[],"note":null,"purpose":"Proves the domain is yours"},
        {"kind":"dmarc","type":"TXT","name":"_dmarc.acme.test","value":"v=DMARC1; p=none; aspf=r; adkim=r","status":"strict","found":["v=DMARC1; p=reject; aspf=s"],"note":"Alignment must be relaxed","purpose":"x"}]},
      "replies_from":"\\"IT help\\" <tangent@localhost>","replies_reply_to":"it-help-3f9a1c@intake.tangent.test","uses_company_sender":false}],
     "inbound_domain":"intake.tangent.test","intake_ready":true,"default_sender":"tangent@localhost",
     "guidance":[{"provider":"google_workspace","name":"Google Workspace","steps":["a","b"]},{"provider":"microsoft_365","name":"Microsoft 365","steps":["c"]}],
     "can_manage":true}
    """

    @Test func theEmailListDecodesWithRecordsAutoRepliesAndGuidance() throws {
        let list = try decode(AskEmailList.self, Self.listJSON)
        let c = try #require(list.channels.first)
        #expect(c.address == "it-help-3f9a1c@intake.tangent.test")
        #expect(c.autoReplies["created"]?.custom == true)
        #expect(c.autoReplies["canceled"]?.enabled == false)
        #expect(c.forwardingConfirmation?.code == "482913376")
        #expect(c.senderDomain?.records.map(\.status) == ["verified", "strict"])
        #expect(list.guidance.map(\.name) == ["Google Workspace", "Microsoft 365"])
        #expect(AskEmailRules.statusTitle("strict") == "Strict alignment")
        #expect(AskEmailRules.senderLine(c) == "Replies come from the default sender until acme.test passes its DNS checks; then from help@acme.test.")
    }

    @Test func autoReplyPreviewsFillTheSamePlaceholdersAsTheServer() {
        let text = "Hello {requester_name}, {identifier} ({issue_title}) is with {team}."
        #expect(AskEmailRules.preview(text, requester: "Bob Stone", identifier: "TNG-1", title: "VPN drops", team: "Tangent") == "Hello Bob Stone, TNG-1 (VPN drops) is with Tangent.")
    }

    @Test func portalSettingsDecodeAndLimitFormsPerPage() throws {
        let json = """
        {"enabled":true,"web_forms":true,"level":"advanced","portal_url":"https://asks.acme.test/asks","intake_address":"portal-1@intake.tangent.test",
         "domain":"asks.acme.test","domain_verified":true,"domain_record":{"type":"TXT","name":"_tangent-portal.asks.acme.test","value":"tangent-portal-verification=x","status":"verified"},
         "sender_address":"requests@acme.test","sender_domain":null,"replies_from":"requests@acme.test",
         "saml":{"service_provider":{"entity_id":"https://asks.acme.test/asks/saml/metadata","acs_url":"https://asks.acme.test/asks/saml/acs","metadata_url":"m","start_url":"s","name_id_format":"n"},
                 "configured":true,"idp_entity_id":"https://idp.acme.test/saml","idp_sso_url":"https://idp.acme.test/sso","idp_metadata_url":null,"certificates":1},
         "pages":[{"id":"p1","name":"IT","slug":"it","description":"Laptops","reply_format":null,"position":0,
                   "forms":[{"template_id":"a1","team_id":"t1","name":"New laptop","kind":"form"}]}],
         "limits":{"pages":30,"forms_per_page":30}}
        """
        let s = try decode(PortalSettings.self, json)
        #expect(s.saml.serviceProvider.acsUrl == "https://asks.acme.test/asks/saml/acs")
        #expect(s.domainRecord?.kind == nil && s.domainRecord?.status == "verified")
        #expect(s.pages.first?.forms.first?.kind == "form")
        #expect(PortalRules.canAddPage(s))
        #expect(PortalRules.samlLine(s) == "Signing in through https://idp.acme.test/saml (1 certificate).")
        let full = (0..<30).map { "t\($0)" }
        #expect(PortalRules.toggling("x", in: full, limit: 30) == nil)
        #expect(PortalRules.toggling("t3", in: full, limit: 30)?.count == 29)
        #expect(PortalRules.toggling("x", in: ["a"], limit: 30) == ["a", "x"])
    }

    @MainActor @Test func emailTemplatesAreStandardTeamTemplatesAndThreadsAreRecognised() throws {
        let ws = Workspace(store: try LocalStore.inMemory())
        ws.replaceAll(entities: [
            "teams": [["id": "t1", "key": "TNG", "name": "Tangent"]],
            "templates": [
                ["id": "w1", "name": "Everywhere", "kind": "standard", "sort_order": 1],
                ["id": "a1", "name": "Bug", "team_id": "t1", "kind": "form", "sort_order": 2, "form": [["id": "x", "label": "X", "type": "text"]]],
                ["id": "a2", "name": "Question", "team_id": "t1", "kind": "standard", "sort_order": 3],
            ],
            "comments": [
                ["id": "c1", "issue_id": "i1", "user_id": "system-inbound", "body": "Hi", "created_at": "2027-01-15T10:00:00.000Z", "created_as": "{\"name\":\"Bob Stone\",\"email\":\"bob@acme.test\"}"],
                ["id": "c2", "issue_id": "i1", "user_id": "u1", "body": "Internal", "created_at": "2027-01-15T10:00:00.000Z"],
            ],
            "asks": [["id": "k1", "team_id": "t1", "issue_id": "i1", "channel_id": "c9", "source": "email", "requester_name": "Bob Stone", "requester_email": "bob@acme.test", "private": false, "created_at": "2027-01-15T10:00:00.000Z"]],
        ], seq: 5)
        #expect(AskEmailRules.templates(team: "t1", in: Array(ws.templates.values)).map(\.name) == ["Question"])
        #expect(PortalRules.formTemplates(in: Array(ws.templates.values), teams: ["t1"]).map(\.name) == ["Bug", "Question"])
        let ask = ws.ask(forIssue: "i1")
        let c1 = try #require(ws.comments["c1"]), c2 = try #require(ws.comments["c2"])
        #expect(c1.createdAs?.email == "bob@acme.test")
        #expect(AskThreadRules.isSyncedThread(c1, ask: ask))
        #expect(!AskThreadRules.isSyncedThread(c2, ask: ask))
    }

    private func page(_ id: String, _ name: String, slug: String, position: Int) -> PortalPage {
        PortalPage(id: id, name: name, slug: slug, description: "", replyFormat: nil, position: position, forms: [])
    }

    @Test func aPageEditSendsOnlyWhatChangedAndChecksTheAddressAsTheServerDoes() {
        let it = page("p1", "IT", slug: "it", position: 0)
        let people = page("p2", "People", slug: "people", position: 1)
        #expect(PortalRules.edit(it, name: "IT", description: "", slug: "it", others: [it, people]) == nil, "nothing changed")
        #expect(PortalRules.edit(it, name: " IT help ", description: "Laptops and access", slug: "IT-Help", others: [it, people]) == .success(["name": "IT help", "description": "Laptops and access", "slug": "it-help"]))
        #expect(PortalRules.edit(it, name: "", description: "", slug: "it", others: []) == .failure(.init(message: "A page needs a name.")))
        for bad in ["-it", "it help", "it/help", "sign-in", "requests", "saml", String(repeating: "a", count: 49), "ü"] {
            guard case .failure = PortalRules.edit(it, name: "IT", description: "", slug: bad, others: []) else { Issue.record("\(bad) was accepted"); continue }
        }
        #expect(PortalRules.validSlug(String(repeating: "a", count: 48)))
        #expect(PortalRules.edit(it, name: "IT", description: "", slug: "people", others: [it, people]) == .failure(.init(message: "Another page has that address.")))
    }

    @Test func pagesReorderOneStepAtATimeWithDensePositions() {
        // Two pages share position 0 (made before reordering existed): creation order breaks the tie.
        let a = page("a", "A", slug: "a", position: 0), b = page("b", "B", slug: "b", position: 0), c = page("c", "C", slug: "c", position: 1)
        #expect(PortalRules.ordered([a, b, c]).map(\.id) == ["a", "b", "c"])
        let down = PortalRules.moving("a", by: 1, in: [a, b, c])
        let moved = Dictionary(uniqueKeysWithValues: down.map { ($0.id, $0.position) })
        #expect(moved == ["a": 1, "c": 2], "b keeps 0; only changed positions are sent")
        #expect(PortalRules.moving("a", by: -1, in: [a, b, c]).isEmpty, "the first page can't move up")
        #expect(PortalRules.moving("c", by: 1, in: [a, b, c]).isEmpty, "the last page can't move down")
        let up = Dictionary(uniqueKeysWithValues: PortalRules.moving("c", by: -1, in: [a, b, c]).map { ($0.id, $0.position) })
        #expect(up == ["b": 2], "a, c, b: c already sits at 1")
    }

    @Test func renamingAnAddressChecksItsName() throws {
        let c = try #require(try decode(AskEmailList.self, Self.listJSON).channels.first)
        #expect(AskEmailRules.rename(c, to: "IT help") == nil)
        #expect(AskEmailRules.rename(c, to: "  Helpdesk ") == .success(["name": "Helpdesk"]))
        #expect(AskEmailRules.rename(c, to: " ") == .failure(.init(message: "An address needs a name.")))
        #expect(AskEmailRules.rename(c, to: String(repeating: "x", count: 81)) == .failure(.init(message: "A name is at most 80 characters.")))
    }
}
