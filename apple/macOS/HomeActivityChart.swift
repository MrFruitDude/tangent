import SwiftUI
import TangentKit

/// People and agents, everywhere on these pages. Checked as a pair against both panels for
/// contrast and colour blindness. The marks' shapes differ too: people are round, agents square.
enum HomeInk {
    static let people = Color(PlatformColor.dynamic(0x3E6FB5, 0x5B8FD6))
    static let agents = Color(PlatformColor.dynamic(0xD61D63, 0xE8487F))
}

/// Which colour is whom.
struct HomeWhoLegend: View {
    var body: some View {
        HStack(spacing: 14) {
            HStack(spacing: 6) { Circle().fill(HomeInk.people).frame(width: 8, height: 8); Text("People") }
            HStack(spacing: 6) { RoundedRectangle(cornerRadius: 2).fill(HomeInk.agents).frame(width: 8, height: 8); Text("Agents") }
        }
        .font(.inter(12)).foregroundStyle(Color.cText2)
        .accessibilityElement(children: .combine)
    }
}

struct HomePeriodSwitch: View {
    var body: some View {
        let ui = HomePageUI.shared
        HStack(spacing: 2) {
            HomeSegment(title: "Days", on: !ui.weekly, says: "The last 30 days") { ui.weekly = false }
            HomeSegment(title: "Weeks", on: ui.weekly, says: "The last 12 weeks") { ui.weekly = true }
        }
        .padding(2).background(Color.cGroupHeader, in: RoundedRectangle(cornerRadius: 7))
    }
}

/// Created and completed over time: two charts on one scale, each bar split by who did it.
struct HomeActivity: View {
    let activity: HomeSummary.Activity
    let wide: Bool
    /// The bar under the pointer, in both charts.
    @State private var picked: Int?

    var body: some View {
        let weekly = HomePageUI.shared.weekly
        let series = weekly ? activity.weeks : activity.days
        let top = AgentActivityGraph.ticks(series.highest).last ?? 1
        let charts = wide ? AnyLayout(HStackLayout(alignment: .top, spacing: 40)) : AnyLayout(VStackLayout(alignment: .leading, spacing: 18))
        VStack(alignment: .leading, spacing: 14) {
            charts {
                HomeBars(title: "Created", series: series, counts: series.created, top: top, weekly: weekly, picked: $picked)
                HomeBars(title: "Completed", series: series, counts: series.completed, top: top, weekly: weekly, picked: $picked)
            }
            HomeWhoLegend()
        }
        .onChange(of: weekly) { picked = nil }
    }
}

private struct HomeBars: View {
    let title: String
    let series: HomeSummary.Series
    let counts: [HomeSummary.Split]
    let top: Int
    let weekly: Bool
    @Binding var picked: Int?

    private static let height: CGFloat = 84
    private static let axis: CGFloat = 30

    var body: some View {
        let shown = picked.flatMap { counts.indices.contains($0) ? $0 : nil }
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 6) {
                Text(title).font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                // The header is the tooltip: it stays put, so nothing covers the bars.
                Text(caption(shown)).font(.inter(12.5)).foregroundStyle(Color.cText2).monospacedDigit().lineLimit(1)
            }
            HStack(alignment: .top, spacing: 6) {
                VStack(alignment: .trailing) {
                    Text(top.formatted(.number.notation(.compactName)))
                    Spacer(minLength: 0)
                    Text("0")
                }
                .font(.inter(10.5)).foregroundStyle(Color.cText3).monospacedDigit()
                .frame(width: Self.axis - 6, height: Self.height + 12, alignment: .trailing).offset(y: -6)
                VStack(spacing: 5) {
                    plot(shown).frame(height: Self.height)
                    HStack {
                        Text(DateText.short(series.starts[0]))
                        Spacer(minLength: 4)
                        Text(weekly ? "This week" : "Today")
                    }
                    .font(.inter(10.5)).foregroundStyle(Color.cText3)
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(title) per \(weekly ? "week" : "day")")
        .accessibilityValue(caption(shown))
        .accessibilityHint("Adjust to go through it step by step.")
        .accessibilityAdjustableAction { direction in
            let at = shown ?? counts.count
            picked = min(max(direction == .increment ? at + 1 : at - 1, 0), counts.count - 1)
        }
    }

    private func plot(_ shown: Int?) -> some View {
        GeometryReader { g in
            let slot = g.size.width / CGFloat(max(1, counts.count))
            // Drawn off the main thread: it takes along what it needs.
            Canvas { @Sendable [counts, top, hair = Tokens.hairline, line = Color.cSeparator] c, size in
                for y in [0, size.height / 2, size.height - hair] { c.fill(Path(CGRect(x: 0, y: y, width: size.width, height: hair)), with: .color(line)) }
                let width = min(24, max(2, slot - 2))
                for (i, n) in counts.enumerated() where n.total > 0 {
                    let x = (CGFloat(i) + 0.5) * slot - width / 2
                    let unit = size.height / CGFloat(max(1, top))
                    // Something never looks like nothing.
                    let people = n.people == 0 ? 0 : max(2, CGFloat(n.people) * unit), agents = n.agents == 0 ? 0 : max(2, CGFloat(n.agents) * unit)
                    let gap: CGFloat = people > 0 && agents > 4 ? 2 : 0
                    c.opacity = shown == nil || shown == i ? 1 : 0.35
                    Self.column(&c, CGRect(x: x, y: size.height - people, width: width, height: people), HomeInk.people, capped: agents == 0)
                    Self.column(&c, CGRect(x: x, y: size.height - people - agents, width: width, height: agents - gap), HomeInk.agents, capped: true)
                }
            }
            .contentShape(Rectangle())
            .onContinuousHover { phase in
                if case .active(let at) = phase { picked = min(max(Int(at.x / slot), 0), counts.count - 1) } else { picked = nil }
            }
        }
    }

    /// Round where the data ends, square where it stands or where the other part goes on.
    private nonisolated static func column(_ c: inout GraphicsContext, _ rect: CGRect, _ color: Color, capped: Bool) {
        guard rect.height > 0 else { return }
        let r = capped ? min(4, rect.width / 2, rect.height) : 0
        c.fill(UnevenRoundedRectangle(topLeadingRadius: r, topTrailingRadius: r).path(in: rect), with: .color(color))
    }

    private func caption(_ i: Int?) -> String {
        guard let i else {
            let sum = HomeSummary.Series.sum(counts)
            return "\(sum.total.formatted()) in the last \(weekly ? "12 weeks" : "30 days")"
        }
        let n = counts[i], last = i == counts.count - 1
        let day = series.starts[i].formatted(.dateTime.weekday(.abbreviated).month(.abbreviated).day())
        let when = weekly ? (last ? "this week so far" : "week of \(DateText.short(series.starts[i]))") : (last ? "today so far" : day)
        return "\(n.total.formatted()) \(when): people \(n.people.formatted()), agents \(n.agents.formatted())"
    }
}
