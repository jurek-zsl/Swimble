import SwiftUI

/// Recursive channel tree sidebar inside NavigationSplitView with live search and status bar.
public struct ChannelTreeSidebar: View {
    @Bindable public var store: MumbleStore
    @State private var searchText: String = ""

    public init(store: MumbleStore) { self.store = store }

    private var matchingChannels: [ChannelInfo] {
        guard !searchText.isEmpty else { return [] }
        return store.channels.filter {
            $0.name.localizedStandardContains(searchText) ||
            // Only descriptions already fetched can match (they load on demand).
            (store.cachedDescription(for: $0)?.localizedStandardContains(searchText) ?? false)
        }
    }

    private var matchingUsers: [UserInfo] {
        guard !searchText.isEmpty else { return [] }
        return store.users.filter {
            store.displayName($0).localizedStandardContains(searchText) || $0.name.localizedStandardContains(searchText) ||
            (store.cachedComment(for: $0)?.localizedStandardContains(searchText) ?? false)
        }
    }

    private var targetBookmark: ServerBookmark? {
        store.activeBookmark ?? store.lastUsedBookmark
    }

    public var body: some View {
        VStack(spacing: 0) {
            if store.connectionStatus != .connected && store.channels.isEmpty {
                NotConnectedView(store: store, server: targetBookmark)
            } else {
                List(selection: $store.selectedChannelId) {
                    if !searchText.isEmpty {
                        // Search Results Section
                        if !matchingChannels.isEmpty {
                            Section("Channels") {
                                ForEach(matchingChannels, id: \.id) { ch in
                                    ChannelRowView(store: store, channel: ch, userCount: store.totalUsers(in: ch.id), showsJoin: true).tag(ch.id)
                                }
                            }
                        }

                        if !matchingUsers.isEmpty {
                            Section("Users") {
                                ForEach(matchingUsers, id: \.sessionId) { user in
                                    UserRowView(store: store, user: user)
                                        .selectionDisabled()
                                }
                            }
                        }

                        if matchingChannels.isEmpty && matchingUsers.isEmpty {
                            ContentUnavailableView.search(text: searchText)
                        }
                    } else {
                        // Normal Recursive Channel Tree
                        ForEach(store.channelTree) { node in
                            ChannelTreeNodeView(store: store, node: node)
                        }
                    }
                }
                .listStyle(.sidebar)
                .searchable(text: $searchText, isPresented: $store.isSearchingChannels, prompt: "Search channels and users")
            }

            // Bottom Server Status Bar
            Divider()
            let pingKey = targetBookmark.map { store.pingKey(for: $0) }
            let pingInfo = pingKey.flatMap { store.serverPingResults[$0] }
            let pingFailed = pingKey.flatMap { store.serverPingFailed[$0] } ?? false

            HStack(spacing: 10) {
                Circle()
                    .fill(
                        store.connectionStatus == .connected ? Color.green :
                        (store.connectionStatus == .connecting ? Color.orange :
                         (pingInfo != nil ? Color.green :
                          (pingFailed ? Color.red : Color.secondary.opacity(0.4))))
                    )
                    .frame(width: 8, height: 8)
                    .accessibilityHidden(true)

                VStack(alignment: .leading, spacing: 1) {
                    Text(store.activeBookmark?.name ?? targetBookmark?.name ?? String(localized: "Not connected"))
                        .font(.caption.bold())
                        .lineLimit(1)

                    if store.connectionStatus == .connected {
                        Text("\(store.users.count) users online • \(Int(store.tcpPingMs)) ms")
                            .font(.caption2)
                            .foregroundStyle(.secondary)
                    } else if store.connectionStatus == .connecting {
                        Text("Connecting…")
                            .font(.caption2)
                            .foregroundStyle(.orange)
                    } else if let ping = pingInfo {
                        HStack(spacing: 4) {
                            Text("Online • \(Int(ping.latencyMs)) ms")
                                .font(.caption2)
                                .foregroundStyle(.secondary)
                            if ping.maxUsers > 0 {
                                Text("(\(ping.currentUsers)/\(ping.maxUsers))")
                                    .font(.caption2)
                                    .foregroundStyle(.tertiary)
                            }
                        }
                    } else if pingFailed {
                        Text("Offline")
                            .font(.caption2)
                            .foregroundStyle(.red)
                    } else if targetBookmark != nil {
                        Text("Checking status…")
                            .font(.caption2)
                            .foregroundStyle(.secondary)
                    } else {
                        Text("No servers added")
                            .font(.caption2)
                            .foregroundStyle(.tertiary)
                    }
                }

                Spacer()

                if store.connectionStatus == .disconnected, let target = targetBookmark {
                    Button("Connect") {
                        store.connect(bookmark: target)
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.mini)
                    .tint(store.accentTint)
                }

                if store.connectionStatus == .connected {
                    let isFiltered = SettingsState.shared.filterHidesEmptyChannels
                    Button { SettingsState.shared.saving(\.filterHidesEmptyChannels).wrappedValue.toggle() } label: {
                        Image(systemName: isFiltered ? "line.3.horizontal.decrease.circle.fill" : "line.3.horizontal.decrease.circle").font(.caption)
                    }
                    .buttonStyle(.borderless)
                    .help(isFiltered ? "Show all channels" : "Hide empty channels")
                    .accessibilityLabel("Filter channels")
                    .accessibilityAddTraits(isFiltered ? .isSelected : [])
                }

                if SettingsState.shared.usesMinimalWindow {
                    Button { SettingsState.shared.set(\.usesMinimalWindow, to: false) } label: {
                        Image(systemName: "arrow.up.left.and.arrow.down.right").font(.caption)
                    }
                    .buttonStyle(.borderless)
                    .help("Show the chat again")
                    .accessibilityLabel("Full window")
                }

                Button(action: { store.activeModal = .serverConnect }) {
                    Image(systemName: "server.rack")
                        .font(.caption)
                }
                .buttonStyle(.borderless)
                .help("Manage servers")
                .accessibilityLabel("Manage servers")
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 8)
            .background(Color(NSColor.windowBackgroundColor).opacity(0.5))
        }
        .navigationTitle(store.activeBookmark?.name ?? "Swimble")
        .task(id: "\(targetBookmark?.id.uuidString ?? "")-\(store.connectionStatus)") {
            if store.connectionStatus != .connected, let target = targetBookmark {
                await store.pingBookmark(target)
            }
        }
    }
}

/// Recursive disclosure row for a channel tree node.
struct ChannelTreeNodeView: View {
    @Bindable var store: MumbleStore
    let node: ChannelTreeNode
    @State private var isExpanded: Bool = true

    var body: some View {
        if node.children.isEmpty && node.users.isEmpty {
            ChannelRowView(store: store, channel: node.channel, userCount: store.totalUsers(in: node.id))
                .tag(node.channel.id)
        } else {
            DisclosureGroup(isExpanded: $isExpanded) {
                // Users in this channel (shown on top of all subchannels)
                ForEach(node.users, id: \.sessionId) { user in
                    UserRowView(store: store, user: user)
                        .selectionDisabled()
                }
                // Subchannels (shown below users)
                ForEach(node.children) { child in
                    ChannelTreeNodeView(store: store, node: child)
                }
            } label: {
                ChannelRowView(
                    store: store,
                    channel: node.channel,
                    userCount: store.totalUsers(in: node.id)
                )
                .tag(node.channel.id)
            }
        }
    }
}

/// Shown instead of the channels: what went wrong, and how to connect.
private struct NotConnectedView: View {
    let store: MumbleStore
    let server: ServerBookmark?

    var body: some View {
        let isBusy = store.connectionStatus == .connecting || store.isReconnectPending
        ScrollView {
            VStack(spacing: 14) {
                Image(systemName: store.connectionFailure == nil ? "antenna.radiowaves.left.and.right" : "exclamationmark.triangle.fill")
                    .font(.largeTitle)
                    .foregroundStyle(store.connectionFailure == nil ? store.accentTint : .orange)
                    .accessibilityHidden(true)
                if isBusy {
                    ProgressView(store.isReconnectPending ? "Reconnecting…" : "Connecting…")
                } else {
                    Text(store.connectionFailure?.title ?? String(localized: "Not connected")).font(.headline)
                }
                if let failure = store.connectionFailure {
                    Text(verbatim: failure.advice).foregroundStyle(.secondary)
                    if !failure.detail.isEmpty { Text(verbatim: failure.detail).font(.caption).foregroundStyle(.secondary).textSelection(.enabled) }
                }
                if isBusy {
                    Button("Cancel") { store.disconnect() }
                } else {
                    if let server { Button("Connect to \(server.name)") { store.connect(bookmark: server) }.buttonStyle(.borderedProminent).tint(store.accentTint) }
                    Button("Servers…") { store.activeModal = .serverConnect }
                }
            }
            .multilineTextAlignment(.center)
            .frame(maxWidth: .infinity)
            .padding(24)
        }
        .defaultScrollAnchor(.center)
    }
}
