import SwiftUI
import TangentKit
import UniformTypeIdentifiers

/// Settings › Import's state (admins), on `AppModel` so automation can drive it: the list of
/// earlier imports and, while one is being set up, the guided steps (`ImportPlan`).
@MainActor @Observable
final class ImportsModel {
    var imports: [ImportReview] = []
    var undoDays = 7
    var plan: ImportPlan?
    var busy = false
    var error: String?

    func reset() { imports = []; plan = nil; busy = false; error = nil }

    func load(_ app: AppModel) async {
        guard let config = app.sync.config, app.workspace.me?.isAdmin == true else { return }
        do {
            let l = try await ImportsAPI.list(config)
            imports = l.imports; undoDays = l.undoDays
        } catch {
            self.error = (error as? Membership.Failure)?.message ?? "Couldn't load imports."
        }
    }

    func start(_ source: ImportSource) { plan = ImportPlan(source: source); error = nil }
    func cancel() { plan = nil; error = nil }

    /// Issues already in a team: keeping source numbers needs none.
    func teamIsEmpty(_ app: AppModel, _ team: String?) -> Bool {
        guard let team else { return true }
        return !app.workspace.issues.values.contains { $0.teamId == team }
    }

    /// Team discovery never creates a review or downloads issue content.
    @discardableResult
    func loadLinearTeams(_ app: AppModel) async -> Bool {
        guard !busy, let plan, plan.source == .linear, let config = app.sync.config else { return false }
        let key = (plan.values["token"] ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        guard !key.isEmpty else { error = "Enter the API key."; return false }
        busy = true
        error = nil
        defer { busy = false }
        do {
            let teams = try await ImportsAPI.linearTeams(config, key: key, base: plan.values["base_url"])
            guard self.plan?.sessionId == plan.sessionId, self.plan?.values == plan.values else { return false }
            self.plan?.values.removeValue(forKey: "team_search")
            self.plan?.loadedLinearTeams(teams)
            return true
        } catch {
            guard self.plan?.sessionId == plan.sessionId else { return false }
            self.error = (error as? Membership.Failure)?.message ?? "Couldn’t load Linear teams. Check the API key and try again."
            return false
        }
    }

    /// Connect: the server fetches everything from the source.
    @discardableResult
    func connect(_ app: AppModel) async -> Bool {
        guard var plan, let config = app.sync.config else { return false }
        let body: [String: JSON]
        if plan.needsTeamList { return await loadLinearTeams(app) }
        switch plan.connectionBody() {
        case .success(let b): body = b
        case .failure(let p): error = p.message; return false
        }
        busy = true; error = nil
        defer { busy = false }
        do {
            let r = try await ImportsAPI.connect(config, body: body)
            guard self.plan?.sessionId == plan.sessionId else { return false }
            plan.values.removeValue(forKey: "issue_search")
            plan.received(r)
            plan.suggestLinearDestinations(usedKeys: Set(app.workspace.teams.values.map { $0.key.uppercased() }))
            plan.step = .team
            self.plan = plan
            return true
        } catch {
            guard self.plan?.sessionId == plan.sessionId else { return false }
            self.error = (error as? Membership.Failure)?.message ?? "Couldn't reach \(plan.source.title)."
            return false
        }
    }

    /// Go on from the current step: connect first, mark what an earlier import into an existing
    /// team brought in, run on confirm.
    @discardableResult
    func next(_ app: AppModel) async -> Bool {
        guard !busy, var plan else { return false }
        if plan.step == .connect { return await connect(app) }
        let keys = Set(app.workspace.teams.values.map { $0.key.uppercased() })
        if let b = plan.blocker(teamKeys: keys) { error = b; return false }
        error = nil
        switch plan.step {
        case .team:
            let more = plan.existingDestinations
            if plan.teamId != nil || !more.isEmpty, let id = plan.review?.id, let config = app.sync.config {
                busy = true
                defer { busy = false }
                if let r = try? await ImportsAPI.review(config, id: id, teamId: plan.teamId, more: more) { plan.received(r) }
            }
            if !plan.canKeepNumbers(emptyTeam: teamIsEmpty(app, plan.teamId)) { plan.keepNumbers = false }
            plan.next()
        case .confirm:
            self.plan = plan
            return await run(app)
        default:
            plan.next()
        }
        self.plan = plan
        return true
    }

    func back() { plan?.back(); error = nil }

    @discardableResult
    func run(_ app: AppModel) async -> Bool {
        guard var plan, let id = plan.review?.id, let config = app.sync.config else { return false }
        busy = true; error = nil
        defer { busy = false }
        do {
            let r = try await ImportsAPI.run(config, id: id, body: plan.runBody())
            plan.review = r
            plan.step = .done
            self.plan = plan
            await load(app)
            return true
        } catch {
            self.error = (error as? Membership.Failure)?.message ?? "The import stopped."
            return false
        }
    }

    @discardableResult
    func undo(_ id: String, _ app: AppModel) async -> Bool {
        guard let config = app.sync.config else { return false }
        busy = true; error = nil
        defer { busy = false }
        do {
            let r = try await ImportsAPI.undo(config, id: id)
            if plan?.review?.id == id { plan?.review = r }
            await load(app)
            return true
        } catch {
            self.error = (error as? Membership.Failure)?.message ?? "Couldn't undo the import."
            return false
        }
    }
}

/// A source's mark: its initials on a tinted tile (Tangent's own, no vendor logos).
private struct SourceMark: View {
    let source: ImportSource
    var size: CGFloat = 28

    private var initials: String {
        switch source {
        case .jira: "J"
        case .jiraCSV: "JC"
        case .github: "GH"
        case .asana: "As"
        case .shortcut: "Sc"
        case .linear: "Li"
        case .csv: "CSV"
        }
    }

    private var tint: Color {
        switch source {
        case .jira, .jiraCSV: Color(hexString: "#4C7FD8")
        case .github: Color(hexString: "#57606A")
        case .asana: Color(hexString: "#D9667A")
        case .shortcut: Color(hexString: "#7A5BC9")
        case .linear: Color(hexString: "#8A8F98")
        case .csv: Color(hexString: "#3E9E72")
        }
    }

    var body: some View {
        Text(initials).font(.inter(size * (initials.count > 2 ? 0.3 : 0.38), .semibold)).foregroundStyle(tint)
            .frame(width: size, height: size)
            .background(tint.opacity(0.14), in: RoundedRectangle(cornerRadius: size * 0.26))
    }
}

/// Settings › Import: start an import from another tool, follow it step by step, and see or
/// undo earlier ones.
struct ImportSettings: View {
    @Environment(AppModel.self) private var app
    @Environment(\.openURL) private var openURL

    var body: some View {
        let model = app.imports
        VStack(alignment: .leading, spacing: 0) {
            if app.workspace.me?.isAdmin != true {
                Text("Import").font(.inter(22, .semibold)).foregroundStyle(Color.cText).padding(.bottom, 6)
                Text("Only workspace admins can import.").font(.inter(13)).foregroundStyle(Color.cText2)
            } else if model.plan != nil {
                ImportWizard()
            } else {
                Text("Data").font(.inter(22, .semibold)).foregroundStyle(Color.cText).padding(.bottom, 6)
                Text("Bring issues in from another tool, or download a copy. Nobody is notified about imported issues, and an import can be undone for \(model.undoDays) days.")
                    .font(.inter(12.5)).foregroundStyle(Color.cText3).padding(.bottom, 24).fixedSize(horizontal: false, vertical: true)
                if let e = model.error { Text(e).font(.inter(12.5)).foregroundStyle(Color(hexString: "#E5484D")).padding(.bottom, 12) }
                if model.imports.contains(where: { $0.status != "review" }) { recent(model) }
                SettingsSection(title: "Import from") {
                    ForEach(Array(ImportSource.allCases.enumerated()), id: \.element) { i, s in
                        SettingsRow(label: s.title, detail: s.summary, last: i == ImportSource.allCases.count - 1) {
                            BarButton(title: "Start") { model.start(s) }.fixedSize()
                        }
                    }
                }
                if MemberRules.exportsWorkspace(app.workspace.me) { WorkspaceExportSection() }  // ExportViews.swift; owners (MEM-07)
                if app.workspace.me?.isAdmin == true { AnalyticsFeedSection() }  // AnalyticsFeedViews.swift (INS-18); owners change it (MEM-07)
                SettingsSection(title: "CSV template", detail: "For any other tool: one row per issue with Title, Description, Status, Priority, Assignee, Labels, Estimate, Due Date, Created and Completed. Import it here, or on the server with tangent-server import-csv FILE --team KEY.") {
                    SettingsRow(label: "tangent-import-template.csv", last: true) {
                        BarButton(title: "Download", glyph: "download") { downloadTemplate() }.fixedSize()
                    }
                }
            }
        }
        .task { await model.load(app) }
    }

    private func downloadTemplate() {
        guard let base = app.sync.config?.url, let url = URL(string: "/api/imports/template.csv", relativeTo: base) else { return }
        openURL(url)
    }

    @ViewBuilder private func recent(_ model: ImportsModel) -> some View {
        SettingsSection(title: "Recent imports", detail: "Undo removes everything an import brought in: issues with their comments and files, and the labels, projects, cycles, pages, templates and views it created.") {
            let done = model.imports.filter { $0.status != "review" }
            ForEach(Array(done.enumerated()), id: \.element.id) { i, r in
                ImportRow(review: r, last: i == done.count - 1)
            }
        }
    }
}

private struct ImportRow: View {
    @Environment(AppModel.self) private var app
    let review: ImportReview
    let last: Bool

    var body: some View {
        HStack(spacing: 12) {
            SourceMark(source: ImportSource(rawValue: review.source) ?? .csv, size: 26)
            VStack(alignment: .leading, spacing: 2) {
                Text("\(review.sourceName) into \(review.destinationLabel)").font(.inter(13, .medium)).foregroundStyle(Color.cText)
                Text(detail).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
            }
            Spacer(minLength: 8)
            if review.status == "undone" {
                Text("Undone").font(.inter(12, .medium)).foregroundStyle(Color.cText3)
            } else if review.canUndo {
                BarButton(title: "Undo", glyph: "rotate-ccw") { Task { await app.imports.undo(review.id, app) } }.fixedSize()
            }
        }
        .padding(.horizontal, 14).padding(.vertical, 10)
        .overlay(alignment: .bottom) { if !last { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline).padding(.leading, 52) } }
    }

    private var detail: String {
        var parts = review.resultParts  // "1 issue" (TangentKit)
        if let d = Dates.parse(review.createdAt) { parts.append(DateText.short(d)) }
        if review.canUndo, let u = review.undoUntil.flatMap(Dates.parse) { parts.append("undo until \(DateText.short(u))") }
        return parts.joined(separator: ", ")
    }
}

// MARK: The guided steps

struct ImportWizard: View {
    @Environment(AppModel.self) private var app
    @State private var picking = false

    var body: some View {
        let model = app.imports
        if let plan = model.plan {
            VStack(alignment: .leading, spacing: 0) {
                HStack(spacing: 12) {
                    SourceMark(source: plan.source, size: 32)
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Import from \(plan.source.title)").font(.inter(20, .semibold)).foregroundStyle(Color.cText)
                        Text(plan.source.summary).font(.inter(12.5)).foregroundStyle(Color.cText3)
                    }
                    Spacer()
                    if plan.step != .done { BarButton(title: "Cancel") { model.cancel() }.fixedSize().disabled(model.busy && plan.step != .connect) }
                }
                .padding(.bottom, 20)
                steps(plan.step).padding(.bottom, 22)
                Group {
                    switch plan.step {
                    case .connect: connect(plan)
                    case .team: team(plan)
                    case .review: reviewStep(plan)
                    case .issues: issues(plan)
                    case .people: people(plan)
                    case .confirm: confirm(plan)
                    case .done: done(plan)
                    }
                }
                .disabled(model.busy)
                if let e = model.error {
                    Text(e).font(.inter(12.5)).foregroundStyle(Color(hexString: "#E5484D")).padding(.top, 12).fixedSize(horizontal: false, vertical: true)
                }
                if plan.step != .done {
                    HStack {
                        if plan.step > .connect { BarButton(title: "Back") { model.back() }.fixedSize().disabled(model.busy) }
                        Spacer()
                        if model.busy { ProgressView().controlSize(.small).padding(.trailing, 8) }
                        BarButton(title: plan.step == .connect && plan.needsTeamList ? "Load teams" : continueTitle(plan.step), prominent: true) { Task { await model.next(app) } }.fixedSize().disabled(model.busy || (plan.step == .connect && plan.linearTeams?.isEmpty == true))
                            .pointTarget("automation|import|next")
                    }
                    .padding(.top, 20)
                }
            }
            .fileImporter(isPresented: $picking, allowedContentTypes: plan.source == .linear ? [.json] : [.commaSeparatedText, .plainText]) { result in
                guard case .success(let url) = result else { return }
                let ok = url.startAccessingSecurityScopedResource()
                defer { if ok { url.stopAccessingSecurityScopedResource() } }
                guard let text = try? String(contentsOf: url, encoding: .utf8) else {
                    model.error = "Couldn’t read that file. Choose a UTF-8 text file."
                    return
                }
                model.error = nil
                model.plan?.file = text
                model.plan?.filename = url.lastPathComponent
            }
        }
    }

    private func continueTitle(_ s: ImportPlan.Step) -> String {
        switch s {
        case .connect: "Connect"
        case .confirm: "Start import"
        default: "Continue"
        }
    }

    /// The steps in order, the current one marked.
    private func steps(_ current: ImportPlan.Step) -> some View {
        HStack(spacing: 6) {
            ForEach(ImportPlan.Step.allCases.filter { $0 != .done }, id: \.self) { s in
                HStack(spacing: 6) {
                    ZStack {
                        Circle().fill(s < current || current == .done ? Color.cAccent : (s == current ? Color.cAccent.opacity(0.16) : Color.cPanel))
                        if s < current || current == .done {
                            Glyph(name: "check", size: 11).foregroundStyle(.white)
                        } else {
                            Text("\(s.rawValue + 1)").font(.inter(11, .semibold)).foregroundStyle(s == current ? Color.cAccent : Color.cText3)
                        }
                    }
                    .frame(width: 20, height: 20)
                    Text(s.title).font(.inter(12.5, s == current ? .semibold : .medium)).foregroundStyle(s == current ? Color.cText : Color.cText3)
                }
                if s != .confirm { Rectangle().fill(Color.cSeparator).frame(width: 16, height: 1) }
            }
        }
    }

    private func binding(_ key: String) -> Binding<String> {
        Binding(get: { app.imports.plan?.values[key] ?? "" }, set: { app.imports.plan?.values[key] = $0 })
    }

    private func field(_ f: ImportSource.Field) -> some View {
        VStack(alignment: .leading, spacing: 5) {
            Text(f.optional ? "\(f.label) (optional)" : f.label).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
            Group {
                // Placeholders in the faint ink, so an empty field doesn't look filled in.
                if f.secret { SecureField("", text: binding(f.key), prompt: Text(f.placeholder).foregroundStyle(Color.cText3)) } else { TextField("", text: binding(f.key), prompt: Text(f.placeholder).foregroundStyle(Color.cText3)) }
            }
            .textFieldStyle(.plain).font(.inter(13)).foregroundStyle(Color.cText)
            .padding(.horizontal, 9).frame(height: 30)
            .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
        }
    }

    @ViewBuilder private func connect(_ plan: ImportPlan) -> some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(connectHelp(plan.source)).font(.inter(12.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
            if plan.source == .github { githubRepos(plan) }
            ForEach(plan.source.fields) { f in
                if f.key == "team", let teams = plan.linearTeams {
                    linearPicker(plan, teams)
                } else {
                    field(f)
                }
            }
            if plan.source == .linear {
                VStack(alignment: .leading, spacing: 5) {
                    Toggle("Include private issue views", isOn: Binding(
                        get: { app.imports.plan?.values["private_views"] == "on" },
                        set: { app.imports.plan?.values["private_views"] = $0 ? "on" : nil }
                    ))
                    .importCheckbox().font(.inter(12.5, .medium)).fixedSize().pointTarget("automation|import|private")
                    Toggle("Include private team project views", isOn: Binding(
                        get: { app.imports.plan?.values["private_team_project_views"] == "on" },
                        set: { app.imports.plan?.values["private_team_project_views"] = $0 ? "on" : nil }
                    ))
                    .importCheckbox().font(.inter(12.5, .medium)).fixedSize()
                    .pointTarget("automation|import|private-team-projects")
                    Toggle("Include private team tabs", isOn: Binding(
                        get: { app.imports.plan?.values["private_team_tabs"] == "on" },
                        set: { app.imports.plan?.values["private_team_tabs"] = $0 ? "on" : nil }
                    ))
                    .importCheckbox().font(.inter(12.5, .medium)).fixedSize()
                    .pointTarget("automation|import|private-team-tabs")
                    Toggle("Include private workspace project views", isOn: Binding(
                        get: { plan.includesAllLinearTeams && app.imports.plan?.values["private_project_views"] == "on" },
                        set: { app.imports.plan?.values["private_project_views"] = $0 ? "on" : nil }
                    ))
                    .importCheckbox().font(.inter(12.5, .medium)).fixedSize().disabled(!plan.includesAllLinearTeams)
                    .pointTarget("automation|import|private-projects")
                    Toggle("Include private initiative views", isOn: Binding(
                        get: { plan.includesAllLinearTeams && app.imports.plan?.values["private_initiative_views"] == "on" },
                        set: { app.imports.plan?.values["private_initiative_views"] = $0 ? "on" : nil }
                    ))
                    .importCheckbox().font(.inter(12.5, .medium)).fixedSize().disabled(!plan.includesAllLinearTeams)
                    .pointTarget("automation|import|private-initiatives")
                    if !plan.includesAllLinearTeams {
                        Text("Select all teams to include private workspace project and initiative views.")
                            .font(.inter(12.5)).foregroundStyle(Color.cText3)
                    }
                    Text("Only the original owner can see each view. Their email must match in both workspaces. Invited owners receive views when they join.")
                        .font(.inter(12.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                }
                VStack(alignment: .leading, spacing: 5) {
                    Toggle("Review shared tabs", isOn: Binding(
                        get: { app.imports.plan?.values["shared_tabs"] == "on" },
                        set: { app.imports.plan?.values["shared_tabs"] = $0 ? "on" : nil }
                    ))
                    .importCheckbox().font(.inter(12.5, .medium)).fixedSize().pointTarget("automation|import|shared-tabs")
                    Text("Choose where to share each tab during review. Select all teams for workspace and initiative tabs and tabs on individual projects.")
                        .font(.inter(12.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                }
                VStack(alignment: .leading, spacing: 6) {
                    Text("Saved document revisions (optional)").font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                    Text("Linear provides the current text. To include earlier versions, attach a JSON file with each revision ID and its saved text.")
                        .font(.inter(12.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                    HStack(spacing: 10) {
                        BarButton(title: plan.filename == nil ? "Choose JSON…" : "Replace…", glyph: "file-text") { picking = true }.fixedSize()
                        if let name = plan.filename {
                            Text(name).font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(1).truncationMode(.middle)
                            BarButton(title: "Remove") {
                                app.imports.plan?.file = nil
                                app.imports.plan?.filename = nil
                                app.imports.error = nil
                            }.fixedSize().pointTarget("automation|revisions|remove")
                        }
                    }
                }
            }
            if plan.source.needsFile {
                HStack(spacing: 10) {
                    BarButton(title: plan.filename == nil ? "Choose file…" : "Choose another file…", glyph: "file-text") { picking = true }.fixedSize()
                    if let n = plan.filename {
                        Text("\(n), \(rows(plan.file)) rows").font(.inter(12.5)).foregroundStyle(Color.cText2)
                    }
                }
            }
        }
        .padding(16)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
        .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
    }

    private func linearPicker(_ plan: ImportPlan, _ teams: [ImportPlan.LinearTeam]) -> some View {
        let selected = plan.selectedTeams.count
        let all = selected == teams.count && !teams.isEmpty
        let search = (plan.values["team_search"] ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        let matches = teams.filter { search.isEmpty || $0.name.localizedCaseInsensitiveContains(search) || $0.key.localizedCaseInsensitiveContains(search) }
        return VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 10) {
                Text("Teams").font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                Text("\(selected) of \(teams.count) selected").foregroundStyle(Color.cText3)
                Spacer()
                if !teams.isEmpty {
                    Button(all ? "Deselect all" : search.isEmpty ? "Select all" : "Select all \(teams.count) teams") {
                        app.imports.plan?.selectAllTeams(!all)
                        app.imports.error = nil
                    }.pointTarget("automation|import|all-teams")
                }
                Button("Reload") { Task { await app.imports.loadLinearTeams(app) } }
                    .pointTarget("automation|import|reload-teams")
                Button("Enter keys") { app.imports.plan?.clearLinearTeams(); app.imports.error = nil }
            }
            .font(.inter(12)).buttonStyle(.plain).foregroundStyle(Color.cAccent)
            if teams.isEmpty {
                Text("No teams available. Check that the API key has access to a team, then reload.")
                    .font(.inter(12.5)).foregroundStyle(Color.cText3).padding(.vertical, 10)
            } else {
                VStack(spacing: 0) {
                    HStack(spacing: 7) {
                        Image(systemName: "magnifyingglass").font(.system(size: 12)).foregroundStyle(Color.cText3)
                        TextField("Find a team by name or key", text: binding("team_search"))
                            .textFieldStyle(.plain).font(.inter(13))
                        if !search.isEmpty {
                            Button { app.imports.plan?.values.removeValue(forKey: "team_search") } label: {
                                Image(systemName: "xmark.circle.fill").foregroundStyle(Color.cText3)
                            }.buttonStyle(.plain).accessibilityLabel("Clear team search")
                        }
                    }.padding(.horizontal, 10).frame(height: 32)
                    Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline)
                    if matches.isEmpty {
                        Text("No teams match your search").font(.inter(12.5)).foregroundStyle(Color.cText3).frame(height: 54)
                    } else {
                        ScrollView {
                            LazyVStack(spacing: 0) {
                                ForEach(matches) { team in
                                    Toggle(isOn: Binding(
                                        get: { app.imports.plan?.selectedTeams.contains(team.id) == true },
                                        set: { app.imports.plan?.selectTeam(team.id, selected: $0); app.imports.error = nil }
                                    )) {
                                        HStack {
                                            Text(team.name).font(.inter(13)).foregroundStyle(Color.cText).lineLimit(1)
                                            if let label = team.accessLabel {
                                                PrivateTeamMark()
                                                Text(label).font(.inter(12)).foregroundStyle(Color.cText3)
                                            }
                                            Spacer()
                                            Text(team.key).font(.inter(12, .medium)).foregroundStyle(Color.cText3)
                                        }.contentShape(Rectangle())
                                    }
                                    .importCheckbox().frame(height: 32).padding(.horizontal, 10)
                                    .pointTarget("automation|import|team-\(team.key)")
                                }
                            }
                        }.frame(height: CGFloat(min(matches.count, 6)) * 32)
                    }
                }
                .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                Text(all ? "Includes standalone workspace issue views." : "Select all teams to include workspace issue views.")
                    .font(.inter(12)).foregroundStyle(Color.cText3)
            }
        }
    }

    /// The repositories the installed GitHub App covers, to pick from.
    @ViewBuilder private func githubRepos(_ plan: ImportPlan) -> some View {
        let installs = app.workspace.githubInstallations.values.filter { !$0.suspended }.sorted { $0.accountLogin < $1.accountLogin }
        if installs.isEmpty {
            Text("The GitHub App is not installed on any organisation yet: install it from Settings › Advanced › Other services, or enter repositories and a personal token below.")
                .font(.inter(12.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
        } else {
            VStack(alignment: .leading, spacing: 6) {
                ForEach(installs) { inst in
                    Text(inst.accountLogin).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                    ForEach(inst.repositories, id: \.self) { repo in
                        let on = plan.repos.contains { $0.lowercased() == repo.lowercased() }
                        Button { app.imports.plan?.toggleRepo(repo) } label: {
                            HStack(spacing: 8) {
                                Image(systemName: on ? "checkmark.square.fill" : "square").font(.system(size: 13)).foregroundStyle(on ? Color.cAccent : Color.cText3)
                                Glyph(name: "git-branch", size: 13).foregroundStyle(Color.cText3)
                                Text(repo).font(.inter(13)).foregroundStyle(Color.cText)
                            }
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                    }
                }
            }
        }
    }

    private func rows(_ text: String?) -> Int { max(0, (text ?? "").split(whereSeparator: \.isNewline).count - 1) }

    private func connectHelp(_ s: ImportSource) -> String {
        switch s {
        case .jira: "Tangent reads one Jira project with your API token. The token is used for this import only and is not stored. A JQL filter narrows what comes over."
        case .jiraCSV: "In Jira, run a search for the issues you want and export it as CSV with all fields. The copy is static: nothing syncs back, and each issue links to its Jira original."
        case .github: "Tangent reads the repositories through the GitHub App installed on your organisation. List them as owner/name."
        case .asana: "Tangent reads the projects of one Asana workspace with your personal access token, used for this import only."
        case .shortcut: "Tangent reads every story in your Shortcut workspace with an API token, used for this import only."
        case .linear: "Enter a source API key and load teams to choose from a list. You can also enter team keys separated by commas or type “all”."
        case .csv: "Fill in Tangent's template, one row per issue, then choose the file."
        }
    }

    @ViewBuilder private func team(_ plan: ImportPlan) -> some View {
        let ws = app.workspace
        let teams = ws.allTeamsSorted.filter { team in
            guard team.deletedAt == nil, team.retiredAt == nil else { return false }
            if plan.source != .linear { return true }
            return team.isPrivate ? TeamRules.isMember(ws, team: team.id) : !plan.requiresPrivateTeam
        }
        VStack(alignment: .leading, spacing: 0) {
            if let review = plan.review, !review.moreTeams.isEmpty {
                sourceTeamHeading(review.suggestedTeam.name, review.suggestedTeam.key)
            }
            choiceRow(selected: plan.teamId == nil, title: "A new team", detail: "You can change the suggested name and key.") { app.imports.plan?.teamId = nil }
            if plan.teamId == nil {
                workflowDetails(plan, source: plan.review?.suggestedTeam.key)
                destinationFields(
                    name: Binding(get: { app.imports.plan?.newTeamName ?? "" }, set: { app.imports.plan?.newTeamName = $0 }),
                    key: Binding(get: { app.imports.plan?.newTeamKey ?? "" }, set: { app.imports.plan?.newTeamKey = $0.uppercased() })
                )
            }
            Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline)
            if plan.requiresPrivateTeam && teams.isEmpty {
                Label("You don’t belong to a private team yet. This import will create one.", systemImage: "lock.fill")
                    .font(.inter(12)).foregroundStyle(Color.cText2).padding(14)
            } else {
                choiceRow(selected: plan.teamId != nil, title: plan.requiresPrivateTeam ? "An existing private team" : "An existing team",
                          detail: plan.requiresPrivateTeam ? "Current members will see this work. Nobody will be added." : "Issues brought in by an earlier import from the same place are skipped.") {
                    if app.imports.plan?.teamId == nil { app.imports.plan?.teamId = teams.first?.id }
                }
            }
            if plan.teamId != nil {
                if plan.review?.workflows.isEmpty == false {
                    Text("This team keeps its statuses and default. Issues with no matching status use the closest category.")
                        .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .leading).padding(.leading, 40).padding(.trailing, 14).padding(.bottom, 8)
                }
                Menu {
                    ForEach(teams) { t in Button("\(t.name) (\(t.key))") { app.imports.plan?.teamId = t.id } }
                } label: {
                    HStack(spacing: 6) {
                        if let t = plan.teamId.flatMap({ ws.teams[$0] }) { TeamBadge(team: t, size: 16); Text(t.name) }
                        Image(systemName: "chevron.down").font(.system(size: 9, weight: .semibold))
                    }
                    .font(.inter(13, .medium)).foregroundStyle(Color.cText)
                }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                .padding(.leading, 40).padding(.bottom, 12)
            }
            ForEach(plan.review?.moreTeams ?? [], id: \.key) { team in
                if let source = team.key {
                    Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline)
                    sourceTeamHeading(team.name, source)
                    if let earlier = team.earlierTeam {
                        Toggle("Add to \(earlier.name) (\(earlier.key)), where an earlier import put it", isOn: Binding(
                            get: { app.imports.plan?.extraDestinations[source]?.teamId != nil },
                            set: { app.imports.plan?.continueEarlier(source, $0) }
                        ))
                        .importCheckbox().font(.inter(12.5)).fixedSize(horizontal: false, vertical: true)
                        .padding(.leading, 40).padding(.trailing, 14).padding(.bottom, 12)
                        .pointTarget("automation|import|earlier-\(source)")
                    }
                    if plan.extraDestinations[source]?.teamId == nil {
                        workflowDetails(plan, source: source)
                        destinationFields(
                            name: Binding(get: { app.imports.plan?.extraDestinations[source]?.name ?? "" }, set: { app.imports.plan?.extraDestinations[source]?.name = $0 }),
                            key: Binding(get: { app.imports.plan?.extraDestinations[source]?.key ?? "" }, set: { app.imports.plan?.extraDestinations[source]?.key = $0.uppercased() })
                        )
                    }
                }
            }
        }
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
        .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
    }

    @ViewBuilder private func workflowDetails(_ plan: ImportPlan, source: String?) -> some View {
        if let flow = plan.review?.workflows.first(where: { $0.key == source }) {
            if let line = plan.hierarchyLine(flow) {
                Label(line, systemImage: plan.linksParent(flow) ? "arrow.turn.down.right" : "info.circle")
                    .font(.inter(12, .medium)).foregroundStyle(Color.cText2)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading).padding(.leading, 40).padding(.trailing, 14).padding(.bottom, 6)
            }
            if flow.isPrivate {
                let restricted = flow.visibility == "restricted" && plan.linksParent(flow)
                let label = restricted ? "Restricted team" : flow.visibility == "restricted" ? "Restricted in Linear · Import as private" : "Private team"
                HStack(spacing: 5) {
                    PrivateTeamMark()
                    Text(label).font(.inter(12, .medium)).foregroundStyle(Color.cText)
                    if let count = flow.memberCount {
                        Text("· \(ImportPlan.count(count, "source member"))").font(.inter(12)).foregroundStyle(Color.cText3)
                    }
                }.padding(.leading, 40).padding(.bottom, 4)
                Text(restricted ? "You’ll own this team. Members of its parent can find and join it." : "You’ll own this team. Only source members with matching emails can join through this import.")
                    .font(.inter(12)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading).padding(.leading, 40).padding(.trailing, 14).padding(.bottom, 6)
            }
            if let schedule = flow.schedule, !plan.linksParent(flow) {
                Label(schedule.detail, systemImage: "arrow.triangle.2.circlepath")
                    .font(.inter(12)).foregroundStyle(Color.cText2)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.leading, 40).padding(.trailing, 14).padding(.bottom, 6)
            }
            Text(flow.detail).font(.inter(12)).foregroundStyle(Color.cText2)
                .fixedSize(horizontal: false, vertical: true).frame(maxWidth: .infinity, alignment: .leading)
                .padding(.leading, 40).padding(.trailing, 14).padding(.bottom, 9)
        }
    }

    private func sourceTeamHeading(_ name: String?, _ key: String?) -> some View {
        Text("From \(name ?? "Linear") (\(key ?? ""))").font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
            .frame(maxWidth: .infinity, alignment: .leading).padding(.horizontal, 14).padding(.vertical, 12)
    }

    private func destinationFields(name: Binding<String>, key: Binding<String>) -> some View {
        HStack(spacing: 10) {
            TextField("Team name", text: name).font(.inter(13))
                .padding(.horizontal, 9).frame(height: 30)
                .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
            TextField("KEY", text: key).font(.inter(13, .medium))
                .padding(.horizontal, 9).frame(width: 90, height: 30)
                .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
        }
        .textFieldStyle(.plain)
        .padding(.leading, 40).padding(.trailing, 14).padding(.bottom, 12)
    }

    private func choiceRow(selected: Bool, title: String, detail: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(alignment: .top, spacing: 12) {
                Circle().strokeBorder(selected ? Color.cAccent : Color.cBorder, lineWidth: selected ? 5 : 1.5).frame(width: 16, height: 16).padding(.top, 1)
                VStack(alignment: .leading, spacing: 2) {
                    Text(title).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                    Text(detail).font(.inter(12)).foregroundStyle(Color.cText3)
                }
                Spacer()
            }
            .padding(.horizontal, 14).padding(.vertical, 12).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }

    @ViewBuilder private func reviewStep(_ plan: ImportPlan) -> some View {
        if let r = plan.review {
            let tiles: [(String, Int)] = [
                ("Issues", r.count("issues")), ("Open", r.count("open")), ("Closed", r.count("closed")), ("Untouched 6 months", r.count("stale")),
                ("Comments", r.count("comments")), ("Files", r.count("files")), ("Sub-issues", r.count("sub_issues")), ("Labels", r.count("labels")),
                ("People", r.count("people")), ("Projects", r.count("projects")), ("Cycles", r.count("cycles")), ("Documents", r.count("documents")),
                ("Views", r.count("views")), ("Relations", r.count("relations")), ("Initiatives", r.count("initiatives")), ("Already imported", r.count("already_imported")),
                ("Team templates", r.count("templates")), ("Page versions", r.count("document_versions")), ("Discussion comments", r.count("discussion_comments")), ("Initiative updates", r.count("initiative_updates")),
            ]
            VStack(alignment: .leading, spacing: 14) {
                Text("This is what \(r.sourceName) sent. Nothing is in Tangent yet.").font(.inter(12.5)).foregroundStyle(Color.cText3)
                if let catalog = r.tabReview {
                    let name = plan.teamId.flatMap { app.workspace.teams[$0]?.name } ?? plan.newTeamName
                    VStack(alignment: .leading, spacing: 8) {
                        HStack {
                            Text("Shared tabs").font(.inter(13, .semibold)).foregroundStyle(Color.cText)
                            Spacer()
                            Text("\(plan.tabTargets.count) of \(catalog.tabs.count) selected").foregroundStyle(Color.cText3)
                        }
                        Text("Linear doesn’t identify the original page. Choose a page to share a tab with its readers. Unselected tabs will be skipped.")
                            .foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
                        ForEach(catalog.tabs) { tab in
                            Divider()
                            let team = tab.team.flatMap { $0 == r.suggestedTeam.key ? name : plan.extraDestinations[$0]?.name } ?? tab.team
                            ImportTabRow(tab: tab, team: team, pages: catalog.pages,
                                         destination: plan.tabDestination(tab, teamName: name)) { target in
                                app.imports.plan?.placeTab(tab.id, on: target)
                            }
                        }
                    }
                    .font(.inter(12.5)).padding(12)
                    .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
                } else if plan.values["shared_tabs"] == "on" {
                    Text("No supported shared tabs were found for the selected teams.")
                        .font(.inter(12.5)).foregroundStyle(Color.cText3)
                }
                ImportCoverage(review: r)
                LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 10), count: 4), spacing: 10) {
                    ForEach(tiles.filter { $0.1 > 0 || ["Issues", "People"].contains($0.0) }, id: \.0) { t in
                        VStack(alignment: .leading, spacing: 2) {
                            Text("\(t.1)").font(.inter(18, .semibold)).foregroundStyle(Color.cText)
                            Text(t.0).font(.inter(12)).foregroundStyle(Color.cText3)
                        }
                        .frame(maxWidth: .infinity, alignment: .leading).padding(.horizontal, 12).padding(.vertical, 10)
                        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 8))
                        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
                    }
                }
                if let note = r.workspaceViewNote {
                    HStack(alignment: .top, spacing: 8) {
                        Glyph(name: "layers", size: 13).foregroundStyle(Color.cText3).padding(.top, 1)
                        Text(note).font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
                    }
                }
                if let note = r.initiativeViewNote {
                    HStack(alignment: .top, spacing: 8) {
                        Glyph(name: "target", size: 13).foregroundStyle(Color.cText3).padding(.top, 1)
                        Text(note).font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
                    }
                }
                if let note = r.projectViewNote {
                    HStack(alignment: .top, spacing: 8) {
                        Image(systemName: "rectangle.3.group").font(.system(size: 12)).frame(width: 13, height: 13).foregroundStyle(Color.cText3).padding(.top, 1)
                        Text(note).font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
                    }
                }
                if let note = r.boardNote {
                    HStack(alignment: .top, spacing: 8) {
                        Image(systemName: "rectangle.split.3x1").font(.system(size: 12)).frame(width: 13, height: 13).foregroundStyle(Color.cText3).padding(.top, 1)
                        Text(note).font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
                    }
                }
                if let note = r.privateViewNote {
                    HStack(alignment: .top, spacing: 8) {
                        Image(systemName: "lock").font(.system(size: 12)).frame(width: 13, height: 13).foregroundStyle(Color.cText3).padding(.top, 1)
                        Text(note).font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
                    }
                }
                if let line = r.teamsLine {
                    HStack(alignment: .top, spacing: 8) {
                        Glyph(name: "users", size: 13).foregroundStyle(Color.cText3).padding(.top, 1)
                        Text(line).font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
                    }
                }
                ForEach(r.warnings.indices, id: \.self) { index in
                    let w = r.warnings[index]
                    HStack(alignment: .top, spacing: 8) {
                        Glyph(name: "flag", size: 13).foregroundStyle(Color(hexString: "#D9822B")).padding(.top, 1)
                        Text(w).font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
                    }
                }
            }
        }
    }

    @ViewBuilder private func issues(_ plan: ImportPlan) -> some View {
        let model = app.imports
        VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 14) {
                Picker("", selection: Binding(get: { model.plan?.include ?? .all }, set: { model.plan?.include = $0 })) {
                    Text("All issues").tag(ImportPlan.Include.all)
                    Text("Open issues only").tag(ImportPlan.Include.open)
                }
                .pickerStyle(.segmented).labelsHidden().fixedSize()
                Menu {
                    Button("Send to the archive") { model.plan?.stale = .archive }
                    Button("Leave out") { model.plan?.stale = .skip }
                    Button("Import as open") { model.plan?.stale = .keep }
                } label: {
                    HStack(spacing: 5) {
                        Text("Untouched for 6 months: \(staleTitle(plan.stale))")
                        Image(systemName: "chevron.down").font(.system(size: 9, weight: .semibold))
                    }
                    .font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                Toggle("Closed issues to the archive", isOn: Binding(get: { model.plan?.archiveClosed ?? false }, set: { model.plan?.archiveClosed = $0 }))
                    .importCheckbox().font(.inter(12.5)).fixedSize().disabled(plan.include == .open)
                Spacer()
            }
            Text(ImportPlan.chosenLine(chosen: plan.chosen.count, of: plan.review?.issues.count ?? 0)).font(.inter(12.5)).foregroundStyle(Color.cText3)
            let query = (plan.values["issue_search"] ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
            let issues = plan.review?.issues ?? []
            let matches = query.isEmpty ? issues : issues.filter {
                $0.title.localizedCaseInsensitiveContains(query) || $0.key?.localizedCaseInsensitiveContains(query) == true
            }
            VStack(spacing: 0) {
                if issues.count > 10 || !query.isEmpty {
                    HStack(spacing: 8) {
                        Image(systemName: "magnifyingglass").font(.system(size: 12)).foregroundStyle(Color.cText3)
                        TextField("Find an issue by title or identifier", text: binding("issue_search"))
                            .textFieldStyle(.plain).font(.inter(13))
                        if !query.isEmpty {
                            Text(matches.count == 1 ? "1 match" : "\(matches.count) matches").font(.inter(12)).foregroundStyle(Color.cText3)
                            Button { app.imports.plan?.values.removeValue(forKey: "issue_search") } label: {
                                Image(systemName: "xmark.circle.fill").foregroundStyle(Color.cText3)
                            }.buttonStyle(.plain).accessibilityLabel("Clear issue search")
                        }
                    }.padding(.horizontal, 14).frame(height: 34)
                    Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline)
                }
                if matches.isEmpty {
                    Text(query.isEmpty ? "No issues to import" : "No issues match your search")
                        .font(.inter(12.5)).foregroundStyle(Color.cText3).frame(maxWidth: .infinity).frame(height: 60)
                } else {
                    ScrollView {
                        LazyVStack(spacing: 0) {
                            ForEach(matches) { issue in
                                issueRow(issue, plan: plan, last: issue.id == matches.last?.id)
                            }
                        }
                    }
                    .frame(height: CGFloat(min(matches.count, 10)) * 34)
                    .id(query)
                }
            }
            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
            .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
        }
    }

    private func staleTitle(_ s: ImportPlan.Stale) -> String {
        switch s {
        case .archive: "archive"
        case .skip: "leave out"
        case .keep: "import as open"
        }
    }

    private func issueRow(_ issue: ImportReview.Issue, plan: ImportPlan, last: Bool) -> some View {
        let on = plan.includes(issue)
        let locked = issue.alreadyImported || (plan.include == .open && issue.closed) || (plan.stale == .skip && issue.stale)
        return Button {
            guard !locked else { return }
            if app.imports.plan?.excluded.contains(issue.id) == true { app.imports.plan?.excluded.remove(issue.id) } else { app.imports.plan?.excluded.insert(issue.id) }
        } label: {
            HStack(spacing: 10) {
                Image(systemName: on ? "checkmark.square.fill" : "square").font(.system(size: 13)).foregroundStyle(on ? Color.cAccent : Color.cText3)
                Text(issue.key ?? "").font(.inter(12.5)).foregroundStyle(Color.cText3).frame(width: 74, alignment: .leading).lineLimit(1)
                Text(issue.title).font(.inter(13)).foregroundStyle(on ? Color.cText : Color.cText3).lineLimit(1)
                Spacer(minLength: 8)
                if issue.alreadyImported { tag("Already imported") }
                else if on && plan.archives(issue) { tag("To archive") }
                else if issue.stale { tag("Stale") }
                Text(issue.state ?? issue.stateType).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1).frame(width: 96, alignment: .trailing)
            }
            .padding(.horizontal, 14).frame(height: 34).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .pointTarget("automation|import|issue-\(issue.key ?? issue.id)")
        .overlay(alignment: .bottom) { if !last { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) } }
    }

    private func tag(_ t: String) -> some View {
        Text(t).font(.inter(11, .medium)).foregroundStyle(Color.cText2).padding(.horizontal, 6).frame(height: 18)
            .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 4))
    }

    @ViewBuilder private func people(_ plan: ImportPlan) -> some View {
        let ws = app.workspace
        let members = ws.users.values.filter { !$0.isSystem && $0.active }.sorted { $0.name < $1.name }
        VStack(alignment: .leading, spacing: 14) {
            Text("Match each person to a member, invite them, or leave them out. People left out keep their name on what they wrote, as outside authors.")
                .font(.inter(12.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
            invitations(plan)
            VStack(spacing: 0) {
                let list = plan.review?.people ?? []
                ForEach(Array(list.enumerated()), id: \.element.id) { i, p in
                    personRow(p, mapping: plan.mapping[p.id] ?? .skip, members: members, last: i == list.count - 1)
                }
                if list.isEmpty { Text("No people came with this import.").font(.inter(13)).foregroundStyle(Color.cText3).frame(maxWidth: .infinity, minHeight: 52) }
            }
            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
            .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
        }
    }

    /// How many people get an email, before anything is sent, with one switch for all of them.
    @ViewBuilder private func invitations(_ plan: ImportPlan) -> some View {
        let n = plan.invitations.count
        if n > 0 || plan.canInviteAgain {
            HStack(alignment: .top, spacing: 10) {
                Glyph(name: "user-round", size: 14).foregroundStyle(n > 0 ? Color.cText : Color.cText3).padding(.top, 1)
                VStack(alignment: .leading, spacing: 2) {
                    Text(ImportPlan.invitationLine(n)).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                    Text(n > 0 ? "Invitations go out when the import starts, to people named in what you import." : "People without an account keep their name on what they wrote.")
                        .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                }
                Spacer(minLength: 8)
                BarButton(title: n > 0 ? "Invite nobody" : "Invite them again") {
                    if n > 0 { app.imports.plan?.inviteNobody() } else { app.imports.plan?.inviteAgain() }
                }
                .fixedSize().pointTarget("automation|import|invitations")
            }
            .padding(.horizontal, 14).padding(.vertical, 11)
            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
            .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
        }
    }

    private func personRow(_ p: ImportReview.Person, mapping: ImportReview.Mapping, members: [User], last: Bool) -> some View {
        let ws = app.workspace
        return HStack(spacing: 10) {
            Text(String(p.name.prefix(1)).uppercased()).font(.inter(11, .semibold)).foregroundStyle(Color.cText2)
                .frame(width: 22, height: 22).background(Color.cPanel, in: Circle())
            VStack(alignment: .leading, spacing: 1) {
                HStack(alignment: .firstTextBaseline, spacing: 6) {
                    Text(p.name).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                    if let note = p.roleNote {
                        Text(note).font(.inter(12)).foregroundStyle(Color.cText3)
                    }
                }
                Text([p.email ?? p.handle, ImportPlan.count(p.issues, "issue")].compactMap { $0 }.joined(separator: ", ")).font(.inter(12)).foregroundStyle(Color.cText3)
            }
            Spacer(minLength: 8)
            if mapping.action == "invite" {
                TextField("Email", text: Binding(get: { app.imports.plan?.mapping[p.id]?.email ?? "" }, set: { app.imports.plan?.mapping[p.id] = ImportReview.Mapping(action: "invite", email: $0) }))
                    .textFieldStyle(.plain).font(.inter(12.5)).padding(.horizontal, 8).frame(width: 180, height: 26)
                    .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6)).overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
            }
            Menu {
                Section("Existing member") {
                    ForEach(members) { u in Button(u.name) { app.imports.plan?.mapping[p.id] = ImportReview.Mapping(action: "member", userId: u.id) } }
                }
                Button("Invite by email") { app.imports.plan?.mapping[p.id] = ImportReview.Mapping(action: "invite", email: p.email ?? "") }
                Button("Don't import (keep as outside author)") { app.imports.plan?.mapping[p.id] = .skip }
            } label: {
                HStack(spacing: 6) {
                    switch mapping.action {
                    case "member":
                        Avatar(user: mapping.userId.flatMap { ws.users[$0] }, size: 16)
                        Text(mapping.userId.flatMap { ws.users[$0]?.name } ?? "Member")
                    case "invite": Glyph(name: "user-round", size: 13); Text(p.invitationLabel)
                    default: Text("Outside author").foregroundStyle(Color.cText3)
                    }
                    Image(systemName: "chevron.down").font(.system(size: 9, weight: .semibold))
                }
                .font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                .padding(.horizontal, 9).frame(height: 26)
                .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
            }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        }
        .padding(.horizontal, 14).padding(.vertical, 9)
        .overlay(alignment: .bottom) { if !last { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline).padding(.leading, 46) } }
    }

    private func numberExample(_ plan: ImportPlan) -> String {
        let key = plan.teamId.flatMap { app.workspace.teams[$0]?.key }
            ?? plan.newTeamKey.trimmingCharacters(in: .whitespacesAndNewlines).uppercased()
        guard plan.source == .linear, let source = plan.review?.suggestedTeam.key,
              let issue = plan.chosen.compactMap(\.key).first(where: { $0.hasPrefix(source + "-") }),
              let number = Int(issue.dropFirst(source.count + 1)), !key.isEmpty else {
            return "Issues keep their numbers and use the destination team’s key."
        }
        let destination = "\(key)-\(number)"
        return destination == issue ? "\(issue) stays \(destination) in Tangent." : "\(issue) becomes \(destination) in Tangent."
    }

    @ViewBuilder private func confirm(_ plan: ImportPlan) -> some View {
        let model = app.imports
        let teamName = plan.teamId.flatMap { app.workspace.teams[$0]?.name } ?? plan.newTeamName
        let canKeep = plan.canKeepNumbers(emptyTeam: model.teamIsEmpty(app, plan.teamId))
        VStack(alignment: .leading, spacing: 14) {
            VStack(alignment: .leading, spacing: 8) {
                ForEach(Array(plan.confirmLines(teamName: teamName).enumerated()), id: \.offset) { _, l in
                    HStack(alignment: .top, spacing: 8) {
                        Glyph(name: "check", size: 13).foregroundStyle(Color.cAccent).padding(.top, 1)
                        Text(l).font(.inter(13)).foregroundStyle(Color.cText)
                    }
                }
            }
            .padding(16).frame(maxWidth: .infinity, alignment: .leading)
            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
            .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
            invitations(plan)
            Toggle("Label every issue Imported", isOn: Binding(get: { model.plan?.migrationLabel ?? true }, set: { model.plan?.migrationLabel = $0 }))
                .importCheckbox().font(.inter(13))
            VStack(alignment: .leading, spacing: 3) {
                Toggle("Keep the source's numbers", isOn: Binding(get: { model.plan?.keepNumbers ?? false }, set: { model.plan?.keepNumbers = $0 }))
                    .importCheckbox().font(.inter(13)).disabled(!canKeep)
                Text(canKeep ? numberExample(plan) : "Only for a new team, or a team without issues, from a source with numbers.")
                    .font(.inter(12)).foregroundStyle(Color.cText3).padding(.leading, 20)
            }
        }
    }

    @ViewBuilder private func importedViews(_ review: ImportReview, kind: SavedView.Kind) -> some View {
        let (ids, title, key, symbol) = switch kind {
        case .projects: (review.importedProjectViewIDs, "Open project view", "project-view", "rectangle.3.group")
        case .initiatives: (review.importedInitiativeViewIDs, "Open initiative view", "initiative-view", "target")
        case .issues: (review.importedBoardIDs, "Open board", "board", "rectangle.split.3x1")
        }
        let views = ids.compactMap { app.workspace.views[$0] }.filter { $0.shared && $0.kind == kind }
        ForEach(Array(views.prefix(3))) { view in
            Button {
                app.imports.cancel()
                app.go(.view(view.id))
            } label: {
                HStack(spacing: 6) {
                    Image(systemName: symbol).frame(width: 15)
                    Text("\(title) · \(view.name)").lineLimit(1)
                    if kind == .projects, let id = view.teamId, let team = app.workspace.teams[id] {
                        Text(team.key).foregroundStyle(Color.cText3)
                    }
                    Image(systemName: "chevron.right").font(.system(size: 9, weight: .semibold))
                }
                .font(.inter(12.5, .medium)).foregroundStyle(Color.cAccent)
            }
            .buttonStyle(.plain).pointTarget("automation|import|\(key)-\(view.name)")
        }
    }

    @ViewBuilder private func done(_ plan: ImportPlan) -> some View {
        let model = app.imports
        if let r = plan.review {
            let n = { (k: String) in r.summaryCount(k) }
            let invited = r.summary.object?["invited"]?.array?.count ?? 0
            let lines: [String] = [
                "\(ImportPlan.count(n("issues"), "issue")) imported into \(r.destinationLabel)",
                n("archived") > 0 ? "\(n("archived")) went straight to the archive" : nil,
                n("subteams") > 0 ? ImportPlan.count(n("subteams"), "sub-team") : nil,
                n("sub_issues") > 0 ? ImportPlan.count(n("sub_issues"), "sub-issue") : nil,
                n("comments") > 0 ? ImportPlan.count(n("comments"), "comment") : nil,
                n("files") + n("file_links") > 0 ? "\(ImportPlan.count(n("files"), "file")) copied, \(n("file_links")) linked" : nil,
                n("projects") > 0 ? ImportPlan.count(n("projects"), "project") : nil,
                n("initiatives") > 0 ? ImportPlan.count(n("initiatives"), "initiative") : nil,
                n("cycles") > 0 ? ImportPlan.count(n("cycles"), "cycle") : nil,
                n("documents") > 0 ? ImportPlan.count(n("documents"), "document") : nil,
                n("templates") > 0 ? ImportPlan.count(n("templates"), "team template") : nil,
                r.importedWorkflowLine,
                r.importedViewsLine,
                r.importedTabIDs.isEmpty ? nil : ImportPlan.count(r.importedTabIDs.count, "shared tab"),
                r.importedInitiativeViewIDs.isEmpty ? nil : ImportPlan.count(r.importedInitiativeViewIDs.count, "initiative view"),
                r.importedProjectViewIDs.isEmpty ? nil : ImportPlan.count(r.importedProjectViewIDs.count, "project view") + " with saved layouts",
                r.importedBoardIDs.isEmpty ? nil : ImportPlan.count(r.importedBoardIDs.count, "shared board") + " with saved display settings",
                r.privateViewOutcome,
                n("pending_initiative_owners") > 0 ? ImportPlan.count(n("pending_initiative_owners"), "initiative owner") + " awaiting sign-up" : nil,
                n("relations") > 0 ? ImportPlan.count(n("relations"), "relation") : nil,
                r.doneTeamsLine,
                n("skipped_existing") > 0 ? "\(n("skipped_existing")) skipped, already imported" : nil,
                n("joined_team") > 0 ? "\(ImportPlan.count(n("joined_team"), "contributor")) joined the team" : nil,
                invited > 0 ? "\(invited) invited by email" : nil,
                r.summary.object?["warning"]?.string,
            ].compactMap { $0 } + r.discussionLines
            VStack(alignment: .leading, spacing: 14) {
                HStack(spacing: 8) {
                    Glyph(name: r.status == "undone" ? "rotate-ccw" : "check", size: 15).foregroundStyle(r.status == "undone" ? Color.cText3 : Color(hexString: "#3E9E72"))
                    Text(r.status == "undone" ? "Import undone" : "Import finished").font(.inter(15, .semibold)).foregroundStyle(Color.cText)
                }
                VStack(alignment: .leading, spacing: 6) {
                    ForEach(lines, id: \.self) { Text($0).font(.inter(13)).foregroundStyle(Color.cText2) }
                }
                if r.status == "done" { ImportCoverage(review: r) }
                if r.status == "done" {
                    ForEach(r.importedTabIDs.compactMap { app.workspace.views[$0] }.filter { $0.shared }) { view in
                        Button {
                            model.cancel()
                            app.go(.view(view.id))
                        } label: {
                            Label("Open tab · \(view.name)", systemImage: "rectangle.topthird.inset.filled")
                                .font(.inter(12.5, .medium)).foregroundStyle(Color.cAccent)
                        }
                        .buttonStyle(.plain).pointTarget("automation|import|tab-\(view.name)")
                    }
                    ForEach(r.scheduledTeamIDs, id: \.self) { id in
                        if let team = app.workspace.teams[id], team.cyclesEnabled {
                            Button {
                                model.cancel()
                                app.go(.cycles(id))
                            } label: {
                                Label("View \(team.name) cycles", systemImage: "arrow.triangle.2.circlepath")
                                    .font(.inter(12.5, .medium)).foregroundStyle(Color.cAccent)
                            }
                            .buttonStyle(.plain).pointTarget("automation|import|cycles-\(team.key)")
                        }
                    }
                    importedViews(r, kind: .initiatives)
                    importedViews(r, kind: .projects)
                    importedViews(r, kind: .issues)
                }
                if r.status == "done", r.importedWorkflowLine != nil {
                    let ids = r.summary.object?["teams"]?.array?.compactMap { $0.object?["team_id"]?.string } ?? [r.teamId].compactMap { $0 }
                    ForEach(ids, id: \.self) { id in
                        if let team = app.workspace.teams[id], id != r.teamId || r.createdTeam {
                            Button {
                                model.cancel()
                                app.go(.settings(.team(id)))
                                app.settingsScrollTarget = "workflow"
                            } label: {
                                HStack(spacing: 6) {
                                    TeamBadge(team: team, size: 15)
                                    Text("View \(team.name) workflow")
                                    Image(systemName: "chevron.right").font(.system(size: 9, weight: .semibold))
                                }
                                .font(.inter(12.5, .medium)).foregroundStyle(Color.cAccent)
                            }
                            .buttonStyle(.plain).pointTarget("automation|import|workflow-\(team.key)")
                        }
                    }
                }
                HStack(spacing: 10) {
                    if let id = r.teamId, r.status == "done", app.workspace.teams[id] != nil {
                        BarButton(title: "Open \(r.team?.name ?? "team")", prominent: true) { app.go(.team(id)); model.cancel() }.fixedSize()
                    }
                    if r.importedViewsLine != nil && r.status == "done" {
                        BarButton(title: "Open views") {
                            model.cancel()
                            app.go(.views(nil))
                        }.fixedSize().pointTarget("automation|import|views")
                    }
                    if n("templates") > 0 && r.status == "done" {
                        BarButton(title: "View templates") {
                            model.cancel()
                            app.go(.settings(.templates))
                        }.fixedSize().pointTarget("automation|import|templates")
                    }
                    if r.canUndo {
                        BarButton(title: "Undo import", glyph: "rotate-ccw") { Task { await model.undo(r.id, app) } }.fixedSize()
                    }
                    BarButton(title: "Close") { model.cancel() }.fixedSize()
                }
                if r.canUndo, let u = r.undoUntil.flatMap(Dates.parse) {
                    Text("You can undo this import until \(DateText.short(u)).").font(.inter(12)).foregroundStyle(Color.cText3)
                }
            }
        }
    }
}

/// What stays in the source, by kind and reason; one line when nothing does.
private struct ImportCoverage: View {
    let review: ImportReview

    var body: some View {
        let done = review.status == "done"
        if !review.coverage.isEmpty {
            if review.incomplete.isEmpty {
                HStack(spacing: 8) {
                    Glyph(name: "check", size: 13).foregroundStyle(Color.cAccent)
                    Text(done ? "Everything \(review.sourceName) sent is in Tangent." : "Everything \(review.sourceName) sent can come over.")
                        .font(.inter(13)).foregroundStyle(Color.cText)
                }
            } else {
                VStack(alignment: .leading, spacing: 0) {
                    Text(done ? "Stayed in \(review.sourceName)" : "Stays in \(review.sourceName)")
                        .font(.inter(13, .semibold)).foregroundStyle(Color.cText).padding(.bottom, 8)
                    ForEach(review.incomplete) { kind in
                        Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline)
                        HStack(alignment: .firstTextBaseline, spacing: 12) {
                            VStack(alignment: .leading, spacing: 1) {
                                Text(kind.title).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                                Text("\(kind.share) \(done ? "here" : "come")").font(.inter(12)).foregroundStyle(Color.cText3).monospacedDigit()
                            }
                            .frame(width: 124, alignment: .leading)
                            VStack(alignment: .leading, spacing: 3) {
                                ForEach(kind.leftOut, id: \.self) { line in
                                    HStack(alignment: .firstTextBaseline, spacing: 8) {
                                        Text("\(line.count)").font(.inter(12.5, .medium)).foregroundStyle(Color.cText).monospacedDigit()
                                            .frame(minWidth: 22, alignment: .trailing)
                                        Text(line.reason).font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
                                    }
                                }
                            }
                            Spacer(minLength: 0)
                        }
                        .padding(.vertical, 8).accessibilityElement(children: .combine)
                    }
                }
                .padding(.horizontal, 14).padding(.top, 12).padding(.bottom, 4)
                .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
                .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
            }
        }
    }
}

private extension View {
    /// A checkbox on the Mac, a switch on iOS.
    @ViewBuilder func importCheckbox() -> some View {
        #if os(macOS)
        toggleStyle(.checkbox)
        #else
        self
        #endif
    }
}

private struct ImportTabRow: View {
    let tab: ImportReview.TabReview.Tab
    let team: String?
    let pages: [ImportReview.TabReview.Page]
    let destination: String?
    let choose: (String?) -> Void
    @State private var picking = false
    @State private var search = ""

    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: tab.board ? "rectangle.split.3x1" : tab.kind == "projects" ? "square.stack" : "list.bullet")
                .foregroundStyle(Color.cText3).frame(width: 16)
            Text(tab.name).foregroundStyle(Color.cText).lineLimit(1).help(tab.description ?? tab.name)
            Spacer(minLength: 6)
            if let team, let page = tab.teamPage {
                Toggle("Pin to \(team) \(page)", isOn: Binding(
                    get: { destination != nil }, set: { choose($0 ? tab.kind : nil) }
                ))
                .importCheckbox().pointTarget("automation|import|pin-\(tab.id)")
            } else {
                Button {
                    search = ""
                    picking.toggle()
                } label: {
                    HStack(spacing: 5) {
                        Text(destination ?? (tab.kind == "issues" ? "Choose project" : "Choose page")).lineLimit(1)
                        Image(systemName: picking ? "chevron.up" : "chevron.down").font(.system(size: 10))
                    }
                    .foregroundStyle(destination == nil ? Color.cText2 : Color.cAccent)
                }
                .buttonStyle(.plain).pointTarget("automation|import|pick-\(tab.id)")
            }
        }
        if picking {
            let matches = pages.filter { $0.kind == tab.kind && (search.isEmpty || $0.name.localizedCaseInsensitiveContains(search)) }
            VStack(alignment: .leading, spacing: 6) {
                HStack {
                    TextField("Find a page", text: $search).textFieldStyle(.plain)
                    Button("Skip") { select(nil) }.buttonStyle(.plain).foregroundStyle(Color.cText2)
                        .pointTarget("automation|import|skip-\(tab.id)")
                }
                if matches.isEmpty {
                    Text(search.isEmpty ? "No compatible pages in this import" : "No matching pages").foregroundStyle(Color.cText3)
                } else {
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 0) {
                            ForEach(matches) { page in
                                Button { select(page.id) } label: {
                                    Text(page.name).lineLimit(1).frame(maxWidth: .infinity, minHeight: 26, alignment: .leading)
                                        .contentShape(Rectangle())
                                }
                                .buttonStyle(.plain).pointTarget("automation|import|target-\(tab.id)-\(page.id)")
                            }
                        }
                    }
                    .frame(height: CGFloat(min(matches.count, 5)) * 26)
                }
            }
            .foregroundStyle(Color.cText).padding(8)
            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
        }
    }

    private func select(_ page: String?) {
        choose(page)
        picking = false
    }
}
