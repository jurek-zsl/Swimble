import SwiftUI
import AppKit

/// Reusable grouped container for settings sections matching macOS 26 Liquid Glass style.
public struct SettingsCard<Content: View>: View {
    private let content: Content

    public init(@ViewBuilder content: () -> Content) {
        self.content = content()
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            content
        }
        .padding(20)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background {
            RoundedRectangle(cornerRadius: 14, style: .continuous)
                .fill(Color(NSColor.controlBackgroundColor).opacity(0.55))
                .overlay {
                    RoundedRectangle(cornerRadius: 14, style: .continuous)
                        .strokeBorder(Color.primary.opacity(0.08), lineWidth: 0.5)
                }
                .shadow(color: Color.black.opacity(0.03), radius: 4, x: 0, y: 1)
        }
    }
}

/// Standardized header for settings cards with title, SF Symbol, and optional subtitle.
public struct SettingsSectionHeader: View {
    let title: Text
    let systemImage: String
    let subtitle: Text?

    /// For names and texts that aren't ours, such as a plugin's.
    init(title: Text, systemImage: String, subtitle: Text? = nil) {
        self.title = title
        self.systemImage = systemImage
        self.subtitle = subtitle
    }

    public init(_ title: LocalizedStringKey, systemImage: String, subtitle: LocalizedStringKey? = nil) {
        self.title = Text(title)
        self.systemImage = systemImage
        self.subtitle = subtitle.map { Text($0) }
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            Label {
                title.font(.headline)
            } icon: {
                Image(systemName: systemImage)
                    .foregroundStyle(Color.accentColor)
            }

            if let subtitle {
                subtitle
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }
}

/// Standardized label for settings rows with title and optional subtitle.
public struct SettingsRowLabel: View {
    let title: Text
    let subtitle: Text?

    init(title: Text, subtitle: Text? = nil) { self.title = title; self.subtitle = subtitle }

    public init(title: LocalizedStringKey, subtitle: LocalizedStringKey? = nil) {
        self.title = Text(title)
        self.subtitle = subtitle.map { Text($0) }
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            title.font(.subheadline.bold())
            if let subtitle {
                subtitle
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }
}

/// Standardized row for settings toggles ensuring all switches are aligned on the far right column.
public struct SettingsToggleRow<LabelContent: View>: View {
    @Binding var isOn: Bool
    private let content: LabelContent

    public init(isOn: Binding<Bool>, @ViewBuilder content: () -> LabelContent) {
        self._isOn = isOn
        self.content = content()
    }

    public init(_ title: LocalizedStringKey, subtitle: LocalizedStringKey? = nil, isOn: Binding<Bool>) where LabelContent == SettingsRowLabel {
        self._isOn = isOn
        self.content = SettingsRowLabel(title: title, subtitle: subtitle)
    }

    public var body: some View {
        // The label belongs to the switch, for VoiceOver and for clicks on it.
        Toggle(isOn: $isOn) { content.frame(maxWidth: .infinity, alignment: .leading) }
            .toggleStyle(.switch)
    }
}
