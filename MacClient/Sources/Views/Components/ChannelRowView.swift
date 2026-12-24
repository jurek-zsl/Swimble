import SwiftUI

/// A channel in the tree or in search results.
public struct ChannelRowView: View {
    let store: MumbleStore
    let channel: ChannelInfo
    let userCount: Int
    /// Search results: a Join button instead of the user-count-only layout.
    var showsJoin = false
    @State private var dialog: ChannelDialog?
    @State private var isDescriptionPinned = false
    @State private var isDropTarget = false

    public init(store: MumbleStore, channel: ChannelInfo, userCount: Int, showsJoin: Bool = false) {
        self.store = store
        self.channel = channel
        self.userCount = userCount
        self.showsJoin = showsJoin
    }

    private var isMine: Bool { store.myChannelId == channel.id }
    private var isListening: Bool { store.isListening(to: channel.id) }

    /// The state a screen reader announces after the name.
    private var stateText: String {
        var parts: [String] = []
        if isMine { parts.append(String(localized: "Your channel")) }
        if !channel.canEnter { parts.append(String(localized: "Locked")) }
        if isListening { parts.append(String(localized: "You listen to it")) }
        if channel.isTemporary { parts.append(String(localized: "Temporary")) }
        if userCount > 0 { parts.append(String(localized: "\(userCount) users")) }
        return parts.formatted(.list(type: .and))
    }

    public var body: some View {
        HStack(spacing: 7) {
            Image(systemName: isMine ? "speaker.wave.2.fill" : "folder.fill").foregroundStyle(isMine ? .green : .secondary)
            Text(verbatim: channel.name).fontWeight(isMine ? .semibold : .regular).lineLimit(1)
                .foregroundStyle(channel.canEnter ? .primary : .secondary)
            Group {
                if !channel.canEnter {
                    Image(systemName: "lock.fill").foregroundStyle(.red).help("Locked: you can't enter this channel")
                } else if channel.isEnterRestricted {
                    Image(systemName: "lock.open.fill").foregroundStyle(.green).help("Restricted, but you may enter")
                }
                if isListening { Image(systemName: "ear.fill").foregroundStyle(store.accentTint).help("You listen to this channel") }
                if !channel.links.isEmpty {
                    Image(systemName: "link").foregroundStyle(.secondary)
                        .help("Linked with \(channel.links.map(store.channelName(for:)).formatted(.list(type: .and)))")
                }
                if channel.isTemporary { Image(systemName: "clock").foregroundStyle(.orange).help("Temporary: removed when the last person leaves") }
            }
            .font(.caption)
            .accessibilityHidden(true)
            if channel.descriptionHash != nil {
                Button { isDescriptionPinned = true } label: { Image(systemName: "info.circle").font(.caption) }
                    .buttonStyle(.borderless)
                    .help("Show description")
                    .accessibilityLabel("Description of \(channel.name)")
            }
            PluginDecorationsView(slot: "channel_decoration", store: store, target: channel.id)
            Spacer(minLength: 4)
            if userCount > 0, SettingsState.shared.alwaysShowChannelUserCount {
                let count = channel.maxUsers > 0 ? "\(userCount)/\(channel.maxUsers)" : "\(userCount)"
                Text(verbatim: count).font(.caption.monospacedDigit().bold()).padding(.horizontal, 6).padding(.vertical, 1)
                    .background(.secondary.opacity(0.18), in: .capsule)
                    .accessibilityHidden(true)
            }
            if showsJoin, !isMine {
                Button("Join") { store.tryJoin(channel) }.controlSize(.small).disabled(!channel.canEnter)
            }
        }
        .padding(.vertical, 3)
        .padding(.horizontal, 6)
        .contentShape(.rect)
        .background(isDropTarget ? store.accentTint.opacity(0.25) : .clear, in: .rect(cornerRadius: 6))
        .modifier(ChannelDescriptionPopover(store: store, channel: channel, isPinned: $isDescriptionPinned))
        .dropDestination(for: DraggedUser.self) { users, _ in
            users.first.map { store.drop($0, into: channel) } ?? false
        } isTargeted: { isDropTarget = $0 }
        .simultaneousGesture(TapGesture(count: 2).onEnded { store.tryJoin(channel) })
        .onTapGesture { store.selectedChannelId = channel.id }
        .contextMenu { menu }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(channel.name)
        .accessibilityValue(stateText)
        .accessibilityAction(named: Text("Join")) { store.tryJoin(channel) }
        .sheet(item: $dialog) { dialog in
            switch dialog {
            case .edit: ChannelEditorSheet(store: store, channel: channel, isNew: false)
            case .add: ChannelEditorSheet(store: store, channel: channel, isNew: true)
            case .description: RichTextEditorSheet(store: store, subject: .channel(channel))
            case .access: ChannelPrivilegesModal(store: store, channel: channel)
            case .remove: RemoveChannelSheet(store: store, channel: channel)
            }
        }
    }

    private func filterRule(_ rule: ChannelFilterRule) -> Binding<Bool> {
        Binding(get: { store.filterRule(for: channel.id) == rule }, set: { store.setFilterRule($0 ? rule : nil, for: channel.id) })
    }

    @ViewBuilder
    private var menu: some View {
        Button("Join") { store.tryJoin(channel) }.disabled(isMine || !channel.canEnter)
        Toggle("Listen", isOn: Binding(get: { isListening }, set: { store.setListening(channelId: channel.id, $0) }))
            .disabled(isMine || !isListening && !store.may(.listen, in: channel.id))
        if isListening {
            VolumeStepsMenu(title: String(localized: "Listening Volume"), volume: store.listeningVolume(channelId: channel.id)) {
                store.setListeningVolume(channelId: channel.id, volume: $0)
            }
        }
        Menu("Shout") {
            Button("To This Channel") { store.shout(toChannel: channel.id) }
            Button("To This and Linked Channels") { store.shout(toChannel: channel.id, links: true) }
            Button("To This and Its Subchannels") { store.shout(toChannel: channel.id, children: true) }
            if store.isWhispering {
                Divider()
                Button("Stop Shouting") { store.setWhispering(false) }
            }
        }
        .disabled(!store.may(.whisper, in: channel.id))
        Button("Send Message…") { store.compose(to: .channel(channel.id)) }.disabled(!store.may(.textMessage, in: channel.id))
        Button("Copy Link") { copyLink(to: channel.id, in: store) }

        Divider()
        if channel.descriptionHash != nil { Button("Show Description") { isDescriptionPinned = true } }
        Button("Edit Description…") { dialog = .description }.disabled(!store.may(.write, in: channel.id))
        Button("Edit Channel…") { dialog = .edit }.disabled(!store.may(.write, in: channel.id))
        Button("Access Rules…") { dialog = .access }.disabled(!store.mayEditAccessRules(in: channel.id))
        Button("Add Subchannel…") { dialog = .add }
            .disabled(!store.mayCreateSubchannel(in: channel.id, temporary: false) && !store.mayCreateSubchannel(in: channel.id, temporary: true))
        if let own = store.myChannelId, own != channel.id {
            let isLinked = store.myChannel?.links.contains(channel.id) == true
            Toggle("Linked with Your Channel", isOn: Binding(get: { isLinked }, set: { store.setChannelLink(channelId: own, otherId: channel.id, linked: $0) }))
                .disabled(!store.mayLinkWithOwnChannel(channel.id))
        }
        if !channel.links.isEmpty {
            Button("Unlink from All Channels") { store.unlinkChannel(channelId: channel.id) }.disabled(!store.may(.linkChannel, in: channel.id))
        }
        if channel.parentId != nil {
            Menu("When Filtering") {
                Toggle("Always Show", isOn: filterRule(.pinned))
                Toggle("Hide", isOn: filterRule(.hidden))
            }
        }
        if channel.id != 0 {
            Button("Remove Channel…", role: .destructive) { dialog = .remove }.disabled(!store.may(.write, in: channel.id))
        }
        ContextActionItems(store: store, channel: channel)
        if let context = PluginMenuProvider.channelContext(store: store, channel: channel.id) {
            PluginMenuSlotView(slot: "channel_menu", context: context)
        }
    }
}

private enum ChannelDialog: Identifiable {
    case edit, add, description, access, remove
    var id: Self { self }
}

@MainActor func copyLink(to channel: UInt32, in store: MumbleStore) {
    guard let link = store.link(toChannel: channel) else { return }
    NSPasteboard.general.clearContents()
    NSPasteboard.general.setString(link.absoluteString, forType: .string)
}

private struct RemoveChannelSheet: View {
    let store: MumbleStore
    let channel: ChannelInfo
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Remove \(channel.name)?").font(.headline)
            Text("The channel and everything below it are removed for everyone. People in it are moved to the channel above. This can't be undone.")
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            HStack {
                Spacer()
                Button("Cancel", role: .cancel) { dismiss() }.keyboardShortcut(.cancelAction)
                Button("Remove", role: .destructive) { store.removeChannel(channelId: channel.id); dismiss() }
            }
        }
        .padding(20)
        .frame(width: 400)
    }
}
