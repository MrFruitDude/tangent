#if DEBUG
import Foundation
import TangentKit

/// Attachment details (messages, attributes, relative dates in subtitles). One verb,
/// `attach <sub> <args>`:
///
///     attach list <ISSUE-ID>              the issue's attachment rows: title, subtitle as shown, has details
///     attach open <ISSUE-ID>|<title>      open the issue and run that row's click handler
///     attach info                         what the open detail sheet shows
///     attach close                        close the detail sheet
extension Automation {
    func attachmentsVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "attach" else { return nil }
        let ws = app.workspace
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: attach <sub> <args>" }
        let f = (words.count > 1 ? words[1] : "").components(separatedBy: "|")

        func issue(_ ident: String) -> String? {
            ws.issues.values.first { ws.identifier($0).lowercased() == ident.lowercased() }?.id
        }
        func describe(_ a: Attachment) -> String {
            "\(a.title ?? "-") [\(a.displaySubtitle() ?? "-")] details=\(a.detail.isEmpty ? "no" : "yes")"
        }

        switch sub {
        case "list":
            guard let id = issue(f[0]) else { return "error unknown issue" }
            let items = ws.attachments(for: id)
            return items.isEmpty ? "none" : items.map(describe).joined(separator: " | ")
        case "open":
            guard f.count == 2, let id = issue(f[0]) else { return "error usage: attach open <ISSUE-ID>|<title>" }
            guard let a = ws.attachments(for: id).first(where: { ($0.title ?? "").lowercased() == f[1].lowercased() }) else { return "error no attachment '\(f[1])'" }
            app.clearSelection()
            app.open(id)
            // The row's own click handler (AttachmentActions.activate). A link or file is reported,
            // not opened, so automation never brings a browser to the front.
            var opened: URL?
            AttachmentActions.activate(a) { opened = $0 }
            if let opened { return "ok would open \(opened.absoluteString)" }
            return AttachmentDetailPresenter.shared.attachmentId == a.id ? "ok detail" : "error nothing to open"
        case "info":
            guard let aid = AttachmentDetailPresenter.shared.attachmentId,
                  let a = ws.attachments.values.first(where: { $0.id == aid }) else { return "error no detail sheet open" }
            let d = a.detail
            let attrs = d.attributes.map { "\($0.name)=\($0.value)" }.joined(separator: ",")
            let msgs = d.messages.map { "\($0.author ?? "-"): \($0.subject ?? $0.body.prefix(30).description) (\($0.date.map { RelativeDates.string(for: $0) } ?? "-"))" }.joined(separator: "; ")
            return "title=\(a.title ?? "-") subtitle=\(a.displaySubtitle() ?? "-") attributes=\(attrs.isEmpty ? "-" : attrs) messages=\(msgs.isEmpty ? "-" : msgs)"
        case "close":
            AttachmentDetailPresenter.shared.attachmentId = nil
            return "ok"
        default:
            return "error unknown attach command '\(sub)'"
        }
    }
}
#endif
