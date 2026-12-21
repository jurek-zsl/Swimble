// Swimble extension fixture for tests/media_services.rs (workstream G).
//
// A plain Mumble 1.2 plugin that also attaches as a Swimble extension and
// uses swimble.video (I420 frames), swimble.audio (a transmitted tone) and
// swimble.capture (a sink that logs every callback). The test calls the
// exported media_* functions from its own thread (not plugin-main) and reads
// a text log; events arriving on plugin-main are logged as
// "ev kind conn id value json".

#include <math.h>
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
static const SwimbleVideoV1 *video;
static const SwimbleAudioV1 *audio;
static const SwimbleCaptureV1 *capture;
static int detached;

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

SWIMBLE_PLUGIN_EXPORT const char *media_log(void) {
	return log_buf;
}

SWIMBLE_PLUGIN_EXPORT void media_clear(void) {
	pthread_mutex_lock(&log_lock);
	log_len = 0;
	log_buf[0] = 0;
	pthread_mutex_unlock(&log_lock);
}

SWIMBLE_PLUGIN_EXPORT int media_detached(void) {
	return detached;
}

// --------------------------------------------------------------- Mumble side

mumble_error_t mumble_init(mumble_plugin_id_t id) {
	(void) id;
	L("init attached=%d", H != NULL);
	return MUMBLE_STATUS_OK;
}

void mumble_shutdown(void) {
	L("shutdown");
}

struct MumbleStringWrapper mumble_getName(void) {
	static const char name[] = "Media Fixture";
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
	L("ev %u %d %llu %lld %s", ev->kind, ev->connection, (unsigned long long) ev->id, (long long) ev->value,
	  ev->json.ptr);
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
	out->requested_caps = SWIMBLE_CAP_VIDEO | SWIMBLE_CAP_AUDIO_SOURCE | SWIMBLE_CAP_AUDIO_TRANSMIT
						  | SWIMBLE_CAP_CAPTURE_CAMERA | SWIMBLE_CAP_CAPTURE_SCREEN;
	out->user_data = NULL;
	out->on_host_event = on_event;
	out->on_detach = on_detach;
	return SWIMBLE_OK;
}

static const void *svc(const char *name) {
	const void *vt = NULL;
	uint32_t ver = 0;
	swimble_status_t s = H->get_service(H, name, 1, &vt, &ver);
	L("svc %s %d %u", name, s, ver);
	return s == SWIMBLE_OK ? vt : NULL;
}

SWIMBLE_PLUGIN_EXPORT void media_services(void) {
	video = (const SwimbleVideoV1 *) svc(SWIMBLE_SERVICE_VIDEO);
	audio = (const SwimbleAudioV1 *) svc(SWIMBLE_SERVICE_AUDIO);
	capture = (const SwimbleCaptureV1 *) svc(SWIMBLE_SERVICE_CAPTURE);
}

// ------------------------------------------------------------------- video

#define W 64
#define HGT 48
#define PAD 16
static uint8_t plane_y[(W + PAD) * HGT];
static uint8_t plane_u[(W / 2 + PAD) * (HGT / 2)];
static uint8_t plane_v[(W / 2 + PAD) * (HGT / 2)];
static uint64_t surface;

// Create a surface on `conn` and push `frames` I420 frames whose pixels
// encode (frame, row, column); padding bytes are 0xEE.
SWIMBLE_PLUGIN_EXPORT void media_video(int32_t conn, int frames) {
	if (!video || !SWIMBLE_HAS(video, end_surface))
		return;
	swimble_status_t s = video->create_surface(H, conn, SWIMBLE_STR("{\"label\":\"Fixture cam\",\"kind\":\"camera\"}"),
											   &surface);
	L("video.create %d %llu", s, (unsigned long long) surface);
	s = video->create_surface(H, conn, SWIMBLE_STR("{\"kind\":\"hologram\"}"), &surface);
	L("video.create.bad %d", s);
	for (int f = 0; f < frames; f++) {
		memset(plane_y, 0xEE, sizeof(plane_y));
		memset(plane_u, 0xEE, sizeof(plane_u));
		memset(plane_v, 0xEE, sizeof(plane_v));
		for (int r = 0; r < HGT; r++)
			for (int c = 0; c < W; c++)
				plane_y[r * (W + PAD) + c] = (uint8_t) (f + r + c);
		for (int r = 0; r < HGT / 2; r++)
			for (int c = 0; c < W / 2; c++) {
				plane_u[r * (W / 2 + PAD) + c] = (uint8_t) (100 + f + r);
				plane_v[r * (W / 2 + PAD) + c] = (uint8_t) (200 + f + c);
			}
		s = video->push_i420(H, surface, plane_y, plane_u, plane_v, W + PAD, W / 2 + PAD, W / 2 + PAD, W, HGT, 90,
							 1000 * f);
		L("video.push %d %d", f, s);
	}
	s = video->push_i420(H, surface, plane_y, plane_u, plane_v, W + PAD, W / 2 + PAD, W / 2 + PAD, W, HGT, 45, 0);
	L("video.push.rotation %d", s);
}

SWIMBLE_PLUGIN_EXPORT uint64_t media_surface(void) {
	return surface;
}

SWIMBLE_PLUGIN_EXPORT void media_video_end(void) {
	L("video.end %d", video->end_surface(H, surface));
	L("video.end.again %d", video->end_surface(H, surface));
}

// ------------------------------------------------------------------- audio

static uint64_t source;

// A transmitted source on `conn` with a 1 kHz tone (amplitude 0.5) of
// `ms` milliseconds at 48 kHz mono, pushed in 10 ms blocks.
SWIMBLE_PLUGIN_EXPORT void media_tone(int32_t conn, int ms) {
	if (!audio)
		return;
	swimble_status_t s =
		audio->create_source(H, conn, SWIMBLE_STR("{\"label\":\"Tone\",\"transmit\":true,\"gain\":1.0}"), &source);
	L("audio.create %d %llu", s, (unsigned long long) source);
	float block[480];
	int n = 0;
	for (int b = 0; b < ms / 10; b++) {
		for (int i = 0; i < 480; i++, n++)
			block[i] = 0.5f * (float) sin(2.0 * 3.14159265358979 * 1000.0 * n / 48000.0);
		s = audio->push(H, source, block, 480, 1, 48000);
		if (s != SWIMBLE_OK)
			L("audio.push %d %d", b, s);
	}
	L("audio.pushed %d", ms / 10);
	s = audio->push(H, source, NULL, 10, 1, 48000);
	L("audio.push.null %d", s);
}

SWIMBLE_PLUGIN_EXPORT void media_tone_end(void) {
	L("audio.destroy %d", audio->destroy_source(H, source));
}

// ----------------------------------------------------------------- capture

static void SWIMBLE_CALL sink_video(void *ud, void *pb, int64_t pts, uint32_t flags) {
	L("sink.video %s %llu %lld %u", (const char *) ud, (unsigned long long) (uintptr_t) pb, (long long) pts, flags);
}

static void SWIMBLE_CALL sink_audio(void *ud, const float *pcm, size_t frames, uint32_t ch, uint32_t rate,
									int64_t pts) {
	L("sink.audio %s %zu %u %u %lld %.2f", (const char *) ud, frames, ch, rate, (long long) pts, pcm[0]);
}

static void SWIMBLE_CALL sink_ended(void *ud, swimble_status_t status) {
	L("sink.ended %s %d", (const char *) ud, status);
}

static uint64_t stream;
static char sink_name[] = "cam";

SWIMBLE_PLUGIN_EXPORT void media_capture(void) {
	if (!capture)
		return;
	SwimbleCaptureSinkV1 sink = { sizeof(SwimbleCaptureSinkV1), sink_name, sink_video, sink_audio, sink_ended };
	swimble_status_t s = capture->start(H, SWIMBLE_STR("{\"kind\":\"camera\",\"fps\":30}"), &sink, &stream);
	L("capture.start %d %llu", s, (unsigned long long) stream);
	uint64_t denied = 0;
	s = capture->start(H, SWIMBLE_STR("{\"kind\":\"system_audio\"}"), &sink, &denied);
	L("capture.start.audio %d", s);
	s = capture->declare_capture_active(H, SWIMBLE_STR("{\"id\":\"own\",\"kind\":\"screen\",\"label\":\"Mine\"}"), true);
	L("capture.declare %d", s);
	SwimbleBuf b = { 0 };
	s = capture->list_devices(H, &b);
	L("capture.devices %d %.*s", s, (int) b.len, (const char *) b.ptr);
	H->release(H, &b);
}

SWIMBLE_PLUGIN_EXPORT uint64_t media_stream(void) {
	return stream;
}

SWIMBLE_PLUGIN_EXPORT void media_capture_stop(void) {
	L("capture.stop %d", capture->stop(H, stream));
}
