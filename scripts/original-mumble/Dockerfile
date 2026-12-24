# The original Mumble client with a virtual screen and sound card.
FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
RUN apt-get update -qq && apt-get install -y -qq --no-install-recommends \
      mumble xvfb xauth pulseaudio pulseaudio-utils sox sqlite3 openssl xdotool xclip imagemagick x11-utils procps iproute2 iptables >/dev/null \
 && find /usr/lib -path '*/mumble/plugins/*' ! -name liblink.so -type f -delete \
 && rm -rf /var/lib/apt/lists/* && useradd -m -u 1000 mumble
USER mumble
WORKDIR /home/mumble
ENV DISPLAY=:9 HOME=/home/mumble XDG_RUNTIME_DIR=/tmp/run QT_QPA_PLATFORM=xcb
COPY start.sh game.pl /
CMD ["bash", "/start.sh"]
