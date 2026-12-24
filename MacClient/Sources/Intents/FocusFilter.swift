import AppIntents

/// What Swimble does while a Focus is on; set up in System Settings ▸ Focus.
struct SwimbleFocusFilter: SetFocusFilterIntent {
    static let title: LocalizedStringResource = "Set What Swimble Does"
    static let description = IntentDescription("Mutes you or keeps Swimble quiet during a Focus. When the Focus ends you stay muted until you unmute, so your microphone never opens by itself.")

    @Parameter(title: "Mute Me", default: false) var mutes: Bool
    @Parameter(title: "Deafen Me", default: false) var deafens: Bool
    @Parameter(title: "No Notifications, Sounds or Speech", default: false) var isQuiet: Bool

    var displayRepresentation: DisplayRepresentation {
        var parts: [String] = []
        if deafens { parts.append(String(localized: "Deafens you")) } else if mutes { parts.append(String(localized: "Mutes you")) }
        if isQuiet { parts.append(String(localized: "No notifications, sounds or speech")) }
        return DisplayRepresentation(title: "Swimble", subtitle: "\(parts.formatted(.list(type: .and)))")
    }

    /// macOS calls this when a Focus with this filter starts, and with the
    /// default values when it ends.
    @MainActor func perform() async throws -> some IntentResult {
        FocusFilterState.shared.apply(mutes: mutes, deafens: deafens, isQuiet: isQuiet)
        return .result()
    }
}

@MainActor
final class FocusFilterState {
    static let shared = FocusFilterState()
    /// Events are only written to the chat.
    private(set) var isQuiet = false

    /// A Focus may have been on before Swimble was opened.
    func start() {
        Task {
            guard let filter = try? await SwimbleFocusFilter.current else { return }
            apply(mutes: filter.mutes, deafens: filter.deafens, isQuiet: filter.isQuiet)
        }
    }

    func apply(mutes: Bool, deafens: Bool, isQuiet: Bool) {
        self.isQuiet = isQuiet
        for store in MumbleStore.activeStores where !store.isShutDown {
            if deafens, !store.isSelfDeafened { store.setSelfDeaf(true) } else if mutes, !store.isSelfMuted { store.setSelfMute(true) }
        }
    }
}
