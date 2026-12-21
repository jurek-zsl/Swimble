import SwiftUI
import AppKit

/// User row in the channel tree displaying speaking orb, avatar, mute/deafen badges, and local volume controls.
public struct UserRowView: View {
    @Bindable public var store: MumbleStore
    public let user: UserInfo

    @State private var showingPrivateMessageAlert = false
    @State private var privateMessageInput = ""
    @State private var showingKickAlert = false
    @State private var kickReasonInput = ""
    @State private var showingBanAlert = false
    @State private var banReasonInput = ""
    @State private var isHovered = false
    @State private var showCommentPopover = false
    @State private var showAvatarPopover = false
    @State private var showHoverVolume = false

    public init(store: MumbleStore, user: UserInfo) {
        self.store = store
        self.user = user
    }

    private var isMe: Bool {
        user.sessionId == store.mySessionId
    }

    private var userVolume: Float {
        store.getUserVolume(sessionId: user.sessionId)
    }

    private var isLocallyMuted: Bool {
        store.isUserLocallyMuted(sessionId: user.sessionId)
    }

    private var isTextIgnored: Bool {
        store.isUserTextIgnored(sessionId: user.sessionId)
    }

    private var isTalking: Bool {
        if isMe {
            return store.audioEngine.isTransmitting
        }
        return user.isTalking
    }

    private var talkingState: TalkingState {
        if isMe {
            return store.isWhispering ? .whisper : .talking
        }
        return user.talkingState
    }

    /// Fetched on demand (the first read asks the server); the row updates when it arrives.
    private var avatarImage: NSImage? {
        guard let hash = user.textureHash, let data = store.avatarData(for: user) else { return nil }
        return AvatarImageCache.image(hash: hash, data: data)
    }

    @ViewBuilder
    private func avatarThumbnailView(avatar: NSImage) -> some View {
        Button(action: { showAvatarPopover.toggle() }) {
            Image(nsImage: avatar)
                .resizable()
                .aspectRatio(contentMode: .fill)
                .frame(width: 16, height: 16)
                .clipShape(RoundedRectangle(cornerRadius: 4, style: .continuous))
                .overlay {
                    RoundedRectangle(cornerRadius: 4, style: .continuous)
                        .strokeBorder(Color.primary.opacity(0.15), lineWidth: 0.5)
                }
        }
        .buttonStyle(.plain)
        .help("\(user.name)'s Avatar (click to view)")
        .popover(isPresented: $showAvatarPopover) {
            VStack(spacing: 8) {
                Image(nsImage: avatar)
                    .resizable()
                    .aspectRatio(contentMode: .fit)
                    .frame(maxWidth: 220, maxHeight: 220)
                    .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
                    .shadow(color: Color.black.opacity(0.1), radius: 4, x: 0, y: 2)

                Text("\(user.name)'s Avatar")
                    .font(.caption.bold())
                    .foregroundStyle(.secondary)
            }
            .padding(12)
        }
    }

    @ViewBuilder
    private var commentPopoverContent: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                if let avatar = avatarImage {
                    Image(nsImage: avatar)
                        .resizable()
                        .aspectRatio(contentMode: .fill)
                        .frame(width: 20, height: 20)
                        .clipShape(RoundedRectangle(cornerRadius: 4))
                } else {
                    Image(systemName: "person.crop.circle.fill")
                        .foregroundStyle(store.accentTint)
                }

                Text(store.displayName(user))
                    .font(.headline)
                    .lineLimit(1)

                if user.isPrioritySpeaker {
                    Image(systemName: "star.fill")
                        .font(.caption)
                        .foregroundStyle(.yellow)
                }

                Spacer()

                Button {
                    showCommentPopover = false
                } label: {
                    Image(systemName: "xmark.circle.fill")
                        .foregroundStyle(.secondary)
                }
                .buttonStyle(.plain)
            }

            Divider()

            ScrollView(.vertical, showsIndicators: true) {
                LazyRichDescriptionView(rawHtml: store.comment(for: user), accentTint: store.accentTint,
                                        retry: { _ = store.comment(for: user) })
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .padding(14)
        .frame(minWidth: 340, idealWidth: 400, maxWidth: 480)
        .frame(minHeight: 120, maxHeight: 440)
        .lineLimit(nil)
    }

    @ViewBuilder
    private var commentButtonView: some View {
        // Decided once the comment was fetched (opening the popover fetches it).
        let hasImages = store.cachedComment(for: user).map(containsImages) ?? false
        Button(action: { showCommentPopover.toggle() }) {
            Image(systemName: hasImages ? "photo.badge.bubble.fill" : "text.bubble.fill")
                .font(.caption2)
                .foregroundStyle(hasImages ? store.accentTint : Color.blue.opacity(0.85))
        }
        .buttonStyle(.plain)
        .help(hasImages ? "View Comment & Images" : "View Comment")
        .onDemandPopover(isPresented: $showCommentPopover,
                         text: showCommentPopover ? store.comment(for: user) : nil,
                         arrowEdge: .trailing) {
            commentPopoverContent
        }
    }

    @ViewBuilder
    private var statusBadgesView: some View {
        if user.isPrioritySpeaker {
            Image(systemName: "star.fill")
                .font(.caption2)
                .foregroundStyle(.yellow)
                .help("Priority Speaker")
        }

        if isTextIgnored && !isMe {
            Image(systemName: "message.badge.slash")
                .font(.caption2)
                .foregroundStyle(.purple)
                .help("Text Messages Ignored")
        }

        if let uid = user.userId, uid > 0 {
            Image(systemName: "checkmark.seal.fill")
                .font(.caption2)
                .foregroundStyle(.blue)
                .help("Registered on server")
        }

        if user.isSelfMuted || user.isMuted || user.isSuppressed {
            Image(systemName: "mic.slash.fill")
                .font(.caption2)
                .foregroundStyle(.red)
        }

        if user.isSelfDeafened || user.isDeafened {
            Image(systemName: "headphones")
                .font(.caption2)
                .foregroundStyle(.orange)
        }

        if isLocallyMuted && !isMe {
            Image(systemName: "speaker.slash.fill")
                .font(.caption2)
                .foregroundStyle(.yellow)
        }
    }

    public var body: some View {
        HStack(spacing: 8) {
            SpeakingOrbView(isTalking: isTalking, talkingState: talkingState, size: 10)

            if let avatar = avatarImage {
                avatarThumbnailView(avatar: avatar)
            }

            Text(store.displayName(user))
                .font(.system(size: 13, weight: isTalking ? .semibold : .medium))
                .foregroundStyle(isTalking ? Color.primary : Color.secondary)

            if ClientPreferences.shared.isFriend(user) { Image(systemName: "star.fill").font(.caption2).foregroundStyle(.yellow).help("Friend") }
            if isMe {
                Text("(you)")
                    .font(.caption2)
                    .foregroundStyle(.tertiary)
            }

            if !isMe && isHovered && SettingsState.shared.hoverUserShowsVolume {
                Button(action: { showHoverVolume.toggle() }) {
                    Image(systemName: "speaker.wave.2.fill")
                        .font(.system(size: 10))
                        .foregroundStyle(store.accentTint)
                }
                .buttonStyle(.plain)
                .help("Adjust volume (\(Int(userVolume * 100))%)")
                .popover(isPresented: $showHoverVolume, arrowEdge: .trailing) {
                    VStack(alignment: .leading, spacing: 8) {
                        Text("\(user.name) Volume: \(Int(userVolume * 100))%")
                            .font(.caption.bold())
                        Slider(value: Binding(
                            get: { Double(userVolume) },
                            set: { store.setUserVolume(sessionId: user.sessionId, volume: Float($0)) }
                        ), in: 0.0...2.0)
                        .frame(width: 140)
                    }
                    .padding(10)
                }
            }

            Spacer()

            if user.commentHash != nil {
                commentButtonView
            }

            // Plugin badges/icons for this user (`user_decoration` slot).
            PluginDecorationsView(slot: "user_decoration", store: store, target: user.sessionId)

            statusBadgesView
        }
        .padding(.vertical, 3)
        .padding(.horizontal, 6)
        .background(
            RoundedRectangle(cornerRadius: 6)
                .fill(
                    isTalking
                        ? Color.green.opacity(0.12)
                        : (isHovered ? Color.secondary.opacity(0.12) : Color.clear)
                )
        )
        .animation(.easeInOut(duration: 0.15), value: isTalking)
        .onHover { hovering in
            isHovered = hovering
        }
        .contentShape(Rectangle())
        .selectionDisabled(true)
        .draggable(String(user.sessionId))
        .overlay(
            UserContextMenuOverlay(
                store: store,
                user: user,
                onPrivateMessage: {
                    privateMessageInput = ""
                    showingPrivateMessageAlert = true
                },
                onKick: {
                    kickReasonInput = ""
                    showingKickAlert = true
                },
                onBan: {
                    banReasonInput = ""
                    showingBanAlert = true
                },
                onComment: {
                    showCommentPopover = true
                },
                onAvatar: {
                    showAvatarPopover = true
                },
                onPickAvatar: {
                    pickAndSetAvatar()
                }
            )
        )
        .contextMenu {
            if !isMe {
                Text(store.displayName(user))
                    .font(.headline)
                Divider()

                Button("Information") {
                    store.requestUserStats(sessionId: user.sessionId)
                }

                Divider()

                if user.commentHash != nil {
                    Button("View Comment & Images...") {
                        showCommentPopover = true
                    }
                }

                if avatarImage != nil {
                    Button("View Full Avatar...") {
                        showAvatarPopover = true
                    }
                }

                if user.commentHash != nil || avatarImage != nil {
                    Divider()
                }

                Button("Send Private Message...") {
                    privateMessageInput = ""
                    showingPrivateMessageAlert = true
                }

                Button("Whisper to User") {
                    let config = VoiceTargetConfig(
                        id: 1,
                        sessions: [user.sessionId],
                        channelId: nil,
                        group: nil,
                        links: false,
                        children: false
                    )
                    store.setupVoiceTarget(config: config)
                    store.setWhispering(true, targetId: 1)
                }

                Divider()

                Toggle("Local Mute", isOn: Binding(
                    get: { store.isUserLocallyMuted(sessionId: user.sessionId) },
                    set: { store.setUserLocallyMuted(sessionId: user.sessionId, muted: $0) }
                ))

                Toggle("Ignore Text Messages", isOn: Binding(
                    get: { store.isUserTextIgnored(sessionId: user.sessionId) },
                    set: { _ in store.toggleIgnoreTextMessages(sessionId: user.sessionId) }
                ))

                Divider()

                Slider(
                    value: Binding(
                        get: { Double(store.getUserVolume(sessionId: user.sessionId)) },
                        set: { store.setUserVolume(sessionId: user.sessionId, volume: Float($0)) }
                    ),
                    in: 0.0...2.0,
                    step: 0.05
                ) {
                    Text("Volume: \(Int(userVolume * 100))%")
                }

                Divider()

                Menu("Admin Actions") {
                    Button(user.isPrioritySpeaker ? "Revoke Priority Speaker" : "Grant Priority Speaker") {
                        store.setUserPrioritySpeaker(sessionId: user.sessionId, priority: !user.isPrioritySpeaker)
                    }.disabled(!store.hasPermission(0x10, in: user.channelId))

                    Button(user.isMuted ? "Server Unmute" : "Server Mute") {
                        store.setUserServerMuteDeaf(sessionId: user.sessionId, mute: !user.isMuted, deaf: user.isDeafened)
                    }.disabled(!store.hasPermission(0x10, in: user.channelId))

                    Button(user.isDeafened ? "Server Undeafen" : "Server Deafen") {
                        store.setUserServerMuteDeaf(sessionId: user.sessionId, mute: user.isMuted, deaf: !user.isDeafened)
                    }.disabled(!store.hasPermission(0x10, in: user.channelId))

                    Divider()

                    Button("Kick User...", role: .destructive) {
                        kickReasonInput = ""
                        showingKickAlert = true
                    }.disabled(!store.hasPermission(0x10000, in: 0) && !store.hasPermission(0x20, in: user.channelId))

                    Button("Ban User...", role: .destructive) {
                        banReasonInput = ""
                        showingBanAlert = true
                    }.disabled(!store.hasPermission(0x20000, in: 0))
                }
            } else {
                Text("\(user.name) (You)")
                    .font(.headline)
                Divider()

                Button("Information") {
                    store.requestUserStats(sessionId: user.sessionId)
                }

                Divider()

                Button("Register on Server") {
                    store.registerUser()
                }

                Button("Change Comment & Images...") {
                    store.activeModal = .changeComment
                }

                Button("Set Avatar Image...") {
                    pickAndSetAvatar()
                }

                if avatarImage != nil {
                    Button("Remove Avatar", role: .destructive) {
                        store.removeAvatar()
                    }
                }

                Divider()

                Button(store.isSelfMuted ? "Unmute Self" : "Mute Self") {
                    store.toggleSelfMute()
                }
                Button(store.isSelfDeafened ? "Undeafen Self" : "Deafen Self") {
                    store.toggleSelfDeaf()
                }
                Button(store.isMyPrioritySpeaker ? "Disable Priority Speaker" : "Enable Priority Speaker") {
                    store.toggleSelfPrioritySpeaker()
                }
            }

            // Plugin items (`user_menu` slot), shared with the AppKit menu in UserContextMenuView.
            if let context = PluginMenuProvider.userContext(store: store, session: user.sessionId) {
                PluginMenuSlotView(slot: "user_menu", context: context)
            }
        }
        .alert("Send Private Message to \(user.name)", isPresented: $showingPrivateMessageAlert) {
            TextField("Message", text: $privateMessageInput)
            Button("Send") {
                store.sendUserMessage(sessionId: user.sessionId, message: privateMessageInput)
            }
            Button("Cancel", role: .cancel) {}
        }
        .alert("Kick \(user.name)", isPresented: $showingKickAlert) {
            TextField("Reason (optional)", text: $kickReasonInput)
            Button("Kick", role: .destructive) {
                store.kickUser(sessionId: user.sessionId, reason: kickReasonInput.isEmpty ? nil : kickReasonInput)
            }
            Button("Cancel", role: .cancel) {}
        }
        .alert("Ban \(user.name)", isPresented: $showingBanAlert) {
            TextField("Reason (optional)", text: $banReasonInput)
            Button("Ban", role: .destructive) {
                store.banUser(sessionId: user.sessionId, reason: banReasonInput.isEmpty ? nil : banReasonInput)
            }
            Button("Cancel", role: .cancel) {}
        }
    }

    private func pickAndSetAvatar() {
        guard let img = ChatImageHelper.pickImageFile() else { return }
        let targetSize = NSSize(width: 128, height: 128)
        guard let rep = NSBitmapImageRep(
            bitmapDataPlanes: nil,
            pixelsWide: 128,
            pixelsHigh: 128,
            bitsPerSample: 8,
            samplesPerPixel: 4,
            hasAlpha: true,
            isPlanar: false,
            colorSpaceName: .deviceRGB,
            bytesPerRow: 0,
            bitsPerPixel: 0
        ) else { return }
        rep.size = targetSize

        NSGraphicsContext.saveGraphicsState()
        let context = NSGraphicsContext(bitmapImageRep: rep)
        NSGraphicsContext.current = context
        img.draw(in: NSRect(origin: .zero, size: targetSize), from: NSRect(origin: .zero, size: img.size), operation: .copy, fraction: 1.0)
        NSGraphicsContext.restoreGraphicsState()

        if let pngData = rep.representation(using: .png, properties: [:]) {
            store.setAvatar(data: pngData)
        }
    }
}

/// Decoded user avatars keyed by their texture hash, so row re-renders don't
/// decode the image again.
private enum AvatarImageCache {
    nonisolated(unsafe) static let cache = NSCache<NSString, NSImage>()

    static func image(hash: String, data: Data) -> NSImage? {
        let key = hash as NSString
        if let cached = cache.object(forKey: key) { return cached }
        guard let image = NSImage(data: data) else { return nil }
        cache.setObject(image, forKey: key)
        return image
    }
}
