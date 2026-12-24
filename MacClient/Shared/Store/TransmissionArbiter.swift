import Foundation

/// Something that can hold the microphone open. Each one is released on its
/// own, so letting go of one key never cuts off another that is still held.
public enum TransmissionSource: Hashable, Sendable {
    case pushToTalk
    /// Push-to-talk locked open by a double press.
    case latch
    /// The "toggle transmission" shortcut.
    case toggle
    case whisperKey
    case preset(Int)
    case onScreen
    case remoteControl
}

/// Which held inputs are open and where the voice goes: to the target of the
/// input pressed last that has one, otherwise to the current channel.
struct TransmissionArbiter {
    private var held: [(source: TransmissionSource, target: UInt8?)] = []

    var isActive: Bool { !held.isEmpty }
    var target: UInt8? { held.last { $0.target != nil }?.target }

    func isHeld(_ source: TransmissionSource) -> Bool { held.contains { $0.source == source } }

    /// Pressing an input again (key repeat) keeps its place and updates its target.
    mutating func hold(_ source: TransmissionSource, target: UInt8? = nil) {
        if let index = held.firstIndex(where: { $0.source == source }) { held[index].target = target } else { held.append((source, target)) }
    }

    mutating func release(_ source: TransmissionSource) { held.removeAll { $0.source == source } }
    mutating func releaseAll() { held.removeAll() }
}
