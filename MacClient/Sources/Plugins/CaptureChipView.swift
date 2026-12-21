import SwiftUI

/// "‹Plugin›: sharing [Stop]" chips for the streams Swimble captures for a
/// plugin (`PluginMediaHandler.activeCaptures`: screen, window, camera,
/// system audio). Shown above the voice HUD of every server window; renders
/// nothing while nothing is shared. Chips for capture a plugin does on its
/// own (`declare_capture_active`, `PluginCenter.captureChips`) are shown in
/// the HUD itself (`PluginCaptureChipView`).
public struct CaptureChipView: View {
    @Namespace private var glassNamespace

    public init() {}

    private struct Chip: Identifiable {
        let id: String
        let pluginName: String
        let kind: String
        let label: String?
        let stop: @MainActor () -> Void
    }

    @MainActor
    private var chips: [Chip] {
        let media = PluginMediaHandler.shared
        return media.activeCaptures.map { capture in
            Chip(id: "stream-\(capture.stream)", pluginName: capture.pluginName, kind: capture.kind.rawValue,
                 label: capture.label, stop: { media.stopCapture(capture) })
        }
    }

    private static func symbol(for kind: String) -> String {
        switch kind {
        case "camera": return "video.fill"
        case "window": return "macwindow"
        case "audio", "system_audio": return "speaker.wave.2.fill"
        default: return "rectangle.inset.filled.on.rectangle"
        }
    }

    public var body: some View {
        let chips = self.chips
        if !chips.isEmpty {
            GlassEffectContainer(spacing: 14) {
                HStack(spacing: 10) {
                    ForEach(chips) { chip in
                        HStack(spacing: 8) {
                            Image(systemName: Self.symbol(for: chip.kind))
                                .font(.system(size: 12))
                                .foregroundStyle(.red)
                            Text("\(chip.pluginName): sharing")
                                .font(.caption.bold())
                                .lineLimit(1)
                            Button("Stop") {
                                chip.stop()
                            }
                            .buttonStyle(.plain)
                            .font(.caption.bold())
                            .padding(.horizontal, 10)
                            .padding(.vertical, 4)
                            .contentShape(Capsule())
                            .glassEffect(.regular.tint(.red).interactive(), in: .capsule)
                            .help("Stop sharing")
                        }
                        .padding(.leading, 12)
                        .padding(.trailing, 4)
                        .padding(.vertical, 4)
                        .glassEffect(.regular.tint(.red.opacity(0.25)), in: .capsule)
                        .glassEffectID(chip.id, in: glassNamespace)
                        .help(chip.label.map { "\(chip.pluginName) is sharing: \($0)" } ?? "\(chip.pluginName) is sharing")
                        .accessibilityElement(children: .combine)
                    }
                }
            }
            .animation(.spring(response: 0.28, dampingFraction: 0.75), value: chips.map(\.id))
            .frame(maxWidth: .infinity, alignment: .center)
        }
    }
}
