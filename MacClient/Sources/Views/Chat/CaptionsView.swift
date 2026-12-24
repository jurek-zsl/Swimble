import SwiftUI

/// What others are saying, between the chat and the message field.
struct CaptionsView: View {
    let store: MumbleStore

    var body: some View {
        let lines = LiveCaptions.shared.lines(of: store)
        if !lines.isEmpty {
            VStack(alignment: .leading, spacing: 4) {
                ForEach(lines) { line in
                    Text("\(Text(verbatim: line.name).bold().foregroundStyle(store.accentTint)) \(Text(verbatim: line.text))")
                        .font(.title3)
                        .lineLimit(3)
                        .truncationMode(.head)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 20)
            .padding(.vertical, 8)
            .background(.quaternary.opacity(0.5))
            .accessibilityElement(children: .combine)
            .accessibilityLabel("Live captions")
            .accessibilityAddTraits(.updatesFrequently)
        }
    }
}

/// In the settings of what you hear.
struct CaptionSettings: View {
    @Bindable private var state = SettingsState.shared
    private let captions = LiveCaptions.shared

    var body: some View {
        Section("Captions") {
            SettingSwitch("Live captions", "Writes what others say under the chat. This happens on your Mac and nothing is kept. macOS downloads the language the first time.", isOn: $state.liveCaptions)
            if state.liveCaptions {
                Picker("Language", selection: $state.captionLanguage) {
                    Text("As in macOS").tag("")
                    ForEach(captions.languages, id: \.identifier) { Text(verbatim: LiveCaptions.name($0)).tag($0.identifier) }
                }
                switch captions.state {
                case .preparing: LabeledContent("Preparing captions…") { ProgressView().controlSize(.small) }
                case .failed(let problem): ProblemLabel(problem)
                case .off, .ready: EmptyView()
                }
            }
        }
        .task { await captions.loadLanguages() }
    }
}
