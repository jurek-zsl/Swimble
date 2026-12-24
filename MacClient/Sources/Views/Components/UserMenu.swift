import AppKit
import CoreTransferable
import SwiftUI
import UniformTypeIdentifiers

extension UTType {
    static let swimbleUser = UTType(exportedAs: "com.swimble.user")
}

extension DraggedUser: Transferable {
    public static var transferRepresentation: some TransferRepresentation {
        CodableRepresentation(contentType: .swimbleUser)
    }
}

/// Dialogs a user's menu can open; the row shows them.
enum UserDialog: Identifiable {
    case message, kick, ban, nickname, resetComment, resetAvatar
    var id: Self { self }
}

/// One entry of a menu, independent of the framework that draws it.
@MainActor
enum MenuEntry {
    case title(String)
    case separator
    case button(String, icon: String? = nil, isOn: Bool? = nil, isEnabled: Bool = true, isDestructive: Bool = false, action: () -> Void)
    case submenu(String, [MenuEntry])
    /// A volume from silent to double.
    case volume(get: () -> Float, set: (Float) -> Void)
}

/// What can be done with a user. The AppKit menu (right click) and the SwiftUI one
/// (keyboard and VoiceOver) are drawn from this same list.
@MainActor
enum UserMenu {
    static func entries(store: MumbleStore, user: UserInfo, open: @escaping (UserDialog) -> Void, showComment: @escaping () -> Void,
                        showAvatar: @escaping () -> Void, pickAvatar: @escaping () -> Void) -> [MenuEntry] {
        let session = user.sessionId
        let isMe = session == store.mySessionId
        let name = store.displayName(user)
        var list: [MenuEntry] = [
            .title(isMe ? String(localized: "\(name) (you)") : name),
            .button(String(localized: "Information"), icon: "info.circle") { store.requestUserStats(sessionId: session) },
        ]
        if user.commentHash != nil { list.append(.button(String(localized: "View Comment"), icon: "text.bubble", action: showComment)) }
        if user.textureHash != nil { list.append(.button(String(localized: "View Avatar"), icon: "person.crop.square", action: showAvatar)) }
        list.append(.separator)

        if isMe {
            list += [
                .button(String(localized: "Mute Yourself"), isOn: store.isSelfMuted) { store.toggleSelfMute() },
                .button(String(localized: "Deafen Yourself"), isOn: store.isSelfDeafened) { store.toggleSelfDeaf() },
                .button(String(localized: "Priority Speaker"), isOn: user.isPrioritySpeaker, isEnabled: store.may(.prioritySpeaker, user)) { store.toggleSelfPrioritySpeaker() },
                .separator,
                .button(String(localized: "Change Comment…")) { store.activeModal = .changeComment },
                .button(String(localized: "Set Avatar…"), action: pickAvatar),
                .button(String(localized: "Remove Avatar"), isEnabled: user.textureHash != nil) { store.removeAvatar() },
                .separator,
                .button(store.isSelfRegistered ? String(localized: "Registered on This Server") : String(localized: "Register on This Server"),
                        isEnabled: store.maySelfRegister) { store.registerSelf() },
            ]
        } else {
            let setting = store.localSetting(for: user)
            list += [
                .button(String(localized: "Send Message…"), icon: "envelope") { open(.message) },
                .button(String(localized: "Whisper to \(name)"), icon: "megaphone") { store.whisper(toUser: session) },
                .separator,
                .button(String(localized: "Mute for Me"), isOn: setting.isMuted) { store.changeLocalSetting(sessionId: session) { $0.isMuted.toggle() } },
                .volume(get: { store.localSetting(sessionId: session).volume }, set: { volume in store.changeLocalSetting(sessionId: session) { $0.volume = volume } }),
                .button(String(localized: "Ignore Messages"), isOn: setting.ignoresText) { store.changeLocalSetting(sessionId: session) { $0.ignoresText.toggle() } },
                .button(String(localized: "Don't Read Messages Aloud"), isOn: setting.ignoresSpeech) { store.changeLocalSetting(sessionId: session) { $0.ignoresSpeech.toggle() } },
            ]
            if let hash = user.certHash {
                list += [
                    .separator,
                    .button(String(localized: "Friend"), icon: "star", isOn: ClientPreferences.shared.isFriend(user)) {
                        ClientPreferences.shared.friends.formSymmetricDifference([hash])
                    },
                    .button(String(localized: "Set Nickname…")) { open(.nickname) },
                ]
            }
            let mayMute = store.may(.muteOrDeafen, user)
            list += [
                .separator,
                .submenu(String(localized: "Administration"), [
                    .button(String(localized: "Priority Speaker"), isOn: user.isPrioritySpeaker, isEnabled: store.may(.prioritySpeaker, user)) {
                        store.setUserPrioritySpeaker(sessionId: session, priority: !user.isPrioritySpeaker)
                    },
                    // Un-muting also lifts a suppression, as in Mumble.
                    .button(String(localized: "Muted by Server"), isOn: user.isMuted || user.isSuppressed, isEnabled: mayMute) {
                        store.setUserServerMuteDeaf(sessionId: session, mute: !(user.isMuted || user.isSuppressed), deaf: false)
                    },
                    .button(String(localized: "Deafened by Server"), isOn: user.isDeafened, isEnabled: mayMute) {
                        store.setUserServerMuteDeaf(sessionId: session, mute: !user.isDeafened || user.isMuted, deaf: !user.isDeafened)
                    },
                    .button(String(localized: "Move to Your Channel"), isEnabled: store.myChannel.map { store.mayMove(user, to: $0) } ?? false) {
                        if let channel = store.myChannelId { store.moveUser(sessionId: session, channelId: channel) }
                    },
                    .separator,
                    .button(user.userId == nil ? String(localized: "Register") : String(localized: "Registered"), isEnabled: store.may(.register, user)) { store.registerUser(sessionId: session) },
                    .button(String(localized: "Remove Comment…"), isEnabled: user.commentHash != nil && store.may(.resetContent, user), isDestructive: true) { open(.resetComment) },
                    .button(String(localized: "Remove Avatar…"), isEnabled: user.textureHash != nil && store.may(.resetContent, user), isDestructive: true) { open(.resetAvatar) },
                    .separator,
                    .button(String(localized: "Kick…"), isEnabled: store.may(.kick, user), isDestructive: true) { open(.kick) },
                    .button(String(localized: "Ban…"), isEnabled: store.may(.ban, user), isDestructive: true) { open(.ban) },
                ]),
            ]
        }
        let actions = store.contextActions.filter(\.forUser)
        if !actions.isEmpty {
            list.append(.separator)
            list += actions.map { action in .button(action.title) { store.triggerContextAction(action, session: session) } }
        }
        return list
    }
}

// MARK: - SwiftUI

struct MenuEntriesView: View {
    let entries: [MenuEntry]

    var body: some View {
        ForEach(entries.indices, id: \.self) { index in
            switch entries[index] {
            case .title(let text): Text(verbatim: text)
            case .separator: Divider()
            case .button(let title, let icon, let isOn, let isEnabled, let isDestructive, let action):
                Group {
                    if let isOn {
                        Toggle(isOn: Binding(get: { isOn }, set: { _ in action() })) { Text(verbatim: title) }
                    } else {
                        Button(role: isDestructive ? .destructive : nil, action: action) {
                            if let icon { Label { Text(verbatim: title) } icon: { Image(systemName: icon) } } else { Text(verbatim: title) }
                        }
                    }
                }
                .disabled(!isEnabled)
            case .submenu(let title, let children):
                Menu { AnyView(MenuEntriesView(entries: children)) } label: { Text(verbatim: title) }
            case .volume(let get, let set):
                VolumeStepsMenu(title: String(localized: "Volume for Me"), volume: get(), set: set)
            }
        }
    }
}

/// Fixed volume steps, for menus, which can't hold a slider.
struct VolumeStepsMenu: View {
    let title: String
    let volume: Float
    let set: (Float) -> Void
    private static let steps: [Float] = [0.25, 0.5, 0.75, 1, 1.25, 1.5, 2]

    var body: some View {
        Menu {
            ForEach(Self.steps, id: \.self) { step in
                Toggle(isOn: Binding(get: { abs(volume - step) < 0.03 }, set: { _ in set(step) })) {
                    Text(verbatim: Double(step).formatted(.percent.precision(.fractionLength(0))))
                }
            }
        } label: {
            Text(verbatim: "\(title): \(Double(volume).formatted(.percent.precision(.fractionLength(0))))")
        }
    }
}

// MARK: - AppKit

/// Runs a closure when its menu item is chosen.
private final class ActionMenuItem: NSMenuItem {
    private let run: () -> Void
    init(_ title: String, _ run: @escaping () -> Void) {
        self.run = run
        super.init(title: title, action: #selector(choose), keyEquivalent: "")
        target = self
    }
    required init(coder: NSCoder) { fatalError("not used from a nib") }
    @objc private func choose() { run() }
}

extension NSMenu {
    /// A menu whose items are enabled exactly as the entries say.
    @MainActor convenience init(entries: [MenuEntry]) {
        self.init()
        autoenablesItems = false
        for entry in entries {
            switch entry {
            case .title(let text):
                addItem(.sectionHeader(title: text))
            case .separator:
                addItem(.separator())
            case .button(let title, let icon, let isOn, let isEnabled, _, let action):
                let item = ActionMenuItem(title, action)
                item.isEnabled = isEnabled
                item.state = isOn == true ? .on : .off
                item.image = icon.flatMap { NSImage(systemSymbolName: $0, accessibilityDescription: nil) }
                addItem(item)
            case .submenu(let title, let children):
                let item = NSMenuItem(title: title, action: nil, keyEquivalent: "")
                item.submenu = NSMenu(entries: children)
                addItem(item)
            case .volume(let get, let set):
                let item = NSMenuItem()
                let view = NSHostingView(rootView: MenuVolumeSlider(volume: get(), set: set))
                view.frame.size = view.fittingSize
                item.view = view
                addItem(item)
            }
        }
    }
}

private struct MenuVolumeSlider: View {
    @State var volume: Float
    let set: (Float) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            LabeledContent {
                Text(verbatim: Double(volume).formatted(.percent.precision(.fractionLength(0)))).monospacedDigit()
            } label: {
                Text("Volume for Me")
            }
            .font(.subheadline)
            .foregroundStyle(.secondary)
            Slider(value: $volume, in: 0...2) { Text("Volume for Me") }
                .labelsHidden()
                .onChange(of: volume) { _, new in set(new) }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 4)
        .frame(width: 230)
    }
}

/// Opens the AppKit menu on right click; every other event goes to the row below.
/// SwiftUI's own menus can't hold the volume slider.
struct RightClickMenu: NSViewRepresentable {
    let menu: @MainActor () -> NSMenu?

    func makeNSView(context: Context) -> MenuView { MenuView(menu: menu) }
    func updateNSView(_ view: MenuView, context: Context) { view.makeMenu = menu }

    final class MenuView: NSView {
        var makeMenu: @MainActor () -> NSMenu?
        init(menu: @escaping @MainActor () -> NSMenu?) { makeMenu = menu; super.init(frame: .zero) }
        required init?(coder: NSCoder) { fatalError("not used from a nib") }

        override func hitTest(_ point: NSPoint) -> NSView? {
            guard let event = NSApp.currentEvent,
                  event.type == .rightMouseDown || (event.type == .leftMouseDown && event.modifierFlags.contains(.control)) else { return nil }
            return super.hitTest(point)
        }
        override func menu(for event: NSEvent) -> NSMenu? { makeMenu() }
        override func isAccessibilityElement() -> Bool { false }
    }
}
