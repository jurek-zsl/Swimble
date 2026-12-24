import SwiftUI

struct DeveloperConsoleButton: View {
    @Environment(\.openWindow) private var openWindow

    var body: some View { Button("Developer Console") { openWindow(id: DeveloperConsole.sceneID) } }
}

/// What the core reports while it works, for finding the cause of a problem.
struct DeveloperConsole: View {
    static let sceneID = "developer-console"
    @State private var lines: [LogLine] = []
    /// Lines up to this one were cleared.
    @State private var clearedId: UInt64 = 0
    @State private var search = ""
    @State private var showsProtocol = false

    private var visible: [LogLine] { search.isEmpty ? lines : lines.filter { $0.text.localizedStandardContains(search) } }

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 2) {
                ForEach(visible, id: \.id) { line in
                    Text(verbatim: Self.text(of: line)).font(.callout.monospaced()).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
                }
            }
            .padding(10)
        }
        .defaultScrollAnchor(.bottom)
        .overlay {
            if visible.isEmpty {
                if search.isEmpty { ContentUnavailableView("Nothing Yet", systemImage: "terminal", description: Text("Connection, audio and plugin problems show up here.")) }
                else { ContentUnavailableView.search(text: search) }
            }
        }
        .searchable(text: $search)
        .toolbar {
            Toggle("Server Messages", systemImage: "arrow.up.arrow.down", isOn: $showsProtocol)
                .help("Also list every message to and from the server: its kind and size, not what it says")
            Button("Copy All", systemImage: "doc.on.doc") {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(visible.map(Self.text).joined(separator: "\n"), forType: .string)
            }
            .disabled(visible.isEmpty)
            Button("Clear", systemImage: "trash") { clearedId = lines.last?.id ?? clearedId; lines = [] }.disabled(lines.isEmpty)
        }
        .frame(minWidth: 420, minHeight: 220)
        .onChange(of: showsProtocol) { setProtocolLog(enabled: showsProtocol) }
        .onDisappear { showsProtocol = false; setProtocolLog(enabled: false) }
        .task {
            while !Task.isCancelled {
                let new = developerLog(after: lines.last?.id ?? clearedId)
                if !new.isEmpty { lines = (lines + new).suffix(2_000) }
                try? await Task.sleep(for: .milliseconds(500))
            }
        }
    }

    static func text(of line: LogLine) -> String {
        let time = Date(timeIntervalSince1970: Double(line.timestamp) / 1000).formatted(.dateTime.hour().minute().second().secondFraction(.fractional(3)))
        return "\(time)  \(line.text)"
    }
}
