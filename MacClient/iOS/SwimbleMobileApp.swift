import SwiftUI

@main
struct SwimbleMobileApp: App {
    @State private var store: MumbleStore

    init() {
        MumbleStore.platform = IOSStorePlatform()
        _store = State(initialValue: MumbleStore())
    }

    var body: some Scene {
        WindowGroup {
            Text("Swimble")
                .font(.largeTitle.bold())
                .environment(store)
#if DEBUG
                .debugAutoConnect(store)
#endif
        }
    }
}
