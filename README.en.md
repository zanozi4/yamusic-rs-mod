<div align="center">

# Yandex Music RS

**Unofficial Yandex Music client in Rust: a single exe, using a fraction of the memory of the Electron app.**

[Русский](README.md) · **English**

[![Release](https://img.shields.io/github/v/release/zanozi4/yamusic-rs-mod?label=release&color=ffd60a&labelColor=1c1c1f)](https://github.com/zanozi4/yamusic-rs-mod/releases/latest)
![Windows 10 | 11](https://img.shields.io/badge/Windows-10%20%7C%2011-2b2b30?labelColor=1c1c1f)
[![GPL-3.0](https://img.shields.io/badge/license-GPL--3.0-2b2b30?labelColor=1c1c1f)](LICENSE)

</div>

## About

Yandex Music RS reproduces the interface of the desktop Yandex Music app, but is written in Rust
and draws its own window on the CPU — no Chromium and no JavaScript. It is a fork of
[`SpolzerMod/yamusic-rs`](https://github.com/SpolzerMod/yamusic-rs) v1.2.2 with a number of
additional features for everyday listening. Date of modifications: December 24, 2026.

The project is not affiliated with or supported by Yandex. You need your own Yandex account:
sign-in uses a code at [ya.ru/device](https://ya.ru/device), no password is sent to the app.

### Highlights

- **One file.** Portable exe around 30 MB, no installer or dependencies.
- **Low memory and CPU.** One process instead of seven, about 65 MB of RAM instead of ~850 MB
  for the official Electron client; fast startup and responsive scrolling.
- **Familiar interface.** The same fonts, colours, spacing and pages as the official app:
  colours and sizes are taken from its CSS, not eyeballed.
- **Privacy.** No analytics or telemetry. The token is encrypted with Windows DPAPI and sent
  only over HTTPS to `yandex.ru` and `yandex.net`.
- **Updates.** One request to this repository's releases at startup: when a new version is out,
  a banner offers an "Update" button (download, SHA-256 check, exe replacement). No 30-minute
  background polling.

## What differs from [`SpolzerMod/yamusic-rs`](https://github.com/SpolzerMod/yamusic-rs)

- **Any tracks, no censorship.** The **"FckCensor"** toggle in the "Yandex Music Mod" panel
  connects the open catalog of [`S4YN3X/F_ckCensor`](https://github.com/S4YN3X/F_ckCensor):
  removed tracks, albums and artist pages return to search, suggestions, "Popular", discography,
  playlists and playback via direct links. Replaced entries are marked "ОРИГ". Switching takes
  effect immediately without restarting.
- **No ads, no subscription.** The client shows no ads. "Extended mode" (experimental playback)
  in the same panel lets you play and download tracks in high quality, including FLAC, without an
  active Yandex Plus subscription. Off by default.

## Features

- "My Wave" with the vibe wheel and mood, character and language settings; "For You and Trends",
  chart, search and collection.
- Artist, album and playlist pages; renaming, cover, description and removing tracks from your
  own playlists.
- Full-screen player with synced lyrics: if Yandex has no lyrics, the client looks them up in
  the open [LRCLib](https://lrclib.net) database and shows them through the regular "Show lyrics"
  button.
- Track downloads with cover art and ID3 tags; by default to `Music\Яндекс Музыка`, the folder
  can be changed. FLAC is downloaded when lossless is available.
- 10-band equalizer, light and dark themes, Russian, English, Uzbek and Kazakh languages.
- "Listening to …" status in Discord: a single name "Яндекс Музыка" and one button linking to
  the track.
- Hiding the "Concerts" and "Books and podcasts" sections — independent toggles, both enabled
  by default.
- Auto-like for new tracks and importing likes from a public playlist link.
- Windows tray and autostart, always-on-top mini player, media keys, "Light" mode without
  animations.

The extra settings are collected in the **"Yandex Music Mod"** panel in the left navbar, above
the profile.

## Install

1. Download `yamusic-rs-mod.exe` from the [latest release](https://github.com/zanozi4/yamusic-rs-mod/releases/latest).
2. Put the file in any folder and run it. No installer is needed.
3. Enter the code shown by the app at [ya.ru/device](https://ya.ru/device).

> The exe isn't signed, so Windows SmartScreen may show a warning on first launch: choose
> "More info" → "Run anyway". The file's SHA-256 checksum is published on the release page.

Settings and cache are in `%APPDATA%\yamusic-rs\`, errors are written to
`%APPDATA%\yamusic-rs\log.txt`. To uninstall, delete the exe and, if you wish, that folder.

## Projects used

| Project | What was used |
| --- | --- |
| [`SpolzerMod/yamusic-rs`](https://github.com/SpolzerMod/yamusic-rs) | Base: Rust client v1.2.2, Slint/Skia interface, Yandex Music API layer. |
| [`S4YN3X/F_ckCensor`](https://github.com/S4YN3X/F_ckCensor) | Author of F_ckCensor: format and open catalog of original records `list_v2.json` used by the "FckCensor" toggle (data mirror: [`fcensor-data/FkCensorData`](https://github.com/fcensor-data/FkCensorData)). |
| [`HoleverGG/YandexMusicBetaMod`](https://github.com/HoleverGG/YandexMusicBetaMod) | Ideas for individual player and interface features from the JS mod for the desktop app. |
| [`Stephanzion/YandexMusicBetaMod`](https://github.com/Stephanzion/YandexMusicBetaMod) | Additional ideas for the client. |
| [`lrclib/lrclib`](https://github.com/lrclib/lrclib) | Open database of synced lyrics. |
| [`slint-ui/slint`](https://github.com/slint-ui/slint), [`rust-skia/rust-skia`](https://github.com/rust-skia/rust-skia) | UI description and CPU window rendering. |

## Building

You need Rust 1.95+ and Visual Studio Build Tools with the "Desktop development with C++"
component (MSVC and Windows SDK).

```bash
git clone https://github.com/zanozi4/yamusic-rs-mod
cd yamusic-rs-mod
cargo build --release
```

The resulting file is `target\release\yamusic-rs.exe`. Run `cargo test` before building.
If `skia-bindings` cannot download prebuilt binaries, point it to a local archive with
`SKIA_BINARIES_URL=file://C:/path/to/skia.tar.gz`.

## License

The code is licensed under [GNU GPL 3.0](LICENSE): modified versions you distribute must stay
under the same license and come with source. Copyright © 2026 Spolzer.

The gear in the logo is the Rust logo by the Rust Foundation, licensed under
[CC-BY 4.0](https://creativecommons.org/licenses/by/4.0/). Yandex fonts, icons and dictionaries
are not part of the repository: the client reads them from your computer or loads them from
music.yandex.ru.
