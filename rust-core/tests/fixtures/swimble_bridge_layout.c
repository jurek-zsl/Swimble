/* Prints the layout of swimble_bridge.h, compared against
 * src/plugin_host/bridge.rs. Also type-checks the exported prototypes
 * against the Rust signatures at compile time. */
#include <stdio.h>
#include "swimble_bridge.h"

#define S(T) printf("%s %zu\n", #T, sizeof(T))
#define O(T, f) printf("%s.%s %zu\n", #T, #f, offsetof(T, f))

/* Compile-time prototype checks (no linking needed). */
#define PROTO(fn, type) _Static_assert(__builtin_types_compatible_p(__typeof__(&fn), type), #fn)
PROTO(swimble_bridge_install, swimble_status_t (*)(const SwimbleVideoBridgeV1 *));
PROTO(swimble_capture_deliver_video, swimble_status_t (*)(uint64_t, void *, int64_t, uint32_t));
PROTO(swimble_capture_deliver_audio,
	  swimble_status_t (*)(uint64_t, const float *, size_t, uint32_t, uint32_t, int64_t));
PROTO(swimble_capture_end, swimble_status_t (*)(uint64_t, swimble_status_t));

int main(void) {
	S(SwimbleVideoBridgeV1); O(SwimbleVideoBridgeV1, struct_size); O(SwimbleVideoBridgeV1, ctx);
	O(SwimbleVideoBridgeV1, present_pixel_buffer); O(SwimbleVideoBridgeV1, present_i420);
	return 0;
}
