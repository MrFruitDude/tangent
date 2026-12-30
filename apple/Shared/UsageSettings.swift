import Charts
import SwiftUI
import TangentKit
import UniformTypeIdentifiers

/// Series colours for the usage chart, in fixed order (slot 7 is "Other"). Light and dark are
/// separately stepped for their surfaces.
enum UsageColors {
    private static let pairs: [(UInt32, UInt32)] = [
        (0x257DE0, 0x338CED), (0xF47230, 0xE76624), (0x00B894, 0x00A888), (0xF2A600, 0xD28E05),
        (0xEE7FAC, 0xE24D8B), (0x008A17, 0x0AAC23), (0x6A4CE2, 0x9887EF),
    ]
    static func color(_ slot: Int) -> Color {
        guard slot < pairs.count else { return Color.cText3.opacity(0.55) }
        let p = pairs[slot]
        #if os(macOS)
        return Color(nsColor: PlatformColor.dynamic(p.0, p.1))
        #else
        return Color(uiColor: PlatformColor.dynamic(p.0, p.1))
        #endif
    }
}

struct CSVDocument: FileDocument {
    static var readableContentTypes: [UTType] { [.commaSeparatedText] }
    var data: Data
    init(data: Data) { self.data = data }
    init(configuration: ReadConfiguration) throws { data = configuration.file.regularFileContents ?? Data() }
    func fileWrapper(configuration: WriteConfiguration) throws -> FileWrapper { FileWrapper(regularFileWithContents: data) }
}

// MARK: Settings › Usage

struct UsageSettingsPage: View {
    @Environment(AppModel.self) private var app
    @State private var exporting = false
    @State private var hoverBucket: String?

    var body: some View {
        let model = AIGatewayModel.shared
        VStack(alignment: .leading, spacing: 0) {
            Text("Usage").font(.inter(22, .semibold)).foregroundStyle(Color.cText).padding(.bottom, 6)
            Text("What agents spend through this server's AI providers, by team, feature, person or automation. Costs use the prices in Settings › Advanced › Models and limits.")
                .font(.inter(13)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true).padding(.bottom, 20)
            // Billing is an owner's (MEM-07): anyone else who opens the page by address reads a
            // note instead of range menus and an Export the server refuses.
            switch UsagePageMode.of(app.workspace.me) {
            case .loading:
                ProgressView().controlSize(.small)
            case .ownersOnly:
                Text("Only workspace owners can see usage and change spend limits.")
                    .font(.inter(13)).foregroundStyle(Color.cText3).accessibilityIdentifier("usage-owners-only")
            case .controls:
                if let e = model.error { Text(e).font(.inter(12)).foregroundStyle(Color.red).padding(.bottom, 14) }
                filters(model).padding(.bottom, 16)
                if let r = model.report {
                    totals(r, model).padding(.bottom, 16)
                    chart(r, model).id("chart").padding(.bottom, 28)
                    groupsTable(r).padding(.bottom, 4)
                    sessionsSection(model).id("sessions")
                }
                if let l = model.limits { LimitsSections(limits: l).id("limits") }
            }
        }
        .task(id: app.workspace.me?.role) { await model.loadUsage(app) }
        .fileExporter(isPresented: $exporting, document: model.csv.map { CSVDocument(data: $0.data) }, contentType: .commaSeparatedText, defaultFilename: model.csv?.name) { _ in
            model.csv = nil
        }
    }

    private func menu(_ title: String, options: [(id: String, title: String)], selection: String, set: @escaping (String) -> Void) -> some View {
        Menu {
            ForEach(options, id: \.id) { o in Button(o.title) { set(o.id) } }
        } label: {
            Chip { Text(options.first { $0.id == selection }?.title ?? title); Glyph(name: "chevron-down", size: 11).foregroundStyle(Color.cText3) }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
    }

    private func filters(_ model: AIGatewayModel) -> some View {
        HStack(spacing: 8) {
            menu("Range", options: AIRules.ranges, selection: model.range) { model.range = $0; Task { await model.loadUsage(app) } }
            menu("Group", options: AIRules.groups, selection: model.group) { model.group = $0; Task { await model.loadUsage(app) } }
            menu("Bucket", options: AIRules.buckets, selection: model.bucket) { model.bucket = $0; Task { await model.loadUsage(app) } }
            Spacer()
            Menu {
                Button("Grouped totals (CSV)") { Task { await export("grouped", model) } }
                Button("Session records (CSV)") { Task { await export("sessions", model) } }
            } label: { Chip { Glyph(name: "download", size: 13); Text("Export") } }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        }
    }

    private func export(_ kind: String, _ model: AIGatewayModel) async {
        guard let data = await model.export(kind, app) else { return }
        let r = AIRules.range(model.range, tz: model.tz)
        model.csv = CSVFile(name: "tangent-ai-usage-\(kind)-\(r.from)-to-\(r.to).csv", data: data)
        exporting = true
    }

    private func totals(_ r: UsageReport, _ model: AIGatewayModel) -> some View {
        HStack(spacing: 0) {
            stat("Spend", AIRules.money(r.total.spendMicros))
            stat("Sessions", "\(r.total.sessions)")
            stat("Average per session", AIRules.money(r.total.avgSessionMicros))
            stat("Tokens in / out", "\(tokens(r.total.inputTokens)) / \(tokens(r.total.outputTokens))")
        }
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
        .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
    }

    private func stat(_ label: String, _ value: String) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(label).font(.inter(12)).foregroundStyle(Color.cText3)
            Text(value).font(.inter(17, .semibold)).foregroundStyle(Color.cText).monospacedDigit()
        }
        .padding(.horizontal, 14).padding(.vertical, 12).frame(maxWidth: .infinity, alignment: .leading)
    }

    private func tokens(_ n: Int64) -> String {
        n >= 1_000_000 ? String(format: "%.1fM", Double(n) / 1e6) : n >= 1_000 ? String(format: "%.1fk", Double(n) / 1e3) : "\(n)"
    }

    private func valueLabel(_ v: Double, _ metric: String) -> String {
        metric == "sessions" ? String(Int(v)) : AIRules.money(Int64((v * 1_000_000).rounded()))
    }

    private func chart(_ r: UsageReport, _ model: AIGatewayModel) -> some View {
        let segs = AIRules.segments(r, metric: model.metric)
        let legend = Dictionary(segs.map { ($0.slot, $0.label) }, uniquingKeysWith: { a, _ in a }).sorted { $0.key < $1.key }
        let totals = Dictionary(grouping: segs, by: \.bucket).mapValues { $0.reduce(0) { $0 + $1.value } }
        let stacked = model.metric != "average"
        return VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text(AIRules.metrics.first { $0.id == model.metric }?.title ?? "").font(.inter(13, .medium)).foregroundStyle(Color.cText)
                Text(stacked ? "per \(r.bucket)" : "per session, side by side")
                    .font(.inter(12)).foregroundStyle(Color.cText3)
                Spacer()
                Picker("", selection: Binding(get: { model.metric }, set: { model.metric = $0 })) {
                    ForEach(AIRules.metrics, id: \.id) { Text($0.title).tag($0.id) }
                }
                .pickerStyle(.segmented).labelsHidden().fixedSize()
            }
            Chart {
                ForEach(r.buckets, id: \.self) { b in
                    // Empty buckets keep their place on the axis.
                    BarMark(x: .value("Period", label(b, r)), y: .value("Value", 0)).foregroundStyle(.clear)
                }
                ForEach(segs) { s in
                    if stacked {
                        BarMark(x: .value("Period", label(s.bucket, r)), y: .value("Value", s.value), width: .ratio(0.62))
                            .foregroundStyle(UsageColors.color(s.slot))
                            .clipShape(RoundedRectangle(cornerRadius: 2))
                    } else {
                        // Averages do not add up: bars stand side by side.
                        BarMark(x: .value("Period", label(s.bucket, r)), y: .value("Value", s.value), width: .ratio(0.8))
                            .foregroundStyle(UsageColors.color(s.slot))
                            .position(by: .value("Group", s.label))
                            .clipShape(RoundedRectangle(cornerRadius: 2))
                    }
                }
                if let h = hoverBucket, let t = totals[h] {
                    RuleMark(x: .value("Period", label(h, r)))
                        .foregroundStyle(Color.cText3.opacity(0.25))
                        .annotation(position: .top, overflowResolution: .init(x: .fit, y: .disabled)) {
                            VStack(alignment: .leading, spacing: 3) {
                                Text(label(h, r)).font(.inter(11.5, .semibold)).foregroundStyle(Color.cText)
                                ForEach(segs.filter { $0.bucket == h }) { s in
                                    HStack(spacing: 6) {
                                        RoundedRectangle(cornerRadius: 2).fill(UsageColors.color(s.slot)).frame(width: 8, height: 8)
                                        Text(s.label).font(.inter(11.5)).foregroundStyle(Color.cText2)
                                        Spacer(minLength: 8)
                                        Text(valueLabel(s.value, model.metric)).font(.inter(11.5)).foregroundStyle(Color.cText).monospacedDigit()
                                    }
                                }
                                if model.metric != "average" {
                                    Text("Total \(valueLabel(t, model.metric))").font(.inter(11.5, .medium)).foregroundStyle(Color.cText)
                                }
                            }
                            .padding(8).frame(minWidth: 160)
                            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 7))
                            .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
                        }
                }
            }
            .chartLegend(.hidden)
            .chartYAxis {
                AxisMarks(position: .leading) { v in
                    AxisGridLine().foregroundStyle(Color.cSeparator)
                    AxisValueLabel { if let d = v.as(Double.self) { Text(valueLabel(d, model.metric)).font(.inter(10.5)).foregroundStyle(Color.cText3) } }
                }
            }
            .chartXAxis {
                // At most eight dates under the bars: thirty daily labels ran into each other. (A
                // category axis ignores `AxisMarks(values:)`, so the other labels print nothing.)
                let shown = Set(ChartAxisLabels.thinned(r.buckets.map { label($0, r) }, max: 8))
                AxisMarks { v in
                    AxisValueLabel { if let s = v.as(String.self), shown.contains(s) { Text(s).font(.inter(10.5)).foregroundStyle(Color.cText3).fixedSize() } }
                }
            }
            .chartOverlay { proxy in
                GeometryReader { _ in
                    Rectangle().fill(.clear).contentShape(Rectangle())
                        .onContinuousHover { phase in
                            switch phase {
                            case .active(let p):
                                let name: String? = proxy.value(atX: p.x)
                                hoverBucket = r.buckets.first { label($0, r) == name }
                            case .ended: hoverBucket = nil
                            }
                        }
                }
            }
            .frame(height: 220)
            if legend.count > 1 {
                HStack(spacing: 14) {
                    ForEach(legend, id: \.key) { slot, name in
                        HStack(spacing: 6) {
                            RoundedRectangle(cornerRadius: 2).fill(UsageColors.color(slot)).frame(width: 9, height: 9)
                            Text(name).font(.inter(12)).foregroundStyle(Color.cText2).lineLimit(1)
                        }
                    }
                }
            }
        }
        .padding(14)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
        .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
    }

    /// "Dec 8", "Week of Dec 7", "Dec 2026".
    private func label(_ bucket: String, _ r: UsageReport) -> String {
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_US_POSIX")
        f.timeZone = TimeZone(identifier: "UTC")
        f.dateFormat = "yyyy-MM-dd"
        guard let d = f.date(from: bucket) else { return bucket }
        let out = DateFormatter()
        out.timeZone = TimeZone(identifier: "UTC")
        switch r.bucket {
        case "month": out.setLocalizedDateFormatFromTemplate("MMM yyyy")
        default: out.setLocalizedDateFormatFromTemplate("MMM d")
        }
        return out.string(from: d)
    }

    private func groupsTable(_ r: UsageReport) -> some View {
        SettingsSection(title: r.group == "none" ? "Totals" : "By \(AIRules.groups.first { $0.id == r.group }?.title.lowercased() ?? r.group)") {
            tableHeader(["", "Spend", "Sessions", "Avg / session", "Runs"])
            ForEach(Array(r.groups.enumerated()), id: \.element.id) { i, g in
                HStack(spacing: 8) {
                    RoundedRectangle(cornerRadius: 2).fill(UsageColors.color(min(i, AIRules.maxSeries))).frame(width: 9, height: 9)
                    Text(g.label).font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(1).frame(maxWidth: .infinity, alignment: .leading)
                    cell(AIRules.money(g.spendMicros)); cell("\(g.sessions)"); cell(AIRules.money(g.avgSessionMicros)); cell("\(g.runs)")
                }
                .padding(.horizontal, 14).frame(height: 38)
                .overlay(alignment: .bottom) { if i < r.groups.count - 1 { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) } }
            }
            if r.groups.isEmpty { Text("No usage in this range").font(.inter(12.5)).foregroundStyle(Color.cText3).padding(14).frame(maxWidth: .infinity, alignment: .leading) }
        }
    }

    private func tableHeader(_ cols: [String]) -> some View {
        HStack(spacing: 8) {
            Text(cols[0]).frame(maxWidth: .infinity, alignment: .leading)
            ForEach(cols.dropFirst(), id: \.self) { Text($0).frame(width: 96, alignment: .trailing) }
        }
        .font(.inter(11.5, .medium)).foregroundStyle(Color.cText3)
        .padding(.horizontal, 14).frame(height: 30)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
    }

    private func cell(_ s: String) -> some View {
        Text(s).font(.inter(12.5)).foregroundStyle(Color.cText2).monospacedDigit().frame(width: 96, alignment: .trailing)
    }

    private func sessionsSection(_ model: AIGatewayModel) -> some View {
        SettingsSection(title: "Sessions", detail: "Each agent session and what it cost. Open one to see every call.") {
            ForEach(Array(model.sessions.prefix(50).enumerated()), id: \.element.id) { i, s in
                VStack(spacing: 0) {
                    Button { Task { if model.openSession?.id == s.id { model.openSession = nil } else { await model.openSessionDetail(s.id, app) } } } label: {
                        HStack(spacing: 10) {
                            statusDot(s.status)
                            VStack(alignment: .leading, spacing: 2) {
                                Text(s.automationName.map { "Automation · \($0)" } ?? s.userName).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                                Text([s.featureLabel, s.teamName, s.model, startedLabel(s.startedAt)].compactMap { $0 }.joined(separator: " · "))
                                    .font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
                            }
                            Spacer()
                            if s.status == "blocked" { Text("Waiting: limit reached").font(.inter(11.5, .medium)).foregroundStyle(Color.orange) }
                            cell("\(s.runs) run\(s.runs == 1 ? "" : "s")")
                            Text(AIRules.money(s.spendMicros)).font(.inter(13, .medium)).foregroundStyle(Color.cText).monospacedDigit().frame(width: 80, alignment: .trailing)
                        }
                        .padding(.horizontal, 14).frame(minHeight: 48).contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    if let d = model.openSession, d.id == s.id { SessionDetailView(detail: d) }
                }
                .overlay(alignment: .bottom) { if i < min(model.sessions.count, 50) - 1 { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) } }
            }
            if model.sessions.isEmpty { Text("No sessions in this range").font(.inter(12.5)).foregroundStyle(Color.cText3).padding(14).frame(maxWidth: .infinity, alignment: .leading) }
        }
    }

    private func statusDot(_ status: String?) -> some View {
        Circle().fill(status == "blocked" ? Color.orange : status == "error" ? Color.red : Color.green).frame(width: 7, height: 7)
    }

    private func startedLabel(_ ts: String) -> String? {
        let f = ISO8601DateFormatter()
        f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        return f.date(from: ts).map { DateText.short($0) }
    }
}

/// One session's calls, and for a session waiting at a limit, Run again and Reply.
struct SessionDetailView: View {
    @Environment(AppModel.self) private var app
    let detail: AISessionDetail
    @State private var reply = ""

    var body: some View {
        let model = AIGatewayModel.shared
        VStack(alignment: .leading, spacing: 8) {
            // Neutral wording when it's someone else's session (TangentKit `AIRules.blockedBanner`).
            if detail.status == "blocked", let b = AIRules.blockedBanner(detail, meId: app.workspace.meId) {
                HStack(alignment: .top, spacing: 8) {
                    Glyph(name: "octagon-x", size: 14).foregroundStyle(Color.orange)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(b.title).font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                        Text(b.message).font(.inter(12)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
                    }
                }
            }
            if let e = detail.lastError, detail.status == "error" { Text("Last call failed: \(e)").font(.inter(12)).foregroundStyle(Color.red) }
            ForEach(Array(detail.calls.enumerated()), id: \.offset) { _, c in
                HStack {
                    Text(AIRules.localTime(c.at)).font(.inter(12)).foregroundStyle(Color.cText3).monospacedDigit()
                    Text(c.model).font(.inter(12)).foregroundStyle(Color.cText2)
                    Spacer()
                    Text("\(c.inputTokens) in · \(c.outputTokens) out").font(.inter(12)).foregroundStyle(Color.cText3).monospacedDigit()
                    Text(AIRules.money(c.costMicros)).font(.inter(12, .medium)).foregroundStyle(Color.cText).monospacedDigit().frame(width: 80, alignment: .trailing)
                }
            }
            if detail.calls.isEmpty { Text("No calls yet").font(.inter(12)).foregroundStyle(Color.cText3) }
            if let e = model.sessionError { Text(e).font(.inter(12)).foregroundStyle(Color.red).fixedSize(horizontal: false, vertical: true) }
            HStack(spacing: 8) {
                TextField("Reply to continue…", text: $reply)
                    .textFieldStyle(.plain).font(.inter(12.5)).padding(.horizontal, 9).frame(height: 28)
                    .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                    .onSubmit { send() }
                BarButton(title: "Reply") { send() }.fixedSize().disabled(reply.trimmingCharacters(in: .whitespaces).isEmpty)
                BarButton(title: "Run again", glyph: "rotate-ccw") { Task { await model.runSession(detail.id, prompt: nil, app) } }.fixedSize()
            }
        }
        .padding(.horizontal, 14).padding(.vertical, 10).padding(.leading, 17)
        .background(Color.cPanel.opacity(0.6))
    }

    private func send() {
        let text = reply.trimmingCharacters(in: .whitespaces)
        guard !text.isEmpty else { return }
        reply = ""
        Task { await AIGatewayModel.shared.runSession(detail.id, prompt: text, app) }
    }
}

// MARK: Spend limits

struct LimitsSections: View {
    @Environment(AppModel.self) private var app
    let limits: SpendLimits

    var body: some View {
        let model = AIGatewayModel.shared
        let l = limits
        VStack(alignment: .leading, spacing: 0) {
            SettingsSection(title: "Spend limits", detail: "Cap agent spend for this period. When a cap is reached, new agent work in its scope stops; people continue a session by replying or running it again once the limit is raised or resets. Leave a field empty for no limit.") {
                limitRow("Workspace", detail: "All agent work. Spent this period: \(AIRules.money(l.workspaceSpentMicros))", key: "workspace_micros", value: l.workspaceMicros)
                limitRow("Each person (default)", detail: "A person's own agent work, unless changed below", key: "person_default_micros", value: l.personDefaultMicros)
                limitRow("Each automation (default)", detail: "Each automation's runs, unless changed below", key: "automation_default_micros", value: l.automationDefaultMicros, last: true)
            }
            SettingsSection(title: "Reset schedule", detail: "\(AIRules.resetSummary(l.reset)). Current period: \(day(l.period.start)) to \(day(l.period.end)).") {
                SettingsRow(label: "Resets") {
                    menu(["daily": "Every day", "weekly": "Every week", "monthly": "Every month"], order: ["daily", "weekly", "monthly"], selected: l.reset.period) { p in
                        Task { await model.setReset(["period": p], app) }
                    }
                }
                if l.reset.period == "weekly" {
                    SettingsRow(label: "On") {
                        menu(Dictionary(uniqueKeysWithValues: AIRules.weekdays.enumerated().map { ("\($0.offset + 1)", $0.element) }), order: (1...7).map(String.init), selected: "\(l.reset.weekday)") { d in
                            Task { await model.setReset(["weekday": Int(d) ?? 1], app) }
                        }
                    }
                }
                if l.reset.period == "monthly" {
                    SettingsRow(label: "On day", detail: "Shorter months reset on their last day") {
                        menu(Dictionary(uniqueKeysWithValues: (1...31).map { ("\($0)", "Day \($0)") }), order: (1...31).map(String.init), selected: "\(l.reset.monthDay)") { d in
                            Task { await model.setReset(["month_day": Int(d) ?? 1], app) }
                        }
                    }
                }
                SettingsRow(label: "At") {
                    CommitField(placeholder: "00:00", value: l.reset.time, width: 90) { t in
                        if AIRules.validTime(t) { Task { await model.setReset(["time": t], app) } } else { model.error = "Enter the time as HH:MM, for example 09:00" }
                    }
                }
                SettingsRow(label: "Time zone", detail: "An IANA name such as Europe/Zurich", last: true) {
                    CommitField(placeholder: "UTC", value: l.reset.timeZone, width: 200) { tz in Task { await model.setReset(["time_zone": tz], app) } }
                }
            }
            subjects("People", detail: "Override the default for some people. Tick several to change them together.", scope: "person", rows: l.people, selected: model.selectedPeople)
                .id("people")
            if !l.automations.isEmpty {
                subjects("Automations", detail: "Automations appear here after their first run.", scope: "automation", rows: l.automations, selected: model.selectedAutomations)
            }
        }
    }

    private func day(_ ts: String) -> String {
        let f = ISO8601DateFormatter()
        f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        guard let d = f.date(from: ts) else { return ts }
        let out = DateFormatter()
        out.timeZone = TimeZone(identifier: limits.reset.timeZone) ?? .gmt
        out.setLocalizedDateFormatFromTemplate("MMM d HH:mm")
        return out.string(from: d)
    }

    private func limitRow(_ label: String, detail: String, key: String, value: Int64?, last: Bool = false) -> some View {
        SettingsRow(label: label, detail: detail, last: last) {
            HStack(spacing: 6) {
                Text("$").font(.inter(13)).foregroundStyle(Color.cText3)
                LimitField(value: AIRules.dollarsText(value)) { t in Task { await AIGatewayModel.shared.setLimit(key, text: t, app) } }
            }
        }
    }

    private func menu(_ titles: [String: String], order: [String], selected: String, set: @escaping (String) -> Void) -> some View {
        Menu {
            ForEach(order, id: \.self) { k in Button(titles[k] ?? k) { set(k) } }
        } label: {
            Chip { Text(titles[selected] ?? selected); Glyph(name: "chevron-down", size: 11).foregroundStyle(Color.cText3) }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
    }

    private func subjects(_ title: String, detail: String, scope: String, rows: [LimitSubject], selected: Set<String>) -> some View {
        let model = AIGatewayModel.shared
        return SettingsSection(title: title, detail: detail) {
            if !selected.isEmpty {
                HStack(spacing: 8) {
                    Text("\(selected.count) selected").font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                    Spacer()
                    Text("$").font(.inter(13)).foregroundStyle(Color.cText3)
                    TextField("No limit", text: Binding(get: { model.bulkText }, set: { model.bulkText = $0 }))
                        .textFieldStyle(.plain).font(.inter(13)).padding(.horizontal, 8).frame(width: 90, height: 26)
                        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                    BarButton(title: "Set limit", prominent: true) { Task { await model.applyBulk(scope: scope, clear: false, app) } }.fixedSize()
                    BarButton(title: "Use default") { Task { await model.applyBulk(scope: scope, clear: true, app) } }.fixedSize()
                }
                .padding(.horizontal, 14).frame(height: 44).background(Color.cAccent.opacity(0.07))
            }
            HStack(spacing: 8) {
                Text("").frame(width: 18)
                Text(scope == "person" ? "Person" : "Automation").frame(maxWidth: .infinity, alignment: .leading)
                Text("Limit").frame(width: 110, alignment: .trailing)
                Text("Spent this period").frame(width: 130, alignment: .trailing)
            }
            .font(.inter(11.5, .medium)).foregroundStyle(Color.cText3).padding(.horizontal, 14).frame(height: 30)
            .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
            ForEach(Array(rows.enumerated()), id: \.element.id) { i, p in
                let on = selected.contains(p.id)
                HStack(spacing: 8) {
                    Toggle("Select \(p.name)", isOn: Binding(get: { on }, set: { v in
                        if scope == "person" { if v { model.selectedPeople.insert(p.id) } else { model.selectedPeople.remove(p.id) } }
                        else { if v { model.selectedAutomations.insert(p.id) } else { model.selectedAutomations.remove(p.id) } }
                    }))
                    .labelsHidden().checkboxStyle().frame(width: 18)
                    VStack(alignment: .leading, spacing: 1) {
                        Text(p.name).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                        if let e = p.email { Text(e).font(.inter(11.5)).foregroundStyle(Color.cText3) }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    Text(AIRules.limitLabel(p.effectiveMicros) + (p.override ? "" : " · default"))
                        .font(.inter(12.5)).foregroundStyle(p.override ? Color.cText : Color.cText3).monospacedDigit().frame(width: 110, alignment: .trailing)
                    let over = p.effectiveMicros.map { p.spentMicros >= $0 } ?? false
                    Text(AIRules.money(p.spentMicros) + (over ? " · capped" : ""))
                        .font(.inter(12.5)).foregroundStyle(over ? Color.orange : Color.cText2).monospacedDigit().frame(width: 130, alignment: .trailing)
                }
                .padding(.horizontal, 14).frame(minHeight: 44)
                .background(on ? Color.cAccent.opacity(0.05) : Color.clear)
                .overlay(alignment: .bottom) { if i < rows.count - 1 { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) } }
            }
        }
    }
}

/// A dollar field that commits on Return or blur, and accepts empty (no limit).
struct LimitField: View {
    let value: String
    let commit: (String) -> Void
    @State private var draft = ""
    @FocusState private var focused: Bool

    var body: some View {
        TextField("No limit", text: $draft)
            .textFieldStyle(.plain).font(.inter(13)).foregroundStyle(Color.cText).multilineTextAlignment(.trailing)
            .padding(.horizontal, 9).frame(width: 110, height: 28)
            .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(focused ? Color.cAccent : Color.cBorder, lineWidth: 1))
            .focused($focused)
            .onAppear { draft = value }
            .onChange(of: value) { _, v in if !focused { draft = v } }
            .onChange(of: focused) { _, f in if !f, draft != value { commit(draft) } }
            .onSubmit { if draft != value { commit(draft) } }
    }
}

private extension View {
    @ViewBuilder func checkboxStyle() -> some View {
        #if os(macOS)
        toggleStyle(.checkbox)
        #else
        toggleStyle(.tangentSwitch).controlSize(.mini)
        #endif
    }
}
