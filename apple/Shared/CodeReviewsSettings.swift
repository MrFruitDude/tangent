import SwiftUI
import TangentKit

/// Settings › Account › Code & reviews (wave 19, `git-dev-prefs`): my coding tools (REV-28
/// custom links, REV-29 the Mac's custom script), how pull request attachments are labelled
/// (GIT-21), moving issues to started when I begin work (GIT-30, REV-30) and where pull
/// requests open (REV-31). Everything but the script is my `user_settings` row, so it follows
/// me to every device; the script and its file stay on this Mac.
struct CodeReviewsSettingsPage: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let s = ws.mySettings
        Text("Code & reviews").font(.inter(22, .semibold)).foregroundStyle(Color.cText).padding(.bottom, 6)
        Text("How Tangent works with your git workflow and your coding tools.").font(.inter(13)).foregroundStyle(Color.cText3).padding(.bottom, 24)

        SettingsSection(title: "Pull request preferences", detail: "Methods a repository turns off on GitHub can't be used there.") {
            SettingsRow(label: "Merge method", detail: "Used when you merge from Tangent.") {
                Picker("", selection: binding(s.mergeMethod, key: "merge_method")) {
                    ForEach(MergeMethod.allCases, id: \.rawValue) { Text($0.title).tag($0.rawValue) }
                }
                .labelsHidden().fixedSize()
            }
            SettingsRow(label: "Open pull requests in", detail: "Where a pull request opens from an issue. Tangent opens its own view for repositories with code access, and GitHub for the rest.", last: true) {
                Picker("", selection: binding(s.prOpenIn.rawValue, key: "pr_open_in")) {
                    ForEach(PROpenIn.allCases, id: \.rawValue) { Text($0.title).tag($0.rawValue) }
                }
                .labelsHidden().fixedSize()
            }
        }
        .id("code-pull-requests")

        CodingToolsSection(settings: s).id("code-tools")
        CodingPromptSection(settings: s).id("code-prompt")  // ISS-39 (AIAgentsViews.swift)

        CodeThemeSection(settings: s).id("code-theme")  // CodeThemeSettings.swift (REV-25, REV-26)

        CommitSigningSection().id("code-signing")  // REV-27 (AgentReviewViews.swift)

        SettingsSection(title: "Git attachments", detail: "How pull requests and commits on an issue are labelled.") {
            SettingsRow(label: "Attachment format", detail: s.gitAttachmentFormat == .title ? "Example: Sign webhook payloads · #144" : "Example: Sign webhook payloads · acme/app #144", last: true) {
                Picker("", selection: binding(s.gitAttachmentFormat.rawValue, key: "git_attachment_format")) {
                    ForEach(GitAttachmentFormat.allCases, id: \.rawValue) { Text($0.title).tag($0.rawValue) }
                }
                .labelsHidden().fixedSize()
            }
        }
        .id("code-attachments")

        SettingsSection(title: "Move issue to started status", detail: "Moves an issue to its team's first started status when you begin work. Issues already started, and closed ones, stay put. Hold ⌥ while you act to skip it once.") {
            SettingsRow(label: "When I copy the git branch name") {
                toggle("When I copy the git branch name", s.startOnBranchCopy, key: "start_on_branch_copy")
            }
            SettingsRow(label: "When I open the issue in a coding tool", detail: "Copy as prompt counts too.", last: true) {
                toggle("When I open the issue in a coding tool", s.startOnOpenInTool, key: "start_on_open_in_tool")
            }
        }
        .id("code-start")
    }

    private func binding(_ value: String, key: String) -> Binding<String> {
        Binding(get: { value }, set: { app.workspace.updateSettings([key: .string($0)]) })
    }

    private func toggle(_ label: String, _ value: Bool, key: String) -> some View {
        Toggle(label, isOn: Binding(get: { value }, set: { app.workspace.updateSettings([key: .bool($0)]) }))
            .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
    }
}

/// Coding tools: Copy as prompt, my custom links (a URL template per tool) and, on the Mac, the
/// custom script.
struct CodingToolsSection: View {
    @Environment(AppModel.self) private var app
    let settings: UserSettings
    @State private var adding = false
    @State private var name = ""
    @State private var url = ""

    var body: some View {
        SettingsSection(title: "Coding tools", detail: "Open issues in the tools you code with, from Work on issue on an issue or the command menu.") {
            SettingsRow(label: "Copy as prompt", detail: "The issue's title, description, link and branch, ready to paste into any assistant.") {
                Text("Always on").font(.inter(12)).foregroundStyle(Color.cText3)
            }
            BuiltinToolRows(settings: settings)  // Cursor, Claude Code, Codex (ISS-39, AIAgentsViews.swift)
            ForEach(settings.codingTools) { t in
                SettingsRow(label: t.name, detail: t.url) {
                    Button { save(settings.codingTools.filter { $0.id != t.id }) } label: { Glyph(name: "x", size: 12).foregroundStyle(Color.cText3) }
                        .buttonStyle(.plain).help("Remove \(t.name)")
                }
            }
            if adding { addForm } else {
                SettingsRow(label: "Custom link", detail: "Open issues in any tool that takes a URL.", last: !CodingToolsSection.showsScript) {
                    BarButton(title: "Add link", glyph: "plus") { adding = true }.fixedSize()
                }
            }
            #if os(macOS)
            ScriptRow()
            #endif
        }
    }

    static var showsScript: Bool {
        #if os(macOS)
        true
        #else
        false
        #endif
    }

    private var addForm: some View {
        let problem = (name.isEmpty && url.isEmpty) ? nil : ToolTemplate.linkProblem(name: name, url: url)
        return VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                TextField("Name", text: $name).textFieldStyle(.roundedBorder).frame(width: 140)
                TextField("zed://open?issue={{issue.identifier}}", text: $url).textFieldStyle(.roundedBorder)
                Menu("Insert variable") {
                    ForEach(ToolTemplate.variables, id: \.self) { v in Button("{{\(v)}}") { url += "{{\(v)}}" } }
                }
                .fixedSize()
            }
            HStack(spacing: 8) {
                Text(problem ?? "Values are URL-encoded where they go.").font(.inter(12)).foregroundStyle(problem == nil ? Color.cText3 : Color(hexString: "#E5484D"))
                Spacer()
                BarButton(title: "Cancel") { reset() }.fixedSize()
                BarButton(title: "Add", prominent: true) {
                    guard ToolTemplate.linkProblem(name: name, url: url) == nil else { return }
                    save(settings.codingTools + [CodingToolLink(name: name.trimmingCharacters(in: .whitespaces), url: url.trimmingCharacters(in: .whitespaces))])
                    reset()
                }
                .fixedSize().disabled(name.isEmpty || url.isEmpty || problem != nil)
            }
        }
        .padding(14)
    }

    private func reset() { adding = false; name = ""; url = "" }

    private func save(_ tools: [CodingToolLink]) {
        app.workspace.updateSettings(["coding_tools": .array(tools.map(\.json))])
    }
}

#if os(macOS)
/// The custom script: on or off for this Mac, where its file is and whether it can run.
private struct ScriptRow: View {
    var body: some View {
        let script = CodingScript.shared
        SettingsRow(label: "Custom script", detail: script.enabled ? (script.problem ?? "Runs the command in \(script.configPath) with the issue's key, branch, prompt, project and work folder.") : "Run a command on this Mac from \(script.configPath). Turning it on creates the file for you to edit.", last: true) {
            Toggle("Custom script", isOn: Binding(get: { script.enabled }, set: { script.setEnabled($0) }))
                .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
        }
        .onAppear { if script.enabled { _ = script.load() } }
    }
}
#endif
