/*
 * Audio-hook fixture: inverts (negates) every buffer it sees in
 * mumble_onAudioInput / mumble_onAudioSourceFetched /
 * mumble_onAudioOutputAboutToPlay and reports it modified the audio.
 * Declares MUMBLE_FEATURE_AUDIO. Counters (fixture_*) let tests check how
 * often each hook ran and with which arguments.
 */
#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>
#include "MumblePlugin.h"

#define EXPORT __attribute__((visibility("default")))

static int g_input, g_source, g_output;
static uint32_t g_last_frames, g_last_rate, g_last_user;
static uint16_t g_last_channels;
static int g_last_speech;

EXPORT int fixture_input_calls(void) { return g_input; }
EXPORT int fixture_source_calls(void) { return g_source; }
EXPORT int fixture_output_calls(void) { return g_output; }
EXPORT uint32_t fixture_last_frames(void) { return g_last_frames; }
EXPORT uint32_t fixture_last_rate(void) { return g_last_rate; }
EXPORT uint32_t fixture_last_channels(void) { return g_last_channels; }
EXPORT uint32_t fixture_last_user(void) { return g_last_user; }
EXPORT int fixture_last_speech(void) { return g_last_speech; }

EXPORT mumble_error_t mumble_init(mumble_plugin_id_t id) { (void) id; return MUMBLE_STATUS_OK; }
EXPORT void mumble_shutdown(void) {}
EXPORT struct MumbleStringWrapper mumble_getName(void) {
	struct MumbleStringWrapper w = { "Audio Invert", 12, false };
	return w;
}
EXPORT mumble_version_t mumble_getAPIVersion(void) {
	mumble_version_t v = { 1, 2, 0 };
	return v;
}
EXPORT void mumble_registerAPIFunctions(void *api) { (void) api; }
EXPORT void mumble_releaseResource(const void *p) { (void) p; }
EXPORT uint32_t mumble_getFeatures(void) { return MUMBLE_FEATURE_AUDIO; }

static void note(uint32_t frames, uint16_t channels, uint32_t rate) {
	g_last_frames = frames;
	g_last_channels = channels;
	g_last_rate = rate;
}

EXPORT bool mumble_onAudioInput(short *pcm, uint32_t frames, uint16_t channels, uint32_t rate,
                                bool isSpeech) {
	g_input++;
	note(frames, channels, rate);
	g_last_speech = isSpeech;
	for (size_t i = 0; i < (size_t) frames * channels; i++)
		pcm[i] = (short) (pcm[i] == -32768 ? 32767 : -pcm[i]);
	return true;
}

EXPORT bool mumble_onAudioSourceFetched(float *pcm, uint32_t frames, uint16_t channels,
                                        uint32_t rate, bool isSpeech, mumble_userid_t user) {
	g_source++;
	note(frames, channels, rate);
	g_last_speech = isSpeech;
	g_last_user = user;
	for (size_t i = 0; i < (size_t) frames * channels; i++)
		pcm[i] = -pcm[i];
	return true;
}

EXPORT bool mumble_onAudioOutputAboutToPlay(float *pcm, uint32_t frames, uint16_t channels,
                                            uint32_t rate) {
	g_output++;
	note(frames, channels, rate);
	for (size_t i = 0; i < (size_t) frames * channels; i++)
		pcm[i] = -pcm[i];
	return true;
}
