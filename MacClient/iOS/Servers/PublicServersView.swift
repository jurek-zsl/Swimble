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
        var list = service.servers.filter { $0.matches(query) }
        list.sort { a, b in
            if service.hasLiveNumbers, a.users != b.users { return (a.users ?? -1) > (b.users ?? -1) }
            return a.name.localizedStandardCompare(b.name) == .orderedAscending
        }
        return list
    }

    private var defaultUsername: String { store.bookmarks.first?.username ?? "User" }

    var body: some View {
        List {
            if !filteredServers.isEmpty {
                Section {
                    ForEach(filteredServers) { server in
                        PublicServerRow(server: server, showsUsers: service.hasLiveNumbers) {
                            connect(to: server)
                        }
                        .swipeActions(edge: .leading) {
                            if !isSaved(server) {
                                Button {
                                    store.addBookmark(server.toBookmark(username: defaultUsername))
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
                                    store.addBookmark(server.toBookmark(username: defaultUsername))
                                } label: {
                                    Label("Save to Servers", systemImage: "star")
                                }
                            }
                        }
                    }
                } footer: {
                    Text("Source: \(service.source?.rawValue ?? ""). Swipe right on a server to save it.")
                }
            }
        }
        .overlay {
            if service.servers.isEmpty && service.isLoading {
                ProgressView("Loading servers…")
            } else if filteredServers.isEmpty && !searchText.isEmpty {
                ContentUnavailableView.search(text: searchText)
            } else if service.isUnavailable {
                ContentUnavailableView("Can't Load Public Servers", systemImage: "wifi.exclamationmark", description: Text("Neither mumist.eu nor mumble.info answered. Your own servers still work."))
            }
        }
        .navigationTitle("Public Servers")
        .searchable(text: $searchText, prompt: "Name, country or address")
        .task { await service.fetchServers() }
        .refreshable { await service.fetchServers(force: true) }
    }

    private func isSaved(_ server: MumistServer) -> Bool {
        store.bookmarks.contains {
            $0.host.caseInsensitiveCompare(server.host) == .orderedSame && $0.port == server.port
        }
    }

    private func connect(to server: MumistServer) {
        let saved = store.bookmarks.first {
            $0.host.caseInsensitiveCompare(server.host) == .orderedSame && $0.port == server.port
        }
        flow.connect(to: saved ?? server.toBookmark(username: defaultUsername))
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
                    Text(verbatim: server.location ?? server.displayAddress)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
                .alignmentGuide(.listRowSeparatorLeading) { $0[.leading] }
                Spacer(minLength: 8)
                if showsUsers {
                    VStack(alignment: .trailing, spacing: 2) {
                        if let users = server.users {
                            Text("\(Image(systemName: "person.2.fill")) \(users)")
                                .font(.subheadline.monospacedDigit().weight(.semibold))
                                .foregroundStyle(users > 0 ? Color.green : Color.secondary)
                                .accessibilityLabel(Text("\(users) people online"))
                            if let most = server.maxUsers, most > 0 {
                                Text("of \(most)")
                                    .font(.caption2.monospacedDigit())
                                    .foregroundStyle(.secondary)
                            }
                        } else {
                            Text("Not answering").font(.caption).foregroundStyle(.secondary)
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
