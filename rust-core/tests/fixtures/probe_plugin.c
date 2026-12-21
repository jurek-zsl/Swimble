/*
 * Modern Mumble plugin used by the loader/bundle tests (plugin_host::loader).
 * One source, several variants selected with -D:
 *
 *   API_MINOR=0|2        plugin API version reported (default 2)
 *   PLUGIN_NAME="..."    name (default "Probe Fixture")
 *   OMIT_RELEASE         drop mumble_releaseResource (not a modern plugin)
 *   PARTIAL_POSITIONAL   export only init/fetch positional (Mumble drops all three)
 *   WITH_SWIMBLE         export swimble_plugin_abi_version + swimble_plugin_attach
 *   ONLY_ABI_VERSION     export only swimble_plugin_abi_version
 *   CTOR_MARKER="path"   create this file from the static constructor, so a
 *                        test can tell whether any code of the library ran
 *
 * It never needs the host: probe must not call mumble_init, which the
 * fixture_* counters let tests verify.
 */
#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>
#include <stdio.h>
#include <string.h>
#include "MumblePlugin.h"

#ifndef API_MINOR
#define API_MINOR 2
#endif
#ifndef PLUGIN_NAME
#define PLUGIN_NAME "Probe Fixture"
#endif

#define EXPORT __attribute__((visibility("default")))

static int g_init_calls;
static int g_ctor_calls;
static int g_released;
static char g_author[] = "Fixture Author";

__attribute__((constructor)) static void fixture_ctor(void) {
	g_ctor_calls++;
#ifdef CTOR_MARKER
	FILE *f = fopen(CTOR_MARKER, "w");
	if (f) fclose(f);
#endif
}

EXPORT int fixture_init_calls(void) { return g_init_calls; }
EXPORT int fixture_ctor_calls(void) { return g_ctor_calls; }
EXPORT int fixture_released(void) { return g_released; }

EXPORT mumble_error_t mumble_init(mumble_plugin_id_t id) {
	(void) id;
	g_init_calls++;
	return MUMBLE_STATUS_OK;
}
EXPORT void mumble_shutdown(void) {}
EXPORT struct MumbleStringWrapper mumble_getName(void) {
	struct MumbleStringWrapper w = { PLUGIN_NAME, sizeof(PLUGIN_NAME) - 1, false };
	return w;
}
EXPORT mumble_version_t mumble_getAPIVersion(void) {
	mumble_version_t v = { 1, API_MINOR, 0 };
	return v;
}
EXPORT void mumble_registerAPIFunctions(void *api) { (void) api; }
#ifndef OMIT_RELEASE
EXPORT void mumble_releaseResource(const void *p) {
	if (p == g_author) g_released++;
}
#endif
EXPORT mumble_version_t mumble_getVersion(void) {
	mumble_version_t v = { 2, 3, 4 };
	return v;
}
EXPORT struct MumbleStringWrapper mumble_getAuthor(void) {
	/* needsReleasing: probe must hand it back through releaseResource. */
	struct MumbleStringWrapper w = { g_author, sizeof(g_author) - 1, true };
	return w;
}
EXPORT struct MumbleStringWrapper mumble_getDescription(void) {
	struct MumbleStringWrapper w = { "A fixture.", 10, false };
	return w;
}
EXPORT uint32_t mumble_getFeatures(void) { return MUMBLE_FEATURE_POSITIONAL | MUMBLE_FEATURE_AUDIO; }
EXPORT bool mumble_hasUpdate(void) { return false; }

EXPORT uint8_t mumble_initPositionalData(const char *const *names, const uint64_t *pids, size_t n) {
	(void) names; (void) pids; (void) n;
	return MUMBLE_PDEC_OK;
}
EXPORT bool mumble_fetchPositionalData(float *a, float *af, float *at, float *c, float *cf, float *ct,
									   const char **ctx, const char **id) {
	(void) a; (void) af; (void) at; (void) c; (void) cf; (void) ct;
	*ctx = "";
	*id = "";
	return true;
}
#ifndef PARTIAL_POSITIONAL
EXPORT void mumble_shutdownPositionalData(void) {}
#endif

#if defined(WITH_SWIMBLE) || defined(ONLY_ABI_VERSION)
EXPORT uint32_t swimble_plugin_abi_version(void) { return 1; }
#endif
#ifdef WITH_SWIMBLE
/* Signature-compatible with swimble_plugin_attach; refuses (status != OK). */
EXPORT int32_t swimble_plugin_attach(const void *host, void *out) {
	(void) host; (void) out;
	return -1;
}
#endif
