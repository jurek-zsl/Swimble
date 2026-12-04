import SwiftUI

/// Public server directory (Mumist.eu, falling back to Mumble.info) with search.
struct PublicServersView: View {
    @Environment(MumbleStore.self) private var store
    @Environment(ConnectFlow.self) private var flow
    @Environment(\.dismiss) private var dismiss

    @State private var service = MumistService.shared
    @State private var searchText = ""

    private var filteredServers: [MumistServer] {
        let query = searchText.trimmingCharacters(in: .whitespacesAndNewlines)
        var list = service.servers
        if !query.isEmpty {
            list = list.filter {
                $0.name.localizedCaseInsensitiveContains(query)
                    || $0.displayAddress.localizedCaseInsensitiveContains(query)
                    || $0.locationDisplay.localizedCaseInsensitiveContains(query)
            }
        }
        if service.isDataAvailable {
            list.sort { $0.onlineUsersCount > $1.onlineUsersCount }
        } else {
            list.sort { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
        }
        return list
    }

    private var defaultUsername: String { store.bookmarks.first?.username ?? "User" }

    var body: some View {
        List {
            if !filteredServers.isEmpty {
                Section {
                    ForEach(filteredServers) { server in
                        PublicServerRow(server: server, showsUsers: service.isDataAvailable) {
                            connect(to: server)
                        }
                        .swipeActions(edge: .leading) {
                            if !isSaved(server) {
                                Button {
                                    store.addBookmark(server.toBookmark(defaultUsername: defaultUsername))
                                } label: {
                                    Label("Save", systemImage: "star")
                                }
                                .tint(.yellow)
                            }
                        }
                        .contextMenu {
                            Button {
                                connect(to: server)
                            } label: {
                                Label("Connect", systemImage: "arrow.right.circle")
                            }
                            if !isSaved(server) {
                                Button {
                                    store.addBookmark(server.toBookmark(defaultUsername: defaultUsername))
                                } label: {
                                    Label("Save to Servers", systemImage: "star")
                                }
                            }
                        }
                    }
                } footer: {
                    Text("Source: \(service.directorySource.rawValue). Swipe right on a server to save it.")
                }
            }
        }
        .overlay {
            if service.servers.isEmpty && service.isLoading {
                ProgressView("Loading servers…")
            } else if filteredServers.isEmpty && !searchText.isEmpty {
                ContentUnavailableView.search(text: searchText)
            } else if service.servers.isEmpty, let error = service.errorMessage {
                ContentUnavailableView("Directory Unavailable", systemImage: "wifi.exclamationmark", description: Text(error))
            }
        }
        .navigationTitle("Public Servers")
        .searchable(text: $searchText, prompt: "Name, country or address")
        .task { await service.fetchServers() }
        .refreshable { await service.fetchServers(force: true) }
    }

    private func isSaved(_ server: MumistServer) -> Bool {
        store.bookmarks.contains {
            $0.host.caseInsensitiveCompare(server.effectiveHost) == .orderedSame && $0.port == server.effectivePort
        }
    }

    private func connect(to server: MumistServer) {
        let saved = store.bookmarks.first {
            $0.host.caseInsensitiveCompare(server.effectiveHost) == .orderedSame && $0.port == server.effectivePort
        }
        flow.connect(to: saved ?? server.toBookmark(defaultUsername: defaultUsername))
        // Back to the server list, which shows the connection progress.
        dismiss()
    }
}

private struct PublicServerRow: View {
    let server: MumistServer
    let showsUsers: Bool
    let connect: () -> Void

    var body: some View {
        Button(action: connect) {
            HStack(spacing: 12) {
                Text(verbatim: server.flagEmoji)
                    .font(.title2)
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 3) {
                    Text(verbatim: server.name)
                        .font(.body.weight(.semibold))
                        .foregroundStyle(.primary)
                        .lineLimit(2)
                    Text(verbatim: server.locationDisplay)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
                .alignmentGuide(.listRowSeparatorLeading) { $0[.leading] }
                Spacer(minLength: 8)
                if showsUsers {
                    VStack(alignment: .trailing, spacing: 2) {
                        Text("\(Image(systemName: "person.2.fill")) \(server.onlineUsersCount)")
                            .font(.subheadline.monospacedDigit().weight(.semibold))
                            .foregroundStyle(server.onlineUsersCount > 0 ? Color.green : Color.secondary)
                        if server.maxUsersCount > 0 {
                            Text("of \(server.maxUsersCount)")
                                .font(.caption2.monospacedDigit())
                                .foregroundStyle(.secondary)
                        }
                    }
                    .accessibilityElement(children: .combine)
                }
            }
            .padding(.vertical, 2)
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .accessibilityHint("Connects to this server")
    }
}
