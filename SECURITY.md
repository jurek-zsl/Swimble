# Security

## Reporting a vulnerability

Please report it privately with [this form](https://github.com/jurek-zsl/Swimble/security/advisories/new), not in a public issue. You need a GitHub account; only the maintainers see the report.

Include the Swimble version, what an attacker could do, and how to reproduce it. Leave out real passwords, private keys and `.p12` files.

You will get an answer in the report itself. Once a fix is released, the report can be published with credit to you, if you want it.

## Supported versions

Only the [latest release](https://github.com/jurek-zsl/Swimble/releases/latest) gets fixes. On the Mac, update with **Swimble ▸ Check for Updates…**.

## What counts

Examples of what we want to hear about:

- Reading or changing voice, chat or credentials that should be protected
- Getting around the certificate check or the approval of a server's fingerprint
- A server or another user crashing Swimble or running code through it
- Installing an update that wasn't signed by the developer
- A plugin running without having been trusted

Not a vulnerability by itself: what a plugin does **after** you trusted it. Plugins run with Swimble's full privileges; see the [plugin guide](PLUGINS.md#1-overview-and-security-model).

Problems in the Mumble server or the original client belong to the [Mumble project](https://github.com/mumble-voip/mumble/security).

How Swimble protects connections and credentials is described in the [README](README.md#security-and-identity).
