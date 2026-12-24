import SwiftUI

struct OverlaySettingsTab: View {
    let store: MumbleStore
    init(store: MumbleStore) { self.store = store }

    var body: some View {
        SettingsForm { OverlaySettings(bindings: SettingBindings(savesAtOnce: false), tint: store.accentTint) }
    }
}

/// The overlay's settings, in the settings window and in its own dialog.
struct OverlaySettings: View {
    let bindings: SettingBindings
    let tint: Color

    private var state: SettingsState { bindings.state }
    private var overlay: FloatingOverlayManager { .shared }

    var body: some View {
        Section {
            // The overlay saves this itself, because it can also be opened and closed elsewhere.
            SettingSwitch("Show who is talking above other apps", isOn: Binding(get: { overlay.isVisible }, set: { $0 ? overlay.show() : overlay.hide() }))
        } footer: { Text("Drag the overlay to move it, and click its arrow to see everyone in your channel.") }
        Section("Position") {
            Picker("Corner", selection: Binding(get: { state.overlayPositionPreset }, set: { bindings[\.overlayPositionPreset].wrappedValue = $0; overlay.applyPosition(preset: $0) })) {
                ForEach(OverlayPositionPreset.allCases) { Text(verbatim: $0.title).tag($0) }
            }
        }
        Section("Contents") {
            SettingSwitch("Clock", isOn: bindings[\.showCurrentTime])
            SettingSwitch("Refresh rate of the display", isOn: bindings[\.showFpsCounter])
            ColorPicker("Color", selection: Binding(get: { Color.swimbleHex(state.overlayColorHex) }, set: { bindings[\.overlayColorHex].wrappedValue = $0.toSwimbleHex() }), supportsOpacity: false)
        }
    }
}
