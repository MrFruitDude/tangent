import Foundation

/// Snooze and reminder times (INBOX-11): a short list of presets, or a typed phrase.
///
/// Phrases are whole words; a word cut short does not match ("next quar" is not "next quarter").
/// Understood, case-insensitive, with an optional time ("10am", "10:30 pm", "15:00", "at 3pm",
/// "noon", "midnight") after any day:
/// - relative: "in 2 hours", "for 3 weeks", "2 days", "a month", "in one quarter"
/// - words: "later today", "tonight", "tomorrow", "next week", "next month", "next quarter",
///   "next year", "this weekend", a weekday ("friday", "next monday"). "Later today" and
///   "tonight" never mean tomorrow (late in the day they mean in 3 hours or in an hour, or
///   nothing); "this weekend" on a Saturday or Sunday means the current weekend
/// - dates: "Jan 3", "jan 3rd 10am", "3 january 2027", "2027-01-15", a month alone ("march": its
///   first day), each optionally after "until", "til", "till", "on" or "by"
/// - a time alone: today at that time, or tomorrow when it has passed
/// A day without a time means 9:00 in `calendar`'s time zone. A date without a year that has
/// already passed means next year's.
public enum NaturalTime {
    public struct Preset: Hashable, Sendable {
        public var title: String
        public var date: Date
    }

    /// The hour a day without a time lands on.
    public static let defaultHour = 9

    /// The preset intervals of the snooze and reminder menus.
    public static func presets(now: Date = Date(), calendar: Calendar = .current) -> [Preset] {
        var out: [Preset] = [Preset(title: "In 1 hour", date: now.addingTimeInterval(3600))]
        if let later = parse("later today", now: now, calendar: calendar), calendar.isDate(later, inSameDayAs: now) {
            out.append(Preset(title: "Later today", date: later))
        }
        for (title, phrase) in [("Tomorrow", "tomorrow"), ("Next week", "next week"), ("In 2 weeks", "in 2 weeks"), ("Next month", "next month")] {
            if let d = parse(phrase, now: now, calendar: calendar) { out.append(Preset(title: title, date: d)) }
        }
        return out
    }

    /// The moment a phrase means, or nil when it is not understood or lies in the past.
    public static func parse(_ text: String, now: Date = Date(), calendar: Calendar = .current) -> Date? {
        var tokens = text.lowercased()
            .replacingOccurrences(of: ",", with: " ")
            .split(whereSeparator: { $0.isWhitespace }).map(String.init)
        guard !tokens.isEmpty else { return nil }
        let time = takeTime(&tokens)
        if time.found && time.value == nil { return nil } // a malformed time
        guard let date = day(tokens, time: time.value, now: now, calendar: calendar) else { return nil }
        return date > now ? date : nil
    }

    // MARK: Time of day

    /// Removes a trailing time from `tokens`: whether one was there, and its value (nil when
    /// malformed).
    private static func takeTime(_ tokens: inout [String]) -> (found: Bool, value: (h: Int, m: Int)?) {
        func strip() { if tokens.last == "at" { tokens.removeLast() } }
        guard let last = tokens.last else { return (false, nil) }
        if last == "noon" { tokens.removeLast(); strip(); return (true, (12, 0)) }
        if last == "midnight" { tokens.removeLast(); strip(); return (true, (0, 0)) }
        // "10am", "10:30pm"
        for suffix in ["am", "pm"] where last.hasSuffix(suffix) && last.count > 2 {
            let core = String(last.dropLast(2))
            guard core.first?.isNumber == true else { return (false, nil) }
            tokens.removeLast(); strip()
            return (true, clock(core, meridiem: suffix))
        }
        // "10 am", "10:30 pm"
        if (last == "am" || last == "pm"), tokens.count >= 2, tokens[tokens.count - 2].first?.isNumber == true {
            let core = tokens[tokens.count - 2]
            tokens.removeLast(2); strip()
            return (true, clock(core, meridiem: last))
        }
        // "15:00"
        if last.contains(":"), last.first?.isNumber == true {
            tokens.removeLast(); strip()
            return (true, clock(last, meridiem: nil))
        }
        // "at 3": an hour after "at" (1-6 means the afternoon)
        if tokens.count >= 2, tokens[tokens.count - 2] == "at", let h = Int(last), (0...23).contains(h) {
            tokens.removeLast(2)
            return (true, (h >= 1 && h <= 6 ? h + 12 : h, 0))
        }
        return (false, nil)
    }

    private static func clock(_ core: String, meridiem: String?) -> (h: Int, m: Int)? {
        let parts = core.split(separator: ":", omittingEmptySubsequences: false)
        guard parts.count <= 2, let h = Int(parts[0]) else { return nil }
        let m = parts.count == 2 ? Int(parts[1]) : 0
        guard let m, (0...59).contains(m), parts.count == 1 || parts[1].count == 2 else { return nil }
        switch meridiem {
        case "am": guard (1...12).contains(h) else { return nil }; return (h == 12 ? 0 : h, m)
        case "pm": guard (1...12).contains(h) else { return nil }; return (h == 12 ? 12 : h + 12, m)
        default: guard (0...23).contains(h) else { return nil }; return (h, m)
        }
    }

    // MARK: Day

    private static let numberWords: [String: Int] = [
        "a": 1, "an": 1, "one": 1, "two": 2, "three": 3, "four": 4, "five": 5, "six": 6,
        "seven": 7, "eight": 8, "nine": 9, "ten": 10, "eleven": 11, "twelve": 12,
    ]
    private static let units: [String: Calendar.Component] = [
        "minute": .minute, "minutes": .minute, "min": .minute, "mins": .minute,
        "hour": .hour, "hours": .hour, "hr": .hour, "hrs": .hour,
        "day": .day, "days": .day, "week": .weekOfYear, "weeks": .weekOfYear,
        "month": .month, "months": .month, "year": .year, "years": .year,
        "quarter": .quarter, "quarters": .quarter,
    ]
    private static let months: [String: Int] = [
        "jan": 1, "january": 1, "feb": 2, "february": 2, "mar": 3, "march": 3, "apr": 4, "april": 4,
        "may": 5, "jun": 6, "june": 6, "jul": 7, "july": 7, "aug": 8, "august": 8,
        "sep": 9, "sept": 9, "september": 9, "oct": 10, "october": 10, "nov": 11, "november": 11, "dec": 12, "december": 12,
    ]
    private static let weekdays: [String: Int] = [
        "sunday": 1, "sun": 1, "monday": 2, "mon": 2, "tuesday": 3, "tue": 3, "tues": 3, "wednesday": 4, "wed": 4,
        "thursday": 5, "thu": 5, "thurs": 5, "friday": 6, "fri": 6, "saturday": 7, "sat": 7,
    ]

    private static func at(_ day: Date, _ time: (h: Int, m: Int)?, _ calendar: Calendar) -> Date? {
        let t = time ?? (defaultHour, 0)
        return calendar.date(bySettingHour: t.h, minute: t.m, second: 0, of: day)
    }

    private static func day(_ tokens: [String], time: (h: Int, m: Int)?, now: Date, calendar cal: Calendar) -> Date? {
        var tokens = tokens
        let today = cal.startOfDay(for: now)
        if tokens.isEmpty {
            // A time alone: today, or tomorrow once it has passed.
            guard let time, let d = at(today, time, cal) else { return nil }
            return d > now ? d : cal.date(byAdding: .day, value: 1, to: d)
        }
        // Relative: "in 2 weeks", "for 3 days", "2 hours", "a month".
        var rel = tokens
        if rel.first == "in" || rel.first == "for" { rel.removeFirst() }
        if rel.count == 2, let n = Int(rel[0]) ?? numberWords[rel[0]], n > 0, let unit = units[rel[1]] {
            switch unit {
            case .minute, .hour:
                guard time == nil else { return nil }
                return cal.date(byAdding: unit, value: n, to: now)
            case .quarter:
                return cal.date(byAdding: .month, value: 3 * n, to: today).flatMap { at($0, time, cal) }
            default:
                return cal.date(byAdding: unit, value: n, to: today).flatMap { at($0, time, cal) }
            }
        }
        let phrase = tokens.joined(separator: " ")
        switch phrase {
        case "today", "later today":
            if let time { return at(today, time, cal) }
            // 18:00, or in three hours once that is close; never tomorrow (then nothing, and
            // the "Later today" preset is left out too).
            let six = at(today, (18, 0), cal)!
            if six > now.addingTimeInterval(1800) { return six }
            return sameDay(now.addingTimeInterval(3 * 3600), now, cal)
        case "tonight", "this evening":
            if let time { return at(today, time, cal) }
            // 20:00, or in an hour once the evening has begun; never tomorrow.
            let eight = at(today, (20, 0), cal)!
            if eight > now { return eight }
            return sameDay(now.addingTimeInterval(3600), now, cal)
        case "tomorrow", "tmrw":
            return cal.date(byAdding: .day, value: 1, to: today).flatMap { at($0, time, cal) }
        case "next week":
            return nextWeekday(2, after: today, cal).flatMap { at($0, time, cal) }
        case "weekend", "this weekend", "the weekend":
            // On a Saturday or Sunday this weekend is the current one: the next of its days
            // still ahead at that time, or nothing once it has passed (never next week's).
            let weekday = cal.component(.weekday, from: today)
            if weekday == 7 || weekday == 1 {
                for ahead in weekday == 7 ? [0, 1] : [0] {
                    if let d = cal.date(byAdding: .day, value: ahead, to: today).flatMap({ at($0, time, cal) }), d > now { return d }
                }
                return nil
            }
            return nextWeekday(7, after: today, cal).flatMap { at($0, time, cal) }
        case "next month":
            let c = cal.dateComponents([.year, .month], from: today)
            return cal.date(from: DateComponents(year: c.year, month: (c.month ?? 1) + 1, day: 1)).flatMap { at($0, time, cal) }
        case "next quarter":
            let c = cal.dateComponents([.year, .month], from: today)
            let q = ((c.month ?? 1) - 1) / 3 // 0-3
            return cal.date(from: DateComponents(year: c.year, month: (q + 1) * 3 + 1, day: 1)).flatMap { at($0, time, cal) }
        case "next year":
            let y = cal.component(.year, from: today)
            return cal.date(from: DateComponents(year: y + 1, month: 1, day: 1)).flatMap { at($0, time, cal) }
        default: break
        }
        // Weekdays: "friday", "next friday", "this friday", "on friday".
        var wd = tokens
        if ["next", "this", "on", "until", "til", "till", "by"].contains(wd.first ?? "") { wd.removeFirst() }
        if wd.count == 1, let w = weekdays[wd[0]] {
            return nextWeekday(w, after: today, cal).flatMap { at($0, time, cal) }
        }
        // Dates, optionally after "until", "til", "till", "on" or "by".
        if ["until", "til", "till", "on", "by"].contains(tokens.first ?? "") { tokens.removeFirst() }
        return absolute(tokens, time: time, now: now, cal)
    }

    /// `date` when it falls on the same calendar day as `now`, else nil.
    private static func sameDay(_ date: Date, _ now: Date, _ cal: Calendar) -> Date? {
        cal.isDate(date, inSameDayAs: now) ? date : nil
    }

    /// The first day after `day` that falls on `weekday` (1 Sunday … 7 Saturday).
    private static func nextWeekday(_ weekday: Int, after day: Date, _ cal: Calendar) -> Date? {
        let current = cal.component(.weekday, from: day)
        var ahead = (weekday - current + 7) % 7
        if ahead == 0 { ahead = 7 }
        return cal.date(byAdding: .day, value: ahead, to: day)
    }

    private static func dayNumber(_ s: String) -> Int? {
        var s = s
        for suffix in ["st", "nd", "rd", "th"] where s.hasSuffix(suffix) && s.count > 2 { s.removeLast(2) }
        guard let n = Int(s), (1...31).contains(n) else { return nil }
        return n
    }

    private static func absolute(_ tokens: [String], time: (h: Int, m: Int)?, now: Date, _ cal: Calendar) -> Date? {
        var year: Int?, month: Int?, day: Int?
        switch tokens.count {
        case 1:
            let t = tokens[0]
            if let m = months[t] { month = m; day = 1 }
            else {
                // 2027-01-15
                let p = t.split(separator: "-")
                guard p.count == 3, p[0].count == 4, let y = Int(p[0]), let m = Int(p[1]), let d = Int(p[2]) else { return nil }
                (year, month, day) = (y, m, d)
            }
        case 2, 3:
            if let m = months[tokens[0]], let d = dayNumber(tokens[1]) { (month, day) = (m, d) }
            else if let d = dayNumber(tokens[0]), let m = months[tokens[1]] { (month, day) = (m, d) }
            else if tokens.count == 2, let m = months[tokens[0]], let y = Int(tokens[1]), tokens[1].count == 4 { (year, month, day) = (y, m, 1) }
            else { return nil }
            if tokens.count == 3 {
                guard tokens[2].count == 4, let y = Int(tokens[2]) else { return nil }
                year = y
            }
        default: return nil
        }
        guard let month, let day, (1...12).contains(month) else { return nil }
        func make(_ y: Int) -> Date? {
            let comps = DateComponents(year: y, month: month, day: day)
            guard let d = cal.date(from: comps), cal.component(.day, from: d) == day, cal.component(.month, from: d) == month else { return nil }
            return at(d, time, cal)
        }
        if let year { return make(year) }
        let y = cal.component(.year, from: now)
        guard let d = make(y) else { return nil }
        return d > now ? d : make(y + 1)
    }
}
