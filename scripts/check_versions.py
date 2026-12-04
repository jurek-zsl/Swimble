#!/usr/bin/env python3
"""Reject a release whose UI, iOS app and protocol advertise different app versions."""
from pathlib import Path
import re
root = Path(__file__).resolve().parent.parent
rust = re.search(r'^version = "([^"]+)"', (root / 'rust-core/Cargo.toml').read_text(), re.M).group(1)
project = (root / 'MacClient/project.yml').read_text()
versions = re.findall(r'CFBundleShortVersionString: "([^"]+)"', project)
if len(versions) != 2:
    raise SystemExit(f'Expected Swimble and SwimbleMobile CFBundleShortVersionString in project.yml, found {len(versions)}')
swift, ios = versions
if rust != swift:
    raise SystemExit(f'Version mismatch: Rust={rust}, app={swift}')
if ios != rust:
    raise SystemExit(f'Version mismatch: Rust={rust}, SwimbleMobile={ios}')
print(f'Versions match: {rust}')
