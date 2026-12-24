import GameController

/// Game controller buttons as shortcut keys. They get key codes of their own,
/// so everything that takes a key also takes a button, also in the background.
@MainActor
final class ControllerButtons {
    static let shared = ControllerButtons()
    nonisolated static let firstCode: UInt16 = 2000
    /// Shortcuts are saved by position in this list: only ever add at its end.
    nonisolated private static let names = [
        "A", "B", "X", "Y", "L1", "R1", "L2", "R2", "L3", "R3", "Menu", "Options", "Share", "↑", "↓", "←", "→", "P1", "P2", "P3", "P4", "Touchpad",
    ]
    private var isStarted = false

    private init() {}

    nonisolated static func name(ofCode code: UInt16) -> String {
        let index = Int(code) - Int(firstCode)
        return String(localized: "Controller \(names.indices.contains(index) ? names[index] : "\(index + 1)")", comment: "A button of a game controller, such as A or L1")
    }

    /// Only once a shortcut uses a button or is being recorded: until then
    /// Swimble leaves controllers alone.
    func start() {
        guard !isStarted, !AppDefaults.isTesting else { return }
        isStarted = true
        GCController.shouldMonitorBackgroundEvents = true
        NotificationCenter.default.addObserver(forName: .GCControllerDidConnect, object: nil, queue: .main) { _ in
            MainActor.assumeIsolated { ControllerButtons.shared.attachAll() }
        }
        NotificationCenter.default.addObserver(forName: .GCControllerDidDisconnect, object: nil, queue: .main) { _ in
            // The release of a held button won't come anymore.
            MainActor.assumeIsolated { GlobalPTT.shared.releaseEverything() }
        }
        attachAll()
    }

    private func attachAll() {
        for controller in GCController.controllers() {
            for (index, button) in Self.buttons(of: controller.physicalInputProfile).enumerated() {
                let code = Self.firstCode + UInt16(index)
                button?.pressedChangedHandler = { _, _, isDown in
                    MainActor.assumeIsolated { GlobalPTT.shared.controllerButton(code, isDown: isDown) }
                }
            }
        }
    }

    /// In the order of `names`.
    private static func buttons(of profile: GCPhysicalInputProfile) -> [GCControllerButtonInput?] {
        let pad = profile.dpads[GCInputDirectionPad]
        let first = [GCInputButtonA, GCInputButtonB, GCInputButtonX, GCInputButtonY, GCInputLeftShoulder, GCInputRightShoulder, GCInputLeftTrigger, GCInputRightTrigger,
                     GCInputLeftThumbstickButton, GCInputRightThumbstickButton, GCInputButtonMenu, GCInputButtonOptions, GCInputButtonShare]
        let last = [GCInputXboxPaddleOne, GCInputXboxPaddleTwo, GCInputXboxPaddleThree, GCInputXboxPaddleFour, GCInputDualShockTouchpadButton]
        return first.map { profile.buttons[$0] } + [pad?.up, pad?.down, pad?.left, pad?.right] + last.map { profile.buttons[$0] }
    }
}
