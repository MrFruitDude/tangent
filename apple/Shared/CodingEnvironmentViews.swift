import SwiftUI
import TangentKit

@MainActor @Observable
final class CodingEnvironmentModel {
    static let shared = CodingEnvironmentModel()
    var settings = CodingSettings()
    var error: String?
    var busy = false
    var editing = false
    var managingOwners: CodingEnvironment?
    var draft = CodingEnvironment(repo: "", runtime: "")
    var tab = "General"
    var paste = ""
    var importing = false
    var loaded = false
    var detection: CodingDetection?
    var detectionError: String?
    var automatic: Bool {
        get { draft.config.autoInstall == true }
        set { draft.config.autoInstall = newValue }
    }
    var detectionProblem: String? {
        guard automatic else { return nil }
        return detectionError ?? detection?.problem(for: draft.config.selectedRuntimes)
    }

    func detect(_ app: AppModel) async {
        detection = nil
        detectionError = nil
        guard let current = app.sync.config, current == server, editing else { return }
        guard settings.runner else {
            detectionError = "Enable a coding runner to detect dependencies."
            return
        }
        let repo = draft.repo
        let runtime = draft.config.runtime
        do {
            let result = try await CodingDetection.request(current, repo: repo)
            guard !Task.isCancelled, current == app.sync.config, editing, draft.repo == repo else { return }
            detection = result
            if draft.id.isEmpty, automatic, draft.config.runtime == runtime {
                let options = draft.config.availableRuntimes(settings.runtimes, replacing: runtime)
                draft.config.runtime = result.recommended(current: runtime, available: options)
            }
        } catch {
            guard !Task.isCancelled, current == app.sync.config, editing, draft.repo == repo else { return }
            detectionError = (error as? Membership.Failure)?.message ?? "Couldn’t inspect this repository. Use a Prepare script or try again."
        }
    }

    private var server: ServerConfig?

    func open(_ row: CodingEnvironment? = nil) {
        guard !busy else { return }
        if let row { draft = row }
        else if let repo = settings.available.first, let runtime = settings.runtimes.first {
            draft = CodingEnvironment(repo: repo, runtime: runtime)
        } else { return }
        error = nil
        tab = "General"
        paste = ""
        importing = false
        detection = nil
        detectionError = nil
        if row == nil, !settings.runner { automatic = false }
        editing = true
    }

    func close() {
        editing = false
        draft = CodingEnvironment(repo: "", runtime: "")
        paste = ""
        error = nil
    }

    func review() {
        do {
            draft.config.variables += try CodingVariable.parse(paste, existing: draft.config.variables)
            importing = false
            paste = ""
            error = nil
        } catch { self.error = error.localizedDescription }
    }

    func perform(_ action: CodingSettings.Action, _ app: AppModel) async {
        let current = app.sync.config
        if server != current {
            close()
            managingOwners = nil
            settings = CodingSettings()
            loaded = false
            server = current
            busy = false
            if case .load = action {} else { return }
        }
        guard !busy, let current else { return }
        busy = true
        error = nil
        defer { if current == server { busy = false } }
        do {
            let result = try await CodingSettings.request(current, action)
            guard current == server, current == app.sync.config else { return }
            let wasEnabled = settings.environments.contains { $0.config.repositorySkills == true && !$0.archived }
            settings = result
            loaded = true
            if wasEnabled || result.environments.contains(where: { $0.config.repositorySkills == true && !$0.archived }) {
                Task { await AgentChatModel.shared.loadSkills(app) }
            }
            if case .save = action { close() }
            if case .owners = action { managingOwners = nil }
        } catch {
            if current == server && !Task.isCancelled {
                if let failure = error as? Membership.Failure, [401, 403].contains(failure.status) {
                    close()
                    managingOwners = nil
                    settings = CodingSettings()
                    loaded = false
                }
                self.error = (error as? Membership.Failure)?.message ?? error.localizedDescription
            }
        }
    }
}

struct CodingEnvironmentsSection: View {
    @Environment(AppModel.self) private var app
    @State private var model = CodingEnvironmentModel.shared
    @State private var archive: CodingEnvironment?
    @State private var history = false

    var body: some View {
        let s = model.settings
        let active = s.environments.filter { !$0.archived }
        let archived = s.environments.filter(\.archived)
        SettingsSection(title: "Coding environments", detail: "Configure one environment per repository. Refresh after saving to prepare a snapshot for future work.") {
            ForEach(active) { row in
                let preparing = row.state == "Preparing"
                SettingsRow(label: row.repo, detail: "\(row.state) · \(row.config.selectedRuntimes.map(CodingSettings.toolName).joined(separator: " + ")) · \(row.config.size.capitalized)") {
                    if preparing { ProgressView().controlSize(.small) }
                    else {
                        if row.owners != nil {
                            BarButton(title: "Owners") {
                                model.error = nil
                                model.managingOwners = row
                            }.fixedSize().pointTarget("environment|owners|" + row.repo)
                        }
                        BarButton(title: "Edit") { model.open(row) }.fixedSize()
                        Menu {
                            Button("Refresh environment") { Task { await model.perform(.refresh(row), app) } }
                                .disabled(!s.runner || !s.repositories.contains(row.repo))
                            Button("Archive…", role: .destructive) { archive = row }
                        } label: { Image(systemName: "ellipsis") }
                        .menuStyle(.borderlessButton).fixedSize().accessibilityLabel("Environment actions")
                    }
                }
                if row.state == "Failed" {
                    SettingsRow(label: "Preparation failed", detail: "Check the runtime, lockfile, registry access and Prepare script, then refresh again.") { EmptyView() }
                }
            }
            if !archived.isEmpty {
                SettingsRow(label: "Archived (\(archived.count))") {
                    BarButton(title: history ? "Hide" : "Show") { history.toggle() }
                }
                if history {
                    ForEach(archived) { row in
                        SettingsRow(label: row.repo, detail: "Archived · \(row.config.runtime)") { EmptyView() }
                    }
                }
            }
            SettingsRow(label: model.loaded ? (active.isEmpty ? "No environments yet" : "Repositories") : "Loading environments…",
                        detail: hint, last: true) {
                if model.error != nil {
                    BarButton(title: "Reload") { Task { await model.perform(.load, app) } }
                } else if !s.available.isEmpty {
                    BarButton(title: "New environment") { model.open() }.fixedSize()
                        .pointTarget("environment|new|open")
                }
            }
        }
        .disabled(model.busy)
        .sheet(isPresented: $model.editing, onDismiss: { if model.loaded { model.close() } }) { CodingEditor(model: model) }
        .sheet(item: $model.managingOwners, onDismiss: { if model.loaded { model.error = nil } }) { row in
            EnvironmentOwners(model: model, row: row)
        }
        .confirmationDialog("Archive this environment?", isPresented: Binding(get: { archive != nil }, set: { if !$0 { archive = nil } }), presenting: archive) { row in
            Button("Archive \(row.repo)", role: .destructive) { Task { await model.perform(.archive(row), app) } }
        } message: { _ in Text("This removes the prepared snapshot and frees the repository for another environment.") }
        .task(id: app.sync.config) { await model.perform(.load, app) }
        .task(id: active.contains { $0.state == "Preparing" }) {
            while model.settings.environments.contains(where: { $0.state == "Preparing" }) {
                do { try await Task.sleep(for: .seconds(2)) } catch { break }
                if !model.editing { await model.perform(.load, app) }
            }
        }
    }

    private var hint: String? {
        if let error = model.error, !model.editing { return error }
        guard model.loaded else { return nil }
        let s = model.settings
        if s.repositories.isEmpty && app.workspace.me?.isAdmin != true {
            return "You need GitHub write access to create an environment. Ask an owner to add you to an existing one."
        }
        if s.repositories.isEmpty { return "Ask your server operator to enable a repository for coding." }
        if !s.runner { return "Preparation requires a coding runner on your server." }
        return s.available.isEmpty ? "All enabled repositories have an environment." : "Choose an enabled repository to get started."
    }
}

private struct EnvironmentOwners: View {
    @Environment(AppModel.self) private var app
    @Bindable var model: CodingEnvironmentModel
    let row: CodingEnvironment
    @State private var selected: Set<String>
    @State private var search = ""

    init(model: CodingEnvironmentModel, row: CodingEnvironment) {
        self.model = model
        self.row = row
        _selected = State(initialValue: Set(row.owners ?? []))
    }

    private var members: [User] {
        app.workspace.users.values.filter { person in
            person.kind == "person" && person.active && !person.isAgent && !person.isGuest
        }.sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }

    var body: some View {
        let people = members
        let eligible = selected.intersection(people.map(\.id))
        let results = people.filter { search.isEmpty || $0.name.localizedCaseInsensitiveContains(search)
            || $0.email?.localizedCaseInsensitiveContains(search) == true }
        VStack(alignment: .leading, spacing: 12) {
            Text("Environment owners").font(.inter(18, .semibold))
            Text(row.repo).font(.inter(13, .medium))
            Text("Owners can edit configuration, run preparation scripts with saved secrets, and change ownership. Members need GitHub write access. Workspace admins can always manage this environment.")
                .foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
            TextField("Find a member…", text: $search).textFieldStyle(.roundedBorder)
            ScrollView {
                LazyVStack(spacing: 2) {
                    if results.isEmpty {
                        Text("No matching members").foregroundStyle(Color.cText3).padding(20)
                    }
                    ForEach(results) { person in
                        let checked = selected.contains(person.id)
                        Button {
                            if checked { selected.remove(person.id) } else { selected.insert(person.id) }
                        } label: {
                            HStack(spacing: 9) {
                                Avatar(user: person, size: 22)
                                Text(person.name).lineLimit(1)
                                if person.id == app.workspace.meId { Text("You").foregroundStyle(Color.cText3) }
                                Spacer()
                                Image(systemName: checked ? "checkmark.square.fill" : "square")
                                    .foregroundStyle(checked ? Color.cAccent : Color.cText3)
                            }
                            .padding(.horizontal, 8).frame(height: 34).contentShape(Rectangle())
                            .background(checked ? Color.cAccent.opacity(0.08) : Color.clear, in: RoundedRectangle(cornerRadius: 6))
                        }
                        .buttonStyle(.plain).accessibilityValue(checked ? "Owner" : "Not selected")
                        .pointTarget("environment|owner|" + person.id)
                    }
                }
            }.frame(height: 205)
            if let error = model.error {
                Text(error).foregroundStyle(.red)
            } else if eligible.isEmpty {
                Text("Keep at least one owner.").foregroundStyle(Color.orange)
            } else if let me = app.workspace.me, !me.isAdmin && !eligible.contains(me.id) {
                Text("You’ll lose access to these settings when you save.").foregroundStyle(Color.orange)
            } else if selected != eligible {
                Text("Inactive owners will be removed when you save.").foregroundStyle(Color.cText2)
            }
            Divider()
            HStack {
                Text(eligible.count == 1 ? "1 owner" : "\(eligible.count) owners").foregroundStyle(Color.cText2)
                if model.busy { ProgressView().controlSize(.small) }
                Spacer()
                BarButton(title: "Cancel") { model.managingOwners = nil }.keyboardShortcut(.cancelAction)
                BarButton(title: "Save", prominent: true) {
                    Task { await model.perform(.owners(row, eligible), app) }
                }.disabled(eligible.isEmpty || eligible == Set(row.owners ?? []))
                    .pointTarget("environment|owners|save")
            }
        }.padding(22).font(.inter(13)).foregroundStyle(Color.cText)
        .disabled(model.busy).interactiveDismissDisabled(model.busy)
        #if os(macOS)
        .frame(width: 460)
        #endif
    }
}

private struct CodingEditor: View {
    @Environment(AppModel.self) private var app
    @Bindable var model: CodingEnvironmentModel
    let tabs = ["General", "Variables", "Files", "Preparation"]

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text(model.draft.id.isEmpty ? "New environment" : model.draft.repo)
                .font(.inter(18, .semibold)).foregroundStyle(Color.cText)
            Picker("Section", selection: $model.tab) {
                ForEach(tabs, id: \.self) { Text($0).tag($0) }
            }.pickerStyle(.segmented).labelsHidden()
            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    switch model.tab {
                    case "Variables": variables
                    case "Files": files
                    case "Preparation":
                        dependencies
                        VStack(alignment: .leading, spacing: 6) {
                            Toggle("Use repository skills in agent chat", isOn: Binding(
                                get: { model.draft.config.repositorySkills == true },
                                set: { model.draft.config.repositorySkills = $0 }
                            )).pointTarget("environment|skills|toggle")
                            note("After refresh, admins can choose a skill with /. Running it sends the skill, root AGENTS.md and custom guidance to your model.")
                        }
                        field("Prepare script", "Run from the repository root when you refresh. Only run trusted commands.", $model.draft.config.prepare)
                        field("Custom guidance", "Describe project conventions and test commands for coding work.", $model.draft.config.guidance)
                    default: general
                    }
                }.frame(maxWidth: .infinity, alignment: .leading).padding(2)
            }
            if let error = model.error { Text(error).foregroundStyle(.red).font(.inter(12)) }
            Divider()
            HStack {
                if model.busy { ProgressView().controlSize(.small) }
                Spacer()
                BarButton(title: "Cancel") { model.close() }.keyboardShortcut(.cancelAction)
                BarButton(title: "Save", prominent: true) { Task { await model.perform(.save(model.draft), app) } }
                    .pointTarget("environment|editor|save")
                    .disabled(model.importing || (model.automatic && (model.detection == nil || model.detectionProblem != nil)))
            }
        }
        .task(id: model.draft.repo) { await model.detect(app) }
        .padding(22).font(.inter(13)).disabled(model.busy).interactiveDismissDisabled(model.busy)
        #if os(macOS)
        .frame(width: 570, height: 520)
        #endif
    }

    @ViewBuilder private var general: some View {
        if model.draft.id.isEmpty { choice("Repository", $model.draft.repo, model.settings.available) }
        runtimeChoices
        dependencies
        choice("Sandbox size", $model.draft.config.size, model.settings.sizes,
               ["small": "Small · 1 CPU, 1 GB", "medium": "Medium · 2 CPUs, 2 GB", "large": "Large · 4 CPUs, 4 GB"])
        let agent = model.draft.config.agent
        let native = agent == "codex_cli"
        choice("Agent", $model.draft.config.agent, model.settings.agents(including: agent),
               ["auto": "Automatic", "codex": "OpenAI models", "claude": "Claude models", "codex_cli": "Codex CLI"])
            .onChange(of: agent) { _, next in
                if next == "codex_cli", model.settings.models(for: next)[model.draft.config.model] == nil {
                    model.draft.config.model = ""
                }
            }
        let models = model.settings.models(for: agent, fallback: Dictionary(AIGatewayModel.shared.settings.models.filter(\.enabled)
            .map { ($0.id, $0.label) }, uniquingKeysWith: { a, _ in a }))
        choice("Model", $model.draft.config.model, [""] + models.keys.sorted(),
               models.merging(["": native ? "Automatic · OpenAI" : "Workspace default"]) { _, label in label })
        if native {
            if model.settings.codexCLI != true {
                note("Codex CLI is unavailable on this server. Choose another agent or ask the operator to enable it.")
            } else if models.isEmpty {
                note("Enable an OpenAI model in AI settings to use Codex CLI.")
            } else {
                note("Codex CLI edits selected files in isolation. Tangent runs tests in this environment and charges model usage to your OpenAI connection.")
            }
        }
        Divider()
        Text("Supporting services").font(.inter(13, .medium))
        LazyVGrid(columns: [GridItem(.adaptive(minimum: 185), alignment: .leading)], alignment: .leading, spacing: 10) {
            ForEach(model.settings.services, id: \.self) { key in
                Toggle(CodingSettings.toolName(key), isOn: Binding(get: { model.draft.config.services.contains(key) }, set: { on in
                    model.draft.config.services.removeAll { $0 == key }
                    if on { model.draft.config.services.append(key) }
                }))
            }
        }
        note("With the workspace model set to Auto, small changes can use a faster model. Choose a specific model here to use it for every session.")
    }

    @ViewBuilder private var runtimeChoices: some View {
        let config = model.draft.config
        let options = model.settings.runtimes
        let names = Dictionary(options.map { ($0, CodingSettings.toolName($0)) }, uniquingKeysWith: { a, _ in a })
        choice("Runtime", $model.draft.config.runtime, config.availableRuntimes(options, replacing: config.runtime), names)
        if model.settings.multipleRuntimes == true {
            ForEach(config.extraRuntimes ?? [], id: \.self) { image in
                HStack {
                    Button {
                        model.draft.config.extraRuntimes?.removeAll { $0 == image }
                    } label: {
                        Image(systemName: "minus.circle").foregroundStyle(Color.cText3)
                    }.buttonStyle(.plain).accessibilityLabel("Remove \(image)")
                        .pointTarget("environment|remove|" + image)
                    choice("Additional runtime", Binding(get: { image }, set: { replacement in
                        guard let index = model.draft.config.extraRuntimes?.firstIndex(of: image) else { return }
                        model.draft.config.extraRuntimes?[index] = replacement
                    }), config.availableRuntimes(options, replacing: image), names)
                }
            }
            let remaining = config.availableRuntimes(options)
            if !remaining.isEmpty {
                HStack {
                    Menu {
                        ForEach(remaining, id: \.self) { image in
                            Button(CodingSettings.toolName(image)) { model.draft.config.addRuntime(image, available: options) }
                        }
                    } label: {
                        Label("Add runtime", systemImage: "plus")
                    }.menuStyle(.borderlessButton).fixedSize()
                    Spacer()
                }
            }
            if let detection = model.detection {
                ForEach(detection.suggestedExtras(for: config, available: options), id: \.self) { image in
                    HStack {
                        Text("Detected \(detection.plan(for: image)?.manifest ?? image)")
                            .lineLimit(1).foregroundStyle(Color.cText2)
                        Spacer()
                        BarButton(title: "Add \(CodingSettings.toolName(image))") {
                            model.draft.config.addRuntime(image, available: options)
                        }.fixedSize().pointTarget("environment|add|" + image)
                    }
                }
            }
        }
    }

    @ViewBuilder private var dependencies: some View {
        VStack(alignment: .leading, spacing: 6) {
            Toggle("Install dependencies automatically", isOn: $model.automatic)
                .pointTarget("environment|install|toggle")
            if !model.automatic {
                note("Use the Prepare script for custom installation steps.")
            } else if let problem = model.detectionProblem {
                Text(problem).font(.inter(12)).foregroundStyle(.orange).fixedSize(horizontal: false, vertical: true)
                if model.detectionError != nil {
                    Button("Try again") { Task { await model.detect(app) } }
                }
            } else if let detection = model.detection {
                let selected = model.draft.config.selectedRuntimes
                let plans = selected.compactMap { detection.plan(for: $0) }
                ForEach(selected, id: \.self) { image in
                    if let plan = detection.plan(for: image) {
                        if let version = plan.version, let source = plan.source, !version.isEmpty {
                            note("\(plan.manifest) · \(source) requires \(version)")
                        } else if !plan.command.isEmpty {
                            note(plan.manifest)
                        }
                        if !plan.command.isEmpty {
                            Text(plan.command).font(.system(size: 12, design: .monospaced)).foregroundStyle(Color.cText2)
                                .textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
                        }
                    }
                }
                if plans.allSatisfy({ $0.command.isEmpty }) {
                    note("No package manifest detected for these runtimes. Refresh will run only your Prepare script.")
                }
            } else {
                HStack { ProgressView().controlSize(.small); note("Checking the repository…") }
            }
        }
    }

    private func choice(_ title: String, _ value: Binding<String>, _ options: [String], _ labels: [String: String] = [:]) -> some View {
        HStack {
            Text(title)
            Spacer()
            Picker(title, selection: value) {
                ForEach(options, id: \.self) { option in Text(labels[option] ?? option).tag(option) }
            }.labelsHidden().pickerStyle(.menu).frame(maxWidth: 286)
        }
    }

    @ViewBuilder private var variables: some View {
        note("Secret values are provided only during preparation. Trusted scripts can still copy them into files. Leave a saved secret blank to keep it.")
        if model.importing {
            field("Import from .env", "Paste one NAME=value per line. Review values and mark secrets before saving.", $model.paste)
            HStack {
                BarButton(title: "Discard paste") { model.paste = ""; model.importing = false; model.error = nil }
                BarButton(title: "Review variables", prominent: true) { model.review() }
            }
        } else {
            ForEach(Array(model.draft.config.variables.indices), id: \.self) { i in
                VariableLine(variable: $model.draft.config.variables[i]) { model.draft.config.variables.remove(at: i) }
            }
            HStack {
                BarButton(title: "Add variable") { model.draft.config.variables.append(.init()) }
                BarButton(title: "Import from .env") { model.importing = true }
            }
        }
    }

    @ViewBuilder private var files: some View {
        note("Paths start in the sandbox home directory. File contents are visible during coding work.")
        ForEach(Array(model.draft.config.files.indices), id: \.self) { i in
            VStack {
                HStack {
                    TextField(".npmrc", text: $model.draft.config.files[i].path).textFieldStyle(.roundedBorder)
                    Button("Remove") { model.draft.config.files.remove(at: i) }
                }
                editor($model.draft.config.files[i].contents)
            }
        }
        BarButton(title: "Add file") { model.draft.config.files.append(.init()) }
    }

    private func note(_ text: String) -> some View {
        Text(text).font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
    }

    private func editor(_ value: Binding<String>) -> some View {
        TextEditor(text: value).font(.system(size: 12, design: .monospaced)).padding(5).frame(height: 104)
            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder))
    }

    @ViewBuilder private func field(_ title: String, _ help: String, _ value: Binding<String>) -> some View {
        Text(title).font(.inter(13, .medium))
        note(help)
        editor(value)
    }
}

private struct VariableLine: View {
    @Binding var variable: CodingVariable
    let remove: () -> Void
    var body: some View {
        let text = Binding(get: { variable.value ?? "" }, set: { variable.value = variable.secret && $0.isEmpty ? nil : $0 })
        HStack {
            TextField("Name", text: $variable.name)
            if variable.secret { SecureField(variable.value == nil ? "Keep saved value" : "Value", text: text) }
            else { TextField("Value", text: text) }
            Toggle("Secret", isOn: $variable.secret).fixedSize()
            Button(action: remove) { Image(systemName: "minus.circle") }.buttonStyle(.plain).accessibilityLabel("Remove variable")
        }.textFieldStyle(.roundedBorder)
    }
}

@MainActor @Observable
final class CodingAccessModel {
    static let shared = CodingAccessModel()
    var access: CodingAccess?
    var draft: CodingAccess.Organization?
    var error: String?
    var busy = false
    private var server: ServerConfig?

    func load(_ app: AppModel, save: Bool = false) async {
        let current = app.sync.config
        if server != current {
            error = nil
            draft = nil
            access = nil
            busy = false
            server = current
            if save { return }
        }
        guard !busy, let current else { return }
        var body: Data?
        if save {
            guard let access, let draft, draft.canSave else { return }
            body = draft.requestBody(revision: access.revision)
        }
        busy = true
        error = nil
        defer { if server == current { busy = false } }
        do {
            let result = try await CodingAccess.request(current, edit: body)
            guard server == current, current == app.sync.config else { return }
            access = result
            draft = nil
        } catch {
            guard server == current, current == app.sync.config, !Task.isCancelled else { return }
            self.error = (error as? Membership.Failure)?.message ?? "Couldn’t load coding access. Try again."
        }
    }

    func select(_ organization: CodingAccess.Organization, _ mode: CodingAccess.Mode) {
        guard !busy else { return }
        error = nil
        var edit = organization
        edit.mode = mode
        if let access { edit.teams.formIntersection(access.teams.map(\.id)) }
        draft = edit
    }

    func toggle(_ id: String) {
        guard var draft, !busy else { return }
        if !draft.teams.insert(id).inserted { draft.teams.remove(id) }
        self.draft = draft
    }
}

struct CodingAccessSection: View {
    @Environment(AppModel.self) private var app
    @State private var model = CodingAccessModel.shared

    var body: some View {
        SettingsSection(title: "Cloud coding", detail: "A GitHub organization owner can enable coding for the workspace or selected teams. Each person needs a connected GitHub account with write access.") {
            if let access = model.access {
                if access.organizations.isEmpty {
                    SettingsRow(label: "No repositories with code access", detail: "Connect the GitHub App and grant code access to a repository.") {
                        BarButton(title: "Connectors") { app.go(.settings(.integrations)) }
                    }
                } else {
                    ForEach(access.organizations) { organization in
                        organizationRow(organization, access)
                    }
                }
            }
            if let draft = model.draft, let access = model.access {
                if draft.mode == .teams {
                    VStack(alignment: .leading, spacing: 10) {
                        Text("Select teams for \(draft.name)").font(.inter(13, .medium))
                        if access.teams.isEmpty { Text("No teams available.").foregroundStyle(Color.cText3) }
                        ForEach(access.teams.sorted { $0.name < $1.name }) { team in
                            Toggle("\(team.name) · \(team.key)", isOn: Binding(get: { draft.teams.contains(team.id) },
                                                                         set: { _ in model.toggle(team.id) }))
                                .pointTarget("environment|team|\(team.key)")
                        }
                    }.frame(maxWidth: .infinity, alignment: .leading).padding(14)
                }
                SettingsRow(label: draft.mode == .disabled ? "Disable coding for \(draft.name)?" : "Apply to \(draft.name)",
                            detail: draft.mode == .disabled ? "New coding sessions will be blocked." :
                                draft.mode == .teams ? "Only members of selected teams can work on their team’s issues." : "All members with repository access can use coding.") {
                    BarButton(title: "Cancel") { model.draft = nil; model.error = nil }
                    BarButton(title: "Save", prominent: true) { Task { await model.load(app, save: true) } }
                        .disabled(!draft.canSave || (draft.mode != .disabled && access.login == nil))
                }
            }
            SettingsRow(label: model.busy ? "Checking access…" : model.error ?? model.access?.login.map { "Connected as @\($0)" } ?? "GitHub account not connected",
                        detail: !model.busy && model.access?.login == nil && model.error == nil ? "Connect your personal account to confirm ownership." : nil, last: true) {
                if model.busy { ProgressView().controlSize(.small) }
                else {
                    if model.access != nil && model.access?.login == nil {
                        BarButton(title: "Connect GitHub") { app.go(.settings(.integrations)) }
                    }
                    BarButton(title: "Reload") { Task { await model.load(app) } }
                }
            }
        }
        .disabled(model.busy)
        .task(id: app.sync.config) { await model.load(app) }
    }

    private func organizationRow(_ organization: CodingAccess.Organization, _ access: CodingAccess) -> some View {
        let current = model.draft?.id == organization.id ? model.draft ?? organization : organization
        let teams = access.teams.filter { current.teams.contains($0.id) }.map(\.name).sorted()
        return SettingsRow(label: organization.name,
                           detail: !organization.connected ? "Installation changed. Disable coding and reconnect GitHub." :
                            current.mode == .teams ? (teams.isEmpty ? "No teams selected" : teams.joined(separator: ", ")) : nil) {
            Menu {
                ForEach(CodingAccess.Mode.allCases, id: \.rawValue) { mode in
                    Button { model.select(organization, mode) } label: {
                        if current.mode == mode { Label(mode.label, systemImage: "checkmark") }
                        else { Text(mode.label) }
                    }
                    .disabled(mode != .disabled && (!organization.connected || access.login == nil))
                }
            } label: { Chip { Text(current.mode.label); Image(systemName: "chevron.down").font(.system(size: 10)) } }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        }
    }
}
