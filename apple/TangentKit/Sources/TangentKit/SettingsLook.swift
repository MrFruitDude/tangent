import Foundation

/// Layout rules for Settings pages that are plain logic.
public enum ChartAxisLabels {
    /// The category labels a chart's x axis prints: every one when they fit, otherwise every
    /// n-th one starting from the first, so at most `max` are printed and they never overlap.
    /// Settings › Usage printed all 30 daily labels under a 600 pt chart, run together.
    public static func thinned<T>(_ values: [T], max: Int) -> [T] {
        guard max > 0, values.count > max else { return values }
        let step = Int((Double(values.count) / Double(max)).rounded(.up))
        return values.enumerated().filter { $0.offset % step == 0 }.map(\.element)
    }

    /// Category labels under bars that share a plot `width` points wide (a dashboard tile's
    /// chart, round 4): every label is centred under its bar and truncated to `width` (its share
    /// of the plot less `gap`, so neighbours never touch). When a share is narrower than
    /// `minWidth`, only every `step`-th label prints and each printed one may use `step` shares.
    /// At 1040 pt, six assignee names under a 340 pt plot ran into each other and were clipped.
    public static func fit(width: Double, count: Int, gap: Double = 6, minWidth: Double = 34) -> (width: Double, step: Int) {
        guard count > 0, width > 0 else { return (0, 1) }
        let share = width / Double(count)
        let step = share - gap >= minWidth ? 1 : Swift.max(1, Int(((minWidth + gap) / share).rounded(.up)))
        return (Swift.max(0, share * Double(step) - gap), step)
    }

    /// How many labels fit across `width` points when each needs about `labelWidth`.
    public static func fitting(width: Double, labelWidth: Double) -> Int {
        guard labelWidth > 0 else { return 1 }
        return Swift.max(1, Int(width / labelWidth))
    }
}
