import Foundation

/// The app's preferences. Under the test runner (`SWIMBLE_TESTING=1`) they are
/// an empty suite, so tests never read or change the user's settings.
public enum AppDefaults {
    public static let isTesting = ProcessInfo.processInfo.environment["SWIMBLE_TESTING"] == "1"

    nonisolated(unsafe) public static let standard: UserDefaults = {
        guard isTesting else { return .standard }
        let suite = "com.swimble.tests"
        let defaults = UserDefaults(suiteName: suite)!
        defaults.removePersistentDomain(forName: suite)
        return defaults
    }()
}
