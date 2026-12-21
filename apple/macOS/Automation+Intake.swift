#if DEBUG
import Foundation
import TangentKit

/// Automation verbs for inbound addresses (email intake and vendor adapters).
///
///     inbound-new <team key>|<label>[|<priority>[|<label,label>[|<email alias>]]]
///         makes an address through the same SyncEngine call as Settings › Integrations
///     inbound-list   one line per address: label, team, email, presets
extension Automation {
    func intakeVerb(_ command: String, _ arg: String) async -> String? {
        switch command {
        case "inbound-new":
            let parts = arg.split(separator: "|", omittingEmptySubsequences: false).map { $0.trimmingCharacters(in: .whitespaces) }
            guard parts.count >= 2, let team = app.workspace.allTeamsSorted.first(where: { $0.key.caseInsensitiveCompare(parts[0]) == .orderedSame }) else {
                return "error: inbound-new <team key>|<label>[|<priority>[|<labels>[|<alias>]]]"
            }
            let priority = parts.count > 2 ? Priority.allCases.first { $0.title.lowercased() == parts[2].lowercased() } : nil
            let labels = parts.count > 3 ? parts[3].split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty } : []
            let presets = InboundPresets(labels: labels.isEmpty ? nil : labels, priority: priority)
            do {
                let t = try await app.sync.createInboundToken(team: team.id, label: parts[1], presets: presets, emailAlias: parts.count > 4 ? parts[4] : nil)
                return "ok \(t.emailDisplay ?? "-")"
            } catch {
                return "error: \(error.localizedDescription)"
            }
        case "inbound-list":
            do {
                let tokens = try await app.sync.inboundTokens()
                return tokens.map { "\($0.label ?? "-") [\($0.teamKey ?? "")] \($0.emailDisplay ?? "-") {\($0.template?.summary ?? "")}" }.joined(separator: " | ")
            } catch {
                return "error: \(error.localizedDescription)"
            }
        default:
            return nil
        }
    }
}
#endif
