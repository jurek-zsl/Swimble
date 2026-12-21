/* Prints sizeof/offsetof of every struct in swimble_plugin.h and the value of
 * every constant (#NAME for integers, $NAME for strings), one "key value" line
 * each. Compared against the Rust mirrors in src/plugin_host/ext/abi.rs. */
#include <stdio.h>
#include "swimble_plugin.h"

#define S(T) printf("%s %zu\n", #T, sizeof(T))
#define O(T, f) printf("%s.%s %zu\n", #T, #f, offsetof(T, f))
#define C(N) printf("#%s %zu\n", #N, (size_t) (long long) (N))
#define STR(N) printf("$%s %s\n", #N, N)

int main(void) {
	S(SwimbleStr); O(SwimbleStr, ptr); O(SwimbleStr, len);
	S(SwimbleBuf); O(SwimbleBuf, ptr); O(SwimbleBuf, len); O(SwimbleBuf, token);
	S(SwimbleEvent); O(SwimbleEvent, struct_size); O(SwimbleEvent, kind); O(SwimbleEvent, connection);
	O(SwimbleEvent, reserved); O(SwimbleEvent, id); O(SwimbleEvent, value); O(SwimbleEvent, json);
	O(SwimbleEvent, data); O(SwimbleEvent, data_len);
	S(SwimbleHostV1); O(SwimbleHostV1, struct_size); O(SwimbleHostV1, abi); O(SwimbleHostV1, host_version);
	O(SwimbleHostV1, plugin_id); O(SwimbleHostV1, granted_caps); O(SwimbleHostV1, get_service);
	O(SwimbleHostV1, release); O(SwimbleHostV1, log);
	S(SwimblePluginV1); O(SwimblePluginV1, struct_size); O(SwimblePluginV1, abi); O(SwimblePluginV1, requested_caps);
	O(SwimblePluginV1, user_data); O(SwimblePluginV1, on_host_event); O(SwimblePluginV1, on_detach);
	S(SwimbleCoreV1); O(SwimbleCoreV1, struct_size); O(SwimbleCoreV1, get_info); O(SwimbleCoreV1, open_url);
	S(SwimbleConnectionsV1); O(SwimbleConnectionsV1, struct_size); O(SwimbleConnectionsV1, get_bound);
	O(SwimbleConnectionsV1, get_focused); O(SwimbleConnectionsV1, list); O(SwimbleConnectionsV1, title);
	O(SwimbleConnectionsV1, request_bind); O(SwimbleConnectionsV1, get_user); O(SwimbleConnectionsV1, get_channel);
	S(SwimbleNetV1); O(SwimbleNetV1, struct_size); O(SwimbleNetV1, send_plugin_data); O(SwimbleNetV1, rate_budget);
	S(SwimbleUiV1); O(SwimbleUiV1, struct_size); O(SwimbleUiV1, set_tree); O(SwimbleUiV1, patch_tree);
	O(SwimbleUiV1, clear_tree); O(SwimbleUiV1, open_window); O(SwimbleUiV1, close_window);
	S(SwimbleSettingsV1); O(SwimbleSettingsV1, struct_size); O(SwimbleSettingsV1, register_schema);
	O(SwimbleSettingsV1, get); O(SwimbleSettingsV1, set); O(SwimbleSettingsV1, get_secret);
	O(SwimbleSettingsV1, set_secret);
	S(SwimblePromptsV1); O(SwimblePromptsV1, struct_size); O(SwimblePromptsV1, show); O(SwimblePromptsV1, cancel);
	S(SwimbleNotifyV1); O(SwimbleNotifyV1, struct_size); O(SwimbleNotifyV1, post); O(SwimbleNotifyV1, withdraw);
	S(SwimbleStorageV1); O(SwimbleStorageV1, struct_size); O(SwimbleStorageV1, kv_get); O(SwimbleStorageV1, kv_set);
	O(SwimbleStorageV1, kv_delete); O(SwimbleStorageV1, kv_list);
	S(SwimblePermissionsV1); O(SwimblePermissionsV1, struct_size); O(SwimblePermissionsV1, query);
	O(SwimblePermissionsV1, request);
	S(SwimbleChatV1); O(SwimbleChatV1, struct_size); O(SwimbleChatV1, send_message);
	O(SwimbleChatV1, register_command); O(SwimbleChatV1, unregister_command); O(SwimbleChatV1, set_incoming_filter);
	O(SwimbleChatV1, set_outgoing_filter); O(SwimbleChatV1, resolve_filter); O(SwimbleChatV1, post_card);
	S(SwimbleServerActionsV1); O(SwimbleServerActionsV1, struct_size); O(SwimbleServerActionsV1, perform);
	S(SwimbleShortcutsV1); O(SwimbleShortcutsV1, struct_size); O(SwimbleShortcutsV1, declare);
	O(SwimbleShortcutsV1, get_bindings);
	S(SwimbleTimersV1); O(SwimbleTimersV1, struct_size); O(SwimbleTimersV1, start); O(SwimbleTimersV1, cancel);
	S(SwimbleOverlayV1); O(SwimbleOverlayV1, struct_size); O(SwimbleOverlayV1, set_contribution);
	O(SwimbleOverlayV1, clear_contribution);
	S(SwimbleVideoV1); O(SwimbleVideoV1, struct_size); O(SwimbleVideoV1, create_surface);
	O(SwimbleVideoV1, push_pixel_buffer); O(SwimbleVideoV1, push_i420); O(SwimbleVideoV1, update_surface);
	O(SwimbleVideoV1, end_surface);
	S(SwimbleCaptureSinkV1); O(SwimbleCaptureSinkV1, struct_size); O(SwimbleCaptureSinkV1, user_data);
	O(SwimbleCaptureSinkV1, on_video_frame); O(SwimbleCaptureSinkV1, on_audio); O(SwimbleCaptureSinkV1, on_ended);
	S(SwimbleCaptureV1); O(SwimbleCaptureV1, struct_size); O(SwimbleCaptureV1, start); O(SwimbleCaptureV1, stop);
	O(SwimbleCaptureV1, list_devices); O(SwimbleCaptureV1, declare_capture_active);
	S(SwimbleAudioV1); O(SwimbleAudioV1, struct_size); O(SwimbleAudioV1, create_source); O(SwimbleAudioV1, push);
	O(SwimbleAudioV1, destroy_source);

	C(SWIMBLE_EXT_ABI_MAJOR); C(SWIMBLE_EXT_ABI_MINOR); C(SWIMBLE_EXT_ABI_VERSION);
	C(SWIMBLE_OK); C(SWIMBLE_UNSUPPORTED); C(SWIMBLE_DENIED);
	C(SWIMBLE_INVALID_ARG); C(SWIMBLE_DETACHED); C(SWIMBLE_BUSY);
	C(SWIMBLE_NOT_FOUND); C(SWIMBLE_TIMEOUT); C(SWIMBLE_RATE_LIMITED);
	C(SWIMBLE_TOO_LARGE); C(SWIMBLE_INTERNAL); C(SWIMBLE_CAP_UI);
	C(SWIMBLE_CAP_STORAGE); C(SWIMBLE_CAP_SECRETS); C(SWIMBLE_CAP_NOTIFY);
	C(SWIMBLE_CAP_PROMPTS); C(SWIMBLE_CAP_NET_PLUGIN_DATA); C(SWIMBLE_CAP_CHAT_READ);
	C(SWIMBLE_CAP_CHAT_WRITE); C(SWIMBLE_CAP_CHAT_FILTER); C(SWIMBLE_CAP_SERVER_ACTIONS);
	C(SWIMBLE_CAP_SHORTCUTS); C(SWIMBLE_CAP_OVERLAY); C(SWIMBLE_CAP_VIDEO);
	C(SWIMBLE_CAP_CAPTURE_SCREEN); C(SWIMBLE_CAP_CAPTURE_CAMERA); C(SWIMBLE_CAP_CAPTURE_AUDIO);
	C(SWIMBLE_CAP_AUDIO_SOURCE); C(SWIMBLE_CAP_AUDIO_TRANSMIT); C(SWIMBLE_CAP_MULTI_CONNECTION);
	C(SWIMBLE_CAP_OPEN_URL); C(SWIMBLE_CAP_ALL_V1); C(SWIMBLE_LOG_ERROR);
	C(SWIMBLE_LOG_WARN); C(SWIMBLE_LOG_INFO); C(SWIMBLE_LOG_DEBUG);
	C(SWIMBLE_EV_UI); C(SWIMBLE_EV_PROMPT_RESULT); C(SWIMBLE_EV_SURFACE_VISIBILITY);
	C(SWIMBLE_EV_FOCUSED_CONNECTION); C(SWIMBLE_EV_BINDING_CHANGED); C(SWIMBLE_EV_CAPTURE_STARTED);
	C(SWIMBLE_EV_CAPTURE_ENDED); C(SWIMBLE_EV_PERMISSION); C(SWIMBLE_EV_SETTINGS_CHANGED);
	C(SWIMBLE_EV_TEXT_MESSAGE); C(SWIMBLE_EV_CHAT_COMMAND); C(SWIMBLE_EV_SHORTCUT);
	C(SWIMBLE_EV_TIMER); C(SWIMBLE_EV_USER_STATE); C(SWIMBLE_EV_CHANNEL_STATE);
	C(SWIMBLE_EV_TRANSMISSION); C(SWIMBLE_EV_APP_STATE); C(SWIMBLE_EV_CONNECTION_STATE);
	C(SWIMBLE_EV_SERVER_ACTION_RESULT); C(SWIMBLE_CONN_CONNECTED); C(SWIMBLE_CONN_SYNCHRONIZED);
	C(SWIMBLE_CONN_DISCONNECTED); C(SWIMBLE_TEXTF_INCOMING); C(SWIMBLE_TEXTF_OUTGOING);
	C(SWIMBLE_TEXTF_FILTER); C(SWIMBLE_SERVICE_CORE_VERSION); C(SWIMBLE_SERVICE_CONNECTIONS_VERSION);
	C(SWIMBLE_SERVICE_NET_VERSION); C(SWIMBLE_SERVICE_UI_VERSION); C(SWIMBLE_SERVICE_SETTINGS_VERSION);
	C(SWIMBLE_SERVICE_PROMPTS_VERSION); C(SWIMBLE_SERVICE_NOTIFY_VERSION); C(SWIMBLE_SERVICE_STORAGE_VERSION);
	C(SWIMBLE_SERVICE_PERMISSIONS_VERSION); C(SWIMBLE_SERVICE_CHAT_VERSION); C(SWIMBLE_SERVICE_SERVER_ACTIONS_VERSION);
	C(SWIMBLE_SERVICE_SHORTCUTS_VERSION); C(SWIMBLE_SERVICE_TIMERS_VERSION); C(SWIMBLE_SERVICE_OVERLAY_VERSION);
	C(SWIMBLE_SERVICE_VIDEO_VERSION); C(SWIMBLE_SERVICE_CAPTURE_VERSION); C(SWIMBLE_SERVICE_AUDIO_VERSION);
	C(SWIMBLE_PLUGIN_DATA_MAX); C(SWIMBLE_PLUGIN_DATA_ID_MAX); C(SWIMBLE_STORAGE_KEY_MAX);
	C(SWIMBLE_STORAGE_VALUE_MAX); C(SWIMBLE_FILTER_PASS); C(SWIMBLE_FILTER_REPLACE);
	C(SWIMBLE_FILTER_DROP); C(SWIMBLE_FRAME_KEY); C(SWIMBLE_FRAME_MIRRORED);

	STR(SWIMBLE_SERVICE_CORE); STR(SWIMBLE_SERVICE_CONNECTIONS);
	STR(SWIMBLE_SERVICE_NET); STR(SWIMBLE_SERVICE_UI);
	STR(SWIMBLE_SERVICE_SETTINGS); STR(SWIMBLE_SERVICE_PROMPTS);
	STR(SWIMBLE_SERVICE_NOTIFY); STR(SWIMBLE_SERVICE_STORAGE);
	STR(SWIMBLE_SERVICE_PERMISSIONS); STR(SWIMBLE_SERVICE_CHAT);
	STR(SWIMBLE_SERVICE_SERVER_ACTIONS); STR(SWIMBLE_SERVICE_SHORTCUTS);
	STR(SWIMBLE_SERVICE_TIMERS); STR(SWIMBLE_SERVICE_OVERLAY);
	STR(SWIMBLE_SERVICE_VIDEO); STR(SWIMBLE_SERVICE_CAPTURE);
	STR(SWIMBLE_SERVICE_AUDIO);
	return 0;
}
