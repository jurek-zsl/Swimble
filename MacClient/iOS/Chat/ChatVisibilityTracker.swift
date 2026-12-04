import Foundation
import Observation
import SwiftUI

/// Whether chat is on screen anywhere in the app. Every chat view registers
/// itself while it is shown, so with several iPad windows, or both layouts
/// mounted while the size class flips, one view leaving doesn't hide chat for
/// the others. The store's `chatVisible` flag (which keeps unread counts at
/// zero while chat is read) is derived from it. One per process, like the store.
@Observable
@MainActor
final class ChatVisibilityTracker {
    @ObservationIgnored private let store: MumbleStore
    @ObservationIgnored private var visibleChats: Set<UUID> = []

    init(store: MumbleStore) {
        self.store = store
    }

    func chatAppeared(_ id: UUID) {
        visibleChats.insert(id)
        sync()
        store.markChatRead()
    }

    func chatDisappeared(_ id: UUID) {
        visibleChats.remove(id)
        sync()
    }

    /// The app came back to the foreground: messages that arrived meanwhile
    /// are read if chat is showing.
    func appBecameActive() {
        store.markChatRead()
    }

    private func sync() {
        let visible = !visibleChats.isEmpty
        if store.chatVisible != visible { store.chatVisible = visible }
    }
}

/// Whether any chat field (in any window) is being edited, mirrored into
/// `VoiceBarModel.isTextEntryFocused` so hold-Space-to-talk never fights a text
/// field. Counted per field for the same reason as `ChatVisibilityTracker`.
@MainActor
final class TextEntryFocusTracker {
    private let voiceBar: VoiceBarModel
    private var focusedFields: Set<UUID> = []

    init(voiceBar: VoiceBarModel) {
        self.voiceBar = voiceBar
    }

    func setFocused(_ focused: Bool, for id: UUID) {
        if focused { focusedFields.insert(id) } else { focusedFields.remove(id) }
        let editing = !focusedFields.isEmpty
        if voiceBar.isTextEntryFocused != editing { voiceBar.isTextEntryFocused = editing }
    }
}

extension EnvironmentValues {
    /// Gives hardware-keyboard focus back to the connected screen (so Space
    /// talks again) after a text field, sheet or alert took it. A no-op outside it.
    @Entry var restoreKeyboardFocus = RestoreKeyboardFocusAction {}
    /// The process-wide chat-field focus tracker (nil outside the app, e.g. previews).
    @Entry var textEntryFocus: TextEntryFocusTracker?
}

struct RestoreKeyboardFocusAction: Sendable {
    let action: @MainActor @Sendable () -> Void

    init(_ action: @escaping @MainActor @Sendable () -> Void) {
        self.action = action
    }

    @MainActor func callAsFunction() { action() }
}
