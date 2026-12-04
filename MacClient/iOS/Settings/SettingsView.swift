import AVKit
import SwiftUI

/// Grouped settings form: Voice, Audio Output, Notifications, Appearance,
/// Certificate, Network, About.
struct SettingsView: View {
    @Environment(IOSSettings.self) private var settings
    @Environment(MumbleStore.self) private var store

    private var engine: IOSAudioEngine? { store.audioEngine as? IOSAudioEngine }

    var body: some View {
        @Bindable var settings = settings
        Form {
            voiceSection(settings: $settings)
            audioOutputSection(settings: $settings)
            notificationsSection(settings: $settings)
            appearanceSection(settings: $settings)
            certificateSection
            networkSection(settings: $settings)
            aboutSection
        }
        .navigationTitle("Settings")
        .navigationBarTitleDisplayMode(.inline)
        .onChange(of: settings.applySignature) { _, _ in
            settings.apply(to: store)
        }
    }

    // MARK: Voice

    @ViewBuilder
    private func voiceSection(settings: Bindable<IOSSettings>) -> some View {
        Section {
            Picker("Transmit Mode", selection: settings.transmitMode) {
                ForEach(TransmitMode.allCases) { mode in
                    Text(mode.rawValue).tag(mode)
                }
            }
            if settings.wrappedValue.transmitMode == .pushToTalk {
                Picker("Push-to-Talk Style", selection: settings.pttStyle) {
                    ForEach(PTTStyle.allCases) { style in
                        Text(style.rawValue).tag(style)
                    }
                }
                .pickerStyle(.segmented)
            }
        } header: {
            Text("Voice")
        } footer: {
            Text("With the screen locked, use Voice Activation or Continuous — push-to-talk needs the app open.")
        }

        Section {
            if settings.wrappedValue.transmitMode == .voiceActivity {
                VStack(alignment: .leading, spacing: 8) {
                    HStack {
                        Text("Voice Activation Threshold")
                        Spacer()
                        Text("\(Int(settings.wrappedValue.vadThresholdDb)) dB")
                            .monospacedDigit()
                            .foregroundStyle(.secondary)
                    }
                    Slider(value: settings.vadThresholdDb, in: -80 ... -10, step: 1)
                        .accessibilityLabel("Voice activation threshold")
                        .accessibilityValue("\(Int(settings.wrappedValue.vadThresholdDb)) decibels")
                    MicLevelMeter(levelDb: engine?.inputLevelDb ?? -100,
                                  thresholdDb: settings.wrappedValue.vadThresholdDb)
                    if engine?.isRunning != true {
                        Text("The level meter is live while you are connected to a server.")
                            .font(.footnote)
                            .foregroundStyle(.secondary)
                    }
                }
                .padding(.vertical, 4)
            }
            VStack(alignment: .leading, spacing: 4) {
                HStack {
                    Text("Microphone Gain")
                    Spacer()
                    Text("\(Int((settings.wrappedValue.micGain * 100).rounded()))%")
                        .monospacedDigit()
                        .foregroundStyle(.secondary)
                }
                Slider(value: settings.micGain, in: 0 ... 2)
                    .accessibilityLabel("Microphone gain")
            }
            .padding(.vertical, 4)
            Toggle("Echo Cancellation & Noise Reduction", isOn: settings.voiceProcessingEnabled)
        }
    }

    // MARK: Audio output

    @ViewBuilder
    private func audioOutputSection(settings: Bindable<IOSSettings>) -> some View {
        Section("Audio Output") {
            VStack(alignment: .leading, spacing: 4) {
                HStack {
                    Text("Output Volume")
                    Spacer()
                    Text("\(Int((settings.wrappedValue.outputVolume * 100).rounded()))%")
                        .monospacedDigit()
                        .foregroundStyle(.secondary)
                }
                Slider(value: settings.outputVolume, in: 0 ... 2)
                    .accessibilityLabel("Output volume")
            }
            .padding(.vertical, 4)
            Toggle("Use Speaker by Default", isOn: settings.preferSpeaker)
            Toggle("Lower Other Audio While Talking", isOn: settings.duckOtherAudio)
            HStack {
                Text("Output Route")
                Spacer()
                RoutePickerView()
                    .frame(width: 44, height: 44)
            }
        }
    }

    // MARK: Notifications

    @ViewBuilder
    private func notificationsSection(settings: Bindable<IOSSettings>) -> some View {
        Section("Notifications") {
            Toggle("Message Notifications", isOn: settings.notifyMessages)
            Toggle("Only When Mentioned", isOn: settings.notifyMentionsOnly)
                .disabled(!settings.wrappedValue.notifyMessages)
            Toggle("Join & Leave Sounds", isOn: settings.playJoinLeaveSounds)
        }
    }

    // MARK: Appearance

    @ViewBuilder
    private func appearanceSection(settings: Bindable<IOSSettings>) -> some View {
        Section("Appearance") {
            Picker("Theme", selection: settings.appearance) {
                ForEach(AppearanceSetting.allCases) { option in
                    Text(option.rawValue).tag(option)
                }
            }
            .pickerStyle(.segmented)
        }
    }

    // MARK: Certificate

    private var certificateSection: some View {
        Section("Certificate") {
            NavigationLink {
                CertificatePlaceholderView()
            } label: {
                Label("Client Certificate", systemImage: "checkmark.seal")
            }
        }
    }

    // MARK: Network

    @ViewBuilder
    private func networkSection(settings: Bindable<IOSSettings>) -> some View {
        Section {
            Toggle("Reconnect Automatically", isOn: settings.reconnectAutomatically)
            Toggle("Force TCP", isOn: settings.forceTCP)
        } header: {
            Text("Network")
        } footer: {
            Text("Force TCP sends voice over the server connection instead of UDP. Use it on networks that block UDP.")
        }
    }

    // MARK: About

    private var aboutSection: some View {
        Section("About") {
            LabeledContent("Version", value: Self.versionString)
            NavigationLink("Mumble License") {
                LicenseView()
            }
        }
    }

    static var versionString: String {
        let info = Bundle.main.infoDictionary
        let short = info?["CFBundleShortVersionString"] as? String ?? "?"
        let build = info?["CFBundleVersion"] as? String ?? "?"
        return "\(short) (\(build))"
    }
}

/// Horizontal level bar for the microphone with a marker at the VAD threshold.
struct MicLevelMeter: View {
    var levelDb: Float
    var thresholdDb: Float

    private static let floorDb: Float = -80
    private static let ceilingDb: Float = -10

    private func fraction(_ db: Float) -> CGFloat {
        let clamped = min(max(db, Self.floorDb), Self.ceilingDb)
        return CGFloat((clamped - Self.floorDb) / (Self.ceilingDb - Self.floorDb))
    }

    var body: some View {
        GeometryReader { proxy in
            ZStack(alignment: .leading) {
                Capsule().fill(.quaternary)
                Capsule()
                    .fill(levelDb >= thresholdDb ? Color.green : Color.secondary)
                    .frame(width: max(0, proxy.size.width * fraction(levelDb)))
                Rectangle()
                    .fill(.primary)
                    .frame(width: 2)
                    .offset(x: proxy.size.width * fraction(thresholdDb) - 1)
            }
        }
        .frame(height: 8)
        .clipShape(Capsule())
        .accessibilityElement()
        .accessibilityLabel("Microphone level")
        .accessibilityValue("\(Int(levelDb)) decibels")
    }
}

/// The system audio route button (speaker, Bluetooth, AirPlay).
struct RoutePickerView: UIViewRepresentable {
    func makeUIView(context: Context) -> AVRoutePickerView {
        let view = AVRoutePickerView()
        view.prioritizesVideoDevices = false
        view.activeTintColor = .tintColor
        view.tintColor = .secondaryLabel
        return view
    }

    func updateUIView(_ uiView: AVRoutePickerView, context: Context) {}
}

struct LicenseView: View {
    private static let text: String = {
        guard let url = Bundle.main.url(forResource: "LICENSE", withExtension: "mumble"),
              let text = try? String(contentsOf: url, encoding: .utf8) else {
            return "License text unavailable."
        }
        return text
    }()

    var body: some View {
        ScrollView {
            Text(Self.text)
                .font(.footnote.monospaced())
                .padding()
                .frame(maxWidth: .infinity, alignment: .leading)
                .textSelection(.enabled)
        }
        .navigationTitle("Mumble License")
        .navigationBarTitleDisplayMode(.inline)
    }
}

/// Stands in until the certificate screen lands.
struct CertificatePlaceholderView: View {
    var body: some View {
        ContentUnavailableView("Client Certificate", systemImage: "checkmark.seal",
                               description: Text("Certificate management is coming soon."))
            .navigationTitle("Certificate")
            .navigationBarTitleDisplayMode(.inline)
    }
}
