<img src="build/icon.svg" width="112" alt="">

# Mothtune

A local music player for Linux, Windows and Android.

- Plays the music files you already have and keeps your folder structure as it is
- Play counts, ratings, statistics, playlists and smart playlists
- Lyrics, equalizer, crossfade and loudness matching
- Shows what is playing to the system: media keys, lock screen, MPRIS
- Optional sync of play counts, ratings and playlists between your devices through your own Google Drive

The audio and library engine is written in Rust (with FFmpeg, TagLib and SQLite).
The desktop app uses Electron and React, the Android app Kotlin and Compose.

## Redline theme (fork addition)

This fork adds **Redline**, a look for the desktop app (Windows and Linux) with
cut-out lettering for page titles, a black sidebar with a yellow star-point edge, a red Now Playing panel
and a taped cover print that drops in when the song changes. It only restyles the
interface; the Rust engine, library, play counts and settings are unchanged.

### Desktop (Windows and Linux)

![Library and Now Playing panel](docs/screenshots/desktop-library.png)

| Statistics | Lyrics |
| --- | --- |
| ![Statistics page](docs/screenshots/desktop-statistics.png) | ![Lyrics panel](docs/screenshots/desktop-lyrics.png) |

### Android

| Now playing | Queue | Lyrics | Settings |
| --- | --- | --- | --- |
| ![Player](docs/screenshots/android-playing.png) | ![Queue](docs/screenshots/android-queue.png) | ![Lyrics](docs/screenshots/android-lyrics.png) | ![Settings](docs/screenshots/android-settings.png) |

The songs, artists and covers in these pictures are made up.

### About the theme

- Pick the look under **Settings → Interface → Theme**: *Redline* (default in
  this fork) or *Mothtune* (the original look). The choice is saved with your UI
  settings like any other preference.
- The Android app has it too: cut-out page titles, a red player with the taped
  print and the star-point edge above the mini player. Switch it under **Settings →
  Appearance → Look**. The code is in `Redline.kt`. This fork's app has its own ID
  (`io.github.lkaaby.mothtune`), so it installs next to the original.
- The desktop theme lives in `src/theme/` and is scoped to `html[data-theme="redline"]`;
  `src/styles.css` is untouched.
- The moth-mask crest, cut-out lettering and all CSS are original work for this
  fork. Anton and Archivo Black are bundled locally from Fontsource under the
  SIL Open Font License. No Atlus / Persona art, fonts or audio are used.

## Building

See [BUILD.txt](BUILD.txt). Design notes are in [ASSUMPTIONS.txt](ASSUMPTIONS.txt).

## License

Copyright (C) 2026 MedInstead

Mothtune is free software under the [GNU General Public License, version 3](LICENSE).
It comes without any warranty.

Modifications in this fork (the Redline theme, 2026) are released under the same license.
