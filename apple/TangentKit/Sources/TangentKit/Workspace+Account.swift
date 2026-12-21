import Foundation

/// My account: preferences (`user_settings`), my profile, and the rules those preferences apply
/// to every write (self-assigning) and every person shown (full name or handle).
extension Workspace {
    /// My preferences row, if I ever changed one.
    public var mySettingsRow: UserSettings? {
        guard let me = meId else { return nil }
        return userSettings.values.first { $0.userId == me }
    }

    /// My preferences: my row, or the defaults.
    public var mySettings: UserSettings { mySettingsRow ?? UserSettings.defaults(userId: meId ?? "") }

    /// Change some of my preferences (`["theme": "midnight"]`). The first change creates my row.
    public func updateSettings(_ fields: Row) {
        guard let me = meId, !fields.isEmpty else { return }
        if let row = mySettingsRow {
            submit([Mutation(entity: UserSettings.entity, id: row.id, kind: "update", data: fields)])
        } else {
            var data = fields
            data["user_id"] = .string(me)
            submit([Mutation(entity: UserSettings.entity, id: UUID().uuidString.lowercased(), kind: "create", data: data)])
        }
    }

    /// Change my own name, handle or picture (`avatar_url`: a `/api/files/…` URL, or null).
    public func updateProfile(_ fields: Row) {
        guard let me = meId, !fields.isEmpty else { return }
        submit([Mutation(entity: User.entity, id: me, kind: "update", data: fields)])
    }

    /// Why `handle` can't be mine, or nil when it can.
    public func handleProblem(_ handle: String) -> String? {
        guard let h = Handle.clean(handle) else { return "Use 1-32 letters, digits, dots, dashes or underscores, starting with a letter or digit." }
        if users.values.contains(where: { $0.id != meId && $0.handle == h }) { return "Someone else has that handle." }
        return nil
    }

    /// A person as I see them: by full name, or by handle when I chose that (PREF-02).
    func displayed(_ u: User) -> User {
        guard mySettings.nameDisplay == .handle, let h = u.handle, !h.isEmpty else { return u }
        var u = u
        u.name = h
        return u
    }

    /// Adds me as assignee to unassigned issues that these writes move into a started status,
    /// when I asked for that (PREF-13). Writes that set an assignee themselves are left alone.
    func selfAssigned(_ mutations: [Mutation]) -> [Mutation] {
        let settings = mySettings
        guard settings.assignOnStart, let me = meId else { return mutations }
        return mutations.map { m in
            guard m.entity == Issue.entity, m.kind == "update", m.data["assignee_id"] == nil,
                  let to = m.data["state_id"]?.string, let issue = issues[m.id] else { return m }
            let from = states[issue.stateId]?.type, target = states[to]?.type
            guard SelfAssign.assignsOnMove(assignee: issue.assigneeId, from: from, to: target, settings: settings, me: me) else { return m }
            var m = m
            m.data["assignee_id"] = .string(me)
            return m
        }
    }
}
