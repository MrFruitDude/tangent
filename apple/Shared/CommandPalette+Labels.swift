import SwiftUI
import TangentKit

extension CommandPalette {
    /// The label picker: labels usable on every chosen issue (same-named team labels as one,
    /// archived ones only while an issue still carries them), then, for a name that does not
    /// exist yet, items that create it ("Group/Name" makes the group too) and apply it.
    func labelItems(_ ids: [String]) -> [Item] {
        let ws = app.workspace
        let carried = Set(ids.flatMap { ws.issues[$0]?.labelIds ?? [] })
        var list = ws.pickerLabels(for: ids)
        for id in carried where !list.contains(where: { ws.sameLabel($0.id, id) }) {
            if let l = ws.labels[id] { list.append(l) }
        }
        var items = list.map { label in
            let all = !ids.isEmpty && ids.allSatisfy { ws.issues[$0]?.labelIds.contains { ws.sameLabel($0, label.id) } == true }
            let team = label.teamId.flatMap { ws.teams[$0]?.key }
            return Item(id: label.id, title: ws.labelPath(label), subtitle: label.isArchived ? "Archived" : (label.description ?? team),
                        checked: all, icon: AnyView(LabelDot(color: label.color).frame(width: 16).help(ws.labelTooltip(label.id) ?? ""))) {
                ws.toggleLabel(ids, label.id); return false
            }
        }
        let text = pickerQuery.trimmingCharacters(in: .whitespaces)
        guard !text.isEmpty else { return items }
        let teams = Set(ids.compactMap { ws.issues[$0]?.teamId })
        var scopes: [String?] = []
        if teams.count == 1, let t = teams.first { scopes.append(t) }
        scopes.append(nil)
        var seen = Set<String>()
        for scope in scopes {
            guard case .create(let name, let groupId, let newGroup, let team)? = ws.labelPick(text, teamId: scope) else { continue }
            let key = "\(team ?? "-")/\(groupId ?? newGroup ?? "")/\(name)"
            guard seen.insert(key).inserted else { continue }
            let path = (groupId.flatMap { ws.labels[$0]?.name } ?? newGroup).map { "\($0)/\(name)" } ?? name
            let title = team.flatMap { ws.teams[$0]?.key }.map { "Create label “\(path)” in \($0)" } ?? "Create workspace label “\(path)”"
            items.append(Item(id: "create-label-\(team ?? "workspace")", title: title,
                              subtitle: newGroup.map { "Also creates the single-pick group \($0)" }, icon: icon("plus")) {
                ws.createLabelFromPicker(text, teamId: scope, applyTo: ids)
                return true
            })
        }
        if seen.isEmpty, case .invalid(let why)? = ws.labelPick(text, teamId: teams.count == 1 ? teams.first : nil) {
            items.append(Item(id: "label-invalid", title: "Cannot create “\(text)”", subtitle: why, icon: icon("exclamationmark.circle")) { false })
        }
        return items
    }
}
