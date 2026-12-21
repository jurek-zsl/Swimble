/* Prints sizeof/offsetof of MumblePlugin.h types and every enum value, one
 * "key value" line each.
 * Compared against src/plugin_host/mumble_ffi.rs. The header is included
 * twice: first with API minor 0 (struct MumbleAPI_v_1_0_x), then with the
 * default minor 2 (struct MumbleAPI_v_1_2_x). */
#include <stdio.h>

#define MUMBLE_PLUGIN_NO_DEFAULT_FUNCTION_DEFINITIONS
#define MUMBLE_PLUGIN_NO_API_TYPEDEF
#define MUMBLE_PLUGIN_API_MINOR_MACRO 0
#include "MumblePlugin.h"
#undef EXTERNAL_MUMBLE_PLUGIN_MUMBLE_API_
#undef MUMBLE_PLUGIN_API_MINOR_MACRO
#define MUMBLE_PLUGIN_API_MINOR_MACRO 2
#include "MumblePlugin.h"

typedef struct MumbleVersion MumbleVersion;
typedef struct MumbleStringWrapper MumbleStringWrapper;
typedef struct MumbleAPI_v_1_0_x MumbleAPI_v_1_0_x;
typedef struct MumbleAPI_v_1_2_x MumbleAPI_v_1_2_x;

#define S(T) printf("%s %zu\n", #T, sizeof(T))
#define O(T, f) printf("%s.%s %zu\n", #T, #f, offsetof(T, f))
#define C(N) printf("#%s %zu\n", #N, (size_t) (long long) (N))

#define API(T)                                                                                                   \
	S(T); O(T, freeMemory); O(T, getActiveServerConnection); O(T, isConnectionSynchronized); O(T, getLocalUserID); \
	O(T, getUserName); O(T, getChannelName); O(T, getAllUsers); O(T, getAllChannels); O(T, getChannelOfUser);     \
	O(T, getUsersInChannel); O(T, getLocalUserTransmissionMode); O(T, isUserLocallyMuted); O(T, isLocalUserMuted); \
	O(T, isLocalUserDeafened); O(T, getUserHash); O(T, getServerHash); O(T, getUserComment);                      \
	O(T, getChannelDescription); O(T, requestLocalUserTransmissionMode); O(T, requestUserMove);                   \
	O(T, requestMicrophoneActivationOvewrite); O(T, requestLocalMute); O(T, requestLocalUserMute);                \
	O(T, requestLocalUserDeaf); O(T, requestSetLocalUserComment); O(T, findUserByName); O(T, findChannelByName);  \
	O(T, getMumbleSetting_bool); O(T, getMumbleSetting_int); O(T, getMumbleSetting_double);                       \
	O(T, getMumbleSetting_string); O(T, setMumbleSetting_bool); O(T, setMumbleSetting_int);                       \
	O(T, setMumbleSetting_double); O(T, setMumbleSetting_string); O(T, sendData); O(T, log); O(T, playSample)

int main(void) {
	S(MumbleVersion); O(MumbleVersion, major); O(MumbleVersion, minor); O(MumbleVersion, patch);
	S(MumbleStringWrapper); O(MumbleStringWrapper, data); O(MumbleStringWrapper, size);
	O(MumbleStringWrapper, needsReleasing);
	S(mumble_error_t); S(mumble_talking_state_t); S(mumble_transmission_mode_t); S(mumble_settings_key_t);
	S(mumble_keycode_t);
	API(MumbleAPI_v_1_0_x);
	API(MumbleAPI_v_1_2_x);
	C(MUMBLE_EC_INTERNAL_ERROR); C(MUMBLE_EC_GENERIC_ERROR); C(MUMBLE_EC_OK);
	C(MUMBLE_EC_POINTER_NOT_FOUND); C(MUMBLE_EC_NO_ACTIVE_CONNECTION); C(MUMBLE_EC_USER_NOT_FOUND);
	C(MUMBLE_EC_CHANNEL_NOT_FOUND); C(MUMBLE_EC_CONNECTION_NOT_FOUND); C(MUMBLE_EC_UNKNOWN_TRANSMISSION_MODE);
	C(MUMBLE_EC_AUDIO_NOT_AVAILABLE); C(MUMBLE_EC_INVALID_SAMPLE); C(MUMBLE_EC_INVALID_PLUGIN_ID);
	C(MUMBLE_EC_INVALID_MUTE_TARGET); C(MUMBLE_EC_CONNECTION_UNSYNCHRONIZED); C(MUMBLE_EC_INVALID_API_VERSION);
	C(MUMBLE_EC_UNSYNCHRONIZED_BLOB); C(MUMBLE_EC_UNKNOWN_SETTINGS_KEY); C(MUMBLE_EC_WRONG_SETTINGS_TYPE);
	C(MUMBLE_EC_SETTING_WAS_REMOVED); C(MUMBLE_EC_DATA_TOO_BIG); C(MUMBLE_EC_DATA_ID_TOO_LONG);
	C(MUMBLE_EC_API_REQUEST_TIMEOUT); C(MUMBLE_EC_OPERATION_UNSUPPORTED_BY_SERVER); C(MUMBLE_TS_INVALID);
	C(MUMBLE_TS_PASSIVE); C(MUMBLE_TS_TALKING); C(MUMBLE_TS_WHISPERING);
	C(MUMBLE_TS_SHOUTING); C(MUMBLE_TS_TALKING_MUTED); C(MUMBLE_TM_CONTINOUS);
	C(MUMBLE_TM_VOICE_ACTIVATION); C(MUMBLE_TM_PUSH_TO_TALK); C(MUMBLE_SK_INVALID);
	C(MUMBLE_SK_AUDIO_INPUT_VOICE_HOLD); C(MUMBLE_SK_AUDIO_INPUT_VAD_SILENCE_THRESHOLD); C(MUMBLE_SK_AUDIO_INPUT_VAD_SPEECH_THRESHOLD);
	C(MUMBLE_SK_AUDIO_OUTPUT_PA_MINIMUM_DISTANCE); C(MUMBLE_SK_AUDIO_OUTPUT_PA_MAXIMUM_DISTANCE); C(MUMBLE_SK_AUDIO_OUTPUT_PA_BLOOM);
	C(MUMBLE_SK_AUDIO_OUTPUT_PA_MINIMUM_VOLUME); C(MUMBLE_PDEC_OK); C(MUMBLE_PDEC_ERROR_TEMP);
	C(MUMBLE_PDEC_ERROR_PERM); C(MUMBLE_FEATURE_NONE); C(MUMBLE_FEATURE_POSITIONAL);
	C(MUMBLE_FEATURE_AUDIO); C(MUMBLE_KC_INVALID); C(MUMBLE_KC_NULL);
	C(MUMBLE_KC_END); C(MUMBLE_KC_LEFT); C(MUMBLE_KC_RIGHT);
	C(MUMBLE_KC_UP); C(MUMBLE_KC_DOWN); C(MUMBLE_KC_DELETE);
	C(MUMBLE_KC_BACKSPACE); C(MUMBLE_KC_TAB); C(MUMBLE_KC_ENTER);
	C(MUMBLE_KC_ESCAPE); C(MUMBLE_KC_PAGE_UP); C(MUMBLE_KC_PAGE_DOWN);
	C(MUMBLE_KC_SHIFT); C(MUMBLE_KC_CONTROL); C(MUMBLE_KC_META);
	C(MUMBLE_KC_ALT); C(MUMBLE_KC_ALT_GR); C(MUMBLE_KC_CAPSLOCK);
	C(MUMBLE_KC_NUMLOCK); C(MUMBLE_KC_SUPER); C(MUMBLE_KC_HOME);
	C(MUMBLE_KC_PRINT); C(MUMBLE_KC_SCROLLLOCK); C(MUMBLE_KC_SPACE);
	C(MUMBLE_KC_EXCLAMATION_MARK); C(MUMBLE_KC_DOUBLE_QUOTE); C(MUMBLE_KC_HASHTAG);
	C(MUMBLE_KC_DOLLAR); C(MUMBLE_KC_PERCENT); C(MUMBLE_KC_AMPERSAND);
	C(MUMBLE_KC_SINGLE_QUOTE); C(MUMBLE_KC_OPEN_PARENTHESIS); C(MUMBLE_KC_CLOSE_PARENTHESIS);
	C(MUMBLE_KC_ASTERISK); C(MUMBLE_KC_PLUS); C(MUMBLE_KC_COMMA);
	C(MUMBLE_KC_MINUS); C(MUMBLE_KC_PERIOD); C(MUMBLE_KC_SLASH);
	C(MUMBLE_KC_0); C(MUMBLE_KC_1); C(MUMBLE_KC_2);
	C(MUMBLE_KC_3); C(MUMBLE_KC_4); C(MUMBLE_KC_5);
	C(MUMBLE_KC_6); C(MUMBLE_KC_7); C(MUMBLE_KC_8);
	C(MUMBLE_KC_9); C(MUMBLE_KC_COLON); C(MUMBLE_KC_SEMICOLON);
	C(MUMBLE_KC_LESS_THAN); C(MUMBLE_KC_EQUALS); C(MUMBLE_KC_GREATER_THAN);
	C(MUMBLE_KC_QUESTION_MARK); C(MUMBLE_KC_AT_SYMBOL); C(MUMBLE_KC_A);
	C(MUMBLE_KC_B); C(MUMBLE_KC_C); C(MUMBLE_KC_D);
	C(MUMBLE_KC_E); C(MUMBLE_KC_F); C(MUMBLE_KC_G);
	C(MUMBLE_KC_H); C(MUMBLE_KC_I); C(MUMBLE_KC_J);
	C(MUMBLE_KC_K); C(MUMBLE_KC_L); C(MUMBLE_KC_M);
	C(MUMBLE_KC_N); C(MUMBLE_KC_O); C(MUMBLE_KC_P);
	C(MUMBLE_KC_Q); C(MUMBLE_KC_R); C(MUMBLE_KC_S);
	C(MUMBLE_KC_T); C(MUMBLE_KC_U); C(MUMBLE_KC_V);
	C(MUMBLE_KC_W); C(MUMBLE_KC_X); C(MUMBLE_KC_Y);
	C(MUMBLE_KC_Z); C(MUMBLE_KC_OPEN_BRACKET); C(MUMBLE_KC_BACKSLASH);
	C(MUMBLE_KC_CLOSE_BRACKET); C(MUMBLE_KC_CIRCUMFLEX); C(MUMBLE_KC_UNDERSCORE);
	C(MUMBLE_KC_GRAVE_AKCENT); C(MUMBLE_KC_OPEN_BRACE); C(MUMBLE_KC_VERTICAL_BAR);
	C(MUMBLE_KC_CLOSE_BRACE); C(MUMBLE_KC_TILDE); C(MUMBLE_KC_DEGREE_SIGN);
	C(MUMBLE_KC_F1); C(MUMBLE_KC_F2); C(MUMBLE_KC_F3);
	C(MUMBLE_KC_F4); C(MUMBLE_KC_F5); C(MUMBLE_KC_F6);
	C(MUMBLE_KC_F7); C(MUMBLE_KC_F8); C(MUMBLE_KC_F9);
	C(MUMBLE_KC_F10); C(MUMBLE_KC_F11); C(MUMBLE_KC_F12);
	C(MUMBLE_KC_F13); C(MUMBLE_KC_F14); C(MUMBLE_KC_F15);
	C(MUMBLE_KC_F16); C(MUMBLE_KC_F17); C(MUMBLE_KC_F18);
	C(MUMBLE_KC_F19);
	return 0;
}
