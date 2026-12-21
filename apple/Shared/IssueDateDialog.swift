import SwiftUI
import TangentKit

enum IssueDay {
    static func parse(_ text: String) -> String? {
        let input = text.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !input.isEmpty, input.count <= 64,
              input.split(whereSeparator: { !$0.isNumber }).allSatisfy({ $0.count <= 4 }) else { return nil }
        if let day = DueBadge.parseInput(input) { return day }
        if input.hasSuffix("h"), let hours = Int(input.dropLast()), (1...8760).contains(hours) {
            return DueBadge.format(Date().addingTimeInterval(Double(hours) * 3600))
        }
        return NaturalTime.parse(input).map { DueBadge.format($0) }
    }
}

#if os(macOS)
/// The dialog owns the provisional date. Only Save commits to the workspace.
struct IssueDateDialog: View {
    @Environment(AppModel.self) private var app
    let ids: [String]
    @State private var text = ""
    @State private var month = Date()
    @FocusState private var focused: Bool
    private var calendar: Calendar { AccountRuntime.calendar }
    private var day: String? { IssueDay.parse(text) }

    var body: some View {
        ZStack {
            Color.black.opacity(0.25).contentShape(Rectangle()).onTapGesture { cancel() }
            VStack(alignment: .leading, spacing: 0) {
                HStack {
                    Text("Set due date").font(.inter(13, .medium))
                    Spacer()
                    Button(action: cancel) { Glyph(name: "x", size: 14).frame(width: 28, height: 28) }
                        .accessibilityLabel("Close")
                }.frame(height: 56)
                HStack(spacing: 6) {
                    Text("Due date").font(.inter(13, .medium))
                    Text("When the work should be finished").font(.inter(12)).foregroundStyle(Color.cText2)
                }.padding(.top, 15).frame(height: 44)
                TextField("", text: $text)
                    .accessibilityLabel("Due date")
                    .textFieldStyle(.plain).focused($focused)
                    .padding(.horizontal, 9).frame(height: 32)
                    .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(
                        !text.isEmpty && day == nil ? Color.red : focused ? Color.cAccent : Color.cBorder, lineWidth: 1))
                    .onSubmit { save() }
                HStack(alignment: .top, spacing: 61) {
                    monthView(month, navigation: false)
                    monthView(calendar.date(byAdding: .month, value: 1, to: month) ?? month, navigation: true)
                }
                .padding(.top, 18).frame(maxWidth: .infinity, minHeight: 287, alignment: .top)
                HStack(spacing: 6) {
                    if !text.isEmpty && day == nil {
                        Text("Enter a date, such as 2027-02-09").font(.inter(12)).foregroundStyle(Color.cText2)
                    }
                    Spacer()
                    Button(action: cancel) {
                        Text("Cancel").padding(.horizontal, 10).frame(height: 24)
                            .overlay(Capsule().strokeBorder(Color.cBorder, lineWidth: 1))
                    }
                    Button(action: save) {
                        Text("Save due date").foregroundStyle(Color.white).padding(.horizontal, 10).frame(height: 24)
                            .background(Color.cAccent, in: Capsule())
                    }.disabled(day == nil).opacity(day == nil ? 0.65 : 1)
                }.font(.inter(12, .medium)).padding(.top, 24).padding(.bottom, 16)
            }
            .font(.inter(13)).foregroundStyle(Color.cText).buttonStyle(.plain)
            .padding(.horizontal, 16).frame(width: 562)
            .background(RoundedRectangle(cornerRadius: 12).fill(Color.cPanelRaised).shadow(color: .black.opacity(0.15), radius: 22, y: 8))
            .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Color.cBorder, lineWidth: Tokens.hairline))
        }
        .onAppear {
            let values = Set(ids.map { app.workspace.issues[$0]?.dueDate ?? "" })
            text = values.count == 1 ? values.first ?? "" : ""
            month = startOfMonth(DueBadge.parseDay(text) ?? Date())
            DispatchQueue.main.async { focused = true }
        }
        .onChange(of: text) { _, _ in
            if let day, let date = DueBadge.parseDay(day), let next = calendar.date(byAdding: .month, value: 1, to: month),
               !calendar.isDate(date, equalTo: month, toGranularity: .month),
               !calendar.isDate(date, equalTo: next, toGranularity: .month) { month = startOfMonth(date) }
        }
        .onChange(of: app.paletteCommand) { _, request in
            guard let request else { return }
            app.paletteCommand = nil
            switch request {
            case .type(let s): text = s
            case .move: break
            case .enter: save()
            case .pick(let key):
                switch key.lowercased() {
                case "cancel": cancel()
                case "save": save()
                case "next": shift(1)
                case "previous": shift(-1)
                default: break
                }
            }
        }
    }

    private func startOfMonth(_ date: Date) -> Date {
        calendar.dateInterval(of: .month, for: date)?.start ?? date
    }

    private func shift(_ offset: Int) {
        if let next = calendar.date(byAdding: .month, value: offset, to: month) { month = next }
    }

    private func monthView(_ first: Date, navigation: Bool) -> some View {
        let cal = calendar
        let offset = (cal.component(.weekday, from: first) - cal.firstWeekday + 7) % 7
        let count = cal.range(of: .day, in: .month, for: first)?.count ?? 0
        let weeks = (offset + count + 6) / 7
        let selected = day.flatMap { DueBadge.parseDay($0) }
        return VStack(spacing: 12) {
            HStack(spacing: 4) {
                Text(first.formatted(.dateTime.month(.wide).year())).font(.inter(12, .medium))
                Spacer()
                if navigation {
                    Button { shift(-1) } label: { Glyph(name: "chevron-left", size: 13).frame(width: 28, height: 28) }.accessibilityLabel("Previous month")
                    Button { shift(1) } label: { Glyph(name: "chevron-right", size: 13).frame(width: 28, height: 28) }.accessibilityLabel("Next month")
                }
            }.frame(height: 30)
            HStack(alignment: .top, spacing: 8) {
                ForEach(0..<7, id: \.self) { column in
                    let weekday = (cal.firstWeekday - 1 + column) % 7
                    VStack(spacing: 8) {
                        Text(cal.shortStandaloneWeekdaySymbols[weekday].prefix(2))
                            .font(.inter(12)).foregroundStyle(Color.cText2).frame(width: 26, height: 30)
                        ForEach(0..<weeks, id: \.self) { week in
                            let index = week * 7 + column - offset
                            if index >= 0, index < count, let date = cal.date(byAdding: .day, value: index, to: first) {
                                dayButton(date, number: index + 1, selected: selected.map { cal.isDate($0, inSameDayAs: date) } ?? false)
                            } else { Color.clear.frame(width: 26, height: 26) }
                        }
                    }
                    .padding(.vertical, 2)
                    .background(weekday == 0 || weekday == 6 ? Color.cHover : .clear, in: RoundedRectangle(cornerRadius: 7))
                }
            }
        }.frame(width: 230)
    }

    private func dayButton(_ date: Date, number: Int, selected: Bool) -> some View {
        Button { text = DueBadge.format(date) } label: {
            Text(String(number)).font(.inter(12.5)).foregroundStyle(selected ? Color.white : Color.cText)
                .frame(width: 26, height: 26)
                .background(selected ? Color.cAccent : calendar.isDateInToday(date) ? Color.cGroupHeader : .clear, in: Circle())
                .overlay { if calendar.isDateInToday(date) { Circle().strokeBorder(Color.cText3, lineWidth: Tokens.hairline) } }
                .contentShape(Rectangle())
        }
        .accessibilityLabel(date.formatted(date: .complete, time: .omitted))
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    private func cancel() { app.palette = nil }
    private func save() {
        guard let day, !ids.isEmpty, ids.allSatisfy({ app.workspace.issues[$0].map { $0.archivedAt == nil } == true }) else { return }
        app.workspace.setDueDate(ids, day)
        app.palette = nil
    }
}
#endif
