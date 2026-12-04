import SwiftUI

/// Saved servers, the public directory and the connection state while idle,
/// connecting or after a failed attempt.
struct ServerListView: View {
    @Environment(MumbleStore.self) private var store
    @Environment(ConnectFlow.self) private var flow

    @State private var editing: EditTarget?
    @State private var pendingDelete: ServerBookmark?

    private enum EditTarget: Identifiable {
        case new
        case existing(ServerBookmark)
        var id: String {
            switch self {
            case .new: "new"
            case .existing(let bookmark): bookmark.id.uuidString
            }
        }
    }

    private var sortedBookmarks: [ServerBookmark] {
        store.bookmarks.filter(\.isFavorite) + store.bookmarks.filter { !$0.isFavorite }
    }

    var body: some View {
        List {
            statusSection

            if store.bookmarks.isEmpty {
                Section {
                    ContentUnavailableView {
                        Label("No Servers", systemImage: "server.rack")
                    } description: {
                        Text("Add a Mumble server, open a mumble:// link, or pick one from the public list.")
                    } actions: {
                        Button("Add Server") { editing = .new }
                            .buttonStyle(.glassProminent)
                    }
                }
            } else {
                Section("Saved Servers") {
                    ForEach(sortedBookmarks) { bookmark in
                        BookmarkRow(bookmark: bookmark) {
                            editing = .existing(bookmark)
                        } connect: {
                            flow.connect(to: bookmark)
                        }
                        .swipeActions(edge: .trailing) {
                            Button(role: .destructive) {
                                pendingDelete = bookmark
                            } label: {
                                Label("Delete", systemImage: "trash")
                            }
                            Button {
                                editing = .existing(bookmark)
                            } label: {
                                Label("Edit", systemImage: "pencil")
                            }
                            .tint(.gray)
                        }
                        .swipeActions(edge: .leading) {
                            Button {
                                store.toggleFavoriteBookmark(bookmark)
                            } label: {
                                Label(bookmark.isFavorite ? "Unfavorite" : "Favorite",
                                      systemImage: bookmark.isFavorite ? "star.slash" : "star")
                            }
                            .tint(.yellow)
                        }
                    }
                }
            }

            Section {
                NavigationLink {
                    PublicServersView()
                } label: {
                    Label("Public Servers", systemImage: "globe")
                }
            } footer: {
                Text("Browse servers listed on Mumist.eu and Mumble.info.")
            }
        }
        .navigationTitle("Servers")
        .toolbar {
            ToolbarItem(placement: .topBarLeading) {
                NavigationLink {
                    SettingsView()
                } label: {
                    Image(systemName: "gearshape")
                }
                .accessibilityLabel("Settings")
            }
            ToolbarItem(placement: .topBarTrailing) {
                Button {
                    editing = .new
                } label: {
                    Image(systemName: "plus")
                }
                .accessibilityLabel("Add Server")
            }
        }
        .refreshable { store.pingAllBookmarks() }
        .sheet(item: $editing) { target in
            switch target {
            case .new: ServerEditView()
            case .existing(let bookmark): ServerEditView(bookmark: bookmark)
            }
        }
        .confirmationDialog(
            "Delete \(pendingDelete?.name ?? "server")?",
            isPresented: Binding(get: { pendingDelete != nil }, set: { if !$0 { pendingDelete = nil } }),
            titleVisibility: .visible,
            presenting: pendingDelete
        ) { bookmark in
            Button("Delete", role: .destructive) { store.deleteBookmark(bookmark) }
        } message: { _ in
            Text("Its saved password is removed from the Keychain.")
        }
    }

    // MARK: Status

    @ViewBuilder
    private var statusSection: some View {
        switch store.connectionStatus {
        case .connecting, .reconnecting:
            if let bookmark = store.activeBookmark {
                Section {
                    HStack(spacing: 12) {
                        ProgressView()
                        VStack(alignment: .leading, spacing: 2) {
                            Text("Connecting…").font(.headline)
                            Text(verbatim: bookmark.name).font(.subheadline).foregroundStyle(.secondary)
                        }
                        Spacer()
                        Button("Cancel", role: .cancel) { flow.disconnect() }
                            .buttonStyle(.glass)
                    }
                    .padding(.vertical, 4)
                }
            }
        case .disconnected, .failed:
            if let failure = flow.failure, store.serverIdentityChallenge == nil, flow.passwordPrompt == nil {
                Section {
                    VStack(alignment: .leading, spacing: 10) {
                        Label {
                            Text("Couldn't connect to \(failure.serverName)").font(.headline)
                        } icon: {
                            Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange)
                        }
                        Text(failure.message)
                            .font(.subheadline)
                            .foregroundStyle(.secondary)
                        HStack {
                            if let bookmark = store.activeBookmark {
                                Button("Try Again") { flow.connect(to: bookmark) }
                                    .buttonStyle(.glassProminent)
                            }
                            Button("Dismiss") { flow.dismissFailure() }
                                .buttonStyle(.glass)
                        }
                    }
                    .padding(.vertical, 4)
                }
            }
        case .connected:
            EmptyView()
        }
    }
}

/// One saved server: tap to connect, info button to edit.
private struct BookmarkRow: View {
    @Environment(MumbleStore.self) private var store
    let bookmark: ServerBookmark
    let edit: () -> Void
    let connect: () -> Void

    private var pingKey: String { store.pingKey(for: bookmark) }
    private var ping: ServerPingInfo? { store.serverPingResults[pingKey] }
    private var pingFailed: Bool { store.serverPingFailed[pingKey] ?? false }
    private var isActive: Bool { store.activeBookmark?.id == bookmark.id && store.connectionStatus != .disconnected }

    var body: some View {
        HStack(spacing: 12) {
            Button(action: connect) {
                HStack(spacing: 12) {
                    Image(systemName: bookmark.isFavorite ? "star.circle.fill" : "server.rack")
                        .font(.title2)
                        .foregroundStyle(bookmark.isFavorite ? Color.yellow : Color.accentColor)
                        .frame(width: 32)
                        .accessibilityHidden(true)
                    VStack(alignment: .leading, spacing: 3) {
                        Text(verbatim: bookmark.name)
                            .font(.body.weight(.semibold))
                            .foregroundStyle(.primary)
                        Text(verbatim: "\(bookmark.username) · \(addressText)")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                    }
                    .alignmentGuide(.listRowSeparatorLeading) { $0[.leading] }
                    Spacer(minLength: 8)
                    statusText
                }
                .contentShape(.rect)
            }
            .buttonStyle(.plain)
            .disabled(isActive)
            .accessibilityHint("Connects to this server")

            Button(action: edit) {
                Image(systemName: "info.circle")
                    .font(.title3)
            }
            .buttonStyle(.borderless)
            .accessibilityLabel("Edit \(bookmark.name)")
        }
        .padding(.vertical, 4)
        .task(id: pingKey) { await store.pingBookmark(bookmark) }
    }

    private var addressText: String {
        bookmark.port == 64738 ? bookmark.host : "\(bookmark.host):\(bookmark.port)"
    }

    @ViewBuilder
    private var statusText: some View {
        if let ping {
            VStack(alignment: .trailing, spacing: 2) {
                Text("\(Int(ping.latencyMs)) ms")
                    .font(.caption.monospacedDigit().weight(.semibold))
                    .foregroundStyle(.green)
                if ping.maxUsers > 0 {
                    Text("\(Image(systemName: "person.2.fill")) \(ping.currentUsers)/\(ping.maxUsers)")
                        .font(.caption2.monospacedDigit())
                        .foregroundStyle(.secondary)
                }
            }
        } else if pingFailed {
            Text("Offline").font(.caption).foregroundStyle(.red)
        }
    }
}
