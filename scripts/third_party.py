#!/usr/bin/env python3
"""Lists everything that ships inside Swimble besides its own code.

Writes MacClient/Shared/ThirdPartyNotices.txt, which both apps bundle, and the
CycloneDX inventory sbom.cdx.json. With --check it writes nothing and fails when
either is out of date.
"""
import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CORE = ROOT / "rust-core"
NOTICES = ROOT / "MacClient/Shared/ThirdPartyNotices.txt"
SBOM = ROOT / "sbom.cdx.json"
TARGETS = ["aarch64-apple-darwin", "x86_64-apple-darwin", "aarch64-apple-ios"]
LICENSE_FILE = re.compile(r"^(license|licence|copying|notice|unlicense|copyright)", re.I)
# Licenses that need nothing but their notices. Anything else must be looked at by a person.
KNOWN = {"MIT", "Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "ISC", "Zlib", "Unicode-3.0", "MPL-2.0", "MIT-0", "CC0-1.0", "0BSD",
         "Unlicense", "CDLA-Permissive-2.0", "Apache-2.0 WITH LLVM-exception"}
MIT = """Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE."""


def linked_crates():
    """The crates in the finished library: not tests, build scripts or macros."""
    crates = {}
    for target in TARGETS:
        out = subprocess.run(["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target],
                             cwd=CORE, check=True, capture_output=True, text=True).stdout
        data = json.loads(out)
        packages = {p["id"]: p for p in data["packages"]}
        nodes = {n["id"]: n for n in data["resolve"]["nodes"]}
        root = data["resolve"]["root"]
        waiting, seen = [root], set()
        while waiting:
            current = waiting.pop()
            if current in seen:
                continue
            seen.add(current)
            for dep in nodes[current]["deps"]:
                is_macro = any("proc-macro" in t["kind"] for t in packages[dep["pkg"]]["targets"])
                if not is_macro and any(k["kind"] is None for k in dep["dep_kinds"]):
                    waiting.append(dep["pkg"])
        for key in seen - {root}:
            crates[(packages[key]["name"], packages[key]["version"])] = packages[key]
    return [crates[key] for key in sorted(crates)]


def expression(package):
    return (package["license"] or "").replace("/", " OR ")


def texts_of(package):
    folder = Path(package["manifest_path"]).parent
    files = sorted(f for f in folder.iterdir() if f.is_file() and LICENSE_FILE.match(f.name))
    texts = [f.read_text(encoding="utf-8", errors="replace") for f in files]
    if texts:
        return texts
    # Some crates name their license but don't include it.
    authors = ", ".join(re.sub(r"\s*<[^>]*>", "", a) for a in package["authors"]) or f"the {package['name']} authors"
    if "MIT" in expression(package):
        return [f"Copyright (c) {authors}\n\n{MIT}"]
    if expression(package) == "MPL-2.0":
        return [(ROOT / "scripts/licenses/MPL-2.0.txt").read_text()]
    sys.exit(f"{package['name']} includes no license text; add one to scripts/third_party.py")


def opus():
    script = (ROOT / "scripts/build_opus.sh").read_text()
    return re.search(r"OPUS_VERSION=(\S+)", script)[1], re.search(r"OPUS_SHA256=(\S+)", script)[1]


def build():
    crates = linked_crates()
    for package in crates:
        names = {n.strip() for n in re.split(r" OR | AND |[()]", expression(package)) if n.strip()}
        if not names or names - KNOWN:
            sys.exit(f"Look at the license of {package['name']} {package['version']} first: {package['license']}")
    opus_version, opus_hash = opus()

    texts = {}
    def add(text, user):
        text = "\n".join(line.rstrip() for line in text.replace("\r\n", "\n").strip("\n\f ").split("\n"))
        # The same license with other line breaks is the same license.
        texts.setdefault(" ".join(text.split()), (text, []))[1].append(user)
    add((ROOT / "scripts/licenses/Opus.txt").read_text(), f"Opus {opus_version}")
    add((CORE / "proto/LICENSE.mumble").read_text(), "Mumble protocol definitions and plugin interface")
    for package in crates:
        for text in texts_of(package):
            add(text, f"{package['name']} {package['version']}")

    lines = ["Swimble includes the software below. Each part belongs to its authors and is used", "under its own license, given after the list.", "",
             "Source code: https://crates.io/crates/<name>/<version> for the Rust crates (also for", "the ones under the Mozilla Public License, which Swimble uses unchanged),",
             "https://opus-codec.org for Opus and https://github.com/mumble-voip/mumble for Mumble.", "",
             f"Opus {opus_version}: BSD-3-Clause", "Mumble protocol definitions and plugin interface: BSD-3-Clause"]
    lines += [f"{p['name']} {p['version']}: {expression(p)}" for p in crates]
    for text, users in texts.values():
        lines += ["", "=" * 80, ", ".join(dict.fromkeys(users)), "=" * 80, "", text]

    # Apple's Python has no TOML reader; these fields always look the same.
    lock = (CORE / "Cargo.lock").read_text()
    hashes = {(name, version): checksum for name, version, checksum in
              re.findall(r'name = "([^"]+)"\nversion = "([^"]+)"\nsource = "[^"]+"\nchecksum = "([0-9a-f]{64})"', lock)}
    components = [{"type": "library", "name": "opus", "version": opus_version, "licenses": [{"license": {"id": "BSD-3-Clause"}}],
                   "hashes": [{"alg": "SHA-256", "content": opus_hash}], "purl": f"pkg:generic/opus@{opus_version}"}]
    for p in crates:
        component = {"type": "library", "name": p["name"], "version": p["version"], "licenses": [{"expression": expression(p)}],
                     "purl": f"pkg:cargo/{p['name']}@{p['version']}"}
        if checksum := hashes.get((p["name"], p["version"])):
            component["hashes"] = [{"alg": "SHA-256", "content": checksum}]
        components.append(component)
    version = re.search(r'^version = "([^"]+)"', (CORE / "Cargo.toml").read_text(), re.M)[1]
    sbom = {"bomFormat": "CycloneDX", "specVersion": "1.6", "version": 1,
            "metadata": {"component": {"type": "application", "name": "Swimble", "version": version}}, "components": components}
    return {NOTICES: "\n".join(lines) + "\n", SBOM: json.dumps(sbom, indent=1) + "\n"}, len(crates)


def main():
    files, count = build()
    stale = [path for path, text in files.items() if not path.exists() or path.read_text() != text]
    if "--check" in sys.argv[1:]:
        if stale:
            sys.exit("Run scripts/third_party.py: out of date: " + ", ".join(str(p.relative_to(ROOT)) for p in stale))
    else:
        for path in stale:
            path.write_text(files[path])
    print(f"{count} crates and Opus: {'up to date' if not stale else 'updated'}")


main()
