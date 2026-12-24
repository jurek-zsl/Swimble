import SwiftUI

/// Microphone preview is scoped to audio settings, never unrelated tabs.
struct AudioPreviewLifecycle: ViewModifier {
    @Bindable var store: MumbleStore
    let tab: SettingsTab
    @State private var active = false
    private var needsPreview: Bool { tab == .audioInput || tab == .audioOutput }
    func body(content: Content) -> some View {
        content.onAppear { update() }
            .onChange(of: tab) { _, _ in update() }
            .onChange(of: audible) { SettingsState.shared.previewAudio() }
            .onDisappear { end() }
    }
    /// Every setting whose effect can be heard or seen on the meter.
    private var audible: [String] {
        let state = SettingsState.shared
        return [state.audioInputDevice, state.audioOutputDevice, state.transmitMode.rawValue, "\(state.silenceBelowDb)", "\(state.speechAboveDb)",
                "\(state.voiceHold)", "\(state.maxAmplification)", "\(state.echoCancellation)", "\(state.airPodsAudioLockEnabled)",
                "\(state.outputVolumePercent)", "\(state.audioDuckingEnabled)"]
    }
    private func update() {
        if needsPreview && !active { active = true; store.macAudioEngine.beginPreview() }
        else if !needsPreview { end() }
    }
    private func end() {
        guard active else { return }
        active = false
        SettingsState.shared.set(\.loopbackMode, to: .none)
        store.client.setLoopbackMode(mode: 0)
        store.macAudioEngine.endPreview()
    }
}
