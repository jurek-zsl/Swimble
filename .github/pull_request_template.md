## What and why

<!-- What changes for the user, and why? Link the issue: "Fixes #123". -->

## How it was tested

<!-- Commands you ran, devices and server versions you tried. Add screenshots for visible changes. Say what you could not test. -->

## Checklist

Delete what doesn't apply. See [CONTRIBUTING.md](https://github.com/jurek-zsl/Swimble/blob/main/CONTRIBUTING.md) for the commands.

- [ ] Rust: `cargo fmt`, Clippy and the tests pass
- [ ] Protocol: tested against a local Murmur server
- [ ] Swift: the Mac app builds and its tests pass
- [ ] `MacClient/Shared/` or Rust exports: the iOS app builds too
- [ ] Rust exports or `project.yml`: ran `./scripts/build_bridge.sh` and committed the generated files
- [ ] New or changed texts: ran `./scripts/update_strings.sh`
- [ ] Dependencies: ran `./scripts/third_party.py`
- [ ] README, PLUGINS.md or TO-DO.md updated
