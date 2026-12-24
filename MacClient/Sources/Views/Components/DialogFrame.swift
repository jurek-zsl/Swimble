import SwiftUI

/// The frame around the server dialogs: what it is, an optional reload, and Done.
struct DialogFrame<Content: View>: View {
    let title: LocalizedStringKey
    let subtitle: LocalizedStringKey
    let icon: String
    var tint: Color = .accentColor
    var isLoading = false
    var reload: (() -> Void)?
    @ViewBuilder let content: Content
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 10) {
                Image(systemName: icon).font(.title2).foregroundStyle(tint).accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 2) {
                    Text(title).font(.headline).accessibilityAddTraits(.isHeader)
                    Text(subtitle).font(.callout).foregroundStyle(.secondary)
                }
                Spacer()
                if isLoading { ProgressView().controlSize(.small) }
                if let reload {
                    Button(action: reload) { Image(systemName: "arrow.clockwise") }
                        .buttonStyle(.borderless)
                        .disabled(isLoading)
                        .help("Reload")
                        .accessibilityLabel("Reload")
                }
                Button("Done") { dismiss() }.keyboardShortcut(.cancelAction)
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 14)
            Divider()
            content.frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }
}

/// Something that went wrong, next to the control that caused it.
struct ProblemLabel: View {
    let text: String
    init(_ text: String) { self.text = text }

    var body: some View {
        Label { Text(verbatim: text).fixedSize(horizontal: false, vertical: true) } icon: {
            Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange)
        }
        .font(.callout)
    }
}

/// A value the server may not have sent; nothing is ever made up for it.
struct FactRow: View {
    let label: LocalizedStringKey
    let value: String?
    init(_ label: LocalizedStringKey, _ value: String?) { self.label = label; self.value = value }

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            Text(label).foregroundStyle(.secondary)
            Spacer(minLength: 0)
            if let value, !value.isEmpty {
                Text(verbatim: value).monospacedDigit().textSelection(.enabled).multilineTextAlignment(.trailing)
            } else {
                Text("Not available").foregroundStyle(.tertiary)
            }
        }
        .accessibilityElement(children: .combine)
    }
}

enum Format {
    static func milliseconds(_ value: Float?) -> String? {
        value.map { Measurement(value: Double($0), unit: UnitDuration.milliseconds).formatted(.measurement(width: .abbreviated, numberFormatStyle: .number.precision(.fractionLength(1)))) }
    }
    static func seconds(_ value: UInt32?) -> String? {
        value.map { Duration.seconds(Int64($0)).formatted(.units(allowed: [.days, .hours, .minutes, .seconds], width: .abbreviated, maximumUnitCount: 2)) }
    }
    static func bandwidth(_ kbps: Float?) -> String? { kbps.map { String(localized: "\(Double($0).formatted(.number.precision(.fractionLength(0...1)))) kbit/s") } }
    /// Dates in ban and user lists are ISO 8601, with or without a zone (then UTC).
    static func serverDate(_ text: String?) -> String? {
        guard let text, !text.isEmpty else { return nil }
        for candidate in [text, text + "Z"] {
            if let date = try? Date(candidate, strategy: .iso8601) { return date.formatted(date: .abbreviated, time: .shortened) }
        }
        return text
    }
}
