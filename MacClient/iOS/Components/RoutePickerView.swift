import AVKit
import SwiftUI

/// The system audio route button (speaker, Bluetooth, AirPlay), used in the
/// voice bar and in settings.
struct RoutePickerView: UIViewRepresentable {
    var tintColor: UIColor = .secondaryLabel

    func makeUIView(context: Context) -> AVRoutePickerView {
        let view = AVRoutePickerView()
        view.prioritizesVideoDevices = false
        view.activeTintColor = .tintColor
        view.tintColor = tintColor
        return view
    }

    func updateUIView(_ uiView: AVRoutePickerView, context: Context) {
        uiView.tintColor = tintColor
    }
}
