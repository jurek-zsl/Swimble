import SwiftUI

/// One visible line of the channel tree: a channel or a user, with its indent.
struct ChannelTreeRow: Identifiable, Equatable {
    enum Kind: Equatable {
        case channel(ChannelTreeNode, isExpanded: Bool)
        case user(UserInfo)
    }

    let kind: Kind
    let depth: Int

    var id: String {
        switch kind {
        case .channel(let node, _): "c\(node.id)"
        case .user(let user): "u\(user.sessionId)"
        }
    }

    /// Depth-first rows; in each channel its users come before its subchannels,
    /// as in Mumble. A collapsed channel hides everything below it.
    static func flatten(_ nodes: [ChannelTreeNode], collapsed: Set<UInt32>, depth: Int = 0) -> [ChannelTreeRow] {
        var rows: [ChannelTreeRow] = []
        for node in nodes {
            let isExpanded = !collapsed.contains(node.id)
            rows.append(ChannelTreeRow(kind: .channel(node, isExpanded: isExpanded), depth: depth))
            guard isExpanded else { continue }
            rows += node.users.map { ChannelTreeRow(kind: .user($0), depth: depth + 1) }
            rows += flatten(node.children, collapsed: collapsed, depth: depth + 1)
        }
        return rows
    }
}

/// The server's channels and users. Tap a channel to join it; long-press a user
/// for local volume, local mute and a private message.
struct ChannelTreeView: View {
    @Environment(MumbleStore.self) private var store
    @Environment(ConnectFlow.self) private var flow
    @Environment(ChatComposerState.self) private var composer
    @Environment(\.restoreKeyboardFocus) private var restoreKeyboardFocus

    @State private var collapsed: Set<UInt32> = []
    @State private var volumeTarget: UserTarget?

    private var rows: [ChannelTreeRow] {
        ChannelTreeRow.flatten(store.channelTree, collapsed: collapsed)
    }

    var body: some View {
        List {
            if flow.isReconnecting {
                ReconnectingBanner(serverName: store.activeBookmark?.name ?? String(localized: "the server"))
            }
            ForEach(rows) { row in
                switch row.kind {
                case .channel(let node, let isExpanded):
                    ChannelRow(node: node, depth: row.depth, isExpanded: isExpanded,
                               isJoined: node.id == store.myChannelId) {
                        toggleExpanded(node.id)
                    } join: {
                        join(node.channel)
                    }
                case .user(let user):
                    UserRow(user: user, talking: store.talking.person(user.sessionId), name: store.displayName(user), depth: row.depth, isMe: user.sessionId == store.mySessionId,
                            isLocallyMuted: store.isUserLocallyMuted(sessionId: user.sessionId))
                        .contextMenu {
                            UserRowMenu(user: user, isMe: user.sessionId == store.mySessionId,
                                        showVolume: { volumeTarget = UserTarget(user, name: store.displayName(user)) },
                                        sendMessage: {
                                            composer.message(sessionId: user.sessionId, name: store.displayName(user))
                                        })
                        }
                }
            }
        }
        .overlay {
            if store.channelTree.isEmpty && !flow.isReconnecting {
                ProgressView("Loading channels…")
            }
        }
        .animation(.default, value: collapsed)
        .sheet(item: $volumeTarget, onDismiss: { restoreKeyboardFocus() }) { target in
            LocalVolumeSheet(target: target)
        }
    }

    private func toggleExpanded(_ id: UInt32) {
        if collapsed.contains(id) { collapsed.remove(id) } else { collapsed.insert(id) }
    }

    private func join(_ channel: ChannelInfo) {
        guard channel.id != store.myChannelId else { return }
        if channel.canEnter {
            store.joinChannel(channelId: channel.id)
        } else {
            store.logSystemMessage(String(localized: "You may not enter \(channel.name)."), icon: "lock.fill")
        }
    }
}

/// "Reconnecting to X…" while the store retries a dropped connection.
private struct ReconnectingBanner: View {
    let serverName: String

    var body: some View {
        HStack(spacing: 12) {
            ProgressView()
            VStack(alignment: .leading, spacing: 2) {
                Text("Reconnecting to \(serverName)…")
                    .font(.headline)
                Text("Connection lost. Retrying automatically.")
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
            }
        }
        .padding(.vertical, 6)
        .accessibilityElement(children: .combine)
    }
}

private struct ChannelRow: View {
    let node: ChannelTreeNode
    let depth: Int
    let isExpanded: Bool
    let isJoined: Bool
    let toggle: () -> Void
    let join: () -> Void

    private var channel: ChannelInfo { node.channel }
    private var hasContent: Bool { !node.users.isEmpty || !node.children.isEmpty }

    var body: some View {
        HStack(spacing: 0) {
            Color.clear.frame(width: CGFloat(depth) * 16)
            Button(action: toggle) {
                Image(systemName: "chevron.right")
                    .font(.footnote.weight(.semibold))
                    .foregroundStyle(.secondary)
                    .rotationEffect(.degrees(isExpanded ? 90 : 0))
                    .frame(width: 44, height: 44)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.borderless)
            .opacity(hasContent ? 1 : 0)
            .disabled(!hasContent)
            .accessibilityLabel(isExpanded ? "Collapse \(channel.name)" : "Expand \(channel.name)")
            .accessibilityHidden(!hasContent)

            Button(action: join) {
                HStack(spacing: 8) {
                    Image(systemName: isJoined ? "speaker.wave.2.fill" : "number")
                        .foregroundStyle(isJoined ? Color.green : Color.secondary)
                        .frame(width: 22)
                    Text(channel.name)
                        .fontWeight(isJoined ? .semibold : .regular)
                        .foregroundStyle(channel.canEnter ? Color.primary : Color.secondary)
                        .lineLimit(1)
                    if !channel.canEnter {
                        Image(systemName: "lock.fill")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .accessibilityLabel("Locked")
                    }
                    Spacer(minLength: 8)
                    if node.totalUserCount > 0 {
                        Text("\(node.totalUserCount)")
                            .font(.caption.bold())
                            .monospacedDigit()
                            .padding(.horizontal, 8)
                            .padding(.vertical, 2)
                            .background(Color.secondary.opacity(0.15), in: .capsule)
                            .accessibilityLabel("\(node.totalUserCount) users")
                    }
                }
                .frame(minHeight: 44)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityHint(isJoined ? "You are in this channel" : "Joins the channel")
        }
        .listRowInsets(EdgeInsets(top: 0, leading: 4, bottom: 0, trailing: 16))
    }
}

private struct UserRow: View {
    let user: UserInfo
    let talking: TalkingUsers.Person
    let name: String
    let depth: Int
    let isMe: Bool
    let isLocallyMuted: Bool

    private var talkColor: Color {
        switch talking.state {
        case .whisper: .cyan
        case .shout: .orange
        case .talking, .passive, nil: .green
        }
    }

    var body: some View {
        HStack(spacing: 10) {
            Color.clear.frame(width: CGFloat(depth) * 16 + 30)
            Circle()
                .fill(talking.isTalking ? talkColor : Color.secondary.opacity(0.3))
                .frame(width: 12, height: 12)
                .shadow(color: talking.isTalking ? talkColor.opacity(0.8) : .clear, radius: 4)
                .scaleEffect(talking.isTalking ? 1.15 : 1)
                .animation(.easeInOut(duration: 0.15), value: talking.isTalking)
            Text(verbatim: name)
                .fontWeight(isMe ? .semibold : .regular)
                .lineLimit(1)
            if isMe {
                Text("(you)")
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
            }
            Spacer(minLength: 8)
            badges
        }
        .frame(minHeight: 44)
        .contentShape(Rectangle())
        .listRowInsets(EdgeInsets(top: 0, leading: 4, bottom: 0, trailing: 16))
        .accessibilityElement(children: .combine)
        .accessibilityValue(talking.isTalking ? "Talking" : "")
        .accessibilityHint(isMe ? "" : "Touch and hold for volume, mute and message")
    }

    @ViewBuilder
    private var badges: some View {
        HStack(spacing: 6) {
            if user.isPrioritySpeaker {
                Image(systemName: "star.fill").foregroundStyle(.yellow)
                    .accessibilityLabel("Priority speaker")
            }
            if user.isSelfMuted || user.isMuted || user.isSuppressed {
                Image(systemName: "mic.slash.fill").foregroundStyle(.red)
                    .accessibilityLabel("Muted")
            }
            if user.isSelfDeafened || user.isDeafened {
                Image(systemName: "speaker.slash.fill").foregroundStyle(.orange)
                    .accessibilityLabel("Deafened")
            }
            if isLocallyMuted && !isMe {
                Image(systemName: "speaker.zzz.fill").foregroundStyle(.yellow)
                    .accessibilityLabel("Muted for you")
            }
        }
        .font(.caption)
    }
}
