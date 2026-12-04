import SwiftUI

/// The user a long-press action applies to.
struct UserTarget: Identifiable, Equatable {
    let sessionId: UInt32
    let name: String
    var id: UInt32 { sessionId }

    init(_ user: UserInfo) {
        sessionId = user.sessionId
        name = user.name
    }
}

/// Long-press menu of a user row (the touch form of the Mac's right-click menu).
struct UserRowMenu: View {
    @Environment(MumbleStore.self) private var store
    let user: UserInfo
    let isMe: Bool
    let showVolume: () -> Void
    let sendMessage: () -> Void

    var body: some View {
        if isMe {
            Button {
                store.toggleSelfMute()
            } label: {
                Label(store.isSelfMuted ? "Unmute Myself" : "Mute Myself",
                      systemImage: store.isSelfMuted ? "mic.fill" : "mic.slash.fill")
            }
            Button {
                store.toggleSelfDeaf()
            } label: {
                Label(store.isSelfDeafened ? "Undeafen Myself" : "Deafen Myself",
                      systemImage: store.isSelfDeafened ? "speaker.wave.2.fill" : "speaker.slash.fill")
            }
        } else {
            let locallyMuted = store.isUserLocallyMuted(sessionId: user.sessionId)
            Button(action: showVolume) {
                Label("Local Volume…", systemImage: "speaker.wave.2")
            }
            Button {
                store.setUserLocallyMuted(sessionId: user.sessionId, muted: !locallyMuted)
            } label: {
                Label(locallyMuted ? "Unmute for Me" : "Mute for Me",
                      systemImage: locallyMuted ? "speaker.wave.2.fill" : "speaker.zzz.fill")
            }
            Button(action: sendMessage) {
                Label("Send Private Message…", systemImage: "envelope")
            }
        }
    }
}

/// How loud one user is on this device only (0–200 %), plus local mute.
struct LocalVolumeSheet: View {
    @Environment(MumbleStore.self) private var store
    @Environment(\.dismiss) private var dismiss
    let target: UserTarget

    private var volume: Binding<Double> {
        Binding(
            get: { Double(store.userVolumes[target.sessionId] ?? 1.0) },
            set: { store.setUserVolume(sessionId: target.sessionId, volume: Float($0)) })
    }

    private var locallyMuted: Binding<Bool> {
        Binding(
            get: { store.isUserLocallyMuted(sessionId: target.sessionId) },
            set: { store.setUserLocallyMuted(sessionId: target.sessionId, muted: $0) })
    }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    VStack(alignment: .leading, spacing: 8) {
                        HStack {
                            Text("Volume")
                            Spacer()
                            Text(Int((volume.wrappedValue * 100).rounded()), format: .percent)
                                .monospacedDigit()
                                .foregroundStyle(.secondary)
                        }
                        Slider(value: volume, in: 0 ... 2) {
                            Text("Volume")
                        } minimumValueLabel: {
                            Image(systemName: "speaker.fill")
                        } maximumValueLabel: {
                            Image(systemName: "speaker.wave.3.fill")
                        }
                        .accessibilityValue("\(Int((volume.wrappedValue * 100).rounded())) percent")
                        .disabled(locallyMuted.wrappedValue)
                    }
                    .padding(.vertical, 4)
                    Button("Reset to 100 %") { volume.wrappedValue = 1 }
                        .disabled(volume.wrappedValue == 1)
                } footer: {
                    Text("Only changes what you hear on this device.")
                }
                Section {
                    Toggle("Mute for Me", isOn: locallyMuted)
                }
            }
            .navigationTitle(target.name)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
        }
        .presentationDetents([.medium])
    }
}

extension View {
    /// A text prompt that sends a private message to `target` (as the Mac's
    /// "Send Private Message…" does).
    func privateMessageAlert(target: Binding<UserTarget?>) -> some View {
        modifier(PrivateMessageAlert(target: target))
    }
}

private struct PrivateMessageAlert: ViewModifier {
    @Environment(MumbleStore.self) private var store
    @Binding var target: UserTarget?
    @State private var text = ""

    func body(content: Content) -> some View {
        content.alert(
            "Message to \(target?.name ?? "")",
            isPresented: Binding(get: { target != nil }, set: { if !$0 { target = nil } }),
            presenting: target
        ) { recipient in
            TextField("Message", text: $text)
            Button("Cancel", role: .cancel) { text = "" }
            Button("Send") {
                let message = text.trimmingCharacters(in: .whitespacesAndNewlines)
                if !message.isEmpty { store.sendUserMessage(sessionId: recipient.sessionId, message: message) }
                text = ""
            }
        } message: { _ in
            Text("Only they will see it.")
        }
    }
}
