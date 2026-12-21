/*
 * Audio-hook fixture: every hook sleeps SLEEP_MS (default 10 ms, five times
 * the host's 2 ms budget) and adds 0.25 to the output so tests can see
 * whether it still runs. The host must bypass it after OVERRUN_LIMIT
 * consecutive overruns. Declares MUMBLE_FEATURE_AUDIO.
 *
 * Shutdown ordering is recorded: fixture_calls_after_shutdown counts hook
 * calls that started after mumble_shutdown began, and
 * fixture_shutdown_during_hook is 1 if mumble_shutdown ran while a hook was
 * still executing (a plugin freeing its DSP state there would crash).
 */
#define _POSIX_C_SOURCE 199309L
#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>
#include <time.h>
#include "MumblePlugin.h"

#ifndef SLEEP_MS
#define SLEEP_MS 10
#endif

#define EXPORT __attribute__((visibility("default")))

static int g_calls;
static int g_in_hook;
static int g_shutdown;
static int g_after_shutdown;
static int g_shutdown_during_hook;
EXPORT int fixture_calls(void) { return __atomic_load_n(&g_calls, __ATOMIC_SEQ_CST); }
EXPORT int fixture_in_hook(void) { return __atomic_load_n(&g_in_hook, __ATOMIC_SEQ_CST); }
EXPORT int fixture_calls_after_shutdown(void) {
	return __atomic_load_n(&g_after_shutdown, __ATOMIC_SEQ_CST);
}
EXPORT int fixture_shutdown_during_hook(void) {
	return __atomic_load_n(&g_shutdown_during_hook, __ATOMIC_SEQ_CST);
}

static void enter(void) {
	__atomic_add_fetch(&g_calls, 1, __ATOMIC_SEQ_CST);
	__atomic_store_n(&g_in_hook, 1, __ATOMIC_SEQ_CST);
	if (__atomic_load_n(&g_shutdown, __ATOMIC_SEQ_CST))
		__atomic_add_fetch(&g_after_shutdown, 1, __ATOMIC_SEQ_CST);
}
static void leave(void) { __atomic_store_n(&g_in_hook, 0, __ATOMIC_SEQ_CST); }

static void nap(void) {
	struct timespec ts = { 0, SLEEP_MS * 1000000L };
	nanosleep(&ts, NULL);
}

EXPORT mumble_error_t mumble_init(mumble_plugin_id_t id) { (void) id; return MUMBLE_STATUS_OK; }
EXPORT void mumble_shutdown(void) {
	__atomic_store_n(&g_shutdown, 1, __ATOMIC_SEQ_CST);
	if (__atomic_load_n(&g_in_hook, __ATOMIC_SEQ_CST))
		__atomic_store_n(&g_shutdown_during_hook, 1, __ATOMIC_SEQ_CST);
}
EXPORT struct MumbleStringWrapper mumble_getName(void) {
	struct MumbleStringWrapper w = { "Audio Sleep", 11, false };
	return w;
}
EXPORT mumble_version_t mumble_getAPIVersion(void) {
	mumble_version_t v = { 1, 2, 0 };
	return v;
}
EXPORT void mumble_registerAPIFunctions(void *api) { (void) api; }
EXPORT void mumble_releaseResource(const void *p) { (void) p; }
EXPORT uint32_t mumble_getFeatures(void) { return MUMBLE_FEATURE_AUDIO; }

EXPORT bool mumble_onAudioInput(short *pcm, uint32_t frames, uint16_t channels, uint32_t rate,
                                bool isSpeech) {
	(void) pcm; (void) frames; (void) channels; (void) rate; (void) isSpeech;
	enter();
	nap();
	leave();
	return false;
}

EXPORT bool mumble_onAudioOutputAboutToPlay(float *pcm, uint32_t frames, uint16_t channels,
                                            uint32_t rate) {
	(void) rate;
	enter();
	nap();
	for (size_t i = 0; i < (size_t) frames * channels; i++)
		pcm[i] += 0.25f;
	leave();
	return true;
}
