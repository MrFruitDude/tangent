import Foundation

/// How exact a project date is. The server stores the first day of the period for a start
/// date and the last day for a target date, so plain `YYYY-MM-DD` comparisons keep working.
public enum DateResolution: String, CaseIterable, Sendable {
    case year, half, quarter, month, day

    public var title: String {
        switch self {
        case .year: "Year"
        case .half: "Half-year"
        case .quarter: "Quarter"
        case .month: "Month"
        case .day: "Day"
        }
    }
}

/// Fuzzy (period) dates on `YYYY-MM-DD` strings, without time zones.
public enum FuzzyDate {
    static func parts(_ day: String) -> (y: Int, m: Int, d: Int)? {
        let p = day.split(separator: "-").compactMap { Int($0) }
        guard p.count == 3, (1...12).contains(p[1]), (1...31).contains(p[2]) else { return nil }
        return (p[0], p[1], p[2])
    }

    static func format(_ y: Int, _ m: Int, _ d: Int) -> String { String(format: "%04d-%02d-%02d", y, m, d) }

    static func daysIn(_ y: Int, _ m: Int) -> Int {
        switch m {
        case 2: (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 ? 29 : 28
        case 4, 6, 9, 11: 30
        default: 31
        }
    }

    /// The month (1-12) the workspace's fiscal year starts (TEAM-03). The app sets it from the
    /// synced workspace row; quarters, halves and years count from it. 1 is the calendar year.
    nonisolated(unsafe) public static var fiscalStartMonth = 1

    static func clampFiscal(_ f: Int) -> Int { (1...12).contains(f) ? f : 1 }

    /// Months since year 0 of the first month of the period `(y, m)` falls in.
    static func periodStart(_ y: Int, _ m: Int, _ r: DateResolution, _ fiscal: Int) -> Int {
        let idx = y * 12 + (m - 1)
        let months = r.months
        guard months > 1 else { return idx }
        let into = ((m - fiscal) % 12 + 12) % 12
        return idx - into + into / months * months
    }

    static func ym(_ idx: Int) -> (y: Int, m: Int) {
        let y = idx >= 0 ? idx / 12 : (idx - 11) / 12
        return (y, idx - y * 12 + 1)
    }

    /// The fiscal year `day` falls in, named after the calendar year it ends in (April 2026 to
    /// March 2027 is FY2027). With a January start it is the calendar year.
    public static func fiscalYear(of day: String, fiscalStart: Int = fiscalStartMonth) -> Int? {
        guard let (y, m, _) = parts(day) else { return nil }
        let f = clampFiscal(fiscalStart)
        let (sy, _) = ym(periodStart(y, m, .year, f))
        return f == 1 ? sy : sy + 1
    }

    /// The first (`end == false`) or last day of the period `day` falls in. Mirrors the server.
    public static func snap(_ day: String, _ r: DateResolution, end: Bool, fiscalStart: Int = fiscalStartMonth) -> String {
        guard r != .day, let (y, m, _) = parts(day) else { return day }
        let first = periodStart(y, m, r, clampFiscal(fiscalStart))
        if !end { let (fy, fm) = ym(first); return format(fy, fm, 1) }
        let (ly, lm) = ym(first + r.months - 1)
        return format(ly, lm, daysIn(ly, lm))
    }

    /// "2027", "H2 2027", "Q3 2027", "Aug 2027"; with a fiscal year that does not start in
    /// January, "FY2027", "H1 FY2027", "Q4 FY2027". Nil for an exact day (the app formats those).
    public static func label(_ day: String, _ r: DateResolution, fiscalStart: Int = fiscalStartMonth) -> String? {
        guard let (y, m, _) = parts(day) else { return nil }
        let f = clampFiscal(fiscalStart)
        if r == .month { return "\(monthNames[m - 1]) \(y)" }
        if r == .day { return nil }
        let into = ((m - f) % 12 + 12) % 12
        let year = f == 1 ? "\(y)" : "FY\(fiscalYear(of: day, fiscalStart: f) ?? y)"
        switch r {
        case .year: return year
        case .half: return "H\(into / 6 + 1) \(year)"
        case .quarter: return "Q\(into / 3 + 1) \(year)"
        default: return nil
        }
    }

    /// First days of the periods in a fiscal year (`fiscalYear` as `fiscalYear(of:)` names it),
    /// for the date picker.
    public static func periodStarts(fiscalYear: Int, _ r: DateResolution, fiscalStart: Int = fiscalStartMonth) -> [String] {
        let f = clampFiscal(fiscalStart)
        let startYear = f == 1 ? fiscalYear : fiscalYear - 1
        let first = startYear * 12 + (f - 1)
        let step = r == .day ? 12 : r.months
        return stride(from: 0, to: 12, by: step).map { let (y, m) = ym(first + $0); return format(y, m, 1) }
    }

    static let monthNames = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]

    /// The period a date falls in at a resolution, as a sortable key and a title, for grouping
    /// projects by target ("Q1 2027"). `.day` groups by month.
    public static func period(_ day: String, _ r: DateResolution) -> (key: String, title: String)? {
        guard let (y, m, _) = parts(day) else { return nil }
        let res: DateResolution = r == .day ? .month : r
        let (fy, fm) = ym(periodStart(y, m, res, clampFiscal(fiscalStartMonth)))
        // Coarser periods sort before the finer ones that start with them.
        let rank = ["year": 0, "half": 1, "quarter": 2, "month": 3][res.rawValue] ?? 3
        return (format(fy, fm, 1) + "-\(rank)", label(day, res) ?? day)
    }
}

extension DateResolution {
    /// How many months one period spans (0 for a day).
    var months: Int {
        switch self {
        case .year: 12
        case .half: 6
        case .quarter: 3
        case .month: 1
        case .day: 0
        }
    }
}
