import SwiftUI
import TangentKit

// The issue search page's own parts (Chrome.swift places them): @ filter suggestions under the
// field, the order menu, and this device's recent searches and issues when nothing is typed.

/// One "@" suggestion: picking it adds a filter condition, as the filter menu would.
struct SearchMention: Identifiable {
    var field: FilterCondition.Field
    var option: FilterOption
    var id: String { field.rawValue + "/" + option.id }
}

extension AppModel {
    /// Fields an "@" token can name, in the order suggestions are listed.
    static let mentionFields: [FilterCondition.Field] = [.team, .assignee, .status, .priority, .label, .project, .cycle, .creator]

    /// Suggestions for the "@…" being typed at the end of the search query: options whose name
    /// (or whose field's name) starts with what follows the "@".
    func searchMentions(limit: Int = 8) -> [SearchMention] {
        guard let typed = SearchText.mention(in: searchQuery) else { return [] }
        let q = SearchText.fold(typed)
        var out: [SearchMention] = []
        for field in Self.mentionFields {
            let fieldHit = !q.isEmpty && SearchText.fold(field.title).hasPrefix(q)
            for option in filterOptions(field) where option.preset == nil && !isFilterOptionOn(field, option) {
                let words = SearchText.words(option.title).map(\.word)
                let full = SearchText.fold(option.title)
                guard q.isEmpty || fieldHit || full.hasPrefix(q) || words.contains(where: { $0.hasPrefix(q) }) else { continue }
                // People appear once, as assignee; "@creator" lists them again as creator.
                if field == .creator, !fieldHit { continue }
                out.append(SearchMention(field: field, option: option))
            }
        }
        // With nothing after "@", a few of each kind rather than every team first.
        if q.isEmpty {
            var perField: [FilterCondition.Field: Int] = [:]
            out = out.filter { perField[$0.field, default: 0] += 1; return perField[$0.field]! <= 2 }
        }
        return Array(out.prefix(limit))
    }

    /// Turns the "@…" token into a filter condition and removes it from the query.
    func pickMention(_ m: SearchMention) {
        searchQuery = SearchText.withoutMention(searchQuery)
        if !searchQuery.isEmpty { searchQuery += " " }
        if !isFilterOptionOn(m.field, m.option) { applyFilterOption(m.field, m.option) }
    }

    /// The search page shows recents while there is nothing to search for.
    var searchShowsRecents: Bool {
        SearchText.withoutMention(searchQuery).trimmingCharacters(in: .whitespaces).isEmpty && viewFilter.isEmpty
    }

    /// Enter in the search field: remember the query on this device.
    func submitSearch() {
        let q = SearchText.withoutMention(searchQuery).trimmingCharacters(in: .whitespaces)
        if !q.isEmpty { workspace.recents.recordSearch(q) }
    }
}

/// Suggestions under the search field while an "@" token is being typed.
struct SearchMentionMenu: View {
    @Environment(AppModel.self) private var app
    @State private var hover: String?

    var body: some View {
        let items = app.searchMentions()
        if SearchText.mention(in: app.searchQuery) != nil {
            VStack(alignment: .leading, spacing: 0) {
                if items.isEmpty {
                    Text("No matching team, person, status or property").font(.inter(12.5)).foregroundStyle(Color.cText3)
                        .padding(.horizontal, 12).frame(height: 34)
                }
                ForEach(Array(items.enumerated()), id: \.element.id) { i, m in
                    Button { app.pickMention(m) } label: {
                        HStack(spacing: 10) {
                            FilterOptionIcon(icon: m.option.icon).frame(width: 16)
                            Text(m.option.title).font(.inter(13)).foregroundStyle(Color.cText).lineLimit(1)
                            Spacer(minLength: 8)
                            Text(m.field.title).font(.inter(12)).foregroundStyle(Color.cText3)
                        }
                        .padding(.horizontal, 12).frame(height: 34)
                        .background((hover ?? items.first?.id) == m.id ? Color.cHover : .clear, in: RoundedRectangle(cornerRadius: 6))
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .onHover { if $0 { hover = m.id } }
                    .id(i)
                }
            }
            .padding(5)
            .frame(width: 340, alignment: .leading)
            .background(RoundedRectangle(cornerRadius: 10).fill(Color.cPanelRaised).shadow(color: .black.opacity(0.18), radius: 18, y: 8))
            .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Color.cBorderStrong.opacity(0.7), lineWidth: 1))
        }
    }
}

/// "Best match ▾": how search results are ordered.
struct SearchSortMenu: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        Menu {
            ForEach(SearchSort.allCases, id: \.self) { s in
                Button { app.searchSort = s } label: {
                    if app.searchSort == s { Label(s.title, systemImage: "checkmark") } else { Text(s.title) }
                }
            }
        } label: {
            HStack(spacing: 5) {
                Text(app.searchSort.title).font(.inter(12.5)).foregroundStyle(Color.cText2)
                Glyph(name: "chevron-down", size: 12).foregroundStyle(Color.cText3)
            }
            .padding(.horizontal, 10).frame(height: 28)
            .background(Color.cPanelRaised, in: Capsule())
            .overlay(Capsule().strokeBorder(Color.cBorder, lineWidth: 1))
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("Order results")
    }
}

/// What the search page shows before anything is typed: recent searches and recently viewed
/// issues, both kept on this device only.
struct SearchRecentsView: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let searches = ws.recents.searches
        let issues = ws.recentIssues(limit: 10)
        if searches.isEmpty && issues.isEmpty {
            PageEmpty(glyph: "search", title: "Search issues",
                      detail: "Type words from a title, description or comment, or an ID like TNG-12. Type @ to filter by team, person or status.", art: .search)
        } else {
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    if !searches.isEmpty {
                        header("Recent searches")
                        ForEach(searches, id: \.self) { q in
                            PageRow(action: { app.searchQuery = q }) {
                                Glyph(name: "history", size: 14).foregroundStyle(Color.cText3)
                                Text(q).font(.inter(13.5)).foregroundStyle(Color.cText)
                                Spacer()
                            }
                        }
                    }
                    if !issues.isEmpty {
                        header("Recently viewed")
                        ForEach(issues) { issue in
                            PageRow(action: { app.open(issue.id) }) {
                                StatusIcon(state: ws.states[issue.stateId], size: 14)
                                Text(ws.identifier(issue)).font(.inter(13)).foregroundStyle(Color.cText3).monospacedDigit()
                                Text(issue.title).font(.inter(13.5, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                                Spacer()
                            }
                        }
                    }
                }
                .padding(.vertical, 6)
            }
        }
    }

    /// The page lists' band (`PageSectionHeader`): its title and the rows under it share the
    /// 20 pt edge, where the plain heading sat 12 pt left of its rows (round 3).
    private func header(_ title: String) -> some View {
        PageSectionHeader(title: title).padding(.top, 6)
    }
}

/// "500 of 671 results": shown when the cap cut the list short.
struct SearchCapNote: View {
    @Environment(AppModel.self) private var app
    var body: some View {
        let shown = app.sections.first?.issues.count ?? 0
        if app.searchTotal > shown {
            Text("Showing the best \(shown) of \(app.searchTotal) matches. Add words or filters to narrow them.")
                .font(.inter(12)).foregroundStyle(Color.cText3)
                .padding(.horizontal, Tokens.pageEdge).frame(height: 26, alignment: .leading)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}
