import SwiftUI

/// A channel's access rules and groups, edited as one document.
struct ChannelPrivilegesModal: View {
    let store: MumbleStore
    let channel: ChannelInfo
    @State private var base: ChannelAcl?
    @State private var draft: ChannelAcl?
    @State private var tab = Tab.rules
    @State private var rule: Int?
    @State private var group: Int?
    @State private var newGroup = ""
    @State private var isSaving = false
    @State private var problem: String?

    private enum Tab { case rules, groups }

    private var mayWrite: Bool { store.mayEditAccessRules(in: channel.id) }
    private var permissions: [ChannelPermission] { ChannelPermission.allCases.filter { channel.id == 0 || $0.rawValue < 0x10000 } }

    var body: some View {
        DialogFrame(title: "Access Rules of \(channel.name)", subtitle: "Rules are applied from top to bottom; later ones win.", icon: "lock.shield", tint: store.accentTint,
                    isLoading: isSaving || store.aclState == .loading, reload: { problem = nil; base = nil; draft = nil; store.requestChannelAcl(channelId: channel.id) }) {
            VStack(alignment: .leading, spacing: 12) {
                if let text = store.aclState.problem {
                    ContentUnavailableView("Can't Load the Rules", systemImage: "exclamationmark.triangle", description: Text(verbatim: text))
                } else if draft == nil {
                    ProgressView("Loading the rules…").frame(maxWidth: .infinity, maxHeight: .infinity)
                } else {
                    Picker("Show", selection: $tab) {
                        Text("Rules").tag(Tab.rules)
                        Text("Groups").tag(Tab.groups)
                    }
                    .pickerStyle(.segmented)
                    .labelsHidden()
                    if tab == .rules { rules } else { groups }
                }
                if let problem { ProblemLabel(problem) }
                HStack {
                    if !mayWrite { Text("You may look at these rules but not change them.").foregroundStyle(.secondary) }
                    Spacer()
                    Button("Revert") { draft = base; rule = nil; group = nil }.disabled(draft == base || isSaving)
                    Button("Save Changes", action: save).buttonStyle(.borderedProminent).disabled(!mayWrite || draft == base || isSaving)
                }
            }
            .padding(20)
        }
        .frame(minWidth: 680, idealWidth: 760, minHeight: 480, idealHeight: 580)
        .interactiveDismissDisabled(draft != base)
        .onAppear { store.requestChannelAcl(channelId: channel.id) }
        .onDisappear { store.aclChannelId = nil }
        .onChange(of: store.channelAcl) { _, acl in
            // Our own edits stay; the server's version appears after Revert.
            guard let acl, acl.channelId == channel.id else { return }
            if draft == base { draft = acl; rule = nil; group = nil }
            base = acl
            store.queryUsers(ids: acl.entries.compactMap(\.userId) + acl.groups.flatMap { $0.add + $0.remove + $0.inheritedMembers })
        }
    }

    private func save() {
        guard let draft else { return }
        problem = store.problem(with: draft)
        guard problem == nil else { return }
        isSaving = true
        let id = store.setChannelAcl(draft)
        Task {
            let outcome = await store.outcome(of: id)
            isSaving = false
            if let text = outcome.problem { problem = text } else { base = draft; store.requestChannelAcl(channelId: channel.id) }
        }
    }

    private func name(ofUser id: UInt32) -> String {
        store.resolvedUserNames[id] ?? store.registeredUsers.first { $0.userId == id }?.name ?? store.users.first { $0.userId == id }?.name ?? "#\(id)"
    }

    // MARK: Rules

    private var isRuleEditable: Bool { mayWrite && rule.flatMap { index in draft.map { $0.entries.indices.contains(index) && !$0.entries[index].inherited } } ?? false }

    private func title(_ entry: ChannelAclEntry) -> String {
        entry.userId.map(name(ofUser:)) ?? GroupText.title(entry.group ?? "all")
    }

    private var rules: some View {
        VStack(alignment: .leading, spacing: 10) {
            Toggle("Also use the rules of the channel above", isOn: Binding(get: { draft?.inheritAcls ?? true }, set: { draft?.inheritAcls = $0 }))
                .disabled(!mayWrite || channel.id == 0)
            HSplitView {
                VStack(spacing: 6) {
                    List(selection: $rule) {
                        ForEach(Array((draft?.entries ?? []).enumerated()), id: \.offset) { index, entry in
                            HStack {
                                Image(systemName: entry.userId == nil ? "person.2" : "person").accessibilityHidden(true)
                                Text(verbatim: title(entry))
                                Spacer()
                                if entry.inherited { Text("inherited").font(.caption).foregroundStyle(.secondary) }
                            }
                            .tag(index)
                        }
                    }
                    HStack {
                        Menu("Add") {
                            Section("Group") {
                                ForEach(GroupText.common + (draft?.groups.map(\.name).filter { !GroupText.common.contains($0) } ?? []), id: \.self) { name in
                                    Button { addRule(user: nil, group: name) } label: { Text(verbatim: GroupText.title(name)) }
                                }
                            }
                            Section("Registered User") {
                                ForEach(store.users.filter { ($0.userId ?? 0) > 0 }, id: \.sessionId) { user in
                                    Button { addRule(user: user.userId, group: nil) } label: { Text(verbatim: user.name) }
                                }
                            }
                        }
                        .fixedSize()
                        Spacer()
                        Button { moveRule(-1) } label: { Image(systemName: "chevron.up") }.accessibilityLabel("Move up").disabled(!canMove(-1))
                        Button { moveRule(1) } label: { Image(systemName: "chevron.down") }.accessibilityLabel("Move down").disabled(!canMove(1))
                        Button { if let index = rule { rule = nil; draft?.entries.remove(at: index) } } label: { Image(systemName: "minus") }
                            .accessibilityLabel("Remove rule").disabled(!isRuleEditable)
                    }
                    .disabled(!mayWrite)
                }
                .frame(minWidth: 220, idealWidth: 250)
                Group {
                    if let index = rule, let entry = draft?.entries.indices.contains(index) == true ? draft?.entries[index] : nil {
                        Form {
                            Section("Applies To") {
                                UserOrGroupField(store: store, userId: entry.userId, group: entry.group ?? "all", name: name(ofUser:)) { user, group in
                                    draft?.entries[index].userId = user
                                    draft?.entries[index].group = group
                                }
                                Toggle("This channel", isOn: bool(index, \.applyHere))
                                Toggle("Channels below it", isOn: bool(index, \.applySubs))
                            }
                            Section("Permissions") {
                                ForEach(permissions, id: \.rawValue) { permission in
                                    Picker(selection: decision(index, permission.rawValue)) {
                                        Text("Unchanged").tag(0)
                                        Text("Allow").tag(1)
                                        Text("Deny").tag(2)
                                    } label: { Text(verbatim: permission.title) }
                                }
                            }
                        }
                        .formStyle(.grouped)
                        .disabled(!isRuleEditable)
                    } else {
                        ContentUnavailableView("Select a Rule", systemImage: "list.bullet.rectangle")
                    }
                }
                .frame(minWidth: 340, maxWidth: .infinity, maxHeight: .infinity)
            }
        }
    }

    private func addRule(user: UInt32?, group: String?) {
        draft?.entries.append(ChannelAclEntry(applyHere: true, applySubs: true, inherited: false, userId: user, group: group, grant: 0, deny: 0))
        rule = draft.map { $0.entries.count - 1 }
    }
    private func canMove(_ offset: Int) -> Bool {
        guard isRuleEditable, let rule, let entries = draft?.entries, entries.indices.contains(rule + offset) else { return false }
        return !entries[rule + offset].inherited
    }
    private func moveRule(_ offset: Int) {
        guard canMove(offset), let index = rule else { return }
        draft?.entries.swapAt(index, index + offset)
        rule = index + offset
    }
    private func bool(_ index: Int, _ key: WritableKeyPath<ChannelAclEntry, Bool>) -> Binding<Bool> {
        Binding(get: { draft?.entries.indices.contains(index) == true ? draft?.entries[index][keyPath: key] ?? false : false }, set: { draft?.entries[index][keyPath: key] = $0 })
    }
    private func decision(_ index: Int, _ bit: UInt32) -> Binding<Int> {
        Binding(get: {
            guard let draft, draft.entries.indices.contains(index) else { return 0 }
            return draft.entries[index].deny & bit != 0 ? 2 : draft.entries[index].grant & bit != 0 ? 1 : 0
        }, set: { value in
            draft?.entries[index].grant &= ~bit
            draft?.entries[index].deny &= ~bit
            if value == 1 { draft?.entries[index].grant |= bit }
            if value == 2 { draft?.entries[index].deny |= bit }
        })
    }

    // MARK: Groups

    private var groups: some View {
        HSplitView {
            VStack(spacing: 6) {
                List(selection: $group) {
                    ForEach(Array((draft?.groups ?? []).enumerated()), id: \.offset) { index, group in
                        HStack {
                            Text(verbatim: group.name)
                            Spacer()
                            if group.inherited { Text("inherited").font(.caption).foregroundStyle(.secondary) }
                        }
                        .tag(index)
                    }
                }
                HStack {
                    TextField("New group", text: $newGroup).onSubmit(addGroup)
                    Button("Add", action: addGroup).disabled(!isNewGroupValid)
                    Button { removeGroup() } label: { Image(systemName: "minus") }.accessibilityLabel("Remove group").disabled(!canRemoveGroup)
                }
                .disabled(!mayWrite)
            }
            .frame(minWidth: 220, idealWidth: 250)
            Group {
                if let index = group, draft?.groups.indices.contains(index) == true, let selected = draft?.groups[index] {
                    GroupEditor(store: store, group: Binding(get: { draft?.groups.indices.contains(index) == true ? draft?.groups[index] ?? selected : selected },
                                                            set: { draft?.groups[index] = $0 }), name: name(ofUser:))
                        .id(index)
                        .disabled(!mayWrite)
                } else {
                    ContentUnavailableView("Select a Group", systemImage: "person.2")
                }
            }
            .frame(minWidth: 340, maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    private var isNewGroupValid: Bool {
        let name = newGroup.trimmingCharacters(in: .whitespaces)
        return !name.isEmpty && !GroupText.reserved.contains(name) && draft?.groups.contains { $0.name == name } == false
    }
    private func addGroup() {
        guard isNewGroupValid else { return }
        draft?.groups.append(ChannelAclGroup(name: newGroup.trimmingCharacters(in: .whitespaces), inherited: false, inherit: true, inheritable: true, add: [], remove: [], inheritedMembers: []))
        newGroup = ""
        group = draft.map { $0.groups.count - 1 }
    }
    /// A group that comes from above can't be removed here, only changed.
    private var canRemoveGroup: Bool { group.flatMap { index in draft.map { $0.groups.indices.contains(index) && !$0.groups[index].inherited } } ?? false }
    private func removeGroup() {
        guard canRemoveGroup, let index = group else { return }
        group = nil
        draft?.groups.remove(at: index)
    }
}

/// Mumble's built-in groups, which exist without being defined.
enum GroupText {
    static let common = ["all", "auth", "in", "out", "sub", "admin"]
    static let reserved: Set = ["all", "auth", "in", "out", "sub", "none", "strong"]

    static func title(_ name: String) -> String {
        switch name {
        case "all": String(localized: "Everyone")
        case "auth": String(localized: "Registered users")
        case "in": String(localized: "People in the channel")
        case "out": String(localized: "People outside the channel")
        case "sub": String(localized: "People in a subchannel")
        default: name
        }
    }
}

/// Who a rule is for: a group by name (also `#token` and `$certificate`), or a user.
private struct UserOrGroupField: View {
    let store: MumbleStore
    let userId: UInt32?
    let group: String
    let name: (UInt32) -> String
    let set: (UInt32?, String?) -> Void

    var body: some View {
        Picker("Kind", selection: Binding(get: { userId != nil }, set: { set($0 ? store.myself?.userId ?? 0 : nil, $0 ? nil : "all") })) {
            Text("Group").tag(false)
            Text("Registered user").tag(true)
        }
        if let userId {
            LabeledContent("User") { Text(verbatim: name(userId)) }
            UserLookup(store: store, prompt: "Find another user by name") { set($0, nil) }
        } else {
            TextField("Group", text: Binding(get: { group }, set: { set(nil, $0) }))
                .help("A group's name, #token for an access token, or $hash for a certificate. ! turns it around, ~ evaluates it where the rule was defined.")
        }
    }
}

/// Finds a registered user by name; the server knows the numbers.
private struct UserLookup: View {
    let store: MumbleStore
    let prompt: LocalizedStringKey
    let found: (UInt32) -> Void
    @State private var text = ""
    @State private var wanted: String?
    @State private var failed = false

    var body: some View {
        HStack {
            TextField(prompt, text: $text).onSubmit(look)
            Button("Find", action: look).disabled(text.trimmingCharacters(in: .whitespaces).isEmpty || wanted != nil)
        }
        .onChange(of: store.resolvedUserNames) { finish() }
        .task(id: wanted) {
            guard wanted != nil, (try? await Task.sleep(for: .seconds(4))) != nil else { return }
            wanted = nil
            failed = true
        }
        if failed { ProblemLabel(String(localized: "No registered user with that name was found.")) }
    }

    private func look() {
        let name = text.trimmingCharacters(in: .whitespaces)
        guard !name.isEmpty else { return }
        failed = false
        wanted = name
        if !finish() { store.queryUsers(ids: [], names: [name]) }
    }

    @discardableResult private func finish() -> Bool {
        guard let wanted else { return false }
        let same = { (name: String) in name.compare(wanted, options: .caseInsensitive) == .orderedSame }
        guard let id = store.resolvedUserNames.first(where: { same($0.value) })?.key
                ?? store.users.first(where: { ($0.userId ?? 0) > 0 && same($0.name) })?.userId else { return false }
        self.wanted = nil
        text = ""
        found(id)
        return true
    }
}

private struct GroupEditor: View {
    let store: MumbleStore
    @Binding var group: ChannelAclGroup
    let name: (UInt32) -> String

    var body: some View {
        Form {
            Section {
                Toggle("Include members from the channel above", isOn: $group.inherit)
                Toggle("Pass on to channels below", isOn: $group.inheritable)
            }
            Section("Members") {
                ForEach(group.add, id: \.self) { id in
                    member(id) { group.add.removeAll { $0 == id } }
                }
                UserLookup(store: store, prompt: "Add a registered user by name") { id in
                    group.remove.removeAll { $0 == id }
                    if !group.add.contains(id) { group.add.append(id) }
                }
            }
            if !group.inheritedMembers.isEmpty {
                Section("From the Channel Above") {
                    ForEach(group.inheritedMembers.filter { !group.remove.contains($0) }, id: \.self) { id in
                        member(id) { group.remove.append(id) }
                    }
                }
            }
            if !group.remove.isEmpty {
                Section("Excluded Here") {
                    ForEach(group.remove, id: \.self) { id in member(id) { group.remove.removeAll { $0 == id } } }
                }
            }
        }
        .formStyle(.grouped)
    }

    private func member(_ id: UInt32, remove: @escaping () -> Void) -> some View {
        LabeledContent {
            Button(action: remove) { Image(systemName: "minus.circle") }.buttonStyle(.borderless).accessibilityLabel("Remove \(name(id))")
        } label: { Text(verbatim: name(id)) }
    }
}
