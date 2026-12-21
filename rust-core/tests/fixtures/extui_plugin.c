// Swimble extension fixture for tests/extension_ui.rs (workstream F services:
// ui, prompts, notify, overlay, shortcuts, chat, server_actions).
//
// A plain Mumble 1.2 plugin that also exports swimble_plugin_abi_version /
// swimble_plugin_attach. The test drives it through exported extui_*
// functions (called from the test thread, i.e. NOT plugin-main) and reads a
// text log. Events arriving on plugin-main are logged as
// "ev kind conn id value json", and some are answered re-entrantly from
// inside on_host_event (chat filters, chat commands, UI clicks, shortcuts).

#include <ctype.h>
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
static int attached;

static const SwimbleUiV1 *ui;
static const SwimblePromptsV1 *prompts;
static const SwimbleNotifyV1 *notify;
static const SwimbleOverlayV1 *overlay;
static const SwimbleShortcutsV1 *shortcuts;
static const SwimbleChatV1 *chat;
static const SwimbleServerActionsV1 *actions;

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

SWIMBLE_PLUGIN_EXPORT const char *extui_log(void) {
	return log_buf;
}

SWIMBLE_PLUGIN_EXPORT void extui_clear(void) {
	pthread_mutex_lock(&log_lock);
	log_len = 0;
	log_buf[0] = 0;
	pthread_mutex_unlock(&log_lock);
}

SWIMBLE_PLUGIN_EXPORT int extui_attached(void) {
	return attached;
}

// --------------------------------------------------------------- Mumble side

// 1: publish UI, shortcuts, a prompt and a command from mumble_init, then
// fail it (the host must withdraw all of it).
static int init_mode;

SWIMBLE_PLUGIN_EXPORT void extui_set_init_mode(int mode) {
	init_mode = mode;
}

static SwimbleStr S(const char *s);

mumble_error_t mumble_init(mumble_plugin_id_t id) {
	(void) id;
	L("init attached=%d", attached);
	if (init_mode == 1 && ui && shortcuts && prompts && chat) {
		uint64_t req = 0;
		swimble_status_t a = ui->set_tree(
			H, S("settings"), S("{\"v\":\"sui/1\",\"root\":{\"type\":\"text\",\"text\":\"init\"}}"));
		swimble_status_t b = shortcuts->declare(H, S("[{\"id\":\"boot\",\"label\":\"Boot\"}]"));
		swimble_status_t c =
			prompts->show(H, S("{\"title\":\"Init\",\"buttons\":[{\"id\":\"ok\",\"label\":\"OK\"}]}"), &req);
		swimble_status_t d = chat->register_command(H, S("{\"name\":\"bootcmd\"}"));
		L("init.publish %d %d %d %d %llu", a, b, c, d, (unsigned long long) req);
		return MUMBLE_EC_GENERIC_ERROR;
	}
	return MUMBLE_STATUS_OK;
}

void mumble_shutdown(void) {
	L("shutdown");
}

struct MumbleStringWrapper mumble_getName(void) {
	static const char name[] = "Ext UI Fixture";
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

static SwimbleStr S(const char *s) {
	SwimbleStr r = { s, strlen(s) };
	return r;
}

static void SWIMBLE_CALL on_event(void *ud, const SwimbleEvent *ev) {
	(void) ud;
	int nul = ev->json.ptr[ev->json.len] == 0;
	L("ev %u %d %llu %lld %s%s", ev->kind, ev->connection, (unsigned long long) ev->id, (long long) ev->value,
	  ev->json.ptr, nul ? "" : " NOT-NUL-TERMINATED");

	if (ev->kind == SWIMBLE_EV_TEXT_MESSAGE && (ev->value & SWIMBLE_TEXTF_FILTER) && chat) {
		// Answer re-entrantly from plugin-main.
		swimble_status_t s;
		if (strstr(ev->json.ptr, "badword")) {
			s = chat->resolve_filter(H, ev->id, SWIMBLE_FILTER_DROP, S(""));
		} else if (strstr(ev->json.ptr, "slow")) {
			// Never answer: the host applies PASS after its budget.
			s = SWIMBLE_OK;
		} else {
			// Replace: wrap the html in <i>..</i>.
			const char *h = strstr(ev->json.ptr, "\"html\":\"");
			char out[512];
			if (h) {
				h += 8;
				const char *e = strchr(h, '"');
				int n = e ? (int) (e - h) : 0;
				snprintf(out, sizeof out, "<i>%.*s</i>", n, h);
			} else {
				snprintf(out, sizeof out, "<i>?</i>");
			}
			s = chat->resolve_filter(H, ev->id, SWIMBLE_FILTER_REPLACE, S(out));
		}
		L("filter.resolve %d", s);
	} else if (ev->kind == SWIMBLE_EV_CHAT_COMMAND && chat) {
		swimble_status_t s = chat->send_message(H, ev->connection, S("{\"current\":true}"), S("rolled 4"));
		L("command.reply %d", s);
	} else if (ev->kind == SWIMBLE_EV_UI && ui && strstr(ev->json.ptr, "\"action\":\"click\"")) {
		swimble_status_t s = ui->patch_tree(
			H, S("settings"),
			S("{\"v\":\"sui/1\",\"ops\":[{\"op\":\"update\",\"id\":\"go\",\"props\":{\"label\":\"Clicked\"}}]}"));
		L("ui.click.patch %d", s);
	} else if (ev->kind == SWIMBLE_EV_SHORTCUT && notify && ev->value == 1) {
		swimble_status_t s = notify->post(H, S("{\"id\":\"sc\",\"title\":\"Shortcut\",\"body\":\"pressed\"}"));
		L("shortcut.notify %d", s);
	}
}

static void SWIMBLE_CALL on_detach(void *ud) {
	(void) ud;
	L("detach");
}

SWIMBLE_PLUGIN_EXPORT uint32_t SWIMBLE_CALL swimble_plugin_abi_version(void) {
	return SWIMBLE_EXT_ABI_VERSION;
}

static const void *svc(const char *name) {
	const void *vt = NULL;
	uint32_t ver = 0;
	swimble_status_t s = H->get_service(H, name, 1, &vt, &ver);
	L("svc %s %d %u", name, s, ver);
	return s == SWIMBLE_OK ? vt : NULL;
}

SWIMBLE_PLUGIN_EXPORT swimble_status_t SWIMBLE_CALL swimble_plugin_attach(const SwimbleHostV1 *host,
																		   SwimblePluginV1 *out) {
	if (!host || SWIMBLE_ABI_MAJOR_OF(host->abi) != SWIMBLE_EXT_ABI_MAJOR || host->struct_size < sizeof(SwimbleHostV1))
		return SWIMBLE_UNSUPPORTED;
	H = host;
	uint32_t size = out->struct_size < sizeof(SwimblePluginV1) ? out->struct_size : (uint32_t) sizeof(SwimblePluginV1);
	out->struct_size = size;
	out->abi = SWIMBLE_EXT_ABI_VERSION;
	out->requested_caps = SWIMBLE_CAP_UI | SWIMBLE_CAP_PROMPTS | SWIMBLE_CAP_NOTIFY | SWIMBLE_CAP_OVERLAY
						  | SWIMBLE_CAP_SHORTCUTS | SWIMBLE_CAP_CHAT_READ | SWIMBLE_CAP_CHAT_WRITE
						  | SWIMBLE_CAP_CHAT_FILTER | SWIMBLE_CAP_SERVER_ACTIONS;
	out->user_data = NULL;
	out->on_host_event = on_event;
	out->on_detach = on_detach;
	attached = 1;
	// Look services up during attach (allowed: the host table is valid).
	ui = (const SwimbleUiV1 *) svc(SWIMBLE_SERVICE_UI);
	prompts = (const SwimblePromptsV1 *) svc(SWIMBLE_SERVICE_PROMPTS);
	notify = (const SwimbleNotifyV1 *) svc(SWIMBLE_SERVICE_NOTIFY);
	overlay = (const SwimbleOverlayV1 *) svc(SWIMBLE_SERVICE_OVERLAY);
	shortcuts = (const SwimbleShortcutsV1 *) svc(SWIMBLE_SERVICE_SHORTCUTS);
	chat = (const SwimbleChatV1 *) svc(SWIMBLE_SERVICE_CHAT);
	actions = (const SwimbleServerActionsV1 *) svc(SWIMBLE_SERVICE_SERVER_ACTIONS);
	return SWIMBLE_OK;
}

static const char SETTINGS[] = "{\"v\":\"sui/1\",\"root\":{\"type\":\"form\",\"children\":["
							   "{\"type\":\"button\",\"id\":\"go\",\"label\":\"Go\"}]}}";

// Every service, from a non-plugin-main thread. `conn` is the bound connection.
SWIMBLE_PLUGIN_EXPORT void extui_run(int conn) {
	swimble_status_t s;
	char slot[64];
	uint64_t req = 0;
	SwimbleBuf b = { 0 };

	// ui
	s = ui->set_tree(H, S("settings"), S(SETTINGS));
	L("ui.set.settings %d", s);
	snprintf(slot, sizeof slot, "hud:%d", conn);
	s = ui->set_tree(H, S(slot), S("{\"v\":\"sui/1\",\"root\":{\"type\":\"text\",\"text\":\"HUD\"}}"));
	L("ui.set.hud %d", s);
	s = ui->set_tree(H, S("hud:999"), S("{\"v\":\"sui/1\",\"root\":{\"type\":\"text\",\"text\":\"x\"}}"));
	L("ui.set.hud.invisible %d", s);
	s = ui->set_tree(H, S("nowhere"), S(SETTINGS));
	L("ui.set.badslot %d", s);
	s = ui->set_tree(H, S("settings"), S("{\"v\":\"sui/1\"}"));
	L("ui.set.badtree %d", s);
	s = ui->set_tree(H, S("window:main"), S("{\"v\":\"sui/1\",\"root\":{\"type\":\"text\",\"text\":\"Win\"}}"));
	L("ui.set.window %d", s);
	s = ui->open_window(H, S("main"), S("{\"title\":\"Main\",\"width\":320,\"height\":200}"));
	L("ui.open %d", s);
	s = ui->open_window(H, S("nope"), S(""));
	L("ui.open.missing %d", s);
	s = ui->close_window(H, S("main"));
	L("ui.close %d", s);
	s = ui->set_tree(H, S("user_menu"),
					 S("{\"v\":\"sui/1\",\"root\":{\"type\":\"menu\",\"label\":\"Fx\",\"children\":["
					   "{\"type\":\"button\",\"id\":\"poke\",\"label\":\"Poke\"}]}}"));
	L("ui.set.user_menu %d", s);

	// prompts
	s = prompts->show(H,
					  S("{\"title\":\"Allow?\",\"buttons\":[{\"id\":\"yes\",\"label\":\"Yes\"},"
						"{\"id\":\"no\",\"label\":\"No\",\"role\":\"cancel\"}]}"),
					  &req);
	L("prompt.show %d %llu", s, (unsigned long long) req);
	uint64_t req2 = 0;
	s = prompts->show(H, S("{\"title\":\"Again\",\"buttons\":[{\"id\":\"ok\",\"label\":\"OK\"}]}"), &req2);
	L("prompt.show.second %d", s);

	// notify
	s = notify->post(H, S("{\"id\":\"n1\",\"title\":\"Hello\",\"body\":\"World\",\"sound\":true}"));
	L("notify.post %d", s);
	s = notify->post(H, S("{\"body\":\"no title\"}"));
	L("notify.post.bad %d", s);
	s = notify->withdraw(H, S("n1"));
	L("notify.withdraw %d", s);

	// overlay
	s = overlay->set_contribution(
		H, S("{\"v\":\"sui/1\",\"root\":{\"type\":\"text\",\"text\":\"LIVE\"},\"placement\":\"bottom\"}"));
	L("overlay.set %d", s);
	s = overlay->set_contribution(
		H, S("{\"v\":\"sui/1\",\"root\":{\"type\":\"text\",\"text\":\"x\"},\"placement\":\"sideways\"}"));
	L("overlay.set.bad %d", s);

	// shortcuts
	s = shortcuts->declare(H, S("[{\"id\":\"airhorn\",\"label\":\"Airhorn\"},"
								"{\"id\":\"talk\",\"label\":\"Talk\",\"hold\":true}]"));
	L("shortcuts.declare %d", s);
	s = shortcuts->get_bindings(H, &b);
	if (s == SWIMBLE_OK) {
		L("shortcuts.bindings %d %.*s", s, (int) b.len, (const char *) b.ptr);
		H->release(H, &b);
	} else {
		L("shortcuts.bindings %d", s);
	}

	// chat
	s = chat->register_command(H, S("{\"name\":\"roll\",\"summary\":\"Roll a die\",\"usage\":\"/roll\","
									"\"completions\":[\"d6\",\"d20\"]}"));
	L("chat.register %d", s);
	s = chat->register_command(H, S("{\"name\":\"Bad Name\"}"));
	L("chat.register.bad %d", s);
	s = chat->set_incoming_filter(H, true);
	L("chat.filter.in %d", s);
	s = chat->set_outgoing_filter(H, true);
	L("chat.filter.out %d", s);
	s = chat->send_message(H, conn, S("{\"channel\":0}"), S("hello from plugin"));
	L("chat.send %d", s);
	s = chat->send_message(H, conn, S("{\"users\":[2]}"), S("psst"));
	L("chat.send.private %d", s);
	s = chat->send_message(H, conn, S("{\"channel\":77}"), S("x"));
	L("chat.send.nochan %d", s);
	s = chat->post_card(H, conn,
						S("{\"title\":\"Card\",\"tree\":{\"v\":\"sui/1\",\"root\":{\"type\":\"text\",\"text\":\"6\"}}}"));
	L("chat.card %d", s);
	s = chat->resolve_filter(H, 0xFFFFFFFFull, SWIMBLE_FILTER_PASS, S(""));
	L("chat.resolve.unknown %d", s);

	// server actions
	char json[128];
	snprintf(json, sizeof json, "{\"action\":\"move\",\"session\":2,\"channel\":0}");
	s = actions->perform(H, conn, S(json), &req);
	L("action.move %d %llu", s, (unsigned long long) req);
	s = actions->perform(H, conn, S("{\"action\":\"mute\",\"session\":42,\"muted\":true}"), &req);
	L("action.mute.nouser %d %llu", s, (unsigned long long) req);
	s = actions->perform(H, conn, S("{\"action\":\"explode\"}"), &req);
	L("action.bad %d", s);
	s = actions->perform(H, conn, S("{\"action\":\"query_users\",\"names\":[\"bob\"]}"), &req);
	L("action.query %d %llu", s, (unsigned long long) req);
}

// Clear UI and filters (to check detach cleanup doesn't double-report).
SWIMBLE_PLUGIN_EXPORT void extui_clear_overlay(void) {
	swimble_status_t s = overlay->clear_contribution(H);
	L("overlay.clear %d", s);
}

SWIMBLE_PLUGIN_EXPORT void extui_after_detach(void) {
	swimble_status_t s = ui->set_tree(H, S("settings"), S(SETTINGS));
	L("after.ui %d", s);
	uint64_t req = 0;
	s = actions->perform(H, 0, S("{\"action\":\"join\",\"channel\":0}"), &req);
	L("after.action %d", s);
}
