/*
 * swimble_plugin.h — Swimble Extension ABI, version 1.
 *
 * SPDX-License-Identifier: MIT
 *
 * Copyright (c) 2026 The Swimble Authors
 *
 * Permission is hereby granted, free of charge, to any person obtaining a copy
 * of this software and associated documentation files (the "Software"), to deal
 * in the Software without restriction, including without limitation the rights
 * to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
 * copies of the Software, and to permit persons to whom the Software is
 * furnished to do so, subject to the following conditions:
 *
 * The above copyright notice and this permission notice shall be included in
 * all copies or substantial portions of the Software.
 *
 * THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
 * IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
 * FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
 * AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
 * LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
 * OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
 * SOFTWARE.
 *
 * ===========================================================================
 * OVERVIEW
 * ===========================================================================
 *
 * A Swimble extension plugin is an ordinary Mumble plugin (API 1.0 or 1.2)
 * that additionally exports the two optional symbols declared at the bottom of
 * this header. Stock Mumble never looks these symbols up, so the same binary
 * keeps working there unchanged.
 *
 * Enable sequence in Swimble (steps 1-3 and 5 are identical to Mumble 1.5):
 *
 *   1. mumble_setMumbleInfo({1,5,0}, {1,2,0}, {1,0,0})
 *   2. mumble_getAPIVersion()
 *   3. mumble_registerAPIFunctions(&api)
 *   4. swimble_plugin_abi_version() and swimble_plugin_attach(host, &plugin)
 *      -- only if both symbols exist, the ABI major matches, the user trusts
 *         the plugin and has not switched its extension off
 *   5. mumble_init(id)
 *
 * A plugin therefore knows that it runs inside Swimble exactly when attach was
 * called before mumble_init. If attach is not called, or fails, the plugin must
 * continue as a plain Mumble plugin.
 *
 * ===========================================================================
 * VERSIONING
 * ===========================================================================
 *
 * - SWIMBLE_EXT_ABI_MAJOR must match between host and plugin. A major bump is a
 *   breaking change and the host will not call attach for a mismatching major.
 * - Minor versions only ever APPEND fields to the end of structs and vtables.
 *   Every table, event and sink struct begins with `uint32_t struct_size`; use
 *   SWIMBLE_HAS() before touching a field that was added after the minor you
 *   were compiled against. SwimbleStr and SwimbleBuf are frozen by-value types
 *   without struct_size: they never change (a new type is added instead).
 * - Each service is looked up by name and versioned on its own. A service the
 *   host does not offer (or that is older than `min_version`) only loses that
 *   feature; get_service returns SWIMBLE_NOT_FOUND.
 * - SWIMBLE_CAP_*, SWIMBLE_EV_* and SWIMBLE_STATUS values are frozen for v1.
 *   New ones may be added, existing values never change meaning.
 *
 * ===========================================================================
 * THREADING
 * ===========================================================================
 *
 * - SwimblePluginV1.on_host_event and on_detach are always called on the
 *   host's single "swimble-plugin-main" thread. That is the same thread on
 *   which Swimble calls the Mumble callbacks (onServerConnected, ...).
 *   Do not block in these callbacks; long work belongs on your own threads.
 * - Every host and service function may be called from ANY thread, including
 *   re-entrantly from inside on_host_event. Host functions never block on
 *   network or UI; operations with a result that is not immediately known
 *   return a request id and report completion through an event.
 * - Capture sinks (SwimbleCaptureSinkV1) are called on host capture threads,
 *   NOT on plugin-main. See the capture service.
 *
 * ===========================================================================
 * OWNERSHIP AND LIFETIME
 * ===========================================================================
 *
 * - `const SwimbleHostV1 *host` passed to attach is valid for the life of the
 *   process. After detach every function still exists but returns
 *   SWIMBLE_DETACHED (functions returning void become no-ops). Exception:
 *   host->release keeps working after detach, so buffers can still be freed.
 *   Never copy the struct; always pass the original pointer.
 * - The first parameter of every host and service function, `const void *host`,
 *   is that same pointer (it converts implicitly in C and C++).
 * - Service vtables returned by get_service are static and valid for the life
 *   of the process.
 * - SwimbleStr arguments are BORROWED for the duration of the call only. They
 *   are UTF-8, not necessarily NUL-terminated; `ptr` may be NULL iff len == 0.
 * - SwimbleBuf outputs are allocated by the host. On SWIMBLE_OK the plugin owns
 *   the buffer and must hand it back with host->release(host, &buf) exactly
 *   once (release on a zeroed buffer is a no-op). On any other status the host
 *   zeroes the buffer (when the out pointer is non-NULL); never release it.
 * - Pointers inside a SwimbleEvent are valid only until on_host_event returns.
 * - Opaque Apple types (CVPixelBufferRef) cross as `void *` so this header
 *   compiles on every platform. The host never takes ownership of a buffer you
 *   pass in; it retains what it needs itself.
 * - JSON parameters are UTF-8 JSON documents. Unknown fields are ignored;
 *   malformed JSON yields SWIMBLE_INVALID_ARG.
 *
 * ===========================================================================
 * SECURITY MODEL
 * ===========================================================================
 *
 * Plugins run in-process and are not sandboxed. Capability grants are a user
 * experience feature for well-behaved plugins, not a security boundary. A
 * service function whose capability is not granted returns SWIMBLE_DENIED.
 */

#ifndef SWIMBLE_PLUGIN_H
#define SWIMBLE_PLUGIN_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
#	include <type_traits>
extern "C" {
#endif

/* ------------------------------------------------------------------------- */
/* Mumble typedefs (compatible with MumblePlugin.h, API 1.2)                 */
/* ------------------------------------------------------------------------- */

/* MumblePlugin.h guards its typedefs with EXTERNAL_MUMBLE_PLUGIN_TYPEDEFS_.
 * Identical typedef redeclarations are legal in C11 and C++, so this header can
 * be included before or after MumblePlugin.h. */
#if !defined(EXTERNAL_MUMBLE_PLUGIN_TYPEDEFS_) && !defined(SWIMBLE_MUMBLE_TYPEDEFS_)
#	define SWIMBLE_MUMBLE_TYPEDEFS_
typedef uint32_t mumble_plugin_id_t;
typedef int32_t mumble_connection_t;
typedef uint32_t mumble_userid_t;
typedef int32_t mumble_channelid_t;
#endif

/* ------------------------------------------------------------------------- */
/* Export and calling convention                                             */
/* ------------------------------------------------------------------------- */

#if defined(_MSC_VER)
#	define SWIMBLE_PLUGIN_EXPORT __declspec(dllexport)
#	define SWIMBLE_CALL __cdecl
#elif defined(__GNUC__) || defined(__clang__)
#	define SWIMBLE_PLUGIN_EXPORT __attribute__((visibility("default")))
#	define SWIMBLE_CALL
#else
#	define SWIMBLE_PLUGIN_EXPORT
#	define SWIMBLE_CALL
#endif

/* ------------------------------------------------------------------------- */
/* ABI version                                                               */
/* ------------------------------------------------------------------------- */

#define SWIMBLE_EXT_ABI_MAJOR 1
#define SWIMBLE_EXT_ABI_MINOR 0
/** Packed ABI version: major in the high 16 bits, minor in the low 16 bits. */
#define SWIMBLE_EXT_ABI_VERSION ((uint32_t) ((SWIMBLE_EXT_ABI_MAJOR << 16) | SWIMBLE_EXT_ABI_MINOR))
#define SWIMBLE_ABI_MAJOR_OF(v) ((uint32_t) (v) >> 16)
#define SWIMBLE_ABI_MINOR_OF(v) ((uint32_t) (v) &0xFFFFu)

/** Packed host version: (major << 16) | (minor << 8) | patch. */
#define SWIMBLE_VERSION_PACK(major, minor, patch) \
	((uint32_t) (((major) << 16) | ((minor) << 8) | (patch)))

/* ------------------------------------------------------------------------- */
/* Field probing                                                             */
/* ------------------------------------------------------------------------- */

#ifdef __cplusplus
#	define SWIMBLE_TYPEOF_PTR_(tbl) std::remove_cv<std::remove_reference<decltype(*(tbl))>::type>::type
#else
#	define SWIMBLE_TYPEOF_PTR_(tbl) __typeof__(*(tbl))
#endif

/**
 * True when the struct or vtable `tbl` points to is large enough to contain
 * `field`, i.e. the other side was built against a minor version that has it.
 * A NULL `tbl` yields false. Function-pointer fields that are present may still
 * be NULL if the host does not implement them.
 */
#define SWIMBLE_HAS(tbl, field)                                                              \
	((tbl) != NULL                                                                           \
	 && (size_t) (tbl)->struct_size >= offsetof(SWIMBLE_TYPEOF_PTR_(tbl), field) + sizeof((tbl)->field))

/* ------------------------------------------------------------------------- */
/* Status codes                                                              */
/* ------------------------------------------------------------------------- */

typedef int32_t swimble_status_t;

#define SWIMBLE_OK 0
/** The function, field, or option is not supported by this host. */
#define SWIMBLE_UNSUPPORTED (-1)
/** The capability for this function is not granted, or the user declined. */
#define SWIMBLE_DENIED (-2)
/** An argument is NULL, malformed, out of range, or not valid JSON. */
#define SWIMBLE_INVALID_ARG (-3)
/** The plugin has been detached (disabled); nothing will happen any more. */
#define SWIMBLE_DETACHED (-4)
/** A queue or buffer is full; retry later. Nothing was consumed. */
#define SWIMBLE_BUSY (-5)
/** The service, connection, user, channel, key, or object does not exist. */
#define SWIMBLE_NOT_FOUND (-6)
/** The host could not complete the call in time. */
#define SWIMBLE_TIMEOUT (-7)
/** The call exceeded a rate limit (prompts, plugin data, notifications). */
#define SWIMBLE_RATE_LIMITED (-8)
/** A payload exceeds a documented size limit. */
#define SWIMBLE_TOO_LARGE (-9)
/** An unexpected host error. Details are logged by the host. */
#define SWIMBLE_INTERNAL (-10)

/* ------------------------------------------------------------------------- */
/* Strings and buffers                                                       */
/* ------------------------------------------------------------------------- */

/** Borrowed UTF-8 string slice; not necessarily NUL-terminated. */
typedef struct SwimbleStr {
	const char *ptr;
	size_t len;
} SwimbleStr;

/** Build a SwimbleStr from a NUL-terminated literal. */
#ifdef __cplusplus
#	define SWIMBLE_STR(lit) (SwimbleStr{ (lit), sizeof(lit) - 1 })
#else
#	define SWIMBLE_STR(lit) ((SwimbleStr){ (lit), sizeof(lit) - 1 })
#endif

/**
 * Host-allocated output buffer. The host fills `ptr`/`len` and an opaque
 * `token`; the plugin returns it with host->release(). Text results (JSON,
 * strings) are NUL-terminated for convenience; `len` excludes the NUL.
 */
typedef struct SwimbleBuf {
	const uint8_t *ptr;
	size_t len;
	uint64_t token;
} SwimbleBuf;

/* ------------------------------------------------------------------------- */
/* Capabilities (fixed bit positions for v1)                                 */
/* ------------------------------------------------------------------------- */

#define SWIMBLE_CAP_UI ((uint64_t) 1 << 0)
#define SWIMBLE_CAP_STORAGE ((uint64_t) 1 << 1)
#define SWIMBLE_CAP_SECRETS ((uint64_t) 1 << 2)
#define SWIMBLE_CAP_NOTIFY ((uint64_t) 1 << 3)
#define SWIMBLE_CAP_PROMPTS ((uint64_t) 1 << 4)
#define SWIMBLE_CAP_NET_PLUGIN_DATA ((uint64_t) 1 << 5)
#define SWIMBLE_CAP_CHAT_READ ((uint64_t) 1 << 6)
#define SWIMBLE_CAP_CHAT_WRITE ((uint64_t) 1 << 7)
#define SWIMBLE_CAP_CHAT_FILTER ((uint64_t) 1 << 8)
#define SWIMBLE_CAP_SERVER_ACTIONS ((uint64_t) 1 << 9)
#define SWIMBLE_CAP_SHORTCUTS ((uint64_t) 1 << 10)
#define SWIMBLE_CAP_OVERLAY ((uint64_t) 1 << 11)
#define SWIMBLE_CAP_VIDEO ((uint64_t) 1 << 12)
#define SWIMBLE_CAP_CAPTURE_SCREEN ((uint64_t) 1 << 13)
#define SWIMBLE_CAP_CAPTURE_CAMERA ((uint64_t) 1 << 14)
#define SWIMBLE_CAP_CAPTURE_AUDIO ((uint64_t) 1 << 15)
#define SWIMBLE_CAP_AUDIO_SOURCE ((uint64_t) 1 << 16)
#define SWIMBLE_CAP_AUDIO_TRANSMIT ((uint64_t) 1 << 17)
#define SWIMBLE_CAP_MULTI_CONNECTION ((uint64_t) 1 << 18)
#define SWIMBLE_CAP_OPEN_URL ((uint64_t) 1 << 19)
/** All capability bits defined by v1.0. */
#define SWIMBLE_CAP_ALL_V1 (((uint64_t) 1 << 20) - 1)

/* ------------------------------------------------------------------------- */
/* Log levels                                                                */
/* ------------------------------------------------------------------------- */

#define SWIMBLE_LOG_ERROR 0
#define SWIMBLE_LOG_WARN 1
#define SWIMBLE_LOG_INFO 2
#define SWIMBLE_LOG_DEBUG 3

/* ------------------------------------------------------------------------- */
/* Events                                                                    */
/* ------------------------------------------------------------------------- */

/*
 * Event kinds. For each kind the meaning of the generic SwimbleEvent fields:
 *
 *  kind                         connection id          value        json
 *  ---------------------------- ---------- ----------- ------------ ----------------------------------------
 *  UI                           ctx conn   0           0            {"slot","node","action","value","context"}
 *  PROMPT_RESULT                -1         request     button idx   {"button","fields":{...}} or {"cancelled":true}
 *  SURFACE_VISIBILITY           conn       surface id  1 visible    {"visible","width","height","scale"}
 *  FOCUSED_CONNECTION           new conn   0           old conn     {}
 *  BINDING_CHANGED              new bound  0           old bound    {"policy":"bound"|"all"}
 *  CAPTURE_STARTED              -1         stream id   0            {"kind","label","width","height","rate"}
 *  CAPTURE_ENDED                -1         stream id   status       {"reason"}
 *  PERMISSION                   -1         request     granted caps {"granted":[...],"denied":[...]}
 *  SETTINGS_CHANGED             -1         0           0            {"keys":[...]}
 *  TEXT_MESSAGE                 conn       filter req  flags        {"actor","channels","users","trees","html"}
 *  CHAT_COMMAND                 conn       0           0            {"name","args","channel"}
 *  SHORTCUT                     -1         0           1 pressed    {"action"}
 *  TIMER                        -1         timer id    fire count   {}
 *  USER_STATE                   conn       session     0            {"changed":[...],"user":{...}}
 *  CHANNEL_STATE                conn       channel     0            {"changed":[...],"channel":{...}}
 *  TRANSMISSION                 conn       0           1 talking    {"mode","talking"}
 *  APP_STATE                    -1         0           1 foreground {"foreground"}
 *  CONNECTION_STATE             conn       0           state        {"state":"connected"|"synchronized"|"disconnected"}
 *  SERVER_ACTION_RESULT         conn       request     status       {"error"?}
 *
 * `connection` is -1 when the event is not tied to a connection.
 * For TEXT_MESSAGE `value` carries SWIMBLE_TEXTF_* flags; when
 * SWIMBLE_TEXTF_FILTER is set the plugin must call chat->resolve_filter(id, ...)
 * (the host applies SWIMBLE_FILTER_PASS if it does not answer within 50 ms).
 */
#define SWIMBLE_EV_UI 1u
#define SWIMBLE_EV_PROMPT_RESULT 2u
#define SWIMBLE_EV_SURFACE_VISIBILITY 3u
#define SWIMBLE_EV_FOCUSED_CONNECTION 4u
#define SWIMBLE_EV_BINDING_CHANGED 5u
#define SWIMBLE_EV_CAPTURE_STARTED 6u
#define SWIMBLE_EV_CAPTURE_ENDED 7u
#define SWIMBLE_EV_PERMISSION 8u
#define SWIMBLE_EV_SETTINGS_CHANGED 9u
#define SWIMBLE_EV_TEXT_MESSAGE 10u
#define SWIMBLE_EV_CHAT_COMMAND 11u
#define SWIMBLE_EV_SHORTCUT 12u
#define SWIMBLE_EV_TIMER 13u
#define SWIMBLE_EV_USER_STATE 14u
#define SWIMBLE_EV_CHANNEL_STATE 15u
#define SWIMBLE_EV_TRANSMISSION 16u
#define SWIMBLE_EV_APP_STATE 17u
#define SWIMBLE_EV_CONNECTION_STATE 18u
#define SWIMBLE_EV_SERVER_ACTION_RESULT 19u

/* CONNECTION_STATE values. */
#define SWIMBLE_CONN_CONNECTED 1
#define SWIMBLE_CONN_SYNCHRONIZED 2
#define SWIMBLE_CONN_DISCONNECTED 3

/* TEXT_MESSAGE flags (SwimbleEvent.value). */
#define SWIMBLE_TEXTF_INCOMING 0x1
#define SWIMBLE_TEXTF_OUTGOING 0x2
#define SWIMBLE_TEXTF_FILTER 0x4

/** An event delivered to SwimblePluginV1.on_host_event. See the table above. */
typedef struct SwimbleEvent {
	uint32_t struct_size;
	uint32_t kind;
	mumble_connection_t connection;
	uint32_t reserved;
	uint64_t id;
	int64_t value;
	/**
	 * Event payload as a JSON object; never NULL ("{}" when empty). The text is
	 * NUL-terminated for convenience; `len` excludes the NUL.
	 */
	SwimbleStr json;
	/** Optional binary payload; NULL/0 when unused. */
	const void *data;
	size_t data_len;
} SwimbleEvent;

/* ------------------------------------------------------------------------- */
/* Host and plugin tables                                                    */
/* ------------------------------------------------------------------------- */

/** The table the host passes to swimble_plugin_attach. */
typedef struct SwimbleHostV1 {
	uint32_t struct_size;
	/** SWIMBLE_EXT_ABI_VERSION implemented by the host. */
	uint32_t abi;
	/** Swimble version, SWIMBLE_VERSION_PACK(major, minor, patch). */
	uint32_t host_version;
	/** The Mumble plugin id this plugin will receive in mumble_init. */
	mumble_plugin_id_t plugin_id;
	/** Capabilities granted at attach time (snapshot; see permissions service). */
	uint64_t granted_caps;

	/**
	 * Look up a service by name (SWIMBLE_SERVICE_*). On SWIMBLE_OK `*out_vtable`
	 * points to the service's static vtable and `*out_version` is the service
	 * version (>= min_version). Returns SWIMBLE_NOT_FOUND if the service is
	 * missing or older than min_version. `name` is NUL-terminated.
	 */
	swimble_status_t(SWIMBLE_CALL *get_service)(const void *host, const char *name, uint32_t min_version,
												 const void **out_vtable, uint32_t *out_version);
	/** Return a host-allocated buffer. Zeroes `*buf`. NULL or zeroed is a no-op. */
	void(SWIMBLE_CALL *release)(const void *host, SwimbleBuf *buf);
	/** Write a line to Swimble's plugin log (not to chat). */
	void(SWIMBLE_CALL *log)(const void *host, int32_t level, SwimbleStr message);
} SwimbleHostV1;

/**
 * The table the plugin fills in swimble_plugin_attach. The host zeroes it and
 * sets `struct_size` to the size it can accept; the plugin must not write past
 * that size and must set `struct_size` to min(sizeof(SwimblePluginV1) it was
 * compiled with, the value it found).
 */
typedef struct SwimblePluginV1 {
	uint32_t struct_size;
	/** SWIMBLE_EXT_ABI_VERSION the plugin was compiled against. */
	uint32_t abi;
	/** SWIMBLE_CAP_* bits the plugin would like the user to grant. */
	uint64_t requested_caps;
	/** Passed back verbatim to the callbacks below. */
	void *user_data;
	/** Receives every SwimbleEvent, on plugin-main. May be NULL. */
	void(SWIMBLE_CALL *on_host_event)(void *user_data, const SwimbleEvent *event);
	/**
	 * Called once on plugin-main, after mumble_shutdown, when the plugin is
	 * disabled. The host is already detached when this is called: every host
	 * call except host->release returns SWIMBLE_DETACHED (void calls are
	 * no-ops) and no more events or sink callbacks arrive. Do cleanup that
	 * needs the host in mumble_shutdown; use this only to free your own state.
	 * May be NULL.
	 */
	void(SWIMBLE_CALL *on_detach)(void *user_data);
} SwimblePluginV1;

/* ------------------------------------------------------------------------- */
/* Service names and versions                                                */
/* ------------------------------------------------------------------------- */

#define SWIMBLE_SERVICE_CORE "swimble.core"
#define SWIMBLE_SERVICE_CONNECTIONS "swimble.connections"
#define SWIMBLE_SERVICE_NET "swimble.net"
#define SWIMBLE_SERVICE_UI "swimble.ui"
#define SWIMBLE_SERVICE_SETTINGS "swimble.settings"
#define SWIMBLE_SERVICE_PROMPTS "swimble.prompts"
#define SWIMBLE_SERVICE_NOTIFY "swimble.notify"
#define SWIMBLE_SERVICE_STORAGE "swimble.storage"
#define SWIMBLE_SERVICE_PERMISSIONS "swimble.permissions"
#define SWIMBLE_SERVICE_CHAT "swimble.chat"
#define SWIMBLE_SERVICE_SERVER_ACTIONS "swimble.server_actions"
#define SWIMBLE_SERVICE_SHORTCUTS "swimble.shortcuts"
#define SWIMBLE_SERVICE_TIMERS "swimble.timers"
#define SWIMBLE_SERVICE_OVERLAY "swimble.overlay"
#define SWIMBLE_SERVICE_VIDEO "swimble.video"
#define SWIMBLE_SERVICE_CAPTURE "swimble.capture"
#define SWIMBLE_SERVICE_AUDIO "swimble.audio"

/* Current version of every service vtable defined in this header. */
#define SWIMBLE_SERVICE_CORE_VERSION 1u
#define SWIMBLE_SERVICE_CONNECTIONS_VERSION 1u
#define SWIMBLE_SERVICE_NET_VERSION 1u
#define SWIMBLE_SERVICE_UI_VERSION 2u
#define SWIMBLE_SERVICE_SETTINGS_VERSION 1u
#define SWIMBLE_SERVICE_PROMPTS_VERSION 1u
#define SWIMBLE_SERVICE_NOTIFY_VERSION 1u
#define SWIMBLE_SERVICE_STORAGE_VERSION 1u
#define SWIMBLE_SERVICE_PERMISSIONS_VERSION 1u
#define SWIMBLE_SERVICE_CHAT_VERSION 1u
#define SWIMBLE_SERVICE_SERVER_ACTIONS_VERSION 1u
#define SWIMBLE_SERVICE_SHORTCUTS_VERSION 1u
#define SWIMBLE_SERVICE_TIMERS_VERSION 1u
#define SWIMBLE_SERVICE_OVERLAY_VERSION 1u
#define SWIMBLE_SERVICE_VIDEO_VERSION 1u
#define SWIMBLE_SERVICE_CAPTURE_VERSION 1u
#define SWIMBLE_SERVICE_AUDIO_VERSION 1u

/* ------------------------------------------------------------------------- */
/* swimble.core                                                              */
/* ------------------------------------------------------------------------- */

/** Process-level information. No capability required except where noted. */
typedef struct SwimbleCoreV1 {
	uint32_t struct_size;
	/**
	 * JSON object: {"app_version":"1.4.0","abi":"1.0","bundle_dir":"/abs/path",
	 * "data_dir":"/abs/path","plugin_key":"...","plugin_id":N,"platform":"macos"}.
	 * `bundle_dir` is the directory the plugin library was loaded from (inside
	 * an installed .mumble_plugin it holds the extracted <swimble> components);
	 * `data_dir` is a per-plugin writable directory that the host creates.
	 */
	swimble_status_t(SWIMBLE_CALL *get_info)(const void *host, SwimbleBuf *out_json);
	/** Open an http(s) or mailto URL in the user's browser. Needs CAP_OPEN_URL. */
	swimble_status_t(SWIMBLE_CALL *open_url)(const void *host, SwimbleStr url);
} SwimbleCoreV1;

/* ------------------------------------------------------------------------- */
/* swimble.connections                                                       */
/* ------------------------------------------------------------------------- */

/**
 * Connections are identified by the same mumble_connection_t ids the Mumble
 * API uses. They start at 0 and are never reused. With the default binding
 * policy a plugin sees only its bound connection; plugins granted
 * CAP_MULTI_CONNECTION see all of them.
 */
typedef struct SwimbleConnectionsV1 {
	uint32_t struct_size;
	/** The connection the plugin is bound to; SWIMBLE_NOT_FOUND if unbound. */
	swimble_status_t(SWIMBLE_CALL *get_bound)(const void *host, mumble_connection_t *out_conn);
	/** The connection of the focused Swimble window; SWIMBLE_NOT_FOUND if none. */
	swimble_status_t(SWIMBLE_CALL *get_focused)(const void *host, mumble_connection_t *out_conn);
	/**
	 * JSON array of the connections visible to the plugin:
	 * [{"id":0,"title":"...","host":"...","port":64738,"synchronized":true,
	 *   "focused":true,"bound":true,"local_session":12}]
	 */
	swimble_status_t(SWIMBLE_CALL *list)(const void *host, SwimbleBuf *out_json);
	/** The window title of a connection (UTF-8 text). */
	swimble_status_t(SWIMBLE_CALL *title)(const void *host, mumble_connection_t conn, SwimbleBuf *out_text);
	/**
	 * Ask the user to bind this plugin to `conn` ("Use <plugin> in this
	 * window"). Completion arrives as SWIMBLE_EV_BINDING_CHANGED.
	 */
	swimble_status_t(SWIMBLE_CALL *request_bind)(const void *host, mumble_connection_t conn);
	/**
	 * Full JSON description of one user (session id), richer than the Mumble
	 * API: {"session","name","user_id","channel","hash","comment"?, "mute",
	 * "deaf","self_mute","self_deaf","suppressed","priority","recording",
	 * "talking","has_texture"}. A long comment is fetched on demand: until it
	 * arrives "comment" is missing and "comment_pending" is true (this call
	 * asks the server for it; call again after a SWIMBLE_EV_USER_STATE).
	 */
	swimble_status_t(SWIMBLE_CALL *get_user)(const void *host, mumble_connection_t conn, mumble_userid_t session,
											  SwimbleBuf *out_json);
	/**
	 * Full JSON description of one channel: {"id","parent","name","description"?,"position","temporary","links"}.
	 * A long description is fetched on demand like comments ("description_pending").
	 */
	swimble_status_t(SWIMBLE_CALL *get_channel)(const void *host, mumble_connection_t conn, mumble_channelid_t channel,
												 SwimbleBuf *out_json);
} SwimbleConnectionsV1;

/* ------------------------------------------------------------------------- */
/* swimble.net                                                               */
/* ------------------------------------------------------------------------- */

/** Maximum plugin-data payload and data-id sizes (Murmur limits). */
#define SWIMBLE_PLUGIN_DATA_MAX 1000u
#define SWIMBLE_PLUGIN_DATA_ID_MAX 100u

typedef struct SwimbleNetV1 {
	uint32_t struct_size;
	/**
	 * Send plugin data, exactly like the Mumble API sendData: payload <= 1000 B
	 * (SWIMBLE_TOO_LARGE), data id <= 100 B (SWIMBLE_INVALID_ARG), every
	 * receiver must exist (SWIMBLE_NOT_FOUND, nothing sent). Needs
	 * CAP_NET_PLUGIN_DATA. Returns SWIMBLE_RATE_LIMITED when the local estimate
	 * of the shared server budget (4 msg/s, burst 15) is exhausted.
	 */
	swimble_status_t(SWIMBLE_CALL *send_plugin_data)(const void *host, mumble_connection_t conn,
													  const mumble_userid_t *receivers, size_t receiver_count,
													  const uint8_t *data, size_t data_len, SwimbleStr data_id);
	/**
	 * Estimate of the shared plugin-data budget on `conn`: refill rate in
	 * messages/second and tokens currently available. Any out pointer may be NULL.
	 */
	swimble_status_t(SWIMBLE_CALL *rate_budget)(const void *host, mumble_connection_t conn, double *out_tokens_per_s,
												 double *out_available);
} SwimbleNetV1;

/* ------------------------------------------------------------------------- */
/* swimble.ui                                                                */
/* ------------------------------------------------------------------------- */

/*
 * Declarative UI (sui/1, see sui-1.md). Slots:
 *   "settings", "window:<id>", "hud:<conn>", "user_menu", "channel_menu",
 *   "app_menu", "inspector:<conn>", "stage:<conn>", "channel_decoration",
 *   "user_decoration", "toolbar:<conn>", "menubar", "status", "overlay".
 * Every call needs CAP_UI. Trees are capped (256 KiB JSON, depth 32,
 * 4096 nodes); larger trees return SWIMBLE_TOO_LARGE.
 * Interaction comes back as SWIMBLE_EV_UI.
 *
 * Version 2 (SWIMBLE_SERVICE_UI_VERSION 2) keeps this vtable unchanged and
 * adds, still inside "sui/1" (old hosts ignore unknown fields):
 *   - video node native player chrome: "controls", "title", "subtitle",
 *     "live", "volume", "volume_max", "muted", "stats", "menu";
 *   - badge "style": "tinted" (default) | "filled", and clickable badges and
 *     images (with an "id") in the user/channel decoration slots;
 *   - the open_window option "presentation" (see below).
 * get_service returns the version actually offered: request min_version 1
 * and use version-2 features only when *out_version >= 2.
 */
typedef struct SwimbleUiV1 {
	uint32_t struct_size;
	/** Replace the whole tree of `slot` with `json` ({"v":"sui/1","root":{...}}). */
	swimble_status_t(SWIMBLE_CALL *set_tree)(const void *host, SwimbleStr slot, SwimbleStr json);
	/** Apply a patch ({"v":"sui/1","ops":[...]}) to the current tree of `slot`. */
	swimble_status_t(SWIMBLE_CALL *patch_tree)(const void *host, SwimbleStr slot, SwimbleStr json_patch);
	/** Remove the tree of `slot`. Removing a missing slot is SWIMBLE_OK. */
	swimble_status_t(SWIMBLE_CALL *clear_tree)(const void *host, SwimbleStr slot);
	/**
	 * Open (or bring to front) the window whose tree lives in "window:<window_id>".
	 * `json_options`: {"title","width","height","resizable","floating",
	 * "presentation"}. Unknown keys are ignored; a known key with a wrong type
	 * or value is SWIMBLE_INVALID_ARG.
	 * "presentation" (version 2): "window" (default) = a separate window;
	 * "stage" = a dockable presentation the user controls: docked in the stage
	 * area of the server window the plugin is bound to (else the focused one),
	 * minimized to an in-window picture-in-picture panel, or popped out as a
	 * separate window. The host remembers the user's last mode per window id.
	 * Closing it in any mode is reported like closing the window; close_window
	 * closes it in any mode.
	 */
	swimble_status_t(SWIMBLE_CALL *open_window)(const void *host, SwimbleStr window_id, SwimbleStr json_options);
	/** Close a window opened with open_window. The tree is kept. */
	swimble_status_t(SWIMBLE_CALL *close_window)(const void *host, SwimbleStr window_id);
} SwimbleUiV1;

/* ------------------------------------------------------------------------- */
/* swimble.settings                                                          */
/* ------------------------------------------------------------------------- */

/**
 * A settings schema the host renders natively on the plugin's settings page
 * and persists per plugin. Values are JSON. Secrets live in the Keychain and
 * are NOT isolated between plugins (all plugins share Swimble's Keychain
 * access); they need CAP_SECRETS.
 */
typedef struct SwimbleSettingsV1 {
	uint32_t struct_size;
	/**
	 * {"v":1,"fields":[{"key","type":"bool|int|double|string|choice|secret",
	 *  "label","help","default","min","max","options":[...]}]}.
	 * Replaces any earlier schema. User edits arrive as SWIMBLE_EV_SETTINGS_CHANGED.
	 */
	swimble_status_t(SWIMBLE_CALL *register_schema)(const void *host, SwimbleStr json_schema);
	/** JSON value of `key` (schema default if never set); SWIMBLE_NOT_FOUND if unknown. */
	swimble_status_t(SWIMBLE_CALL *get)(const void *host, SwimbleStr key, SwimbleBuf *out_json_value);
	/** Set `key` to a JSON value. Validated against the schema if one is registered. */
	swimble_status_t(SWIMBLE_CALL *set)(const void *host, SwimbleStr key, SwimbleStr json_value);
	/** Read a secret (raw UTF-8). SWIMBLE_NOT_FOUND if absent. Needs CAP_SECRETS. */
	swimble_status_t(SWIMBLE_CALL *get_secret)(const void *host, SwimbleStr key, SwimbleBuf *out_value);
	/** Store a secret; an empty value deletes it. Needs CAP_SECRETS. */
	swimble_status_t(SWIMBLE_CALL *set_secret)(const void *host, SwimbleStr key, SwimbleStr value);
} SwimbleSettingsV1;

/* ------------------------------------------------------------------------- */
/* swimble.prompts                                                           */
/* ------------------------------------------------------------------------- */

/**
 * Native sheets titled "<Plugin> asks". Rate-limited per plugin (at most one
 * visible, a few per minute). Needs CAP_PROMPTS.
 */
typedef struct SwimblePromptsV1 {
	uint32_t struct_size;
	/**
	 * {"title","message","buttons":[{"id","label","role":"default|cancel|destructive"}],
	 *  "fields":[{"id","type":"text|secure|toggle","label","value"}],"conn":N?}.
	 * The answer arrives as SWIMBLE_EV_PROMPT_RESULT with id == *out_request.
	 */
	swimble_status_t(SWIMBLE_CALL *show)(const void *host, SwimbleStr json, uint64_t *out_request);
	/** Dismiss a pending prompt; a PROMPT_RESULT with {"cancelled":true} follows. */
	swimble_status_t(SWIMBLE_CALL *cancel)(const void *host, uint64_t request);
} SwimblePromptsV1;

/* ------------------------------------------------------------------------- */
/* swimble.notify                                                            */
/* ------------------------------------------------------------------------- */

typedef struct SwimbleNotifyV1 {
	uint32_t struct_size;
	/**
	 * Post a user notification: {"id"?,"title","body","sound":bool,"conn":N?}.
	 * Re-posting the same "id" replaces it. Needs CAP_NOTIFY. Rate-limited.
	 */
	swimble_status_t(SWIMBLE_CALL *post)(const void *host, SwimbleStr json);
	/** Remove a notification posted with an "id". */
	swimble_status_t(SWIMBLE_CALL *withdraw)(const void *host, SwimbleStr id);
} SwimbleNotifyV1;

/* ------------------------------------------------------------------------- */
/* swimble.storage                                                           */
/* ------------------------------------------------------------------------- */

/** Per-plugin persistent key-value store. Needs CAP_STORAGE. */
#define SWIMBLE_STORAGE_KEY_MAX 256u
#define SWIMBLE_STORAGE_VALUE_MAX (1024u * 1024u)

typedef struct SwimbleStorageV1 {
	uint32_t struct_size;
	/** Read the bytes stored under `key`; SWIMBLE_NOT_FOUND if absent. */
	swimble_status_t(SWIMBLE_CALL *kv_get)(const void *host, SwimbleStr key, SwimbleBuf *out_value);
	/** Store bytes under `key` (<= 1 MiB, key <= 256 B). Durable on return. */
	swimble_status_t(SWIMBLE_CALL *kv_set)(const void *host, SwimbleStr key, const uint8_t *value, size_t value_len);
	/** Delete `key`. Deleting a missing key is SWIMBLE_OK. */
	swimble_status_t(SWIMBLE_CALL *kv_delete)(const void *host, SwimbleStr key);
	/** JSON array of keys starting with `prefix` (empty prefix lists all). */
	swimble_status_t(SWIMBLE_CALL *kv_list)(const void *host, SwimbleStr prefix, SwimbleBuf *out_json);
} SwimbleStorageV1;

/* ------------------------------------------------------------------------- */
/* swimble.permissions                                                       */
/* ------------------------------------------------------------------------- */

typedef struct SwimblePermissionsV1 {
	uint32_t struct_size;
	/** Currently granted SWIMBLE_CAP_* bits. */
	swimble_status_t(SWIMBLE_CALL *query)(const void *host, uint64_t *out_granted);
	/**
	 * Ask the user for additional capabilities. `reason` is shown in the sheet.
	 * The answer arrives as SWIMBLE_EV_PERMISSION with id == *out_request.
	 */
	swimble_status_t(SWIMBLE_CALL *request)(const void *host, uint64_t caps, SwimbleStr reason, uint64_t *out_request);
} SwimblePermissionsV1;

/* ------------------------------------------------------------------------- */
/* swimble.chat                                                              */
/* ------------------------------------------------------------------------- */

/* Filter verdicts for resolve_filter. */
#define SWIMBLE_FILTER_PASS 0
#define SWIMBLE_FILTER_REPLACE 1
#define SWIMBLE_FILTER_DROP 2

/**
 * Chat integration. Reading incoming messages (SWIMBLE_EV_TEXT_MESSAGE)
 * needs CAP_CHAT_READ; sending/cards need CAP_CHAT_WRITE; filters and
 * commands need CAP_CHAT_FILTER.
 */
typedef struct SwimbleChatV1 {
	uint32_t struct_size;
	/**
	 * Send a text message. `json_target`: {"channel":id,"tree":bool} |
	 * {"users":[session,...]} | {"current":true} (the local user's channel).
	 */
	swimble_status_t(SWIMBLE_CALL *send_message)(const void *host, mumble_connection_t conn, SwimbleStr json_target,
												  SwimbleStr html);
	/**
	 * Register a composer slash command:
	 * {"name":"roll","summary":"...","usage":"/roll 2d6","completions":["1d6",...]}.
	 * Invocations arrive as SWIMBLE_EV_CHAT_COMMAND and are never sent to the server.
	 */
	swimble_status_t(SWIMBLE_CALL *register_command)(const void *host, SwimbleStr json_spec);
	/** Remove a command registered earlier. */
	swimble_status_t(SWIMBLE_CALL *unregister_command)(const void *host, SwimbleStr name);
	/** Opt in/out of filtering incoming messages (TEXT_MESSAGE with TEXTF_FILTER). */
	swimble_status_t(SWIMBLE_CALL *set_incoming_filter)(const void *host, bool enabled);
	/** Opt in/out of filtering outgoing messages before they are sent. */
	swimble_status_t(SWIMBLE_CALL *set_outgoing_filter)(const void *host, bool enabled);
	/**
	 * Answer a filter request. verdict: SWIMBLE_FILTER_PASS, _REPLACE (use
	 * `replacement_html`) or _DROP. Late answers return SWIMBLE_TIMEOUT.
	 */
	swimble_status_t(SWIMBLE_CALL *resolve_filter)(const void *host, uint64_t request, int32_t verdict,
													SwimbleStr replacement_html);
	/**
	 * Post a local-only card into the chat of `conn`:
	 * {"title"?,"tree":{sui/1 document},"reply_to"?}. Not sent to the server.
	 * Note: the call is validated and accepted, but this version of Swimble
	 * does not display cards yet, and controls inside a card send no
	 * SWIMBLE_EV_UI (there is no card UI slot).
	 */
	swimble_status_t(SWIMBLE_CALL *post_card)(const void *host, mumble_connection_t conn, SwimbleStr json);
} SwimbleChatV1;

/* ------------------------------------------------------------------------- */
/* swimble.server_actions                                                    */
/* ------------------------------------------------------------------------- */

/**
 * Server-side actions, permission-checked by Murmur as always. Needs
 * CAP_SERVER_ACTIONS. `json_action` is one of:
 *   {"action":"move","session":N,"channel":C}
 *   {"action":"mute","session":N,"muted":bool}
 *   {"action":"deafen","session":N,"deafened":bool}
 *   {"action":"kick","session":N,"reason":"..."}
 *   {"action":"ban","session":N,"reason":"..."}
 *   {"action":"priority_speaker","session":N,"enabled":bool}
 *   {"action":"join","channel":C,"password"?:"..."}
 *   {"action":"listen","channels":[C,...]} / {"action":"unlisten","channels":[...]}
 *   {"action":"set_comment","comment":"html"}
 *   {"action":"set_avatar","png_base64":"..."}   (empty clears)
 *   {"action":"set_whisper_target","target_id":1..30,"targets":[{"users":[..]}|{"channel":C,"links":b,"children":b}]}
 *   {"action":"query_users","ids":[..],"names":[..]}
 * The outcome arrives as SWIMBLE_EV_SERVER_ACTION_RESULT with id == *out_request.
 * Actions are attributed to the plugin in the UI.
 */
typedef struct SwimbleServerActionsV1 {
	uint32_t struct_size;
	swimble_status_t(SWIMBLE_CALL *perform)(const void *host, mumble_connection_t conn, SwimbleStr json_action,
											 uint64_t *out_request);
} SwimbleServerActionsV1;

/* ------------------------------------------------------------------------- */
/* swimble.shortcuts                                                         */
/* ------------------------------------------------------------------------- */

/**
 * Named actions the user binds in Swimble's Shortcuts settings. Plugins never
 * install their own key taps. Needs CAP_SHORTCUTS.
 */
typedef struct SwimbleShortcutsV1 {
	uint32_t struct_size;
	/**
	 * Replace the declared actions:
	 * [{"id":"play_airhorn","label":"Play airhorn","hold":false}].
	 * Presses arrive as SWIMBLE_EV_SHORTCUT (value 1 press, 0 release when "hold").
	 */
	swimble_status_t(SWIMBLE_CALL *declare)(const void *host, SwimbleStr json_actions);
	/** JSON object mapping action id to a human-readable binding ("⌥F5") or null. */
	swimble_status_t(SWIMBLE_CALL *get_bindings)(const void *host, SwimbleBuf *out_json);
} SwimbleShortcutsV1;

/* ------------------------------------------------------------------------- */
/* swimble.timers                                                            */
/* ------------------------------------------------------------------------- */

/** Timers fire as SWIMBLE_EV_TIMER on plugin-main. Minimum interval 10 ms. */
typedef struct SwimbleTimersV1 {
	uint32_t struct_size;
	swimble_status_t(SWIMBLE_CALL *start)(const void *host, uint32_t interval_ms, bool repeat, uint64_t *out_timer);
	/** Cancel a timer. No TIMER event for it is delivered after this returns on plugin-main. */
	swimble_status_t(SWIMBLE_CALL *cancel)(const void *host, uint64_t timer);
} SwimbleTimersV1;

/* ------------------------------------------------------------------------- */
/* swimble.overlay                                                           */
/* ------------------------------------------------------------------------- */

/**
 * Contributions to the floating speaker overlay. Needs CAP_OVERLAY.
 * `json`: {"v":"sui/1","root":{...},"placement":"top|bottom|per_user","conn":N?}.
 */
typedef struct SwimbleOverlayV1 {
	uint32_t struct_size;
	swimble_status_t(SWIMBLE_CALL *set_contribution)(const void *host, SwimbleStr json);
	swimble_status_t(SWIMBLE_CALL *clear_contribution)(const void *host);
} SwimbleOverlayV1;

/* ------------------------------------------------------------------------- */
/* swimble.video                                                             */
/* ------------------------------------------------------------------------- */

/* push_* flags. */
#define SWIMBLE_FRAME_KEY 0x1u
#define SWIMBLE_FRAME_MIRRORED 0x2u

/**
 * Video surfaces rendered by the host (AVSampleBufferDisplayLayer) and
 * referenced from sui trees as {"type":"video","surface_id":N}. Needs CAP_VIDEO.
 * Pushing is wait-free: the latest frame wins and older undisplayed frames are
 * dropped. Visibility/size changes arrive as SWIMBLE_EV_SURFACE_VISIBILITY so
 * plugins can pause decoding hidden surfaces.
 */
typedef struct SwimbleVideoV1 {
	uint32_t struct_size;
	/** {"label","user"?:session,"kind":"camera|screen|other","aspect"?:1.777}. */
	swimble_status_t(SWIMBLE_CALL *create_surface)(const void *host, mumble_connection_t conn, SwimbleStr json,
												   uint64_t *out_surface);
	/**
	 * Push a CVPixelBufferRef (NV12/BGRA, IOSurface-backed preferred). The host
	 * retains it as needed; the caller keeps its own reference. macOS only;
	 * elsewhere SWIMBLE_UNSUPPORTED.
	 */
	swimble_status_t(SWIMBLE_CALL *push_pixel_buffer)(const void *host, uint64_t surface, void *cvpixelbuffer,
													   int64_t pts_us, uint32_t flags);
	/**
	 * Push an I420 frame; planes are copied into a pooled NV12 buffer before
	 * return. rotation is 0, 90, 180 or 270 (clockwise).
	 */
	swimble_status_t(SWIMBLE_CALL *push_i420)(const void *host, uint64_t surface, const uint8_t *y, const uint8_t *u,
											  const uint8_t *v, int32_t stride_y, int32_t stride_u, int32_t stride_v,
											  uint32_t width, uint32_t height, uint32_t rotation, int64_t pts_us);
	/** Update label/user/kind of a surface (same JSON as create_surface). */
	swimble_status_t(SWIMBLE_CALL *update_surface)(const void *host, uint64_t surface, SwimbleStr json);
	/** End a surface. Its id is never reused. */
	swimble_status_t(SWIMBLE_CALL *end_surface)(const void *host, uint64_t surface);
} SwimbleVideoV1;

/* ------------------------------------------------------------------------- */
/* swimble.capture                                                           */
/* ------------------------------------------------------------------------- */

/**
 * Per-stream sink. The host copies the struct; `user_data` must stay valid
 * until on_ended has been called. Callbacks run on host capture threads (not
 * plugin-main), must be fast and must not call capture->stop for their own
 * stream synchronously. Buffers are borrowed for the duration of the callback
 * (CFRetain a pixel buffer to keep it).
 */
typedef struct SwimbleCaptureSinkV1 {
	uint32_t struct_size;
	void *user_data;
	/** Video frame (CVPixelBufferRef as void *). May be NULL for audio-only streams. */
	void(SWIMBLE_CALL *on_video_frame)(void *user_data, void *cvpixelbuffer, int64_t pts_us, uint32_t flags);
	/** Interleaved float PCM. May be NULL for video-only streams. */
	void(SWIMBLE_CALL *on_audio)(void *user_data, const float *pcm, size_t frames, uint32_t channels,
								 uint32_t sample_rate, int64_t pts_us);
	/** Final callback for this stream; `status` is SWIMBLE_OK on a normal stop. */
	void(SWIMBLE_CALL *on_ended)(void *user_data, swimble_status_t status);
} SwimbleCaptureSinkV1;

/**
 * Host-driven capture (ScreenCaptureKit picker, AVCaptureSession cameras,
 * system-audio tap excluding Swimble). Needs CAP_CAPTURE_SCREEN / _CAMERA /
 * _AUDIO for the respective kind. While any stream (or declared activity) is
 * live the host shows a "<Plugin>: sharing [Stop]" chip.
 */
typedef struct SwimbleCaptureV1 {
	uint32_t struct_size;
	/**
	 * Start a capture: {"kind":"screen|window|camera|system_audio",
	 * "picker":true,"device"?:"id","width"?,"height"?,"fps"?,"audio"?:bool}.
	 * Returns immediately; SWIMBLE_EV_CAPTURE_STARTED (or _ENDED on refusal)
	 * follows with id == *out_stream.
	 */
	swimble_status_t(SWIMBLE_CALL *start)(const void *host, SwimbleStr json_request, const SwimbleCaptureSinkV1 *sink,
										  uint64_t *out_stream);
	/** Stop a stream; sink->on_ended follows asynchronously. */
	swimble_status_t(SWIMBLE_CALL *stop)(const void *host, uint64_t stream);
	/** JSON array of capture devices: [{"id","kind":"camera|microphone","name"}]. */
	swimble_status_t(SWIMBLE_CALL *list_devices)(const void *host, SwimbleBuf *out_json);
	/**
	 * For plugins that capture on their own: show/hide the sharing chip.
	 * `json`: {"id":"screen","kind":"screen|camera|audio","label":"..."}.
	 * Pressing [Stop] sends SWIMBLE_EV_CAPTURE_ENDED with id 0 and the "id".
	 */
	swimble_status_t(SWIMBLE_CALL *declare_capture_active)(const void *host, SwimbleStr json, bool active);
} SwimbleCaptureV1;

/* ------------------------------------------------------------------------- */
/* swimble.audio                                                             */
/* ------------------------------------------------------------------------- */

/**
 * Virtual audio sources mixed by the host. Needs CAP_AUDIO_SOURCE; transmitted
 * sources additionally need CAP_AUDIO_TRANSMIT and follow the transmission
 * gate (PTT/VAD/mute) like the microphone.
 */
typedef struct SwimbleAudioV1 {
	uint32_t struct_size;
	/**
	 * {"label":"Soundboard","transmit":bool,"local":bool,"gain":1.0}.
	 * `conn` selects the connection a transmitted source is sent to.
	 */
	swimble_status_t(SWIMBLE_CALL *create_source)(const void *host, mumble_connection_t conn, SwimbleStr json,
												  uint64_t *out_source);
	/**
	 * Queue interleaved float PCM (any rate/channels; resampled by the host).
	 * Returns SWIMBLE_BUSY without consuming anything if the queue (~500 ms)
	 * cannot take all frames.
	 */
	swimble_status_t(SWIMBLE_CALL *push)(const void *host, uint64_t source, const float *pcm, size_t frames,
										 uint32_t channels, uint32_t sample_rate);
	/** Destroy a source; queued audio is discarded. */
	swimble_status_t(SWIMBLE_CALL *destroy_source)(const void *host, uint64_t source);
} SwimbleAudioV1;

/* ------------------------------------------------------------------------- */
/* Optional plugin exports                                                   */
/* ------------------------------------------------------------------------- */

/**
 * Return SWIMBLE_EXT_ABI_VERSION. Must be pure: no side effects, no
 * allocation, callable before anything else.
 */
SWIMBLE_PLUGIN_EXPORT uint32_t SWIMBLE_CALL swimble_plugin_abi_version(void);

/**
 * Called once, before mumble_init, on plugin-main. Validate host->abi and
 * host->struct_size, keep `host`, fill `out`, and return SWIMBLE_OK. Do not
 * call services that need a connection yet. Any non-OK status makes the host
 * treat the plugin as a plain Mumble plugin; on_detach is then never called.
 */
SWIMBLE_PLUGIN_EXPORT swimble_status_t SWIMBLE_CALL swimble_plugin_attach(const SwimbleHostV1 *host,
																			SwimblePluginV1 *out);

/** Function-pointer types of the two exports, for dlsym users. */
typedef uint32_t(SWIMBLE_CALL *swimble_plugin_abi_version_fn)(void);
typedef swimble_status_t(SWIMBLE_CALL *swimble_plugin_attach_fn)(const SwimbleHostV1 *host, SwimblePluginV1 *out);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* SWIMBLE_PLUGIN_H */
