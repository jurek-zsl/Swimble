// Mumble API probe plugin for tests/plugin_api.rs.
//
// Compiled at test time as a shared library, once against API 1.2 (default)
// and once with -DMUMBLE_PLUGIN_API_MINOR_MACRO=0 (API 1.0). It calls the
// Mumble API table re-entrantly from mumble_init and from callbacks, and from
// foreign threads, and records every result as one line in a text log that
// the test reads through api_fixture_log().
//
// mumble_onUserAdded(conn, scenario) selects what to do:
//   1  exercise every API function on `conn` (success paths + error codes)
//   2  call the API from a foreign thread while plugin-main is blocked in
//      this callback (joins the thread) -> MUMBLE_EC_API_REQUEST_TIMEOUT
//   3  call the API from a detached foreign thread after the callback
//      returned -> success; api_fixture_done() turns 1 afterwards

#include <pthread.h>
#include <stdarg.h>
#include <stdio.h>
#include <string.h>
#include <time.h>

#include "MumblePlugin.h"

#ifndef MUMBLE_PLUGIN_API_MINOR_MACRO
#	define MUMBLE_PLUGIN_API_MINOR_MACRO 2
#endif

static MumbleAPI api;
static mumble_plugin_id_t me;
static pthread_mutex_t log_lock = PTHREAD_MUTEX_INITIALIZER;
static char log_buf[1 << 16];
static size_t log_len;
static volatile int done_flag;
static mumble_connection_t thread_conn;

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

MUMBLE_PLUGIN_EXPORT const char *api_fixture_log(void) {
	return log_buf;
}

MUMBLE_PLUGIN_EXPORT void api_fixture_clear(void) {
	pthread_mutex_lock(&log_lock);
	log_len = 0;
	log_buf[0] = 0;
	done_flag = 0;
	pthread_mutex_unlock(&log_lock);
}

MUMBLE_PLUGIN_EXPORT int api_fixture_done(void) {
	return done_flag;
}

static long now_ms(void) {
	struct timespec ts;
	clock_gettime(CLOCK_MONOTONIC, &ts);
	return ts.tv_sec * 1000L + ts.tv_nsec / 1000000L;
}

// ---------------------------------------------------------------------------
// Mandatory exports
// ---------------------------------------------------------------------------

mumble_error_t mumble_init(mumble_plugin_id_t id) {
	me = id;
	mumble_connection_t conn = -7;
	mumble_error_t ec = api.getActiveServerConnection(id, &conn);
	L("init active=%d conn=%d", ec, conn);
	mumble_userid_t u = 0;
	ec = api.getLocalUserID(id, conn, &u);
	L("init local=%d user=%u", ec, u);
	return MUMBLE_STATUS_OK;
}

void mumble_shutdown(void) {
	L("shutdown");
}

struct MumbleStringWrapper mumble_getName(void) {
	static const char name[] = "API Probe";
	struct MumbleStringWrapper w;
	w.data = name;
	w.size = sizeof(name) - 1;
	w.needsReleasing = false;
	return w;
}

mumble_version_t mumble_getAPIVersion(void) {
	mumble_version_t v = { 1, MUMBLE_PLUGIN_API_MINOR_MACRO, 0 };
	return v;
}

void mumble_registerAPIFunctions(void *apiStruct) {
	memcpy(&api, apiStruct, sizeof(api));
}

void mumble_releaseResource(const void *pointer) {
	(void) pointer;
}

// ---------------------------------------------------------------------------
// Scenario 1: everything, re-entrantly from a callback on plugin-main
// ---------------------------------------------------------------------------

static void exercise(mumble_connection_t c) {
	mumble_error_t ec;
	mumble_userid_t u = 0;
	mumble_channelid_t ch = 0;
	const char *s = NULL;
	mumble_userid_t *users = NULL;
	mumble_channelid_t *chans = NULL;
	size_t n = 0;
	bool b = false;

	mumble_connection_t active = -7;
	ec = api.getActiveServerConnection(me, &active);
	L("getActiveServerConnection=%d %d", ec, active);
	ec = api.isConnectionSynchronized(me, c, &b);
	L("isConnectionSynchronized=%d %d", ec, b);

	ec = api.getLocalUserID(me, c, &u);
	L("getLocalUserID=%d %u", ec, u);

	ec = api.getUserName(me, c, 2, &s);
	L("getUserName=%d %s", ec, ec == MUMBLE_STATUS_OK ? s : "-");
	if (ec == MUMBLE_STATUS_OK)
		L("freeMemory=%d", api.freeMemory(me, s));
	L("getUserName.missing=%d", api.getUserName(me, c, 4242, &s));

	ec = api.getChannelName(me, c, 3, &s);
	L("getChannelName=%d %s", ec, ec == MUMBLE_STATUS_OK ? s : "-");
	if (ec == MUMBLE_STATUS_OK)
		api.freeMemory(me, s);
	L("getChannelName.missing=%d", api.getChannelName(me, c, 4242, &s));

	ec = api.getAllUsers(me, c, &users, &n);
	if (ec == MUMBLE_STATUS_OK) {
		char tmp[256] = { 0 };
		size_t off = 0;
		for (size_t i = 0; i < n && off < sizeof(tmp) - 16; i++)
			off += (size_t) snprintf(tmp + off, sizeof(tmp) - off, "%s%u", i ? "," : "", users[i]);
		L("getAllUsers=%d %s", ec, tmp);
		api.freeMemory(me, users);
	} else {
		L("getAllUsers=%d", ec);
	}

	ec = api.getAllChannels(me, c, &chans, &n);
	if (ec == MUMBLE_STATUS_OK) {
		char tmp[256] = { 0 };
		size_t off = 0;
		for (size_t i = 0; i < n && off < sizeof(tmp) - 16; i++)
			off += (size_t) snprintf(tmp + off, sizeof(tmp) - off, "%s%d", i ? "," : "", chans[i]);
		L("getAllChannels=%d %s", ec, tmp);
		api.freeMemory(me, chans);
	} else {
		L("getAllChannels=%d", ec);
	}

	ec = api.getChannelOfUser(me, c, 2, &ch);
	L("getChannelOfUser=%d %d", ec, ch);

	ec = api.getUsersInChannel(me, c, 3, &users, &n);
	L("getUsersInChannel=%d %zu", ec, ec == MUMBLE_STATUS_OK ? n : 0);
	if (ec == MUMBLE_STATUS_OK)
		api.freeMemory(me, users);

	mumble_transmission_mode_t tm = -1;
	ec = api.getLocalUserTransmissionMode(me, &tm);
	L("getLocalUserTransmissionMode=%d %d", ec, tm);

	ec = api.isUserLocallyMuted(me, c, 2, &b);
	L("isUserLocallyMuted=%d %d", ec, b);
	ec = api.isLocalUserMuted(me, &b);
	L("isLocalUserMuted=%d %d", ec, b);
	ec = api.isLocalUserDeafened(me, &b);
	L("isLocalUserDeafened=%d %d", ec, b);

	ec = api.getUserHash(me, c, 1, &s);
	L("getUserHash=%d %s", ec, ec == MUMBLE_STATUS_OK ? s : "-");
	if (ec == MUMBLE_STATUS_OK)
		api.freeMemory(me, s);
	ec = api.getServerHash(me, c, &s);
	L("getServerHash=%d %s", ec, ec == MUMBLE_STATUS_OK ? s : "-");
	if (ec == MUMBLE_STATUS_OK)
		api.freeMemory(me, s);
	ec = api.getUserComment(me, c, 2, &s);
	L("getUserComment=%d %s", ec, ec == MUMBLE_STATUS_OK ? s : "-");
	if (ec == MUMBLE_STATUS_OK)
		api.freeMemory(me, s);
	L("getUserComment.blob=%d", api.getUserComment(me, c, 3, &s));
	ec = api.getChannelDescription(me, c, 3, &s);
	L("getChannelDescription=%d %s", ec, ec == MUMBLE_STATUS_OK ? s : "-");
	if (ec == MUMBLE_STATUS_OK)
		api.freeMemory(me, s);

	L("requestLocalUserTransmissionMode=%d", api.requestLocalUserTransmissionMode(me, MUMBLE_TM_PUSH_TO_TALK));
	L("requestLocalUserTransmissionMode.bad=%d", api.requestLocalUserTransmissionMode(me, 9));
	L("requestUserMove=%d", api.requestUserMove(me, c, 2, 0, "secret"));
	L("requestMicrophoneActivationOvewrite=%d", api.requestMicrophoneActivationOvewrite(me, true));
	L("requestLocalMute=%d", api.requestLocalMute(me, c, 2, true));
	L("requestLocalMute.self=%d", api.requestLocalMute(me, c, 1, true));
	L("requestLocalUserMute=%d", api.requestLocalUserMute(me, true));
	L("requestLocalUserDeaf=%d", api.requestLocalUserDeaf(me, false));
	L("requestSetLocalUserComment=%d", api.requestSetLocalUserComment(me, c, "probe comment"));

	ec = api.findUserByName(me, c, "Bob", &u);
	L("findUserByName=%d %u", ec, u);
	L("findUserByName.case=%d", api.findUserByName(me, c, "bob", &u));
	ec = api.findChannelByName(me, c, "Lobby", &ch);
	L("findChannelByName=%d %d", ec, ch);
	L("findChannelByName.case=%d", api.findChannelByName(me, c, "lobby", &ch));

	int64_t iv = 0;
	double dv = 0;
	L("getMumbleSetting_bool=%d", api.getMumbleSetting_bool(me, MUMBLE_SK_AUDIO_INPUT_VOICE_HOLD, &b));
	ec = api.getMumbleSetting_int(me, MUMBLE_SK_AUDIO_INPUT_VOICE_HOLD, &iv);
	L("getMumbleSetting_int=%d %lld", ec, (long long) iv);
	ec = api.getMumbleSetting_double(me, MUMBLE_SK_AUDIO_OUTPUT_PA_BLOOM, &dv);
	L("getMumbleSetting_double=%d %.2f", ec, dv);
	L("getMumbleSetting_string=%d", api.getMumbleSetting_string(me, MUMBLE_SK_AUDIO_OUTPUT_PA_BLOOM, &s));
	L("getMumbleSetting_int.unknown=%d", api.getMumbleSetting_int(me, (mumble_settings_key_t) 99, &iv));
	L("setMumbleSetting_bool=%d", api.setMumbleSetting_bool(me, MUMBLE_SK_AUDIO_INPUT_VOICE_HOLD, true));
	L("setMumbleSetting_int=%d", api.setMumbleSetting_int(me, MUMBLE_SK_AUDIO_INPUT_VOICE_HOLD, 10));
	L("setMumbleSetting_double=%d", api.setMumbleSetting_double(me, MUMBLE_SK_AUDIO_OUTPUT_PA_BLOOM, 0.25));
	L("setMumbleSetting_string=%d", api.setMumbleSetting_string(me, MUMBLE_SK_AUDIO_OUTPUT_PA_BLOOM, "x"));

	mumble_userid_t to[2] = { 2, 3 };
	static uint8_t big[1001];
	memset(big, 0x5a, sizeof(big));
	char id101[102];
	memset(id101, 'd', 101);
	id101[101] = 0;
	mumble_userid_t bad[2] = { 2, 4242 };
	L("sendData=%d", api.sendData(me, c, to, 2, (const uint8_t *) "hello", 5, "probe.id"));
	L("sendData.big=%d", api.sendData(me, c, to, 2, big, 1001, "probe.id"));
	L("sendData.id=%d", api.sendData(me, c, to, 2, big, 10, id101));
	L("sendData.receiver=%d", api.sendData(me, c, bad, 2, big, 10, "probe.id"));

	L("log=%d", api.log(me, "hello <world>"));
#if MUMBLE_PLUGIN_API_MINOR_MACRO >= 2
	L("playSample=%d", api.playSample(me, "/tmp/probe.wav", 0.5f));
#else
	L("playSample=%d", api.playSample(me, "/tmp/probe.wav"));
#endif

	// Error codes common to every function.
	L("badPlugin=%d", api.getLocalUserID(me + 100000, c, &u));
	L("badConnection=%d", api.getLocalUserID(me, c + 100000, &u));
	L("freeMemory.unknown=%d", api.freeMemory(me, &u));
}

// ---------------------------------------------------------------------------
// Scenarios 2 and 3: foreign threads
// ---------------------------------------------------------------------------

static void *blocked_thread(void *arg) {
	(void) arg;
	mumble_userid_t u = 0;
	long t0 = now_ms();
	mumble_error_t ec = api.getLocalUserID(me, thread_conn, &u);
	L("thread.blocked=%d ms=%ld", ec, now_ms() - t0);
	return NULL;
}

static void *free_thread(void *arg) {
	(void) arg;
	mumble_userid_t u = 0;
	mumble_error_t ec = api.getLocalUserID(me, thread_conn, &u);
	L("thread.free=%d %u", ec, u);
	const char *s = NULL;
	ec = api.getUserName(me, thread_conn, 2, &s);
	L("thread.getUserName=%d %s", ec, ec == MUMBLE_STATUS_OK ? s : "-");
	if (ec == MUMBLE_STATUS_OK)
		L("thread.freeMemory=%d", api.freeMemory(me, s));
	L("thread.badPlugin=%d", api.getLocalUserID(me + 100000, thread_conn, &u));
	done_flag = 1;
	return NULL;
}

void mumble_onUserAdded(mumble_connection_t connection, mumble_userid_t scenario) {
	thread_conn = connection;
	pthread_t t;
	switch (scenario) {
		case 1:
			exercise(connection);
			L("scenario1.done");
			break;
		case 2:
			if (pthread_create(&t, NULL, blocked_thread, NULL) == 0)
				pthread_join(t, NULL);
			L("scenario2.done");
			break;
		case 3:
			if (pthread_create(&t, NULL, free_thread, NULL) == 0)
				pthread_detach(t);
			L("scenario3.queued");
			break;
		default:
			break;
	}
}
