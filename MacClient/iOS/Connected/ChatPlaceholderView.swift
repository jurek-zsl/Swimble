import SwiftUI

/// Stand-in for the chat screen (next task). While it is on screen, incoming
/// messages count as read.
struct ChatPlaceholderView: View {
    @Environment(MumbleStore.self) private var store

    var body: some View {
        ContentUnavailableView {
            Label("Chat", systemImage: "bubble.left.and.bubble.right")
        } description: {
            Text("\(store.chatMessages.count) messages in this session.")
        }
        .navigationTitle("Chat")
        .navigationBarTitleDisplayMode(.inline)
        .onAppear {
            store.chatVisible = true
            store.markChatRead()
        }
        .onDisappear { store.chatVisible = false }
    }
}
