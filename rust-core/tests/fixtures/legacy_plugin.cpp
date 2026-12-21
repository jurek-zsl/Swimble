// Legacy (getMumblePlugin) positional plugin used by plugin_host::legacy tests.
// Variants: -DWITH_PLUGIN2 (also exports getMumblePlugin2), -DBAD_MAGIC,
// -DNULL_FETCH (function table incomplete), -DNEVER_LINK (trylock fails).
#define MUMBLE_ALLOW_DEPRECATED_LEGACY_PLUGIN_API
#include "mumble_legacy_plugin.h"
#include <cstring>
#include <unistd.h>

static std::wstring description(L"Legacy fixture plugin");
static std::wstring shortname(L"Legacy Fixture é");
static int fetches = 0;
static int unlocks = 0;

static int trylock() {
#ifdef NEVER_LINK
	return 0;
#else
	return 1;
#endif
}
static void unlock() { unlocks++; }
static const std::wstring longdesc() { return description; }
static int fetch(float *avatar_pos, float *avatar_front, float *avatar_top, float *camera_pos, float *camera_front,
				 float *camera_top, std::string &context, std::wstring &identity) {
	fetches++;
	for (int i = 0; i < 3; ++i) {
		avatar_pos[i]   = 1.0f + i;
		avatar_front[i] = i == 2 ? 1.0f : 0.0f;
		avatar_top[i]   = i == 1 ? 1.0f : 0.0f;
		camera_pos[i]   = 4.0f + i;
		camera_front[i] = i == 2 ? 1.0f : 0.0f;
		camera_top[i]   = i == 1 ? 1.0f : 0.0f;
	}
	context.assign("ctx\0bin", 7);
	identity = L"player-é";
	// Third fetch reports "lost" so tests can see the unlink path.
	return fetches % 3 != 0;
}

static MumblePlugin plugin = {
#ifdef BAD_MAGIC
	0x12345678,
#else
	MUMBLE_PLUGIN_MAGIC,
#endif
	description, shortname, nullptr, nullptr, trylock, unlock, longdesc,
#ifdef NULL_FETCH
	nullptr
#else
	fetch
#endif
};

// Links only when the map lists this process under the name Mumble would use
// (on Linux the full /proc/self/exe basename, not the 15-char comm).
static int trylock2(const std::multimap< std::wstring, unsigned long long int > &procs) {
#if defined(__linux__)
	char path[4096];
	ssize_t n = readlink("/proc/self/exe", path, sizeof(path) - 1);
	if (n <= 0)
		return 0;
	path[n]          = '\0';
	const char *base = std::strrchr(path, '/');
	base             = base ? base + 1 : path;
	std::wstring want(base, base + std::strlen(base)); // test binaries are ASCII
	unsigned long long self = static_cast< unsigned long long >(getpid());
	bool found              = false;
	for (auto it = procs.lower_bound(want); it != procs.end() && it->first == want; ++it)
		found = found || it->second == self;
	if (!found)
		return 0;
#else
	if (procs.empty())
		return 0;
#endif
	return trylock();
}
static MumblePlugin2 plugin2 = { MUMBLE_PLUGIN_MAGIC_2, MUMBLE_PLUGIN_VERSION, trylock2 };

extern "C" {
MUMBLE_PLUGIN_EXPORT MumblePlugin *getMumblePlugin() { return &plugin; }
#ifdef WITH_PLUGIN2
MUMBLE_PLUGIN_EXPORT MumblePlugin2 *getMumblePlugin2() { return &plugin2; }
#endif
MUMBLE_PLUGIN_EXPORT int fixture_fetches() { return fetches; }
MUMBLE_PLUGIN_EXPORT int fixture_unlocks() { return unlocks; }
}
