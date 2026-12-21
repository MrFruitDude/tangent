import SwiftUI
import TangentKit

/// Which attachment's detail sheet is open. Rows set it on click; automation sets it too.
@MainActor @Observable
final class AttachmentDetailPresenter {
    static let shared = AttachmentDetailPresenter()
    var attachmentId: String?
}

/// What a click or tap on an attachment row does (`Attachment.click`): its detail sheet when
/// it has one, else its file or link. Rows and automation share this one path.
@MainActor
enum AttachmentActions {
    static func activate(_ a: Attachment, openURL: (URL) -> Void) {
        switch a.click {
        case .showDetail:
            AttachmentDetailPresenter.shared.attachmentId = a.id
        case .openFile(let url):
            // Server files need the session's token: open a downloaded copy.
            if let file = MediaCache.shared.localFile(url, name: a.title ?? "file") { openURL(file) }
        case .openLink(let url):
            openURL(url)
        case .none:
            break
        }
    }
}

/// The detail of an attachment an integration filled in: its title and subtitle (dates shown
/// relative to now), name–value attributes, and its messages in order.
struct AttachmentDetailSheet: View {
    @Environment(\.openURL) private var openURL
    let attachment: Attachment
    let done: () -> Void

    var body: some View {
        let a = attachment
        let detail = a.detail
        VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .top, spacing: 10) {
                Image(systemName: a.kind == .file ? "doc" : "link")
                    .font(.system(size: 13, weight: .medium)).foregroundStyle(Color.cText2)
                    .frame(width: 18, height: 20)
                VStack(alignment: .leading, spacing: 3) {
                    Text(a.title ?? a.url ?? "Attachment").font(.inter(15, .semibold)).foregroundStyle(Color.cText)
                        .fixedSize(horizontal: false, vertical: true)
                    if let sub = a.displaySubtitle() {
                        Text(sub).font(.inter(12)).foregroundStyle(Color.cText3)
                    }
                }
                Spacer(minLength: 12)
                Button(action: done) { Image(systemName: "xmark").font(.system(size: 12, weight: .medium)).foregroundStyle(Color.cText3) }
                    .buttonStyle(.plain).keyboardShortcut(.cancelAction).accessibilityLabel("Close")
            }

            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    if !detail.attributes.isEmpty {
                        Grid(alignment: .leading, horizontalSpacing: 16, verticalSpacing: 7) {
                            ForEach(detail.attributes) { attr in
                                GridRow {
                                    Text(attr.name).font(.inter(12.5)).foregroundStyle(Color.cText3)
                                    Text(attr.value).font(.inter(12.5, .medium)).foregroundStyle(Color.cText).textSelection(.enabled)
                                }
                            }
                        }
                        .padding(.top, 16)
                    }
                    if !detail.messages.isEmpty {
                        VStack(alignment: .leading, spacing: 0) {
                            ForEach(detail.messages) { m in
                                MessageRow(message: m, last: m.id == detail.messages.last?.id)
                            }
                        }
                        .padding(.top, detail.attributes.isEmpty ? 16 : 20)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .frame(maxHeight: 420)

            if let url = a.url, a.kind != .file, let u = URL(string: url) {
                HStack {
                    Text(u.host ?? url).font(.inter(11.5)).foregroundStyle(Color.cText3).lineLimit(1)
                    Spacer()
                    BarButton(title: "Open link", prominent: true) { openURL(u) }
                }
                .padding(.top, 16)
            }
        }
        .padding(18)
        .frame(minWidth: 460, idealWidth: 520)
        .background(Color.cPanelRaised)
    }
}

/// One message: who and when on the first line, then its subject and text. A rule on the left
/// joins the messages of a thread.
private struct MessageRow: View {
    let message: AttachmentDetail.Message
    let last: Bool

    var body: some View {
        HStack(alignment: .top, spacing: 10) {
            VStack(spacing: 0) {
                Circle().fill(Color.cBorderStrong).frame(width: 7, height: 7).padding(.top, 5)
                if !last { Rectangle().fill(Color.cBorder).frame(width: 1).frame(maxHeight: .infinity) }
            }
            .frame(width: 7)
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    Text(message.author ?? "Unknown sender").font(.inter(12, .medium)).foregroundStyle(Color.cText2)
                    if let d = message.date {
                        Text(RelativeDates.string(for: d)).font(.inter(11.5)).foregroundStyle(Color.cText3)
                            .help(d.formatted(date: .abbreviated, time: .shortened))
                    }
                }
                if let s = message.subject { Text(s).font(.inter(13, .medium)).foregroundStyle(Color.cText) }
                Text(message.body).font(.inter(13)).foregroundStyle(Color.cText).lineSpacing(2)
                    .fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
            }
            .padding(.bottom, last ? 0 : 14)
        }
    }
}
