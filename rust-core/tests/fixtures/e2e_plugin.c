// End-to-end plugin for tests/plugin_e2e_murmur.rs: a plain Mumble API 1.2
// plugin (no Swimble extension) that logs its lifecycle callbacks and plugin
// data, answers "e2e.ping" data with "e2e.pong" through sendData from inside
// onReceiveData (re-entrant, on plugin-main), and lets the test send data
// from a foreign thread through e2e_send().

#include <pthread.h>
#include <stdarg.h>
#include <stdio.h>
#include <string.h>

#include "MumblePlugin.h"

static MumbleAPI api;
static mumble_plugin_id_t me;
static pthread_mutex_t log_lock = PTHREAD_MUTEX_INITIALIZER;
static char log_buf[1 << 16];
static size_t log_len;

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

// Copy the log into `out` (NUL-terminated, truncated to `cap`); returns the
// full length.
MUMBLE_PLUGIN_EXPORT size_t e2e_log(char *out, size_t cap) {
	pthread_mutex_lock(&log_lock);
	size_t n = log_len < cap - 1 ? log_len : cap - 1;
	memcpy(out, log_buf, n);
	out[n] = 0;
	size_t total = log_len;
	pthread_mutex_unlock(&log_lock);
	return total;
}

// sendData from the calling (foreign) thread.
MUMBLE_PLUGIN_EXPORT int e2e_send(int conn, unsigned int user, const char *data, const char *id) {
	mumble_userid_t u = user;
	return api.sendData(me, conn, &u, 1, (const uint8_t *) data, strlen(data), id);
}

mumble_error_t mumble_init(mumble_plugin_id_t id) {
	me = id;
	mumble_connection_t conn = -1;
	mumble_error_t ec = api.getActiveServerConnection(id, &conn);
	L("init:%d:%d", ec, ec == MUMBLE_STATUS_OK ? conn : -1);
	return MUMBLE_STATUS_OK;
}

void mumble_shutdown(void) {
	L("shutdown");
}

struct MumbleStringWrapper mumble_getName(void) {
#ifndef E2E_NAME
#	define E2E_NAME "E2E Plugin"
#endif
	static const char name[] = E2E_NAME;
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
	memcpy(&api, apiStruct, sizeof(api));
}

void mumble_releaseResource(const void *pointer) {
	(void) pointer;
}

void mumble_onServerConnected(mumble_connection_t conn) {
	L("connected:%d", conn);
}

void mumble_onServerSynchronized(mumble_connection_t conn) {
	// The connection is usable from inside the callback.
	mumble_userid_t local = 0;
	mumble_error_t ec = api.getLocalUserID(me, conn, &local);
	L("synchronized:%d:%d:%u", conn, ec, local);
}

void mumble_onServerDisconnected(mumble_connection_t conn) {
	L("disconnected:%d", conn);
}

bool mumble_onReceiveData(mumble_connection_t conn, mumble_userid_t sender, const uint8_t *data, size_t len,
						  const char *id) {
	char text[1024];
	size_t n = len < sizeof(text) - 1 ? len : sizeof(text) - 1;
	memcpy(text, data, n);
	text[n] = 0;
	L("data:%d:%u:%s:%s", conn, sender, id, text);
	if (strcmp(id, "e2e.ping") == 0) {
		char reply[1100];
		snprintf(reply, sizeof(reply), "pong:%s", text);
		mumble_userid_t to = sender;
		mumble_error_t ec =
			api.sendData(me, conn, &to, 1, (const uint8_t *) reply, strlen(reply), "e2e.pong");
		L("replied:%d", ec);
		return true;
	}
	return false;
}
