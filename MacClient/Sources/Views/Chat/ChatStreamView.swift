import SwiftUI

/// The scrolling log. It follows new messages only while its end is in view, so
/// reading older ones is never interrupted.
struct ChatStreamView: View {
    let store: MumbleStore
    let search: String
    @State private var position = ScrollPosition(edge: .bottom)
    @State private var isAtEnd = true
    /// The newest line seen, for counting the ones below.
    @State private var lastSeen: UInt64?

    private struct Extent: Equatable {
        var isAtEnd: Bool
        var height: CGFloat
    }

    private var found: [ChatEntry] {
        store.chatEntries.filter { entry in
            entry.message.senderName.localizedStandardContains(search)
                || (entry.notice?.text ?? plainChatText(fromHTML: entry.message.htmlBody)).localizedStandardContains(search)
        }
    }

    private var unseen: Int {
        guard !isAtEnd, let lastSeen else { return 0 }
        return store.chatEntries.reversed().prefix { $0.id > lastSeen }.count
    }

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 12) {
                if search.isEmpty {
                    ForEach(store.chatEntries) { ChatRow(store: store, entry: $0) }
                } else {
                    ForEach(found) { ChatRow(store: store, entry: $0) }
                }
            }
            .padding(20)
        }
        .scrollPosition($position)
        .defaultScrollAnchor(.bottom, for: .initialOffset)
        .onScrollGeometryChange(for: Extent.self) { geometry in
            Extent(isAtEnd: geometry.visibleRect.maxY >= geometry.contentSize.height - 48, height: geometry.contentSize.height)
        } action: { old, new in
            // Something was added, or an image got its size, while the end was in view.
            if old.isAtEnd, !new.isAtEnd, new.height > old.height { position.scrollTo(edge: .bottom) } else { isAtEnd = new.isAtEnd }
            if isAtEnd { lastSeen = store.chatEntries.last?.id }
        }
        .overlay {
            if store.chatMessages.isEmpty {
                ContentUnavailableView("No Messages Yet", systemImage: "bubble.left.and.bubble.right",
                                       description: Text("Messages from your channel, private messages and what happens on the server appear here."))
            } else if !search.isEmpty, found.isEmpty {
                ContentUnavailableView.search(text: search)
            }
        }
        .overlay(alignment: .bottom) {
            if !isAtEnd, search.isEmpty {
                Button { position.scrollTo(edge: .bottom) } label: {
                    Label { unseen > 0 ? Text("\(unseen) new messages") : Text("Go to Newest") } icon: { Image(systemName: "arrow.down") }
                        .padding(.horizontal, 12)
                        .padding(.vertical, 6)
                }
                .buttonStyle(.plain)
                .glassEffect(.regular.interactive(), in: .capsule)
                .padding(.bottom, 10)
            }
        }
        .onAppear {
            store.chatVisible = true
            store.markChatRead()
            lastSeen = store.chatEntries.last?.id
        }
        .onDisappear { store.chatVisible = false }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in store.markChatRead() }
    }
}
