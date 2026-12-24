import SwiftUI

/// Floating Liquid Glass voice controls: mute, deafen, push-to-talk (or a
/// talking indicator outside push-to-talk), audio route and disconnect. The
/// microphone banner sits above it when access is off.
struct VoiceBarArea: View {
    @Environment(VoiceBarModel.self) private var model

    var body: some View {
        VStack(spacing: 10) {
            if model.showsMicBanner {
                MicrophoneBanner()
                    .transition(.move(edge: .bottom).combined(with: .opacity))
            }
            VoiceBar()
        }
        // On a wide iPad detail pane the talk capsule would otherwise stretch
        // across the whole screen; keep the bar at a thumb-friendly width.
        .frame(maxWidth: 620)
        .padding(.horizontal, 16)
        .padding(.bottom, 8)
        .animation(.spring(response: 0.3, dampingFraction: 0.8), value: model.showsMicBanner)
    }
}

struct VoiceBar: View {
    @Environment(MumbleStore.self) private var store
    @Environment(ConnectFlow.self) private var flow
    @Environment(IOSSettings.self) private var settings
    @Environment(VoiceBarModel.self) private var model
    @Environment(\.restoreKeyboardFocus) private var restoreKeyboardFocus
    @Namespace private var glassNamespace
    @State private var confirmingDisconnect = false

    private static let circle: CGFloat = 48

    var body: some View {
        GlassEffectContainer(spacing: 14) {
            HStack(spacing: 8) {
                muteButton
                deafenButton
                if model.showsPTTButton {
                    PushToTalkControl(glassNamespace: glassNamespace)
                } else {
                    TalkingIndicator(glassNamespace: glassNamespace)
                }
                routeButton
                disconnectButton
            }
        }
        .animation(.spring(response: 0.28, dampingFraction: 0.75), value: store.isSelfMuted)
        .animation(.spring(response: 0.28, dampingFraction: 0.75), value: store.isSelfDeafened)
        .animation(.spring(response: 0.28, dampingFraction: 0.75), value: settings.transmitMode)
        .animation(.spring(response: 0.28, dampingFraction: 0.75), value: model.isPTTActive)
        .confirmationDialog("Disconnect from \(store.activeBookmark?.name ?? "the server")?",
                            isPresented: $confirmingDisconnect, titleVisibility: .visible) {
            Button("Disconnect", role: .destructive) { flow.disconnect() }
        }
        .onChange(of: confirmingDisconnect) { _, showing in
            if !showing { restoreKeyboardFocus() }
        }
    }

    private var muteButton: some View {
        Button {
            model.toggleMute()
        } label: {
            Image(systemName: store.isSelfMuted ? "mic.slash.fill" : "mic.fill")
                .font(.title3)
                .foregroundStyle(store.isSelfMuted ? Color.white : Color.primary)
                .contentTransition(.symbolEffect(.replace))
                .frame(width: Self.circle, height: Self.circle)
                .contentShape(.circle)
        }
        .buttonStyle(.plain)
        .glassEffect(.regular.tint(store.isSelfMuted ? .red : nil).interactive(), in: .circle)
        .glassEffectID("mute", in: glassNamespace)
        .accessibilityLabel(store.isSelfMuted ? "Unmute microphone" : "Mute microphone")
    }

    private var deafenButton: some View {
        Button {
            model.toggleDeafen()
        } label: {
            Image(systemName: store.isSelfDeafened ? "speaker.slash.fill" : "headphones")
                .font(.title3)
                .foregroundStyle(store.isSelfDeafened ? Color.white : Color.primary)
                .contentTransition(.symbolEffect(.replace))
                .frame(width: Self.circle, height: Self.circle)
                .contentShape(.circle)
        }
        .buttonStyle(.plain)
        .glassEffect(.regular.tint(store.isSelfDeafened ? .orange : nil).interactive(), in: .circle)
        .glassEffectID("deafen", in: glassNamespace)
        .accessibilityLabel(store.isSelfDeafened ? "Undeafen" : "Deafen")
    }

    private var routeButton: some View {
        RoutePickerView(tintColor: .label)
            .frame(width: Self.circle, height: Self.circle)
            .glassEffect(.regular.interactive(), in: .circle)
            .glassEffectID("route", in: glassNamespace)
            .accessibilityLabel("Audio output")
    }

    private var disconnectButton: some View {
        Button {
            confirmingDisconnect = true
        } label: {
            Image(systemName: "phone.down.fill")
                .font(.title3)
                .foregroundStyle(.white)
                .frame(width: Self.circle, height: Self.circle)
                .contentShape(.circle)
        }
        .buttonStyle(.plain)
        .glassEffect(.regular.tint(.red).interactive(), in: .circle)
        .glassEffectID("disconnect", in: glassNamespace)
        .accessibilityLabel("Disconnect")
    }
}

/// The large talk control. Hold style: talks while touched. Toggle style: each
/// touch flips it. A `GestureState` resets when the touch ends *or* is
/// cancelled (system gesture, alert), so a hold can't stick.
private struct PushToTalkControl: View {
    @Environment(VoiceBarModel.self) private var model
    @Environment(IOSSettings.self) private var settings
    @Environment(MumbleStore.self) private var store
    let glassNamespace: Namespace.ID
    @GestureState private var isTouching = false

    private var title: String {
        if model.isPTTActive { return store.isSelfMuted ? String(localized: "Muted") : String(localized: "Talking") }
        return settings.pttStyle == .hold ? String(localized: "Hold to Talk") : String(localized: "Tap to Talk")
    }

    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: model.isPTTActive ? "waveform" : "hand.tap.fill")
                .symbolEffect(.variableColor.iterative, isActive: model.isPTTActive && !store.isSelfMuted)
            Text(title)
                .lineLimit(1)
                .minimumScaleFactor(0.6)
        }
        .font(.headline)
        .foregroundStyle(model.isPTTActive ? Color.white : Color.primary)
        .padding(.horizontal, 12)
        .frame(maxWidth: .infinity, minHeight: 72)
        .contentShape(.capsule)
        .glassEffect(.regular.tint(model.isPTTActive ? .green : nil).interactive(), in: .capsule)
        .glassEffectID("talk", in: glassNamespace)
        .gesture(
            DragGesture(minimumDistance: 0)
                .updating($isTouching) { _, touching, _ in touching = true }
        )
        .onChange(of: isTouching) { _, touching in
            if touching { model.pttPressed() } else { model.pttReleased() }
        }
        .onDisappear { model.pttControlDisappeared() }
        .accessibilityElement()
        .accessibilityLabel("Push to talk")
        .accessibilityValue(model.isPTTActive ? "Talking" : "Off")
        .accessibilityHint(settings.pttStyle == .hold ? "Touch and hold to talk" : "Double-tap to start or stop talking")
        .accessibilityAddTraits(.isButton)
        .accessibilityAction { model.pttAccessibilityActivate() }
    }
}

/// Replaces the talk control in voice-activation and continuous modes.
/// Its own view so the ~15 Hz transmit updates don't re-render the whole bar.
private struct TalkingIndicator: View {
    @Environment(MumbleStore.self) private var store
    @Environment(IOSSettings.self) private var settings
    let glassNamespace: Namespace.ID

    var body: some View {
        let transmitting = store.audioEngine.isTransmitting
        HStack(spacing: 8) {
            Image(systemName: transmitting ? "waveform" : "waveform.slash")
                .symbolEffect(.variableColor.iterative, isActive: transmitting)
            Text(transmitting ? "Talking" : settings.transmitMode == .continuous ? "Continuous" : "Voice Activated")
                .lineLimit(1)
                .minimumScaleFactor(0.6)
        }
        .font(.headline)
        .foregroundStyle(transmitting ? Color.white : Color.secondary)
        .padding(.horizontal, 12)
        .frame(maxWidth: .infinity, minHeight: 72)
        .glassEffect(.regular.tint(transmitting ? .green : nil), in: .capsule)
        .glassEffectID("talk", in: glassNamespace)
        .accessibilityElement(children: .combine)
        .accessibilityLabel(transmitting ? "Talking" : "Not talking")
    }
}

/// Persistent notice that the microphone is off, with a way to fix it.
private struct MicrophoneBanner: View {
    @Environment(\.openURL) private var openURL

    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: "mic.slash.fill")
                .font(.title3)
                .foregroundStyle(.orange)
            VStack(alignment: .leading, spacing: 2) {
                Text("Microphone access is off")
                    .font(.subheadline.bold())
                Text("You can listen, but others can't hear you.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            Spacer(minLength: 8)
            Button("Open Settings") {
                if let url = URL(string: UIApplication.openSettingsURLString) { openURL(url) }
            }
            .buttonStyle(.glassProminent)
            .controlSize(.small)
        }
        .padding(12)
        .glassEffect(.regular, in: .rect(cornerRadius: 20))
        .accessibilityElement(children: .contain)
    }
}
