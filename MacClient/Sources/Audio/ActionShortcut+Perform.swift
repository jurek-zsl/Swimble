import AppKit

extension ActionShortcut {
    /// Does what a press of the shortcut means, in the server window it controls.
    @MainActor func perform(in store: MumbleStore) {
        let settings = SettingsState.shared
        func use(_ mode: TransmitMode) { settings.saving(\.transmitMode).wrappedValue = mode }
        func changeVolume(by percent: Double) {
            settings.saving(\.outputVolumePercent).wrappedValue = min(200, max(0, settings.outputVolumePercent + percent))
        }
        switch command {
        case .pushToMute: break // Held, not pressed: see `GlobalPTT`.
        case .toggleTransmission:
            if store.isTransmissionHeld(.toggle) { store.releaseTransmission(.toggle) } else { store.holdTransmission(.toggle) }
        case .joinChannel: store.joinChannel(channelId: channelId)
        case .toggleListening: store.setListening(channelId: channelId, !store.isListening(to: channelId))
        case .toggleLink:
            guard let own = store.myChannel, own.id != channelId else { return }
            store.setChannelLink(channelId: own.id, otherId: channelId, linked: !own.links.contains(channelId))
        case .sendText: store.sendToOwnChannel(text ?? "")
        case .sendClipboard: store.sendToOwnChannel(NSPasteboard.general.string(forType: .string) ?? "")
        case .volumeUp: changeVolume(by: 10)
        case .volumeDown: changeVolume(by: -10)
        case .nextTransmitMode:
            let modes = TransmitMode.allCases
            use(modes[((modes.firstIndex(of: settings.transmitMode) ?? 0) + 1) % modes.count])
        case .usePushToTalk: use(.pushToTalk)
        case .useVoiceActivity: use(.voiceActivity)
        case .useContinuous: use(.continuous)
        case .showWindow: SessionWindows.bringForward(store)
        case .minimalWindow: settings.set(\.usesMinimalWindow, to: !settings.usesMinimalWindow)
        case .search:
            SessionWindows.bringForward(store)
            store.isSearchingChannels = true
        case .openSettings:
            NSApp.activate()
            SessionWindows.openSettings?()
        }
    }
}

private extension MumbleStore {
    func sendToOwnChannel(_ text: String) {
        guard let channel = myChannelId, let problem = send(ChatOutgoingText.html(from: text), to: .channel(channel), typed: text) else { return }
        logWarning(problem.text)
    }
}
