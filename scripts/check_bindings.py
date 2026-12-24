#!/usr/bin/env python3
"""Checks that built Rust libraries match the generated Swift bindings.

The app stops at launch when they differ, so find out at build time.
Usage: check_bindings.py <libmumble_core.a>...
"""
import re
import subprocess
import sys
from pathlib import Path

BINDINGS = Path(__file__).resolve().parent.parent / "MacClient/Generated/mumble_core.swift"
CHECKSUM = r"uniffi_mumble_core_checksum_\w+"


def library_checksums(library: str) -> dict[str, int]:
    """Each checksum function only returns a constant: `mov w0, #value`."""
    code = subprocess.run(["xcrun", "otool", "-arch", "arm64", "-tV", library],
                          capture_output=True, text=True, errors="replace", check=True).stdout
    found = re.finditer(rf"^_({CHECKSUM}):\n(?:.*\n){{0,2}}?.*?mov\s+w0, #(0x[0-9a-f]+|\d+)", code, re.M)
    return {match[1]: int(match[2], 0) for match in found}


def main() -> int:
    expected = {name: int(value) for name, value in re.findall(rf"({CHECKSUM})\(\) != (\d+)", BINDINGS.read_text())}
    if not expected:
        print(f"No checksums found in {BINDINGS}", file=sys.stderr)
        return 1
    failed = False
    for library in sys.argv[1:]:
        actual = library_checksums(library)
        wrong = sorted(name.split("_checksum_")[1] for name, value in expected.items() if actual.get(name) != value)
        if wrong:
            failed = True
            print(f"{library} does not match the Swift bindings: {', '.join(wrong)}\n"
                  "Run scripts/build_bridge.sh. If it persists, a function differs between platforms "
                  "(its documentation counts too).", file=sys.stderr)
        else:
            print(f"{library}: matches the Swift bindings ({len(expected)} checksums)")
    return failed


if __name__ == "__main__":
    sys.exit(main())
