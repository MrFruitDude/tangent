import SwiftUI
import TangentKit

/// The connect screen's state: a server address, then either email sign-in (address, then the
/// 6-digit code from the email) or a pasted token.
@MainActor @Observable
final class ConnectForm {
    enum Method: String, CaseIterable { case email, token }
    enum Step: Equatable { case address, code }

    var method: Method = .email
    var step: Step = .address
    var server = "http://127.0.0.1:7878"
    var email = ""
    var code = ""
    var token = ""
    var busy = false
    var notice: String?
    var error: String?

    var serverURL: URL? {
        let s = server.trimmingCharacters(in: .whitespaces)
        guard let u = URL(string: s), u.scheme == "http" || u.scheme == "https", u.host != nil else { return nil }
        return u
    }

    func sendCode() async {
        guard let url = serverURL else { error = "Enter the server address, e.g. https://tangent.example.com"; return }
        let address = email.trimmingCharacters(in: .whitespaces)
        guard address.contains("@") else { error = "Enter your email address."; return }
        busy = true; error = nil
        defer { busy = false }
        do {
            notice = try await Membership.startEmailSignIn(server: url, email: address)
            step = .code; code = ""
        } catch {
            self.error = Self.describe(error)
        }
    }

    func verify(_ app: AppModel) async {
        guard let url = serverURL else { return }
        let digits = code.filter(\.isNumber)
        guard digits.count == 6 else { error = "The code has 6 digits."; return }
        busy = true; error = nil
        defer { busy = false }
        do {
            let r = try await Membership.verifyEmailCode(server: url, email: email.trimmingCharacters(in: .whitespaces), code: digits)
            app.connect(url: url, token: r.token)
            reset()
        } catch {
            self.error = (error as? Membership.Failure)?.status == 401 ? "That code didn't work. Check it, or send a new one." : Self.describe(error)
        }
    }

    func reset() {
        step = .address; code = ""; token = ""; notice = nil; error = nil
    }

    private static func describe(_ error: Error) -> String {
        if let f = error as? Membership.Failure { return f.message }
        return "Couldn't reach the server. Check the address."
    }
}

struct ConnectView: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        @Bindable var form = app.connectForm
        VStack(alignment: .leading, spacing: 16) {
            AddingAccountBar()  // adding another workspace: the way back (WorkspaceSwitcher.swift)
            TangentMark().frame(width: 36, height: 36)
            Text("Sign in to your Tangent server").font(.inter(20, .semibold)).foregroundStyle(Color.cText)
            Text(form.method == .email
                 ? "Enter the server address and your email. We'll send you a sign-in code."
                 : "Paste the server address and an API token, such as the admin token `tangent-server` printed.")
                .font(.inter(13.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
            // An account whose token is gone from the Keychain (SEC-06, `promptSignInAgain`).
            if let again = app.signInAgainNotice {
                Text(again).font(.inter(12.5, .medium)).foregroundStyle(Color.orange).fixedSize(horizontal: false, vertical: true)
            }
            Picker("", selection: $form.method) {
                Text("Email").tag(ConnectForm.Method.email)
                Text("Token").tag(ConnectForm.Method.token)
            }
            .pickerStyle(.segmented).labelsHidden()
            .onChange(of: form.method) { form.reset() }

            field("Server address", text: $form.server, secure: false)
                .disabled(form.step == .code)
            switch (form.method, form.step) {
            case (.email, .address):
                field("Email", text: $form.email, secure: false)
                primary("Send code", enabled: !form.email.isEmpty) { Task { await form.sendCode() } }
                OtherSignInMethods()  // Google and passkeys (AccountSecurity.swift)
                ConnectNewTeam()  // "Where should this team live?" (NewTeamWhere.swift)
            case (.email, .code):
                if let n = form.notice {
                    Text(n).font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
                }
                field("6-digit code", text: $form.code, secure: false)
                primary("Sign in", enabled: form.code.filter(\.isNumber).count == 6) { Task { await form.verify(app) } }
                HStack(spacing: 14) {
                    Button("Use a different email") { form.reset() }
                    Button("Send a new code") { Task { await form.sendCode() } }
                }
                .buttonStyle(.plain).font(.inter(12.5)).foregroundStyle(Color.cAccent)
                Text("The email also has a sign-in link. Opening it shows an **Open in Tangent** button that signs this app in.")
                    .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
            case (.token, _):
                field("Token", text: $form.token, secure: true)
                primary("Connect", enabled: !form.token.isEmpty) {
                    if let u = form.serverURL { app.connect(url: u, token: form.token.trimmingCharacters(in: .whitespaces)); form.reset() }
                    else { form.error = "Enter the server address, e.g. https://tangent.example.com" }
                }
            }
            if let message = form.error {
                Text(message).font(.inter(12.5)).foregroundStyle(Color(hexString: "#E5484D")).fixedSize(horizontal: false, vertical: true)
            } else if case .failed(let message) = app.sync.status {
                Text(message).font(.inter(12.5)).foregroundStyle(Color(hexString: "#E5484D"))
            }
        }
        .padding(32)
        .frame(maxWidth: 420)
        .animation(.easeOut(duration: 0.15), value: form.step)
    }

    private func primary(_ title: String, enabled: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            ZStack {
                Text(title).opacity(app.connectForm.busy ? 0 : 1)
                if app.connectForm.busy { ProgressView().controlSize(.small).tint(.white) }
            }
            .font(.inter(13.5, .medium)).frame(maxWidth: .infinity)
        }
        // The shared confirm look and its one disabled style (PlanningViews.swift).
        .buttonStyle(BarButtonStyle(prominent: true, height: 36, radius: 8))
        .disabled(!enabled || app.connectForm.busy)
        .keyboardShortcut(.defaultAction)
    }

    private func field(_ label: String, text: Binding<String>, secure: Bool) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(label).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
            Group {
                if secure { SecureField("", text: text) } else { TextField("", text: text) }
            }
            .textFieldStyle(.plain).font(.inter(13.5))
            .padding(.horizontal, 10).frame(height: 34)
            .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 7))
            .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
            #if os(iOS)
            .textInputAutocapitalization(.never).autocorrectionDisabled()
            #endif
        }
    }
}
