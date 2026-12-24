import SwiftUI

private struct RespectsReduceMotion: ViewModifier {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        content.transaction { if reduceMotion { $0.animation = nil; $0.disablesAnimations = true } }
    }
}

extension View {
    /// Changes happen at once when the user asked macOS for less motion. For the root of a window.
    func respectsReduceMotion() -> some View { modifier(RespectsReduceMotion()) }
}
