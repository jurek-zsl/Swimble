// Swimble extension fixture for tests/ext_core.rs (workstream E services).
//
// A plain Mumble 1.2 plugin that also exports swimble_plugin_abi_version /
// swimble_plugin_attach. The test drives it through exported ext_* functions
// (called from the test thread, i.e. NOT plugin-main, as plugins may) and
// reads a text log of results. Events arriving on plugin-main are logged as
// "ev kind conn id value json".

#include <pthread.h>
#include <stdarg.h>
#include <stdio.h>
#include <string.h>

#include "MumblePlugin.h"
#include "swimble_plugin.h"

static pthread_mutex_t log_lock = PTHREAD_MUTEX_INITIALIZER;
static char log_buf[1 << 16];
static size_t log_len;

static const SwimbleHostV1 *H;
static int attached;
static int detached;
static mumble_plugin_id_t me;

static void L(const char *fmt, ...) {
	pthread_mutex_lock(&log_lock);
	va_list ap;
	va_start(ap, fmt);
	if (log_len < sizeof(log_buf) - 2) {
		int n = vsnprintf(log_buf + log_len, sizeof(log_buf) - log_len - 1, fmt, ap);
		if (n > 0) {
			log_len += (size_t) n;
			if (log_len > sizeof(log_buf) - 2)
				log_len = sizeof(log_buf) - 2;
		}
		log_buf[log_len++] = '\n';
		log_buf[log_len] = 0;
	}
	va_end(ap);
	pthread_mutex_unlock(&log_lock);
}

SWIMBLE_PLUGIN_EXPORT const char *ext_log(void) {
	return log_buf;
}

SWIMBLE_PLUGIN_EXPORT void ext_clear(void) {
	pthread_mutex_lock(&log_lock);
	log_len = 0;
	log_buf[0] = 0;
	pthread_mutex_unlock(&log_lock);
}

SWIMBLE_PLUGIN_EXPORT int ext_attached(void) {
	return attached;
}

SWIMBLE_PLUGIN_EXPORT int ext_detached(void) {
	return detached;
}

// --------------------------------------------------------------- Mumble side

mumble_error_t mumble_init(mumble_plugin_id_t id) {
	me = id;
	L("init attached=%d", attached);
	return MUMBLE_STATUS_OK;
}

void mumble_shutdown(void) {
	L("shutdown");
}

struct MumbleStringWrapper mumble_getName(void) {
	static const char name[] = "Ext Core Fixture";
	struct MumbleStringWrapper w;
	w.data = name;
	w.size = sizeof(name) - 1;
	w.needsReleasing = false;
	return w;
}

mumble_version_t mumble_getAPIVersion(void) {
	mumble_version_t v = { 1, 2, 0 };
	return v;
}

void mumble_registerAPIFunctions(void *apiStruct) {
	(void) apiStruct;
}

void mumble_releaseResource(const void *pointer) {
	(void) pointer;
}

// --------------------------------------------------------------- Swimble side

static void SWIMBLE_CALL on_event(void *ud, const SwimbleEvent *ev) {
	(void) ud;
	// json is NUL-terminated; check that promise too.
	int nul = ev->json.ptr[ev->json.len] == 0;
	L("ev %u %d %llu %lld %s%s", ev->kind, ev->connection, (unsigned long long) ev->id, (long long) ev->value,
	  ev->json.ptr, nul ? "" : " NOT-NUL-TERMINATED");
}

static void SWIMBLE_CALL on_detach(void *ud) {
	(void) ud;
	detached = 1;
	L("detach");
}

SWIMBLE_PLUGIN_EXPORT uint32_t SWIMBLE_CALL swimble_plugin_abi_version(void) {
	return SWIMBLE_EXT_ABI_VERSION;
}

SWIMBLE_PLUGIN_EXPORT swimble_status_t SWIMBLE_CALL swimble_plugin_attach(const SwimbleHostV1 *host,
																		   SwimblePluginV1 *out) {
	if (!host || SWIMBLE_ABI_MAJOR_OF(host->abi) != SWIMBLE_EXT_ABI_MAJOR || host->struct_size < sizeof(SwimbleHostV1))
		return SWIMBLE_UNSUPPORTED;
	H = host;
	uint32_t size = out->struct_size < sizeof(SwimblePluginV1) ? out->struct_size : (uint32_t) sizeof(SwimblePluginV1);
	out->struct_size = size;
	out->abi = SWIMBLE_EXT_ABI_VERSION;
	out->requested_caps = SWIMBLE_CAP_STORAGE | SWIMBLE_CAP_NET_PLUGIN_DATA | SWIMBLE_CAP_OPEN_URL;
	out->user_data = NULL;
	out->on_host_event = on_event;
	out->on_detach = on_detach;
	attached = 1;
	return SWIMBLE_OK;
}

static const void *svc(const char *name) {
	const void *vt = NULL;
	uint32_t ver = 0;
	swimble_status_t s = H->get_service(H, name, 1, &vt, &ver);
	L("svc %s %d %u", name, s, ver);
	return s == SWIMBLE_OK ? vt : NULL;
}

static void log_buf_text(const char *what, swimble_status_t s, SwimbleBuf *b) {
	if (s == SWIMBLE_OK) {
		L("%s %d %.*s", what, s, (int) b->len, (const char *) b->ptr);
		H->release(H, b);
		if (b->ptr != NULL || b->len != 0)
			L("%s release-did-not-zero", what);
	} else {
		L("%s %d%s", what, s, (b->ptr == NULL && b->len == 0) ? "" : " BUF-NOT-ZEROED");
	}
}

// Exercise core, storage, settings, permissions and connections.
SWIMBLE_PLUGIN_EXPORT void ext_selftest(void) {
	SwimbleBuf b = { 0 };
	swimble_status_t s;

	const SwimbleCoreV1 *core = (const SwimbleCoreV1 *) svc(SWIMBLE_SERVICE_CORE);
	if (core && SWIMBLE_HAS(core, open_url)) {
		s = core->get_info(H, &b);
		log_buf_text("core.get_info", s, &b);
		s = core->open_url(H, SWIMBLE_STR("https://example.com/x"));
		L("core.open_url %d", s);
		s = core->open_url(H, SWIMBLE_STR("file:///etc/passwd"));
		L("core.open_url.file %d", s);
	}

	const SwimbleStorageV1 *st = (const SwimbleStorageV1 *) svc(SWIMBLE_SERVICE_STORAGE);
	if (st) {
		s = st->kv_set(H, SWIMBLE_STR("greeting"), (const uint8_t *) "hello", 5);
		L("kv.set %d", s);
		s = st->kv_get(H, SWIMBLE_STR("greeting"), &b);
		log_buf_text("kv.get", s, &b);
		b.ptr = (const uint8_t *) 0x1;
		b.len = 3;
		s = st->kv_get(H, SWIMBLE_STR("missing"), &b);
		log_buf_text("kv.get.missing", s, &b);
		s = st->kv_list(H, SWIMBLE_STR(""), &b);
		log_buf_text("kv.list", s, &b);
		s = st->kv_delete(H, SWIMBLE_STR("greeting"));
		L("kv.delete %d", s);
	}

	const SwimbleSettingsV1 *set = (const SwimbleSettingsV1 *) svc(SWIMBLE_SERVICE_SETTINGS);
	if (set) {
		s = set->register_schema(H, SWIMBLE_STR("{\"v\":1,\"fields\":[{\"key\":\"volume\",\"type\":\"int\","
												 "\"min\":0,\"max\":100,\"default\":50}]}"));
		L("settings.register %d", s);
		s = set->get(H, SWIMBLE_STR("volume"), &b);
		log_buf_text("settings.get", s, &b);
		s = set->set(H, SWIMBLE_STR("volume"), SWIMBLE_STR("101"));
		L("settings.set.range %d", s);
		s = set->set(H, SWIMBLE_STR("volume"), SWIMBLE_STR("80"));
		L("settings.set %d", s);
		s = set->get_secret(H, SWIMBLE_STR("token"), &b);
		log_buf_text("settings.get_secret", s, &b);
	}

	const SwimblePermissionsV1 *perm = (const SwimblePermissionsV1 *) svc(SWIMBLE_SERVICE_PERMISSIONS);
	if (perm) {
		uint64_t granted = 0;
		s = perm->query(H, &granted);
		L("perm.query %d %llu", s, (unsigned long long) granted);
		uint64_t req = 0;
		s = perm->request(H, SWIMBLE_CAP_STORAGE, SWIMBLE_STR("already"), &req);
		L("perm.request %d %llu", s, (unsigned long long) req);
	}

	const SwimbleConnectionsV1 *conns = (const SwimbleConnectionsV1 *) svc(SWIMBLE_SERVICE_CONNECTIONS);
	if (conns) {
		mumble_connection_t c = -9;
		s = conns->get_bound(H, &c);
		L("conn.bound %d %d", s, c);
		s = conns->list(H, &b);
		log_buf_text("conn.list", s, &b);
		if (c >= 0) {
			s = conns->title(H, c, &b);
			log_buf_text("conn.title", s, &b);
			s = conns->get_user(H, c, 2, &b);
			log_buf_text("conn.user", s, &b);
		}
	}
}

// Send plugin data on the bound connection to `receiver`.
SWIMBLE_PLUGIN_EXPORT void ext_net(uint32_t receiver) {
	const SwimbleNetV1 *net = (const SwimbleNetV1 *) svc(SWIMBLE_SERVICE_NET);
	const SwimbleConnectionsV1 *conns = (const SwimbleConnectionsV1 *) svc(SWIMBLE_SERVICE_CONNECTIONS);
	if (!net || !conns)
		return;
	mumble_connection_t c = -1;
	conns->get_bound(H, &c);
	double rate = 0, avail = 0;
	swimble_status_t s = net->rate_budget(H, c, &rate, &avail);
	L("net.budget %d %.0f %.0f", s, rate, avail);
	const uint8_t payload[] = { 'p', 'i', 'n', 'g' };
	s = net->send_plugin_data(H, c, &receiver, 1, payload, sizeof payload, SWIMBLE_STR("ext.ping"));
	L("net.send %d", s);
	uint8_t big[1001] = { 0 };
	s = net->send_plugin_data(H, c, &receiver, 1, big, sizeof big, SWIMBLE_STR("ext.ping"));
	L("net.send.big %d", s);
	uint32_t nobody = 0xdeadu;
	s = net->send_plugin_data(H, c, &nobody, 1, payload, sizeof payload, SWIMBLE_STR("ext.ping"));
	L("net.send.nobody %d", s);
	int limited = 0;
	for (int i = 0; i < 40; i++) {
		s = net->send_plugin_data(H, c, &receiver, 1, payload, sizeof payload, SWIMBLE_STR("ext.flood"));
		if (s == SWIMBLE_RATE_LIMITED) {
			limited = 1;
			break;
		}
	}
	L("net.flood limited=%d", limited);
}

// Start timers: one-shot (20 ms), repeating (15 ms), and a cancelled one.
SWIMBLE_PLUGIN_EXPORT void ext_timers(uint64_t *one, uint64_t *rep) {
	const SwimbleTimersV1 *t = (const SwimbleTimersV1 *) svc(SWIMBLE_SERVICE_TIMERS);
	if (!t)
		return;
	uint64_t gone = 0;
	L("timer.start.bad %d", t->start(H, 5, false, one));
	L("timer.start %d", t->start(H, 20, false, one));
	L("timer.start %d", t->start(H, 15, true, rep));
	L("timer.start %d", t->start(H, 20, false, &gone));
	L("timer.cancel %d", t->cancel(H, gone));
	L("timer.cancelled %llu", (unsigned long long) gone);
}

SWIMBLE_PLUGIN_EXPORT int ext_timer_cancel(uint64_t id) {
	const SwimbleTimersV1 *t = (const SwimbleTimersV1 *) svc(SWIMBLE_SERVICE_TIMERS);
	return t ? t->cancel(H, id) : -100;
}

// After detach every call reports SWIMBLE_DETACHED; release still works.
SWIMBLE_PLUGIN_EXPORT void ext_after_detach(void) {
	SwimbleBuf b = { 0 };
	const void *vt = NULL;
	uint32_t ver = 0;
	L("after.get_service %d", H->get_service(H, SWIMBLE_SERVICE_CORE, 1, &vt, &ver));
	H->release(H, &b);
	L("after.release ok");
}

// A core vtable pointer kept from before detach still answers DETACHED.
static const SwimbleCoreV1 *kept_core;
SWIMBLE_PLUGIN_EXPORT void ext_keep_core(void) {
	kept_core = (const SwimbleCoreV1 *) svc(SWIMBLE_SERVICE_CORE);
}
SWIMBLE_PLUGIN_EXPORT void ext_kept_core_call(void) {
	SwimbleBuf b = { 0 };
	if (kept_core)
		log_buf_text("after.core.get_info", kept_core->get_info(H, &b), &b);
}
