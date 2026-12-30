import SwiftUI
import TangentKit

// "Agent instructions" on a project's and an initiative's page: one Markdown text, AGENTS.md, that
// every agent gets when it joins or takes an issue there. Earlier versions can be read and put
// back. Rules: `server/src/agent_instructions.rs`, `ProjectPlace.swift`.

struct AgentInstructionsSection: View {
    @Environment(AppModel.self) private var app
    let place: ProjectPlace
    var editable = true
    @State private var editing = false
    @State private var draft = ""
    /// What was saved last, until the server has it: a refused text comes back into the editor.
    @State private var sent: String?
    @State private var refused: String?
    @State private var all = false
    @State private var history = false

    var body: some View {
        let ws = app.workspace
        VStack(alignment: .leading, spacing: 8) {
            SectionTitle(title: "Agent instructions", action: nil)
            if let text = ws.agentInstructions(place) {
                Text("Every agent that joins this \(place.noun) or takes one of its issues reads this first.")
                    .font(.inter(12.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                inherited
                if editing || !text.isEmpty { file(text) }
                else if editable { AddRow(title: "Write \(AgentInstructions.file)") { start(text) } }
                else { Text("None yet.").font(.inter(13)).foregroundStyle(Color.cText3) }
            } else if !ws.rowsAreCurrent {
                QuietLines(count: 2)
            } else {
                Text("Update this workspace’s server to give agents instructions here.").font(.inter(13)).foregroundStyle(Color.cText3)
            }
        }
        .onChange(of: ws.agentInstructions(place)) { _, now in
            guard let mine = sent else { return }
            if now == mine { return }
            // The change was rolled back: keep what was written.
            sent = nil
            if let why = ws.lastError { draft = mine; refused = why; editing = true }
        }
        .onChange(of: place, initial: true) {
            (sent, refused, all, history) = (nil, nil, false, false)
            // Leaving the page keeps what was being written.
            draft = ProjectPageUI.shared.instructionDrafts[place] ?? ""
            editing = editable && ProjectPageUI.shared.instructionDrafts[place] != nil
        }
        .onChange(of: draft) { if editing { ProjectPageUI.shared.instructionDrafts[place] = draft } }
    }

    /// The initiatives above, whose text comes first.
    @ViewBuilder private var inherited: some View {
        let above = app.workspace.inheritedInstructions(place)
        if !above.isEmpty {
            FlowLayout(spacing: 6) {
                Text("They read these before it:").font(.inter(12.5)).foregroundStyle(Color.cText3).frame(height: 26)
                ForEach(above) { i in
                    Button { app.go(.initiative(i.id)) } label: { Chip { Glyph(name: "target", size: 13); Text(i.name).lineLimit(1) } }.buttonStyle(.plain)
                }
            }
        }
    }

    private func file(_ text: String) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Glyph(name: "file-text", size: 13).foregroundStyle(Color.cText2)
                Text(AgentInstructions.file).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                if editing, let note = AgentInstructions.limitNote(draft) {
                    Text(note).font(.inter(12)).foregroundStyle(tooLong ? ProjectGraphColor.late : Color.cText3)
                }
                Spacer(minLength: 8)
                if editing {
                    Button("Cancel") { finish() }.buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                    BarButton(title: "Save", prominent: true, action: save).disabled(tooLong).keyboardShortcut("s", modifiers: .command)
                } else {
                    SideCardButton(glyph: "history", help: "Earlier versions") { history = true }
                        .panelPopover(isPresented: $history) {
                            InstructionVersions(place: place, editable: editable) { history = false }.environment(app)
                        }
                    if editable { BarButton(title: "Edit") { start(text) } }
                }
            }
            .padding(.leading, 12).padding(.trailing, 8).frame(height: 40)
            Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline)
            if let refused {
                Text("Not saved: \(refused)").font(.inter(12.5)).foregroundStyle(ProjectGraphColor.late)
                    .padding(.horizontal, 12).padding(.top, 10).fixedSize(horizontal: false, vertical: true)
            }
            if editing {
                MarkdownEditor(text: $draft, placeholder: "How to work here: commands to run, rules to follow, what to leave alone", size: 13.5, name: "agent-instructions", allowsInlineAgent: false)
                    .frame(minHeight: 160, alignment: .top).padding(12)
            } else {
                let long = text.count > 700 || text.split(separator: "\n", omittingEmptySubsequences: false).count > 12
                MarkdownEditor(text: .constant(text), placeholder: "", size: 13.5, editable: false)
                    .frame(maxHeight: long && !all ? 190 : nil, alignment: .top).clipped()
                    .padding(12)
                if long {
                    Button { all.toggle() } label: {
                        Text(all ? "Show less" : "Show all").font(.inter(12.5, .medium)).foregroundStyle(Color.cText2).padding(.horizontal, 8).frame(height: 28).contentShape(Rectangle())
                    }
                    .buttonStyle(HoverRowStyle()).padding(.leading, 4).padding(.bottom, 6)
                }
            }
        }
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(editing ? Color.cBorderStrong : Color.cBorder, lineWidth: 1))
    }

    private var tooLong: Bool { AgentInstructions.count(draft) > AgentInstructions.maxCharacters }

    private func start(_ text: String) {
        (draft, refused, editing) = (text, nil, true)
    }

    private func save() {
        guard !tooLong else { return }
        // The server drops trailing blank lines.
        while draft.last?.isWhitespace == true { draft.removeLast() }
        if draft != app.workspace.agentInstructions(place) {
            sent = draft
            app.workspace.setAgentInstructions(place, draft)
        }
        finish()
    }

    private func finish() {
        (editing, refused) = (false, nil)
        ProjectPageUI.shared.instructionDrafts[place] = nil
    }
}

/// The saved versions, newest first: who wrote each, its text, and a way back to it.
private struct InstructionVersions: View {
    @Environment(AppModel.self) private var app
    let place: ProjectPlace
    let editable: Bool
    let close: () -> Void
    @State private var list: [AgentInstructionsVersion]?
    @State private var failed = false
    @State private var open: Int?

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text("Earlier versions").font(.inter(13, .medium)).foregroundStyle(Color.cText).padding(.horizontal, 14).frame(height: 38)
            Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline)
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 0) {
                    ForEach(list ?? []) { v in row(v, current: v.id == list?.first?.id) }
                    if list?.isEmpty == true { note("Nothing was saved yet.") }
                    if failed { note("The versions could not be loaded. Check your connection and open this again.") }
                }
                .padding(6)
            }
        }
        .frame(width: 400, height: 320)
        .background(Color.cPanelRaised)
        .task { do { list = try await app.sync.agentInstructionVersions(place) } catch { failed = true } }
    }

    private func note(_ text: String) -> some View {
        Text(text).font(.inter(12.5)).foregroundStyle(Color.cText3).padding(10)
    }

    private func row(_ v: AgentInstructionsVersion, current: Bool) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            Button { open = open == v.id ? nil : v.id } label: {
                HStack(spacing: 8) {
                    AuthorAvatar(userId: v.userId, agentId: v.agentId, size: 18)
                    Text(app.workspace.author(v.userId, agent: v.agentId)?.signature ?? "Someone").font(.inter(13)).foregroundStyle(Color.cText).lineLimit(1)
                    Spacer(minLength: 6)
                    Text(current ? "Now" : DateText.relative(v.date)).font(.inter(12)).foregroundStyle(Color.cText3)
                }
                .padding(.horizontal, 8).frame(height: 34).contentShape(Rectangle())
            }
            .buttonStyle(HoverRowStyle())
            if open == v.id {
                Text(v.body.isEmpty ? "Empty" : v.body).font(.inter(12.5)).foregroundStyle(Color.cText2).textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading).padding(.horizontal, 10).padding(.vertical, 8)
                if editable && !current {
                    BarButton(title: "Use this version") { app.workspace.setAgentInstructions(place, v.body); close() }.padding(.leading, 10).padding(.bottom, 10)
                }
            }
        }
    }
}
