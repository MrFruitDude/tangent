import Foundation
import Testing
@testable import TangentKit

@Test func codeAccessNeverSharesARepositoryOutsideTheAdminSelection() throws {
    let app = "github.com/acme/app"
    let enterprise = "acme.ghe.com/acme/app"
    let connected = [app, enterprise]
    var policy = CodeIntelligence()
    #expect(!policy.enabled && !policy.extend && !policy.slack && !policy.teams)
    #expect(policy.selected(from: connected) == connected)
    policy.enabled = true
    policy.extend = true
    policy.allRepositories = false
    policy.repositories = [enterprise, "github.com/acme/removed"]
    policy.shared = [app, enterprise]
    policy.slack = true
    let saved = policy.normalized(for: connected)
    #expect(saved.repositories == [enterprise])
    #expect(saved.shared == [enterprise])
    #expect(saved.slack && !saved.teams)
    let data = try policy.request(for: connected)
    let body = try #require(JSONSerialization.jsonObject(with: data) as? [String: [String: Any]])
    #expect(body["code_intelligence"]?["all_repositories"] as? Bool == false)
    #expect(body["code_intelligence"]?["extend_all"] as? Bool == false)
    #expect(body["code_intelligence"]?["shared"] as? [String] == [enterprise])
    policy.repositories = []
    #expect(policy.normalized(for: connected).shared.isEmpty)
}
