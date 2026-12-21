#if DEBUG
import Foundation
import TangentKit

/// What reporting apps read over the API, as the Mac app shows it, so evidence runs can put the
/// two side by side.
///
///     issue-activity <KEY-n>    the issue's Activity feed: "<when> <who> <sentence>" per change,
///                               oldest first (the same history call and sentences as the issue view)
extension Automation {
    func analyticsVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "issue-activity" else { return nil }
        let ws = app.workspace
        guard let issue = ws.issues.values.first(where: { ws.identifier($0).lowercased() == arg.lowercased() }) else { return "error unknown issue \(arg)" }
        do {
            let entries = try await app.sync.issueHistory(issue.id)
            let f = ISO8601DateFormatter()
            f.formatOptions = [.withFullDate, .withTime, .withColonSeparatorInTime]
            let lines = entries.compactMap { e -> String? in
                guard let sentence = ws.describe(e) else { return nil }
                let who = e.actorId.flatMap { ws.users[$0]?.name } ?? "Tangent"
                return "\(f.string(from: e.date)) \(who) \(sentence)"
            }
            return lines.isEmpty ? "none" : lines.joined(separator: "\n")
        } catch {
            return "error \(error.localizedDescription)"
        }
    }
}
#endif
