// Shim for Mumble's deprecated legacy positional plugin ABI
// (getMumblePlugin / getMumblePlugin2). Those plugins expose C++ objects that
// use std::string / std::wstring, so they can only be driven from C++ compiled
// against the same standard library. Everything else (policy, threading,
// lifecycle) lives in Rust: src/plugin_host/legacy.rs.
//
// Rules:
//   * every entry point is extern "C" and noexcept: C++ exceptions thrown by a
//     plugin are caught here and never unwind into Rust;
//   * the dlopen handle belongs to the Rust loader and is never closed here;
//   * one std::mutex per handle serialises trylock/fetch/unlock, matching
//     Mumble's single positional thread.
#define MUMBLE_ALLOW_DEPRECATED_LEGACY_PLUGIN_API
#include "mumble_legacy_plugin.h"

#include <dlfcn.h>
#include <cstdint>
#include <cstring>
#include <map>
#include <mutex>
#include <string>
#include <vector>
#ifdef __APPLE__
#include <libproc.h>
#else
#include <dirent.h>
#include <unistd.h>
#include <cstdio>
#include <cstdlib>
#endif

namespace {

enum LegacyOpenError : int {
	LEGACY_OK              = 0,
	LEGACY_NO_ENTRY        = 1, // getMumblePlugin not exported
	LEGACY_NULL_PLUGIN     = 2, // getMumblePlugin returned NULL
	LEGACY_BAD_MAGIC       = 3, // magic != MUMBLE_PLUGIN_MAGIC
	LEGACY_INCOMPLETE      = 4, // trylock/unlock/fetch missing
	LEGACY_EXCEPTION       = 5, // the plugin threw
	LEGACY_BAD_ARGUMENT    = 6,
};

std::string utf8(const std::wstring &text) {
	std::string out;
	out.reserve(text.size());
	for (wchar_t wc : text) {
		uint32_t c = static_cast< uint32_t >(wc);
		if (c <= 0x7f) {
			out.push_back(static_cast< char >(c));
		} else if (c <= 0x7ff) {
			out.push_back(static_cast< char >(0xc0 | (c >> 6)));
			out.push_back(static_cast< char >(0x80 | (c & 63)));
		} else if (c <= 0xffff) {
			if (c >= 0xd800 && c <= 0xdfff)
				c = 0xfffd; // lone surrogate (UTF-16 wchar_t is not used on our platforms)
			out.push_back(static_cast< char >(0xe0 | (c >> 12)));
			out.push_back(static_cast< char >(0x80 | ((c >> 6) & 63)));
			out.push_back(static_cast< char >(0x80 | (c & 63)));
		} else if (c <= 0x10ffff) {
			out.push_back(static_cast< char >(0xf0 | (c >> 18)));
			out.push_back(static_cast< char >(0x80 | ((c >> 12) & 63)));
			out.push_back(static_cast< char >(0x80 | ((c >> 6) & 63)));
			out.push_back(static_cast< char >(0x80 | (c & 63)));
		} else {
			out.append("\xef\xbf\xbd");
		}
	}
	return out;
}

// Inverse of utf8(): decode UTF-8 (as Mumble's QString::fromUtf8 does) into
// UTF-32 wchar_t. Malformed sequences, overlongs, surrogates and code points
// past U+10FFFF become U+FFFD.
std::wstring wide(const std::string &text) {
	std::wstring out;
	out.reserve(text.size());
	const size_t n = text.size();
	size_t i       = 0;
	while (i < n) {
		const unsigned char b = static_cast< unsigned char >(text[i]);
		uint32_t c            = 0;
		size_t len            = 0;
		uint32_t min          = 0;
		if (b < 0x80) {
			out.push_back(static_cast< wchar_t >(b));
			++i;
			continue;
		} else if ((b & 0xe0) == 0xc0) {
			c   = b & 0x1f;
			len = 2;
			min = 0x80;
		} else if ((b & 0xf0) == 0xe0) {
			c   = b & 0x0f;
			len = 3;
			min = 0x800;
		} else if ((b & 0xf8) == 0xf0) {
			c   = b & 0x07;
			len = 4;
			min = 0x10000;
		} else {
			out.push_back(static_cast< wchar_t >(0xfffd));
			++i;
			continue;
		}
		size_t k = 1;
		for (; k < len && i + k < n; ++k) {
			const unsigned char cb = static_cast< unsigned char >(text[i + k]);
			if ((cb & 0xc0) != 0x80)
				break;
			c = (c << 6) | (cb & 0x3f);
		}
		if (k < len || c < min || c > 0x10ffff || (c >= 0xd800 && c <= 0xdfff)) {
			out.push_back(static_cast< wchar_t >(0xfffd));
			i += k; // skip the lead byte and the valid continuation bytes
			continue;
		}
		out.push_back(static_cast< wchar_t >(c));
		i += len;
	}
	return out;
}

#ifndef __APPLE__
// Basename of a path ('/'-separated).
std::string base_name(const std::string &path) {
	auto slash = path.find_last_of('/');
	return slash == std::string::npos ? path : path.substr(slash + 1);
}

// Process name the way Mumble 1.5's ProcessResolver derives it on Linux: the
// basename of the /proc/<pid>/exe target; for Wine's preloaders, the part of
// argv[0] (the first NUL-terminated string of /proc/<pid>/cmdline) after the
// last backslash. `exe_target` and `cmdline` are the raw contents.
std::string linux_process_name(const std::string &exe_target, const std::string &cmdline) {
	std::string name = base_name(exe_target);
	if (name == "wine-preloader" || name == "wine64-preloader") {
		std::string argv0 = cmdline.substr(0, cmdline.find('\0'));
		auto bs           = argv0.find_last_of('\\');
		name              = bs == std::string::npos ? argv0 : argv0.substr(bs + 1);
	}
	return name;
}

bool read_link(const std::string &path, std::string &out) {
	std::vector< char > buf(4096);
	ssize_t n = readlink(path.c_str(), buf.data(), buf.size());
	if (n <= 0 || static_cast< size_t >(n) >= buf.size())
		return false;
	out.assign(buf.data(), static_cast< size_t >(n));
	return true;
}

std::string read_file(const std::string &path, size_t cap) {
	std::string out;
	FILE *f = std::fopen(path.c_str(), "rb");
	if (!f)
		return out;
	char buf[1024];
	size_t n;
	while (out.size() < cap && (n = std::fread(buf, 1, sizeof(buf), f)) > 0)
		out.append(buf, n);
	std::fclose(f);
	return out;
}
#endif

void copy_out(const std::string &s, char *buf, size_t cap, size_t *len) {
	if (len)
		*len = s.size();
	if (!buf || cap == 0)
		return;
	size_t n = s.size() < cap ? s.size() : cap;
	std::memcpy(buf, s.data(), n);
}

struct Legacy {
	MumblePlugin *plugin   = nullptr;
	MumblePlugin2 *plugin2 = nullptr;
	bool linked            = false;
	std::mutex lock;
};

// name -> pid of every running process, as Mumble passes to trylock2.
std::multimap< std::wstring, unsigned long long int > process_map() {
	std::multimap< std::wstring, unsigned long long int > out;
	auto add = [&out](const std::string &name, unsigned long long pid) {
		out.emplace(wide(name), pid);
	};
#ifdef __APPLE__
	int count = proc_listallpids(nullptr, 0);
	if (count <= 0)
		return out;
	std::vector< int > ids(static_cast< size_t >(count) + 64);
	count = proc_listallpids(ids.data(), static_cast< int >(ids.size() * sizeof(int)));
	for (int i = 0; i < count; ++i) {
		char path[PROC_PIDPATHINFO_MAXSIZE] = {};
		if (proc_pidpath(ids[static_cast< size_t >(i)], path, sizeof(path)) > 0) {
			std::string name(path);
			auto slash = name.find_last_of('/');
			add(slash == std::string::npos ? name : name.substr(slash + 1),
				static_cast< unsigned long long >(ids[static_cast< size_t >(i)]));
		}
	}
#else
	DIR *dir = opendir("/proc");
	if (!dir)
		return out;
	while (struct dirent *e = readdir(dir)) {
		char *end = nullptr;
		unsigned long long pid = std::strtoull(e->d_name, &end, 10);
		if (!end || *end != '\0' || end == e->d_name)
			continue;
		const std::string base = std::string("/proc/") + e->d_name;
		std::string exe;
		if (!read_link(base + "/exe", exe))
			continue; // kernel threads, or processes we may not inspect
		std::string name = base_name(exe);
		std::string cmdline;
		if (name == "wine-preloader" || name == "wine64-preloader")
			cmdline = read_file(base + "/cmdline", 64 * 1024);
		name = linux_process_name(exe, cmdline);
		if (!name.empty())
			add(name, pid);
	}
	closedir(dir);
#endif
	return out;
}

} // namespace

extern "C" {

// Validate the legacy plugin in `dl` (a dlopen handle). On success returns an
// opaque handle and writes the UTF-8 short name / description (truncated to
// the caps; *_len receive the full lengths). On failure returns NULL and sets
// *err to a LegacyOpenError.
void *swimble_legacy_open(void *dl, char *name, size_t name_cap, size_t *name_len, char *desc, size_t desc_cap,
						  size_t *desc_len, int *err) noexcept {
	int dummy = 0;
	if (!err)
		err = &dummy;
	*err = LEGACY_OK;
	if (!dl) {
		*err = LEGACY_BAD_ARGUMENT;
		return nullptr;
	}
	try {
		auto get = reinterpret_cast< mumblePluginFunc >(dlsym(dl, "getMumblePlugin"));
		if (!get) {
			*err = LEGACY_NO_ENTRY;
			return nullptr;
		}
		MumblePlugin *p = get();
		if (!p) {
			*err = LEGACY_NULL_PLUGIN;
			return nullptr;
		}
		if (p->magic != MUMBLE_PLUGIN_MAGIC) {
			*err = LEGACY_BAD_MAGIC;
			return nullptr;
		}
		if (!p->trylock || !p->unlock || !p->fetch) {
			*err = LEGACY_INCOMPLETE;
			return nullptr;
		}
		auto *h   = new Legacy;
		h->plugin = p;
		if (auto get2 = reinterpret_cast< mumblePlugin2Func >(dlsym(dl, "getMumblePlugin2"))) {
			MumblePlugin2 *p2 = get2();
			if (p2 && p2->magic == MUMBLE_PLUGIN_MAGIC_2 && p2->version == MUMBLE_PLUGIN_VERSION && p2->trylock)
				h->plugin2 = p2;
		}
		copy_out(utf8(p->shortname), name, name_cap, name_len);
		copy_out(utf8(p->description), desc, desc_cap, desc_len);
		return h;
	} catch (...) {
		*err = LEGACY_EXCEPTION;
		return nullptr;
	}
}

// Test hook: decode UTF-8 like the process map does. Writes up to `cap` code
// points to `out`; returns the full count.
size_t swimble_legacy_test_wide(const char *text, size_t len, uint32_t *out, size_t cap) noexcept {
	try {
		std::wstring w = wide(std::string(text ? text : "", text ? len : 0));
		for (size_t i = 0; i < w.size() && i < cap && out; ++i)
			out[i] = static_cast< uint32_t >(w[i]);
		return w.size();
	} catch (...) {
		return 0;
	}
}

// Test hook (Linux): Mumble's process name from an exe link target and a raw
// cmdline. Writes the UTF-8 name like copy_out; returns 0 elsewhere.
int swimble_legacy_test_process_name(const char *exe, size_t exe_len, const char *cmdline, size_t cmd_len, char *buf,
									 size_t cap, size_t *len) noexcept {
#ifdef __APPLE__
	(void) exe;
	(void) exe_len;
	(void) cmdline;
	(void) cmd_len;
	(void) buf;
	(void) cap;
	(void) len;
	return 0;
#else
	try {
		copy_out(linux_process_name(std::string(exe ? exe : "", exe ? exe_len : 0),
									std::string(cmdline ? cmdline : "", cmdline ? cmd_len : 0)),
				 buf, cap, len);
		return 1;
	} catch (...) {
		return 0;
	}
#endif
}

// 1 when the plugin exports a valid getMumblePlugin2 (process-map trylock).
int swimble_legacy_has_plugin2(void *handle) noexcept {
	auto *h = static_cast< Legacy * >(handle);
	return h && h->plugin2 ? 1 : 0;
}

// Try to link if unlinked, then fetch one sample.
//   vectors: 18 floats (avatar pos/front/top, camera pos/front/top)
//   returns 1 = sample written, 0 = not linked (or link lost: unlock called),
//          -1 = the plugin threw (now unlinked).
int swimble_legacy_fetch(void *handle, float *vectors, char *ctx, size_t ctx_cap, size_t *ctx_len, char *ident,
						 size_t ident_cap, size_t *ident_len) noexcept {
	auto *h = static_cast< Legacy * >(handle);
	if (!h || !vectors)
		return 0;
	std::lock_guard< std::mutex > guard(h->lock);
	try {
		if (!h->linked) {
			if (h->plugin2)
				h->linked = h->plugin2->trylock(process_map()) != 0;
			else
				h->linked = h->plugin->trylock() != 0;
			if (!h->linked)
				return 0;
		}
		std::string context;
		std::wstring identity;
		int ok = h->plugin->fetch(vectors, vectors + 3, vectors + 6, vectors + 9, vectors + 12, vectors + 15, context,
								  identity);
		if (!ok) {
			h->plugin->unlock();
			h->linked = false;
			return 0;
		}
		copy_out(context, ctx, ctx_cap, ctx_len);
		copy_out(utf8(identity), ident, ident_cap, ident_len);
		return 1;
	} catch (...) {
		h->linked = false;
		return -1;
	}
}

// 1 while linked.
int swimble_legacy_is_linked(void *handle) noexcept {
	auto *h = static_cast< Legacy * >(handle);
	if (!h)
		return 0;
	std::lock_guard< std::mutex > guard(h->lock);
	return h->linked ? 1 : 0;
}

// Unlink (calls the plugin's unlock when linked).
void swimble_legacy_unlink(void *handle) noexcept {
	auto *h = static_cast< Legacy * >(handle);
	if (!h)
		return;
	std::lock_guard< std::mutex > guard(h->lock);
	if (h->linked) {
		h->linked = false;
		try {
			h->plugin->unlock();
		} catch (...) {
		}
	}
}

// Unlink and free the shim handle (the library stays loaded).
void swimble_legacy_release(void *handle) noexcept {
	auto *h = static_cast< Legacy * >(handle);
	if (!h)
		return;
	swimble_legacy_unlink(handle);
	delete h;
}

} // extern "C"
