import Foundation

// The Reviews list's remembered choices (wave 13 fixes): tab pills reorder by dragging
// (REV-03), exact date ranges (REV-40), and display options and filters kept per person in
// `view_preferences` (view key `reviews`, private to me, synced to my devices) and restored on
// launch. Search text is not kept.

extension ReviewSettings {
    /// The tab order after dragging `tab` onto `target`: `tab` takes `target`'s place and the
    /// others keep their order. An unknown tab leaves the order as it is.
    public static func reorder(_ order: [ReviewTab], moving tab: ReviewTab, onto target: ReviewTab) -> [ReviewTab] {
        guard tab != target, let from = order.firstIndex(of: tab), let to = order.firstIndex(of: target) else { return order }
        var out = order
        out.remove(at: from)
        out.insert(tab, at: to)
        return out
    }
}

extension ReviewTab: Codable {}
extension ReviewGrouping: Codable {}
extension ReviewSort: Codable {}
extension ReviewStatus: Codable {}
extension ReviewDateField: Codable {}

extension ReviewQuery {
    /// The query with `field`'s date filter set to an exact range (nil and nil removes it).
    /// Merged and closed dates turn on "show merged and closed", or the range would hide all.
    public func settingDateRange(_ field: ReviewDateField, from: Date?, to: Date?, calendar: Calendar = .current) -> ReviewQuery {
        var q = self
        q.dates.removeAll { $0.field == field }
        if let f = ReviewDateFilter.range(field, from: from, to: to, calendar: calendar) {
            q.dates.append(f)
            if field == .merged || field == .closed { q.showClosed = true }
        }
        return q
    }

    /// The query with a preset ("in the last week") for `field`.
    public func settingDatePreset(_ field: ReviewDateField, days: Int) -> ReviewQuery {
        var q = self
        q.dates.removeAll { $0.field == field }
        q.dates.append(ReviewDateFilter(field, withinDays: days))
        if field == .merged || field == .closed { q.showClosed = true }
        return q
    }

    /// Search and filters: what decides which pull requests match.
    var matchKey: [String] {
        [text, labels.sorted().joined(separator: ","), authors.sorted().joined(separator: ","), reviewers.sorted().joined(separator: ","),
         repositories.sorted().joined(separator: ","), statuses.map(\.rawValue).sorted().joined(separator: ","), "\(failingChecksOnly)",
         dates.map { "\($0.field.rawValue):\($0.from?.timeIntervalSince1970 ?? -1):\($0.to?.timeIntervalSince1970 ?? -1):\($0.withinDays ?? -1)" }.sorted().joined(separator: ","),
         tab.rawValue]
    }

    /// Whether a notice about the last lookup ("owner/repo#12 isn't in your reviews") goes away
    /// when the query changes from `old` to this: it does once search, filters or tab change.
    public func clearsNotice(from old: ReviewQuery) -> Bool { matchKey != old.matchKey }

    /// What is kept between launches: everything but the search text.
    public var remembered: ReviewQuery {
        var q = self
        q.text = ""
        return q
    }
}

/// `ReviewQuery` as stored in `view_preferences.display`. Unknown or missing keys fall back to
/// the defaults, so older or newer apps read each other's rows.
struct ReviewDisplayJSON: Codable {
    struct DateJSON: Codable {
        var field: ReviewDateField
        var from: String?
        var to: String?
        var withinDays: Int?
    }

    var reviewTab: ReviewTab?
    var reviewGrouping: ReviewGrouping?
    var reviewSubgrouping: ReviewGrouping?
    var reviewSort: ReviewSort?
    var finishedLast: Bool?
    var showDrafts: Bool?
    var showClosed: Bool?
    var showSnoozed: Bool?
    var showRepository: Bool?
    var showChecks: Bool?
    var showPreview: Bool?
    var showLabels: Bool?
    var showSize: Bool?
    var labels: [String]?
    var authors: [String]?
    var reviewers: [String]?
    var repositories: [String]?
    var statuses: [String]?
    var failingChecksOnly: Bool?
    var dates: [DateJSON]?

    init(_ q: ReviewQuery) {
        reviewTab = q.tab; reviewGrouping = q.grouping; reviewSubgrouping = q.subgrouping; reviewSort = q.sort
        finishedLast = q.finishedLast; showDrafts = q.showDrafts; showClosed = q.showClosed; showSnoozed = q.showSnoozed
        showRepository = q.showRepository; showChecks = q.showChecks; showPreview = q.showPreview; showLabels = q.showLabels; showSize = q.showSize
        labels = q.labels.sorted(); authors = q.authors.sorted(); reviewers = q.reviewers.sorted(); repositories = q.repositories.sorted()
        statuses = q.statuses.map(\.rawValue).sorted(); failingChecksOnly = q.failingChecksOnly
        dates = q.dates.map { DateJSON(field: $0.field, from: $0.from.map(Dates.fractional.string(from:)), to: $0.to.map(Dates.fractional.string(from:)), withinDays: $0.withinDays) }
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        func opt<T: Decodable>(_ k: CodingKeys) -> T? { (try? c.decodeIfPresent(T.self, forKey: k)) ?? nil }
        reviewTab = opt(.reviewTab); reviewGrouping = opt(.reviewGrouping); reviewSubgrouping = opt(.reviewSubgrouping); reviewSort = opt(.reviewSort)
        finishedLast = opt(.finishedLast); showDrafts = opt(.showDrafts); showClosed = opt(.showClosed); showSnoozed = opt(.showSnoozed)
        showRepository = opt(.showRepository); showChecks = opt(.showChecks); showPreview = opt(.showPreview); showLabels = opt(.showLabels); showSize = opt(.showSize)
        labels = opt(.labels); authors = opt(.authors); reviewers = opt(.reviewers); repositories = opt(.repositories)
        statuses = opt(.statuses); failingChecksOnly = opt(.failingChecksOnly)
        // A bad date entry drops only itself.
        if let raw: [JSON] = opt(.dates) {
            dates = raw.compactMap { ViewJSON.decode(DateJSON.self, JSONCoding.encodeString($0)) }
        }
    }

    var query: ReviewQuery {
        var q = ReviewQuery()
        q.tab = reviewTab ?? q.tab; q.grouping = reviewGrouping ?? q.grouping; q.subgrouping = reviewSubgrouping ?? q.subgrouping; q.sort = reviewSort ?? q.sort
        q.finishedLast = finishedLast ?? q.finishedLast; q.showDrafts = showDrafts ?? q.showDrafts; q.showClosed = showClosed ?? q.showClosed; q.showSnoozed = showSnoozed ?? q.showSnoozed
        q.showRepository = showRepository ?? q.showRepository; q.showChecks = showChecks ?? q.showChecks; q.showPreview = showPreview ?? q.showPreview
        q.showLabels = showLabels ?? q.showLabels; q.showSize = showSize ?? q.showSize
        q.labels = Set(labels ?? []); q.authors = Set(authors ?? []); q.reviewers = Set(reviewers ?? []); q.repositories = Set(repositories ?? [])
        q.statuses = Set((statuses ?? []).compactMap(ReviewStatus.init(rawValue:))); q.failingChecksOnly = failingChecksOnly ?? false
        q.dates = (dates ?? []).compactMap { d in
            let f = Dates.parse(d.from), t = Dates.parse(d.to)
            guard d.withinDays != nil || f != nil || t != nil else { return nil }
            return ReviewDateFilter(d.field, from: f, to: t, withinDays: d.withinDays)
        }
        return q
    }
}

extension Workspace {
    public static let reviewDisplayKey = "reviews"

    private var reviewDisplayRow: ViewPreference? {
        guard let me = meId else { return nil }
        return viewPreferences.values.first { $0.viewKey == Self.reviewDisplayKey && $0.userId == me }
    }

    /// My saved Reviews display options and filters (nil until I change something).
    public var reviewDisplay: ReviewQuery? {
        reviewDisplayRow.flatMap { ViewJSON.decode(ReviewDisplayJSON.self, JSONCoding.encodeString($0.display))?.query }
    }

    /// Keeps the Reviews list's display options and filters (not the search text) for me.
    /// Writes only when something changed.
    public func setReviewDisplay(_ q: ReviewQuery) {
        guard let me = meId else { return }
        let json = Self.parseObject(ViewJSON.encode(ReviewDisplayJSON(q.remembered)))
        if let row = reviewDisplayRow {
            guard row.display != json else { return }
            submit([Mutation(entity: ViewPreference.entity, id: row.id, kind: "update", data: ["display": json])])
        } else {
            guard q.remembered != ReviewQuery() else { return }
            submit([Mutation(entity: ViewPreference.entity, id: UUID().uuidString.lowercased(), kind: "create",
                             data: ["view_key": .string(Self.reviewDisplayKey), "user_id": .string(me), "display": json])])
        }
    }
}
