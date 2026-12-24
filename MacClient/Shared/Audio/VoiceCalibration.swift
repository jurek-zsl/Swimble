import Foundation

/// Finds voice activity thresholds from two short measurements: the room while
/// nobody speaks, and the user speaking normally.
struct VoiceCalibration: Equatable, Sendable {
    var silenceBelow: Double
    var speechAbove: Double

    enum Problem: Error, Equatable { case noSignal, tooSimilar }

    /// Levels in dB. Uses the loud end of the room noise and the middle of the
    /// speech, whose pauses would otherwise pull it down.
    static func thresholds(room: [Double], speech: [Double]) -> Result<VoiceCalibration, Problem> {
        guard room.count >= 5, speech.count >= 5, (speech.max() ?? -100) > -70 else { return .failure(.noSignal) }
        let noise = max(-60, percentile(room, 0.95))
        let voice = percentile(speech, 0.6)
        guard voice - noise >= 8 else { return .failure(.tooSimilar) }
        let speechAbove = (noise + (voice - noise) * 0.55).rounded()
        let silenceBelow = (noise + (voice - noise) * 0.25).rounded()
        return .success(VoiceCalibration(silenceBelow: min(-10, max(-60, silenceBelow)), speechAbove: min(0, max(-60, speechAbove))))
    }

    private static func percentile(_ values: [Double], _ fraction: Double) -> Double {
        let sorted = values.sorted()
        return sorted[min(sorted.count - 1, Int(Double(sorted.count - 1) * fraction))]
    }
}
