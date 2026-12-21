/* Compiled as C11 and as C++17 with -Wall -Wextra -Werror -pedantic by
 * ext/abi.rs tests: the documented idioms of swimble_plugin.h must compile
 * warning-free in both languages. */
#include "swimble_plugin.h"

static const SwimbleHostV1 *g_host;

static void SWIMBLE_CALL on_event(void *user_data, const SwimbleEvent *event) {
	(void) user_data;
	(void) event;
}

uint32_t SWIMBLE_CALL swimble_plugin_abi_version(void) {
	return SWIMBLE_EXT_ABI_VERSION;
}

swimble_status_t SWIMBLE_CALL swimble_plugin_attach(const SwimbleHostV1 *host, SwimblePluginV1 *out) {
	const SwimbleCoreV1 *core = NULL;
	const void *vt = NULL;
	uint32_t version = 0;
	SwimbleBuf buf = { NULL, 0, 0 };
	g_host = host;
	if (SWIMBLE_ABI_MAJOR_OF(host->abi) != SWIMBLE_EXT_ABI_MAJOR || !SWIMBLE_HAS(host, log)) {
		return SWIMBLE_UNSUPPORTED;
	}
	host->log(host, SWIMBLE_LOG_INFO, SWIMBLE_STR("attached"));
	if (host->get_service(host, SWIMBLE_SERVICE_CORE, 1, &vt, &version) == SWIMBLE_OK) {
		core = (const SwimbleCoreV1 *) vt;
		if (SWIMBLE_HAS(core, get_info) && core->get_info(host, &buf) == SWIMBLE_OK) {
			host->release(host, &buf);
		}
	}
	out->abi = SWIMBLE_EXT_ABI_VERSION;
	out->requested_caps = SWIMBLE_CAP_UI | SWIMBLE_CAP_STORAGE;
	out->user_data = NULL;
	out->on_host_event = on_event;
	out->on_detach = NULL;
	return SWIMBLE_OK;
}
