#!/bin/bash
# Starts sound, screen and Mumble, connected to $SERVER (host:port) as "Original".
set -e
mkdir -p -m 700 "$XDG_RUNTIME_DIR"
pulseaudio --daemonize --exit-idle-time=-1 --disallow-exit 2>/dev/null
# What is played into "mic" is what Mumble's microphone hears; "ears" gets what Mumble plays.
pactl load-module module-null-sink sink_name=mic rate=48000 channels=1 >/dev/null
pactl load-module module-null-sink sink_name=ears rate=48000 channels=2 >/dev/null
pactl set-default-sink ears; pactl set-default-source mic.monitor
Xvfb :9 -screen 0 1280x900x24 >/dev/null 2>&1 &
until xdpyinfo >/dev/null 2>&1; do sleep 0.1; done

# Settings and a certificate as after the first-run wizards, and the test server's
# certificate already approved.
server="${SERVER:-127.0.0.1:64738}"
data=~/.local/share/Mumble/Mumble settings=~/.config/Mumble/Mumble
mkdir -p "$data" "$settings" ~/Documents; cd /tmp
openssl req -x509 -newkey rsa:2048 -nodes -days 30 -subj "/CN=Original" -keyout key.pem -out cert.pem 2>/dev/null
certificate=$(openssl pkcs12 -export -in cert.pem -inkey key.pem -passout pass: | base64 -w0)
link=$(find /usr/lib -path '*/mumble/plugins/liblink.so')
cat > "$settings/mumble_settings.json" <<JSON
{
  "settings_version": 1,
  "mumble_has_quit_normally": true,
  "certificate": "$certificate",
  "audio": {"input_system": "PulseAudio", "output_system": "PulseAudio", "transmit_mode": "PTT", "noise_cancel_mode": "Off", "echo_cancel_mode": "Disabled"},
  "misc": {"audio_wizard_has_been_shown": true, "database_location": "$data/mumble.sqlite"},
  "positional_audio": {"enable_positional_audio": true, "transmit_position": true},
  "plugins": {"$(printf %s "$link" | sha1sum | cut -c1-40)": {"path": "$link", "enabled": true, "positional_data_enabled": true, "keyboard_monitoring_allowed": false}},
  "network": {"check_for_updates": false, "check_for_plugin_updates": false, "send_usage_statistics": false}
}
JSON
digest=$(openssl s_client -connect "$server" </dev/null 2>/dev/null | openssl x509 -noout -fingerprint -sha1 | sed 's/.*=//; s/://g' | tr A-F a-f)
sqlite3 "$data/mumble.sqlite" "CREATE TABLE cert (id INTEGER PRIMARY KEY AUTOINCREMENT, hostname TEXT, port INTEGER, digest TEXT); INSERT INTO cert (hostname, port, digest) VALUES ('${server%:*}', ${server##*:}, '$digest');"
mumble "mumble://Original@$server/" &
exec sleep infinity
