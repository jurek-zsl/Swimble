import AppKit
import SwiftUI

/// Someone in the channel tree: whether they talk, their avatar, name and state.
public struct UserRowView: View {
    let store: MumbleStore
    let user: UserInfo
    @State private var dialog: UserDialog?
    @State private var isHovered = false
    @State private var showsComment = false
    @State private var showsAvatar = false
    @State private var showsVolume = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    public init(store: MumbleStore, user: UserInfo) {
        self.store = store
        self.user = user
    }

    private var isMe: Bool { user.sessionId == store.mySessionId }
    private var isTalking: Bool { isMe ? store.audioEngine.isTransmitting : store.talking.person(user.sessionId).isTalking }
    private var talkingState: TalkingState { isMe ? (store.isWhispering ? .whisper : .talking) : store.talking.person(user.sessionId).state ?? .passive }
    private var name: String { store.displayName(user) }

    private struct Badge: Hashable { let icon: String, color: Color, text: String }

    private var badges: [Badge] {
        let setting = isMe ? LocalUserSetting() : store.localSetting(for: user)
        var list: [Badge] = []
        func add(_ condition: Bool, _ icon: String, _ color: Color, _ text: String) { if condition { list.append(Badge(icon: icon, color: color, text: text)) } }
        add(ClientPreferences.shared.isFriend(user), "heart.fill", .pink, String(localized: "Friend"))
        add((user.userId ?? 0) > 0, "checkmark.seal.fill", .blue, String(localized: "Registered on this server"))
        add(user.isPrioritySpeaker, "star.fill", .yellow, String(localized: "Priority speaker"))
        add(user.isRecording, "record.circle.fill", .red, String(localized: "Recording"))
        add(user.isSuppressed, "mic.slash", .orange, String(localized: "May not speak in this channel"))
        add(user.isMuted, "mic.slash.fill", .blue, String(localized: "Muted by the server"))
        add(user.isSelfMuted, "mic.slash.fill", .red, String(localized: "Muted"))
        add(user.isDeafened, "headphones.slash", .blue, String(localized: "Deafened by the server"))
        add(user.isSelfDeafened, "headphones.slash", .red, String(localized: "Deafened"))
        add(setting.isMuted, "speaker.slash.fill", .orange, String(localized: "Muted for you"))
        add(setting.ignoresText, "text.badge.xmark", .purple, String(localized: "You ignore their messages"))
        return list
    }

    public var body: some View {
        HStack(spacing: 8) {
            SpeakingOrbView(isTalking: isTalking, talkingState: talkingState, size: 10)
            if user.textureHash != nil {
                Button { showsAvatar.toggle() } label: { AvatarView(store: store, user: user, side: 18) }
                    .buttonStyle(.plain)
                    .accessibilityLabel("Avatar of \(name)")
                    .popover(isPresented: $showsAvatar) { AvatarView(store: store, user: user, side: 240).padding(12) }
            }
            Text(verbatim: name).fontWeight(isTalking ? .semibold : .regular).lineLimit(1)
            if name != user.name, !SettingsState.shared.showsNicknamesOnly {
                Text(verbatim: "(\(user.name))").font(.caption).foregroundStyle(.secondary).lineLimit(1)
            }
            if isMe { Text("(you)").font(.caption).foregroundStyle(.secondary) }
            Spacer(minLength: 4)
            if !isMe, SettingsState.shared.hoverUserShowsVolume, isHovered || showsVolume {
                Button { showsVolume.toggle() } label: { Image(systemName: "speaker.wave.2.fill").font(.caption) }
                    .buttonStyle(.borderless)
                    .help("Volume for you")
                    .accessibilityLabel("Volume of \(name)")
                    .popover(isPresented: $showsVolume, arrowEdge: .trailing) { UserVolumeSlider(store: store, session: user.sessionId).padding(12) }
            }
            if user.commentHash != nil {
                Button { showsComment.toggle() } label: { Image(systemName: "text.bubble").font(.caption) }
                    .buttonStyle(.borderless)
                    .help("Show comment")
                    .accessibilityLabel("Comment of \(name)")
                    .onDemandPopover(isPresented: $showsComment, text: showsComment ? store.comment(for: user) : nil, arrowEdge: .trailing) {
                        RichTextCard(html: store.comment(for: user), retry: { _ = store.comment(for: user) }, close: { showsComment = false }) {
                            if user.textureHash != nil { AvatarView(store: store, user: user, side: 22) }
                            Text(verbatim: name)
                        }
                    }
            }
            PluginDecorationsView(slot: "user_decoration", store: store, target: user.sessionId)
            ForEach(badges, id: \.self) { badge in
                Image(systemName: badge.icon).font(.caption).foregroundStyle(badge.color).help(badge.text).accessibilityHidden(true)
            }
        }
        .padding(.vertical, 3)
        .padding(.horizontal, 6)
        .background(isTalking ? Color.green.opacity(0.14) : isHovered ? Color.secondary.opacity(0.12) : .clear, in: .rect(cornerRadius: 6))
        .animation(reduceMotion ? nil : .easeInOut(duration: 0.15), value: isTalking)
        .onHover { isHovered = $0 }
        .contentShape(.rect)
        .selectionDisabled()
        .draggable(store.dragItem(for: user)) { Label { Text(verbatim: name) } icon: { Image(systemName: "person.fill") }.padding(6) }
        .overlay { RightClickMenu { NSMenu(entries: menuEntries) } }
        .contextMenu { MenuEntriesView(entries: menuEntries) }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(name)
        .accessibilityValue(spokenState(isTalking: isTalking, badges: badges.map(\.text)))
        .sheet(item: $dialog) { UserDialogView(store: store, user: user, dialog: $0) }
    }

    private func spokenState(isTalking: Bool, badges: [String]) -> String {
        let states: [String] = isTalking ? [String(localized: "Talking")] + badges : badges
        return states.formatted(.list(type: .and))
    }

    private var menuEntries: [MenuEntry] {
        UserMenu.entries(store: store, user: user,
                         open: { if $0 == .message { store.compose(to: .users([user.sessionId])) } else { dialog = $0 } },
                         showComment: { showsComment = true }, showAvatar: { showsAvatar = true },
                         pickAvatar: { AvatarPicker.choose(for: store) })
            + pluginEntries
    }

    private var pluginEntries: [MenuEntry] {
        guard let context = PluginMenuProvider.userContext(store: store, session: user.sessionId) else { return [] }
        return PluginMenuProvider.entries(slot: "user_menu", context: context)
    }
}

struct UserVolumeSlider: View {
    let store: MumbleStore
    let session: UInt32

    var body: some View {
        let volume = store.localSetting(sessionId: session).volume
        VStack(alignment: .leading, spacing: 4) {
            Text("Volume for you: \(Double(volume).formatted(.percent.precision(.fractionLength(0))))").font(.callout.monospacedDigit())
            Slider(value: Binding(get: { store.localSetting(sessionId: session).volume },
                                  set: { new in store.changeLocalSetting(sessionId: session) { $0.volume = new } }), in: 0...2) { Text("Volume for you") }
                .labelsHidden()
                .frame(width: 180)
        }
    }
}

/// Someone's avatar, decoded small and off the main thread. Fetched from the
/// server when it is first shown.
struct AvatarView: View {
    let store: MumbleStore
    let user: UserInfo
    let side: CGFloat
    @State private var image: CGImage?

    var body: some View {
        let data = store.avatarData(for: user)
        Group {
            if let image {
                Image(decorative: image, scale: 2).resizable().scaledToFill()
            } else {
                Image(systemName: "person.crop.square.fill").resizable().foregroundStyle(.secondary)
            }
        }
        .frame(width: side, height: side)
        .clipShape(.rect(cornerRadius: side / 5))
        .task(id: data) {
            guard let data else { image = nil; return }
            image = await ChatImageCache.shared.result(for: data).image
        }
    }
}

@MainActor
enum AvatarPicker {
    static func choose(for store: MumbleStore) {
        guard let source = ImagePicker.chooseFile() else { return }
        let limit = Int(store.connectionInfo?.maxImageMessageLength ?? 0)
        Task {
            let avatar = await Task.detached { OutgoingImage.avatar(from: source, maxBytes: limit > 0 ? min(limit, 120_000) : 120_000) }.value
            if let avatar { store.setAvatar(data: avatar) } else { store.logWarning(String(localized: "This image can't be used as an avatar.")) }
        }
    }
}

/// Kick, ban, nickname and the other questions a user's menu can ask.
struct UserDialogView: View {
    let store: MumbleStore
    let user: UserInfo
    let dialog: UserDialog
    @Environment(\.dismiss) private var dismiss
    @State private var text = ""
    @State private var banCertificate = true
    @State private var banAddress = true

    private var name: String { store.displayName(user) }
    private var maySelect: Bool { store.connectionInfo?.selectiveBans == true && user.certHash != nil }

    var body: some View {
        Form {
            switch dialog {
            case .kick:
                question("Kick \(name)?", "They can connect again right away.")
                TextField("Reason (optional)", text: $text)
            case .ban:
                question("Ban \(name)?", "They are disconnected and can't come back until the ban is removed.")
                TextField("Reason (optional)", text: $text)
                if maySelect {
                    Toggle("Ban their certificate", isOn: $banCertificate)
                    Toggle("Ban their address", isOn: $banAddress)
                }
            case .nickname:
                question("Nickname for \(user.name)", "Only you see it, on every server where they use the same certificate. Leave it empty to use their own name.")
                TextField("Nickname", text: $text)
            case .resetComment:
                question("Remove the comment of \(name)?", "This can't be undone.")
            case .resetAvatar:
                question("Remove the avatar of \(name)?", "This can't be undone.")
            case .message:
                EmptyView()
            }
        }
        .formStyle(.grouped)
        .frame(width: 420)
        .fixedSize(horizontal: false, vertical: true)
        .toolbar {
            ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
            ToolbarItem(placement: .confirmationAction) {
                Button(action: confirm) { Text(verbatim: action) }.disabled(dialog == .ban && !banCertificate && !banAddress)
            }
        }
        .onAppear { if dialog == .nickname, let hash = user.certHash { text = ClientPreferences.shared.nicknames[hash] ?? "" } }
    }

    private func question(_ title: LocalizedStringKey, _ detail: LocalizedStringKey) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(title).font(.headline)
            Text(detail).font(.callout).foregroundStyle(.secondary)
        }
    }

    private var action: String {
        switch dialog {
        case .kick: String(localized: "Kick")
        case .ban: String(localized: "Ban")
        case .nickname: String(localized: "Save")
        case .resetComment, .resetAvatar: String(localized: "Remove")
        case .message: ""
        }
    }

    private func confirm() {
        let reason = text.trimmingCharacters(in: .whitespacesAndNewlines)
        switch dialog {
        case .kick: store.kickUser(sessionId: user.sessionId, reason: reason.isEmpty ? nil : reason)
        case .ban: store.banUser(sessionId: user.sessionId, reason: reason.isEmpty ? nil : reason, certificate: banCertificate, address: banAddress)
        case .nickname: if let hash = user.certHash { ClientPreferences.shared.nicknames[hash] = reason.isEmpty ? nil : reason }
        case .resetComment: store.resetUserComment(sessionId: user.sessionId)
        case .resetAvatar: store.resetUserAvatar(sessionId: user.sessionId)
        case .message: break
        }
        dismiss()
    }
}
