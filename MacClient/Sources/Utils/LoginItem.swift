import Observation
import ServiceManagement

/// Whether macOS opens Swimble when the user logs in.
@Observable
@MainActor
final class LoginItem {
    static let shared = LoginItem()
    private(set) var isOn = false
    private(set) var needsApproval = false
    private(set) var problem: String?

    private init() { refresh() }

    func refresh() {
        let status = SMAppService.mainApp.status
        needsApproval = status == .requiresApproval
        isOn = status == .enabled || needsApproval
    }

    func set(_ on: Bool) {
        problem = nil
        do {
            if on { try SMAppService.mainApp.register() } else { try SMAppService.mainApp.unregister() }
        } catch {
            problem = String(localized: "macOS didn't change this: \(error.localizedDescription)")
        }
        refresh()
    }

    func openSystemSettings() { SMAppService.openSystemSettingsLoginItems() }
}
