# iOS/iPadOS device checklist

Manual checks for a TestFlight or ad hoc build on real hardware. Test against a
Murmur server you control, with a second client (the Mac app is fine) to talk to.
Use an iPhone and an iPad where noted.

## Audio and background

- [ ] **Lock screen mid-call.** Connect, join a channel, lock the phone. Expected: you still hear the other client, and PTT/voice activation transmits when unlocked again; the app stays connected.
- [ ] **Phone call interruption.** Receive a call while connected. Expected: audio pauses; after the call ends, audio resumes without reconnecting and without a stuck-muted or stuck-talking state.
- [ ] **Siri.** Invoke Siri while connected and talking. Expected: voice stops; afterwards audio resumes. PTT is not left held.
- [ ] **AirPods connect/disconnect.** Connect AirPods mid-call, then remove them. Expected: audio follows the route; no crash, mic still works on the new route.
- [ ] **CarPlay (if available).** Connect to CarPlay audio mid-call. Expected: audio routes sensibly; app does not crash.
- [ ] **Speaker vs receiver.** Toggle the setting in Settings. Expected: playback moves between speaker and receiver while connected, including after an interruption.
- [ ] **Lower Other Audio While Connected.** Play music, connect, toggle the setting. Expected: the session restarts cleanly; with it on, other audio is ducked while connected.
- [ ] **Mic permission denied.** Deny microphone access (Settings, Swimble). Expected: a clear message, no crash, listening still works.

## Network

- [ ] **Wi-Fi to cellular handoff.** Connect on Wi-Fi, switch it off. Expected: status shows Reconnecting and the app reconnects within 120 seconds, or posts a Disconnected notification.
- [ ] **Reconnect wait.** Stop the Murmur server mid-session, then start it again. Expected: status shows Reconnecting, then Connected; in the background only one Disconnected banner appears per drop.

## Notifications

- [ ] **Permission prompt.** Fresh install: the prompt appears after the first successful connection, not at launch.
- [ ] **Background message notification.** Background the app and send a channel message from another client. Expected: a banner and an icon badge showing the unread count; opening the app clears the badge and delivered banners.
- [ ] **Mentions only.** Enable "Only When Mentioned". Expected: channel messages without your name stay silent; messages containing your name, and private messages, notify.

## iPad and input

- [ ] **Hardware keyboard Space-to-talk.** With a hardware keyboard, hold Space to talk and release. Expected: transmits while held and stops on release, also with a sheet open and when focus moves between text fields.
- [ ] **Second window / Split View / Stage Manager.** Open a second window or Split View. Expected: no duplicate connections; the one connection is shared and PTT does not stick.
- [ ] **Voice bar glass.** Expected: voice controls merge and morph smoothly when mute/deafen state changes.

## Certificates

- [ ] **Import a Mac certificate.** Export a `.p12` from the Mac app, import it on iOS (Settings, Certificate), connect to a server where that identity is registered. Expected: the server recognizes the same registered user; the fingerprint matches the Mac.
- [ ] **Wrong password / bad file.** Import with a wrong password. Expected: an error and the existing identity unchanged.
- [ ] **Export.** Export with a password and save to Files. Expected: the file imports back with an equal fingerprint.

## Mac regression (shared code changed)

- [ ] On the Mac app: PTT, mute, deafen, Dock badge, and re-recording the PTT shortcut all still work.
