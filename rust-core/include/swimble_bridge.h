/*
 * swimble_bridge.h — internal media bridge between Swimble's Swift app and
 * the Rust plugin host (mumble_core). NOT part of the plugin SDK: plugins use
 * swimble_plugin.h only.
 *
 * SPDX-License-Identifier: MIT
 *
 * Direction Swift -> Rust (functions exported by mumble_core):
 *   - swimble_bridge_install: install (or with NULL remove) the video table
 *     the host uses to hand frames of plugin video surfaces to Swift.
 *   - swimble_capture_deliver_video / _audio: frames of a plugin capture stream
 *     (started through PluginUiDelegate.capture_request) for the plugin's
 *     SwimbleCaptureSinkV1. Call them on Swift's capture threads; they never
 *     block and never call into Swift.
 *   - swimble_capture_end: the stream is over; the sink's on_ended(status) is
 *     the final callback. Call exactly once per stream.
 *
 * Direction Rust -> Swift (SwimbleVideoBridgeV1, implemented by Swift):
 *   - present_pixel_buffer: latest frame of a surface (CVPixelBufferRef as
 *     void *). Borrowed for the call: CFRetain to keep it. Must be wait-free;
 *     an older undisplayed frame is simply replaced.
 *   - present_i420: an I420 frame; Swift copies the planes into a pooled
 *     IOSurface-backed NV12 CVPixelBuffer BEFORE returning (the planes are
 *     borrowed), then presents it like present_pixel_buffer.
 *   Both may be called from any thread (plugin threads), concurrently for
 *   different surfaces, and never re-entrantly into the host.
 *
 * All functions return swimble_status_t (see swimble_plugin.h): SWIMBLE_OK,
 * SWIMBLE_INVALID_ARG, SWIMBLE_NOT_FOUND (unknown stream), SWIMBLE_INTERNAL.
 */

#ifndef SWIMBLE_BRIDGE_H
#define SWIMBLE_BRIDGE_H

#include "swimble_plugin.h"

#ifdef __cplusplus
extern "C" {
#endif

/** Video presentation table implemented by Swift. Copied by the host. */
typedef struct SwimbleVideoBridgeV1 {
	uint32_t struct_size;
	/** Passed back verbatim as the first argument of every callback. */
	void *ctx;
	void(SWIMBLE_CALL *present_pixel_buffer)(void *ctx, uint64_t surface, void *cvpixelbuffer, int64_t pts_us,
											 uint32_t flags);
	void(SWIMBLE_CALL *present_i420)(void *ctx, uint64_t surface, const uint8_t *y, const uint8_t *u,
									 const uint8_t *v, int32_t stride_y, int32_t stride_u, int32_t stride_v,
									 uint32_t width, uint32_t height, uint32_t rotation, int64_t pts_us);
} SwimbleVideoBridgeV1;

/** Install the video table (copied); NULL removes it. */
swimble_status_t swimble_bridge_install(const SwimbleVideoBridgeV1 *table);

/** Deliver a video frame of a capture stream (CVPixelBufferRef, borrowed). */
swimble_status_t swimble_capture_deliver_video(uint64_t stream, void *cvpixelbuffer, int64_t pts_us,
											   uint32_t flags);

/** Deliver interleaved float PCM of a capture stream (borrowed). */
swimble_status_t swimble_capture_deliver_audio(uint64_t stream, const float *pcm, size_t frames,
											   uint32_t channels, uint32_t sample_rate, int64_t pts_us);

/** End a capture stream; `status` is SWIMBLE_OK on a normal stop. */
swimble_status_t swimble_capture_end(uint64_t stream, swimble_status_t status);

/**
 * Copy an I420 frame into NV12 planes (Y, then interleaved Cb/Cr) of the
 * same size, e.g. a locked CVPixelBuffer. Optimized Rust, so the per-pixel
 * chroma interleave never runs as (possibly unoptimized) Swift.
 */
swimble_status_t swimble_video_i420_to_nv12(const uint8_t *y, const uint8_t *u, const uint8_t *v, int32_t stride_y,
											int32_t stride_u, int32_t stride_v, uint32_t width, uint32_t height,
											uint8_t *dst_y, size_t dst_stride_y, uint8_t *dst_uv,
											size_t dst_stride_uv);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* SWIMBLE_BRIDGE_H */
