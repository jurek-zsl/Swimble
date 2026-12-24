import AppKit
import SwiftUI
import UniformTypeIdentifiers

/// Saved servers, servers on the local network and the public directory.
struct ServerConnectSheet: View {
    let store: MumbleStore
    @Environment(\.dismiss) private var dismiss
    @State private var tab = Tab.saved
    @State private var selection: Selection?
    /// Chosen while the form had unsaved changes.
    @State private var nextSelection: Selection?
    @State private var form = ServerForm()
    @State private var saved = ServerForm()
    @State private var problem: String?
    @State private var note: String?
    @State private var deleting: ServerBookmark?
    @State private var nearby = NearbyServers()

    private enum Tab { case saved, publicList }
    private enum Selection: Hashable { case saved(UUID), nearby(NearbyServers.Server), new }

    init(store: MumbleStore) { self.store = store }

    private var bookmarks: BookmarkStore { .shared }
    private var selected: ServerBookmark? {
        if case .saved(let id) = selection { bookmarks.bookmark(id: id) } else { nil }
    }
    private var favorites: [ServerBookmark] {
        SettingsState.shared.highlightFavoriteEntriesOnTop ? bookmarks.bookmarks.filter(\.isFavorite) : []
    }

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 16) {
                Text("Connect to a Server").font(.title3.bold()).accessibilityAddTraits(.isHeader)
                Spacer()
                Picker("Show", selection: $tab) {
                    Text("My Servers").tag(Tab.saved)
                    Text("Public Servers").tag(Tab.publicList)
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .fixedSize()
                Spacer()
                Button("Done") { dismiss() }.keyboardShortcut(.cancelAction)
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 14)
            Divider()
            switch tab {
            case .saved: myServers
            case .publicList: PublicServersView(store: store, onConnect: { dismiss() })
            }
        }
        .frame(minWidth: 760, idealWidth: 820, minHeight: 520, idealHeight: 580)
        .onAppear {
            if selection == nil { show((store.activeBookmark ?? store.lastUsedBookmark ?? bookmarks.bookmarks.first).map { .saved($0.id) } ?? .new) }
            store.pingAllBookmarks()
            nearby.start()
        }
        .onDisappear { nearby.stop() }
    }

    // MARK: List

    private var myServers: some View {
        HStack(spacing: 0) {
            VStack(spacing: 0) {
                List(selection: Binding(get: { selection }, set: { select($0) })) {
                    if !favorites.isEmpty { Section("Favorites") { rows(favorites) } }
                    let others = favorites.isEmpty ? bookmarks.bookmarks : bookmarks.bookmarks.filter { !$0.isFavorite }
                    if !others.isEmpty { Section(favorites.isEmpty ? "Servers" : "Other Servers") { rows(others) } }
                    Section("On Your Network") {
                        ForEach(nearby.servers) { server in
                            Label { Text(verbatim: server.name) } icon: { Image(systemName: "network") }.tag(Selection.nearby(server))
                        }
                        if nearby.servers.isEmpty { Text(nearby.problem ?? String(localized: "None found")).font(.caption).foregroundStyle(.secondary) }
                    }
                }
                .listStyle(.sidebar)
                Divider()
                HStack(spacing: 10) {
                    Button { select(.new) } label: { Image(systemName: "plus") }.help("Add a server").accessibilityLabel("Add a server")
                    Button(action: duplicate) { Image(systemName: "plus.square.on.square") }.help("Duplicate").accessibilityLabel("Duplicate").disabled(selected == nil)
                    Button { deleting = selected } label: { Image(systemName: "trash") }.help("Delete").accessibilityLabel("Delete").disabled(selected == nil)
                    Spacer()
                    Menu {
                        Button("Import Servers…", action: importServers)
                        Button("Export Servers…", action: exportServers).disabled(bookmarks.bookmarks.isEmpty)
                    } label: { Image(systemName: "ellipsis.circle") }
                        .menuIndicator(.hidden).fixedSize().accessibilityLabel("More")
                    Button { store.pingAllBookmarks() } label: { Image(systemName: "arrow.clockwise") }
                        .help("Check all servers").accessibilityLabel("Check all servers").disabled(store.isPingingServers || !MumbleStore.pingsDirectly)
                }
                .buttonStyle(.borderless)
                .padding(10)
            }
            .frame(width: 250)
            Divider()
            details
        }
        .confirmationDialog("Save the changes to “\(saved.name)”?", isPresented: Binding(get: { nextSelection != nil }, set: { if !$0 { nextSelection = nil } }), presenting: nextSelection) { next in
            Button("Save") { if save() != nil { show(next) } }
            Button("Don't Save", role: .destructive) { show(next) }
        }
        .confirmationDialog("Delete “\(deleting?.name ?? "")”?", isPresented: Binding(get: { deleting != nil }, set: { if !$0 { deleting = nil } }), presenting: deleting) { server in
            Button("Delete", role: .destructive) { delete(server) }
        } message: { _ in Text("Its saved password is deleted too.") }
    }

    private func rows(_ servers: [ServerBookmark]) -> some View {
        ForEach(servers) { server in
            BookmarkRow(store: store, bookmark: server).tag(Selection.saved(server.id))
                .contextMenu {
                    Button("Connect") { store.connect(bookmark: server); dismiss() }
                    Button(server.isFavorite ? "Remove from Favorites" : "Add to Favorites") { attempt { try bookmarks.setFavorite(server.id, !server.isFavorite) } }
                    Button("Delete…", role: .destructive) { deleting = server }
                }
        }
    }

    // MARK: Details

    private var details: some View {
        VStack(spacing: 0) {
            Form {
                if let failure = store.connectionFailure, let selected, selected.id == store.activeBookmark?.id {
                    Section {
                        VStack(alignment: .leading, spacing: 4) {
                            ProblemLabel(failure.title)
                            Text(verbatim: failure.advice)
                            if !failure.detail.isEmpty { Text(verbatim: failure.detail).font(.callout).foregroundStyle(.secondary).textSelection(.enabled) }
                        }
                    }
                }
                Section {
                    TextField("Name", text: $form.name, prompt: Text(verbatim: form.host.isEmpty ? "Mumble" : form.host))
                    field("Address", .host) { TextField("Address", text: $form.host, prompt: Text(verbatim: "mumble.example.com")) }
                    field("Port", .port) { TextField("Port", text: $form.port, prompt: Text(verbatim: "64738")) }
                    field("Username", .username) { TextField("Username", text: $form.username) }
                    SecureField("Password", text: $form.password, prompt: Text("Only if the server needs one"))
                }
                if let selected {
                    Section {
                        LabeledContent("Status") { ServerStatusText(store: store, bookmark: selected) }
                        Toggle("Favorite", isOn: Binding(get: { selected.isFavorite }, set: { value in attempt { try bookmarks.setFavorite(selected.id, value) } }))
                    }
                }
                Section {
                    LabeledContent("Your certificate") {
                        HStack {
                            if let message = IdentityStore.shared.errorMessage { ProblemLabel(message) } else {
                                Text(verbatim: String(store.certFingerprint.prefix(23)) + "…").font(.callout.monospaced()).foregroundStyle(.secondary)
                            }
                            Button("Manage…") { store.activeModal = .certificateWizard }
                        }
                    }
                } footer: { Text("Servers recognize you by your certificate. The password is kept in the Keychain.") }
            }
            .formStyle(.grouped)
            Divider()
            HStack {
                if let problem { ProblemLabel(problem) } else if let note { Text(verbatim: note).foregroundStyle(.secondary) }
                Spacer()
                Button("Save") { if let server = save() { show(.saved(server.id)) } }.disabled(form == saved && selected != nil)
                Button("Connect", action: connect).buttonStyle(.borderedProminent).tint(store.accentTint).keyboardShortcut(.defaultAction)
            }
            .padding(16)
        }
    }

    private enum Field { case host, port, username }

    /// The problem of one field right under it, once something was typed there.
    @ViewBuilder private func field(_ title: LocalizedStringKey, _ field: Field, @ViewBuilder content: () -> some View) -> some View {
        content()
        if let error = form.error, form != saved || problem != nil {
            let isHere = switch error {
            case .emptyHost: field == .host && problem != nil
            case .invalidHost: field == .host
            case .invalidPort: field == .port
            case .emptyUsername: field == .username && problem != nil
            default: false
            }
            if isHere { ProblemLabel(error.localizedDescription) }
        }
    }

    // MARK: Actions

    private func select(_ new: Selection?) {
        guard let new, new != selection else { return }
        if form != saved { nextSelection = new } else { show(new) }
    }

    private func show(_ new: Selection) {
        problem = nil
        note = nil
        nextSelection = nil
        selection = new
        switch new {
        case .saved(let id):
            guard let server = bookmarks.bookmark(id: id) else { return show(.new) }
            form = ServerForm(server)
            Task { await store.pingBookmark(server) }
        case .nearby(let server):
            form = ServerForm(name: server.name, host: server.host, port: String(server.port), username: suggestedName)
        case .new:
            form = ServerForm(username: suggestedName)
        }
        saved = form
    }

    private var suggestedName: String { store.activeBookmark?.username ?? bookmarks.bookmarks.last?.username ?? NSUserName() }

    /// Runs a change of the list; a failure is shown here and nothing else happens.
    @discardableResult private func attempt<T>(_ change: () throws -> T) -> T? {
        do { problem = nil; return try change() } catch { problem = error.localizedDescription; return nil }
    }

    /// Saves the form. nil when something in it is wrong or the Keychain refused.
    private func save() -> ServerBookmark? {
        attempt {
            let server = try form.bookmark(from: selected)
            if selected == nil { try bookmarks.add(server) } else if form != saved { try bookmarks.update(server) }
            saved = form
            return server
        }
    }

    private func connect() {
        guard let server = save() else { return }
        selection = .saved(server.id)
        store.connect(bookmark: bookmarks.bookmark(id: server.id) ?? server)
        dismiss()
    }

    private func duplicate() {
        guard let selected, let copy = attempt({ try bookmarks.duplicate(selected.id) }) else { return }
        select(.saved(copy.id))
    }

    private func delete(_ server: ServerBookmark) {
        guard attempt({ try bookmarks.delete(server.id) }) != nil, selection == .saved(server.id) else { return }
        show(bookmarks.bookmarks.first.map { .saved($0.id) } ?? .new)
    }

    private func importServers() {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [.json]
        guard panel.runModal() == .OK, let url = panel.url else { return }
        attempt {
            let (servers, skipped) = try ServerListFile.read(Data(contentsOf: url), fallbackUsername: suggestedName)
            let added = try bookmarks.importServers(servers)
            note = skipped == 0 ? String(localized: "\(added) servers added.") : String(localized: "\(added) servers added. \(skipped) entries couldn't be used.")
        }
    }

    private func exportServers() {
        let panel = NSSavePanel()
        panel.allowedContentTypes = [.json]
        panel.nameFieldStringValue = String(localized: "Swimble Servers") + ".json"
        panel.message = String(localized: "Passwords are not included.")
        guard panel.runModal() == .OK, let url = panel.url else { return }
        attempt {
            try ServerListFile.data(for: bookmarks.bookmarks).write(to: url, options: .atomic)
            note = String(localized: "Saved to \(url.lastPathComponent).")
        }
    }
}

/// What is typed into the server form.
struct ServerForm: Equatable {
    var name = ""
    var host = ""
    var port = "64738"
    var username = ""
    var password = ""

    init(name: String = "", host: String = "", port: String = "64738", username: String = "") {
        self.name = name
        self.host = host
        self.port = port
        self.username = username
    }

    init(_ server: ServerBookmark) {
        self.init(name: server.name, host: server.host, port: String(server.port), username: server.username)
        password = server.password ?? KeychainHelper.loadServerPassword(bookmarkId: server.id) ?? ""
    }

    var error: BookmarkError? {
        do { _ = try ServerBookmark.validate(host: host, port: port, username: username); return nil } catch { return error as? BookmarkError }
    }

    /// `original` with the typed values, or a new server.
    func bookmark(from original: ServerBookmark?) throws -> ServerBookmark {
        let clean = try ServerBookmark.validate(host: host, port: port, username: username)
        let title = name.trimmingCharacters(in: .whitespacesAndNewlines)
        var server = original ?? ServerBookmark(name: "", host: clean.host, port: clean.port, username: clean.username)
        server.name = title.isEmpty ? clean.host : title
        server.host = clean.host
        server.port = clean.port
        server.username = clean.username
        server.password = password.isEmpty ? nil : password
        return server
    }
}

/// Online, offline or connected, with ping and number of users.
private struct ServerStatusText: View {
    let store: MumbleStore
    let bookmark: ServerBookmark

    var body: some View {
        let key = store.pingKey(for: bookmark)
        if store.connectionStatus == .connected, store.activeBookmark?.id == bookmark.id {
            Text("Connected, \(store.users.count) users").foregroundStyle(.green)
        } else if !MumbleStore.pingsDirectly {
            Text("Not checked while a proxy is used").foregroundStyle(.secondary)
        } else if let ping = store.serverPingResults[key] {
            Text("\(Int(ping.currentUsers)) of \(Int(ping.maxUsers)) users, \(Int(ping.latencyMs)) ms").foregroundStyle(.secondary)
        } else if store.serverPingFailed[key] == true {
            Text("No answer").foregroundStyle(.red)
        } else {
            Text("Checking…").foregroundStyle(.secondary)
        }
    }
}

private struct BookmarkRow: View {
    let store: MumbleStore
    let bookmark: ServerBookmark

    var body: some View {
        HStack {
            VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: bookmark.name).font(.headline)
                ServerStatusText(store: store, bookmark: bookmark).font(.caption)
            }
            Spacer()
            if bookmark.isFavorite { Image(systemName: "star.fill").foregroundStyle(.yellow).accessibilityLabel("Favorite") }
        }
        .padding(.vertical, 3)
        .accessibilityElement(children: .combine)
    }
}
