import SwiftUI

/// Everyone registered on the server, to rename or remove.
public struct RegisteredUsersModal: View {
    let store: MumbleStore
    @State private var search = ""
    @State private var selection: UInt32?
    @State private var removing: RegisteredUser?
    @State private var renaming: RegisteredUser?
    @State private var newName = ""
    @State private var problem: String?
    @State private var isWorking = false

    public init(store: MumbleStore) { self.store = store }

    private var found: [RegisteredUser] {
        store.registeredUsers.filter { search.isEmpty || $0.name.localizedStandardContains(search) || String($0.userId) == search }
            .sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
    }

    public var body: some View {
        DialogFrame(title: "Registered Users", subtitle: "Accounts on \(store.sessionTitle)", icon: "person.crop.circle.badge.checkmark", tint: store.accentTint,
                    isLoading: isWorking || store.registeredUsersState == .loading, reload: { problem = nil; store.requestRegisteredUsers() }) {
            VStack(alignment: .leading, spacing: 12) {
                HStack {
                    Label(store.isSelfRegistered ? "You are registered here." : "You aren't registered here.",
                          systemImage: store.isSelfRegistered ? "checkmark.seal.fill" : "person.badge.plus")
                        .foregroundStyle(store.isSelfRegistered ? .green : .secondary)
                    Spacer()
                    if !store.isSelfRegistered { Button("Register Myself") { store.registerSelf() }.disabled(!store.maySelfRegister) }
                }
                TextField("Search", text: $search, prompt: Text("Search by name or number")).textFieldStyle(.roundedBorder)
                List(selection: $selection) {
                    ForEach(found) { user in
                        row(user).tag(user.userId).contextMenu { actions(user) }
                    }
                }
                .overlay {
                    if let text = store.registeredUsersState.problem {
                        ContentUnavailableView("Can't Load the Users", systemImage: "exclamationmark.triangle", description: Text(verbatim: text))
                    } else if found.isEmpty, store.registeredUsersState == .loaded {
                        if search.isEmpty { ContentUnavailableView("Nobody Is Registered", systemImage: "person.slash") } else { ContentUnavailableView.search(text: search) }
                    }
                }
                if let problem { ProblemLabel(problem) }
                HStack {
                    if let user = found.first(where: { $0.userId == selection }) { actions(user) }
                    Spacer()
                    Text("\(found.count) registered users").foregroundStyle(.secondary)
                }
            }
            .padding(20)
        }
        .frame(minWidth: 480, idealWidth: 560, minHeight: 400, idealHeight: 520)
        .onAppear { store.requestRegisteredUsers() }
        .confirmationDialog("Remove the registration of \(removing?.name ?? "")?", isPresented: Binding(get: { removing != nil }, set: { if !$0 { removing = nil } }), presenting: removing) { user in
            Button("Remove Registration", role: .destructive) { run(store.removeRegisteredUser(userId: user.userId)) }
        } message: { _ in
            Text("Their name becomes free, and they lose every right that was given to their account. This can't be undone.")
        }
        .alert("Rename \(renaming?.name ?? "")", isPresented: Binding(get: { renaming != nil }, set: { if !$0 { renaming = nil } }), presenting: renaming) { user in
            TextField("New name", text: $newName)
            Button("Rename") { run(store.renameRegisteredUser(userId: user.userId, newName: newName)) }
            Button("Cancel", role: .cancel) {}
        }
    }

    private func run(_ id: UInt64) {
        isWorking = true
        problem = nil
        Task {
            problem = await store.outcome(of: id).problem
            isWorking = false
            store.requestRegisteredUsers()
        }
    }

    @ViewBuilder private func actions(_ user: RegisteredUser) -> some View {
        Button("Rename…") { newName = user.name; renaming = user }
        // 0 is the server's own SuperUser account.
        Button("Remove…", role: .destructive) { removing = user }.disabled(user.userId == 0 || user.userId == store.myself?.userId)
    }

    private func row(_ user: RegisteredUser) -> some View {
        let online = store.users.first { $0.userId == user.userId }
        return HStack {
            VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: user.name).font(.headline)
                Group {
                    if let online { Text("Online in \(store.channelName(for: online.channelId))") }
                    else if let date = Format.serverDate(user.lastSeen) { Text("Last seen \(date)") }
                    else { Text("Never seen") }
                }
                .font(.caption)
                .foregroundStyle(.secondary)
            }
            Spacer()
            Text(verbatim: "#\(user.userId)").monospacedDigit().foregroundStyle(.secondary)
            Circle().fill(online == nil ? Color.secondary.opacity(0.3) : .green).frame(width: 8, height: 8).accessibilityHidden(true)
        }
        .padding(.vertical, 3)
        .accessibilityElement(children: .combine)
    }
}
