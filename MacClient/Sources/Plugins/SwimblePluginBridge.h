// Plugin media bridge (Swift <-> Rust plugin host), same pattern as
// Audio/NativeAudioBridge.h. Included from the app's bridging header.
//
// The table and functions are declared once, in the C header shared with the
// Rust host (rust-core/include/swimble_bridge.h, which includes
// swimble_plugin.h from the same folder). The relative path keeps the app and
// the test target independent of an extra header search path.
#ifndef SWIMBLE_PLUGIN_BRIDGE_H
#define SWIMBLE_PLUGIN_BRIDGE_H

#include "../../../rust-core/include/swimble_bridge.h"

#endif /* SWIMBLE_PLUGIN_BRIDGE_H */
