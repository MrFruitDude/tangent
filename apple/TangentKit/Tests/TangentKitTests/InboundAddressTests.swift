import Foundation
import Testing
@testable import TangentKit

/// Inbound addresses as the server lists them: email address, presets (per-template
/// addresses) and the presets the app sends when it makes one.
@Test func inboundAddressDecodesEmailAndPresets() throws {
    let json = """
    {"tokens": [
      {"id": "a1", "team_id": "t1", "team_key": "TNG", "label": "Bug email", "email_alias": "tng-bugs",
       "email_address": "tng-bugs@intake.example.com", "signed": false, "adapters": ["tally"],
       "template": {"title_prefix": "[Email] ", "labels": ["Bug"], "priority": "high"}},
      {"id": "a2", "team_id": "t1", "email_alias": "tng-9f2c", "email_address": null, "template": {"priority": 4}}
    ]}
    """
    struct List: Decodable { var tokens: [InboundToken] }
    let tokens = try JSONDecoder().decode(List.self, from: Data(json.utf8)).tokens
    #expect(tokens[0].emailDisplay == "tng-bugs@intake.example.com")
    #expect(tokens[0].template?.priority == .high, "priority names decode")
    #expect(tokens[0].template?.summary == "Prefix \"[Email] \" · Bug · High")
    #expect(tokens[1].emailDisplay == "tng-9f2c@…", "no intake domain yet: the alias still shows")
    #expect(tokens[1].template?.priority == .low, "priority numbers decode")
}

@Test func inboundPresetsEncodeOnlyWhatIsSet() throws {
    #expect(InboundPresets().isEmpty)
    let p = InboundPresets(titlePrefix: "[Form] ", labels: ["Feedback"], priority: .urgent)
    let object = try JSONSerialization.jsonObject(with: JSONEncoder().encode(p)) as? [String: Any]
    #expect(object?["title_prefix"] as? String == "[Form] ")
    #expect(object?["labels"] as? [String] == ["Feedback"])
    #expect(object?["priority"] as? Int == 1)
    #expect(object?["assignee"] == nil)
    let empty = try JSONSerialization.jsonObject(with: JSONEncoder().encode(InboundPresets(labels: []))) as? [String: Any]
    #expect(empty?.isEmpty == true, "an empty label list is not sent")
}
