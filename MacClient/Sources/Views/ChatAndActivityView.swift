import SwiftUI
import UniformTypeIdentifiers

/// The channel's header, the log and the message field. Each part observes only
/// what it shows, so typing or a talking user never redraws the log.
public struct ChatAndActivityView: View {
    let store: MumbleStore
    @State private var attachment: ChatAttachment?
    @State private var isDropTarget = false
    @State private var isSearching = false
    @State private var search = ""

    public init(store: MumbleStore) { self.store = store }

    public var body: some View {
        VStack(spacing: 0) {
            ChatHeaderView(store: store, isSearching: $isSearching)
            Divider()
            if isSearching {
                ChatSearchBar(search: $search) { isSearching = false; search = "" }
                Divider()
            }
            ChatStreamView(store: store, search: search)
            CaptionsView(store: store)
            Divider()
            ChatComposeBar(store: store, attachment: $attachment)
        }
        .dropDestination(for: URL.self) { urls, _ in
            if let data = urls.lazy.compactMap(ImagePicker.read).first {
                attachment = ChatAttachment(data)
                return true
            }
            // This view covers the window's own drop target, so plugin files are passed on.
            return PluginInstallFlow.handleDrop(urls)
        } isTargeted: { isDropTarget = $0 }
        .overlay {
            if isDropTarget {
                Label("Drop an Image to Attach It", systemImage: "photo.badge.plus")
                    .font(.title3.bold())
                    .padding(28)
                    .glassEffect(.regular.tint(store.accentTint.opacity(0.4)), in: .rect(cornerRadius: 20))
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .background(.black.opacity(0.25))
                    .allowsHitTesting(false)
            }
        }
    }
}

private struct ChatSearchBar: View {
    @Binding var search: String
    let close: () -> Void
    @FocusState private var isFocused: Bool

    var body: some View {
        HStack {
            Image(systemName: "magnifyingglass").foregroundStyle(.secondary).accessibilityHidden(true)
            TextField("Search Messages", text: $search).textFieldStyle(.plain).focused($isFocused)
            Button("Done", action: close).keyboardShortcut(.cancelAction).controlSize(.small)
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 8)
        .onAppear { isFocused = true }
    }
}

private struct ChatHeaderView: View {
    let store: MumbleStore
    @Binding var isSearching: Bool
    @State private var showsConnection = false
    @State private var showsDescription = false

    private var channel: ChannelInfo? {
        let id = store.selectedChannelId ?? store.myChannelId
        return store.channels.first { $0.id == id }
    }

    var body: some View {
        HStack(spacing: 10) {
            Image(systemName: store.isViewingCurrentChannel ? "speaker.wave.2.fill" : "number")
                .foregroundStyle(store.isViewingCurrentChannel ? .green : .secondary)
                .font(.title3)
                .accessibilityHidden(true)
            Text(verbatim: channel?.name ?? store.sessionTitle)
                .font(.title3.bold())
                .lineLimit(1)
                .layoutPriority(1)
                .accessibilityAddTraits(.isHeader)
            if store.isViewingCurrentChannel {
                Text("You're here").font(.caption.weight(.semibold)).padding(.horizontal, 7).padding(.vertical, 2)
                    .background(.green.opacity(0.18), in: .capsule)
            }
            if let channel, channel.descriptionHash != nil {
                Button { showsDescription.toggle() } label: { Image(systemName: "info.circle") }
                    .help("Channel description")
                    .accessibilityLabel("Channel description")
                    .onDemandPopover(isPresented: $showsDescription, text: showsDescription ? store.channelDescription(for: channel) : nil) {
                        ChannelDescriptionCard(store: store, channel: channel) { showsDescription = false }
                    }
            }
            Spacer(minLength: 12)
            if let channel, !store.isViewingCurrentChannel, store.connectionStatus == .connected {
                Button("Join") { store.tryJoin(channel) }
                    .buttonStyle(.borderedProminent)
                    .tint(store.accentTint)
                    .disabled(!channel.canEnter)
                    .help(channel.canEnter ? "Join this channel" : "This channel is locked")
            }
            Button { isSearching.toggle() } label: { Image(systemName: "magnifyingglass") }
                .keyboardShortcut("f", modifiers: .command)
                .help("Search messages")
                .accessibilityLabel("Search messages")
            Menu {
                Button("Save Chat Log…", action: saveLog)
                Button("Clear Chat") { store.chatMessages.removeAll() }
            } label: { Image(systemName: "ellipsis.circle") }
                .menuIndicator(.hidden)
                .fixedSize()
                .disabled(store.chatMessages.isEmpty)
                .help("More")
                .accessibilityLabel("More chat actions")
            if store.connectionStatus == .connected {
                Button { showsConnection.toggle() } label: {
                    Label { Text(verbatim: "\(Int(store.tcpPingMs)) ms").monospacedDigit() } icon: {
                        Image(systemName: store.usingUdpTunnel ? "arrow.triangle.swap" : "bolt.fill").foregroundStyle(store.usingUdpTunnel ? .orange : .green)
                    }
                    .font(.callout)
                }
                .help(store.usingUdpTunnel ? "Voice goes through the slower TCP connection" : "Connection quality")
                .popover(isPresented: $showsConnection) {
                    ScrollView { ConnectionDetailsView(store: store).padding(16) }.frame(width: 360, height: 420)
                }
            }
        }
        .buttonStyle(.borderless)
        .padding(.horizontal, 16)
        .padding(.vertical, 9)
        .background(.bar)
    }

    private func saveLog() {
        let panel = NSSavePanel()
        panel.allowedContentTypes = [.plainText]
        panel.nameFieldStringValue = "\(store.sessionTitle) \(Date.now.formatted(.iso8601.year().month().day()))"
        guard panel.runModal() == .OK, let url = panel.url else { return }
        do { try Data(store.chatLog().utf8).write(to: url, options: .atomic) } catch { NSAlert(error: error).runModal() }
    }
}
