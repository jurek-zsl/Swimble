# Getting help

| You want to | Go to |
| --- | --- |
| Install Swimble | [README: installation](README.md#requirements-and-installation) |
| Find out what it can do | [README: capabilities](README.md#capabilities) |
| Report a bug, suggest a feature or ask something | [New issue](https://github.com/jurek-zsl/Swimble/issues/new/choose) |
| Report a security problem | [Security policy](SECURITY.md) |
| Write a plugin | [Plugin author guide](PLUGINS.md) |
| Change the code or a translation | [Contributing](CONTRIBUTING.md) |

## Try this first

**Nobody hears you.** Check System Settings ▸ Privacy & Security ▸ Microphone. Then look at the transmission mode in **Audio Input**: with push-to-talk you need a shortcut, with voice activation your voice must pass the threshold. The server can also mute you or not let you speak in a channel.

**A shortcut does nothing in other apps.** Allow Swimble in System Settings ▸ Privacy & Security ▸ Accessibility.

**You hear nobody.** Check that you aren't deafened, and which device is selected in **Audio Output**. **Play Test Sound** there works without a server.

**Voice breaks up or never arrives.** Your network may block UDP. Swimble falls back to TCP by itself; you can also turn on **Send voice through TCP** in the **Network** settings.

**Swimble stops at a certificate warning.** Private servers often use a self-signed certificate. Compare the fingerprint with the one the server's owner gives you before you approve it. Be careful if a server you approved earlier suddenly has another one.

**A plugin makes Swimble crash at launch.** Hold Option while opening Swimble to skip plugins.

## The log

**Help ▸ Developer Console** on the Mac shows connection, audio and plugin problems. **Copy All** copies it for a bug report. It has no passwords or messages, but it can name your server.
