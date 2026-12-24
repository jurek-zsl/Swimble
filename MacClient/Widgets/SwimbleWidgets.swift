import AppIntents
import SwiftUI
import WidgetKit

@main
struct SwimbleWidgets: WidgetBundle {
    var body: some Widget {
        CallWidget()
        MuteControl()
        DeafenControl()
    }
}

// MARK: - Control Center

struct SetMutedIntent: SetValueIntent {
    static let title: LocalizedStringResource = "Mute Yourself"
    static let isDiscoverable = false
    @Parameter(title: "Muted") var value: Bool

    init() {}
    init(_ value: Bool) { self.value = value }

    func perform() async throws -> some IntentResult {
        guard let link = CallLink.shared else { throw CallLink.Problem.notConnected }
        try await link.ask(CallRequest(mute: value))
        return .result()
    }
}

struct SetDeafenedIntent: SetValueIntent {
    static let title: LocalizedStringResource = "Deafen Yourself"
    static let isDiscoverable = false
    @Parameter(title: "Deafened") var value: Bool

    init() {}
    init(_ value: Bool) { self.value = value }

    func perform() async throws -> some IntentResult {
        guard let link = CallLink.shared else { throw CallLink.Problem.notConnected }
        try await link.ask(CallRequest(deafen: value))
        return .result()
    }
}

struct CallValue: ControlValueProvider {
    let value: @Sendable (CallState) -> Bool
    var previewValue: Bool { false }
    func currentValue() async throws -> Bool { CallLink.shared?.state().map(value) ?? false }
}

struct MuteControl: ControlWidget {
    var body: some ControlWidgetConfiguration {
        StaticControlConfiguration(kind: "com.swimble.mute", provider: CallValue { $0.isMuted }) { isMuted in
            ControlWidgetToggle("Mute Yourself", isOn: isMuted, action: SetMutedIntent()) { isOn in
                Label(isOn ? "Muted" : "Not Muted", systemImage: isOn ? "mic.slash.fill" : "mic.fill")
            }
            .tint(.red)
        }
        .displayName("Mute in Swimble")
        .description("Mutes or unmutes your microphone in Swimble.")
    }
}

struct DeafenControl: ControlWidget {
    var body: some ControlWidgetConfiguration {
        StaticControlConfiguration(kind: "com.swimble.deafen", provider: CallValue { $0.isDeafened }) { isDeafened in
            ControlWidgetToggle("Deafen Yourself", isOn: isDeafened, action: SetDeafenedIntent()) { isOn in
                Label(isOn ? "Deafened" : "Not Deafened", systemImage: isOn ? "speaker.slash.fill" : "speaker.wave.2.fill")
            }
            .tint(.red)
        }
        .displayName("Deafen in Swimble")
        .description("Stops you from hearing others in Swimble, and mutes you.")
    }
}

// MARK: - Widget

struct CallEntry: TimelineEntry {
    let date: Date
    let state: CallState?
}

struct CallTimeline: TimelineProvider {
    static let sample = CallState(server: "Mumble", channel: "Lounge", people: ["Anna", "Ben", "Chris"])
    func placeholder(in context: Context) -> CallEntry { CallEntry(date: .now, state: Self.sample) }
    func getSnapshot(in context: Context, completion: @escaping (CallEntry) -> Void) {
        completion(CallEntry(date: .now, state: CallLink.shared?.state() ?? (context.isPreview ? Self.sample : nil)))
    }
    /// The app asks for a new one whenever something changes.
    func getTimeline(in context: Context, completion: @escaping (Timeline<CallEntry>) -> Void) {
        completion(Timeline(entries: [CallEntry(date: .now, state: CallLink.shared?.state())], policy: .never))
    }
}

struct CallWidget: Widget {
    var body: some WidgetConfiguration {
        StaticConfiguration(kind: "com.swimble.call", provider: CallTimeline()) { entry in
            CallWidgetView(state: entry.state).containerBackground(.fill.tertiary, for: .widget)
        }
        .configurationDisplayName("Swimble")
        .description("Your channel, who is in it, and buttons to mute and deafen yourself.")
        .supportedFamilies([.systemSmall, .systemMedium])
    }
}

struct CallWidgetView: View {
    let state: CallState?
    @Environment(\.widgetFamily) private var family

    var body: some View {
        if let state {
            VStack(alignment: .leading, spacing: 4) {
                Text(verbatim: state.channel).font(.headline).lineLimit(1)
                Text(verbatim: state.server).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                Group {
                    if state.people.isEmpty {
                        Text("Nobody else is here")
                    } else if family == .systemSmall {
                        Text("\(state.people.count) others here")
                    } else {
                        Text(verbatim: state.people.formatted(.list(type: .and))).lineLimit(2)
                    }
                }
                .font(.callout)
                Spacer(minLength: 0)
                HStack {
                    button("Mute Yourself", isOn: state.isMuted, icon: state.isMuted ? "mic.slash.fill" : "mic.fill", intent: SetMutedIntent(!state.isMuted))
                    button("Deafen Yourself", isOn: state.isDeafened, icon: state.isDeafened ? "speaker.slash.fill" : "speaker.wave.2.fill", intent: SetDeafenedIntent(!state.isDeafened))
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        } else {
            VStack(spacing: 8) {
                Image(systemName: "bolt.slash").font(.title2).foregroundStyle(.secondary).accessibilityHidden(true)
                Text("Not connected").font(.headline)
                Text("Click to open Swimble.").font(.caption).foregroundStyle(.secondary)
            }
            .multilineTextAlignment(.center)
        }
    }

    private func button(_ title: LocalizedStringKey, isOn: Bool, icon: String, intent: some AppIntent) -> some View {
        Button(intent: intent) { Image(systemName: icon).frame(maxWidth: .infinity) }
            .tint(isOn ? .red : nil)
            .accessibilityLabel(title)
            .accessibilityAddTraits(isOn ? .isSelected : [])
    }
}
