<h1 align="center">riff</h1>

<h3 align="center">A quiet music player for the collection you already own.</h3>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-blue" alt="Apache 2.0 license"></a>
  <a href="https://github.com/strawberry-choco/riff/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/strawberry-choco/riff/ci.yml?branch=master&label=CI" alt="Build status"></a>
</p>

riff plays the music on your disks. Point it at your folders (an internal drive, an external SSD, a share mounted from the NAS) and it builds one library out of all of them: cover art, tags, search, playlists, and standard transport controls. It runs fully offline, with no account, no upload, and no subscription.

It is for people who treat their music as a collection: those who tag their own files, keep a playlist for every mood, and would rather not create an account to play a FLAC.

https://github.com/user-attachments/assets/a5ce0d1d-9e03-430f-8e3e-e789ed3ce1bf

<p align="center">
  <em>riff in 37 seconds: the library, search, Now Playing, and playlists, completely offline.</em>
</p>

## Download and install

Download the file for your platform from [GitHub Releases](https://github.com/strawberry-choco/riff/releases). Every release is a pre-1.0 build with unsigned binaries. Newer releases publish these files:

| Platform | File |
|---|---|
| macOS, Apple silicon and Intel | `riff-<tag>-macos-universal.zip` |
| Linux, x86-64, portable | `riff-<tag>-linux-x86_64.tar.gz` |
| Linux, Debian and Ubuntu | `riff-<tag>-linux-x86_64.deb` |
| Linux, Fedora and openSUSE | `riff-<tag>-linux-x86_64.rpm` |
| Linux, Flatpak | `riff-<tag>-linux-x86_64.flatpak` |
| Windows, x86-64 | `riff-<tag>-windows-x86_64-setup.exe` |

`<tag>` is the release tag, so every file name starts with `riff-` followed by that tag. The first release, v0.1.0, used earlier formats for macOS and Windows. To build from source instead, see [Building from source](#building-from-source).

### Windows

The `setup.exe` is a per-user installer. Run it to install riff with a Start menu shortcut and an Installed apps entry; it needs no administrator rights and upgrades in place.

The Windows installer is unsigned, so SmartScreen warns the first time. Choose **More info**, then **Run anyway**. Only a code-signing certificate removes that warning, and riff does not have one.

### macOS

Newer releases ship a universal `riff.app` for Apple silicon and Intel in a zip; the first release shipped per-architecture disk images (`.dmg`). Open the download and drag riff into Applications, then clear the quarantine from the installed app:

```bash
xattr -dr com.apple.quarantine /Applications/riff.app
```

The app is ad-hoc signed but not identified with Apple, so Gatekeeper blocks the first launch. To clear the block without Terminal, launch riff once and let it fail, then open **System Settings** → **Privacy & Security**, scroll to the blocked app, and choose **Open Anyway**. That button only appears for about an hour after a blocked launch.

### Linux

riff needs GTK 4.14 or newer and ALSA. Debian 13 and Ubuntu 24.04 include both. On GNOME, the tray icon needs the AppIndicator extension.

**Debian or Ubuntu.** Install the `.deb`:

```bash
sudo apt install ./riff-<tag>-linux-x86_64.deb
```

It installs `/usr/bin/riff`, the desktop entry, icon and AppStream metadata, and pulls in GTK 4 and ALSA as dependencies.

**Fedora or openSUSE.** Install the `.rpm`:

```bash
sudo dnf install ./riff-<tag>-linux-x86_64.rpm
```

On openSUSE use `sudo zypper install ./riff-<tag>-linux-x86_64.rpm` instead.

**Flatpak.** With [Flatpak and the Flathub remote](https://flathub.org/setup) configured:

```bash
flatpak install --user ./riff-<tag>-linux-x86_64.flatpak
flatpak run io.github.strawberry_choco.riff
```

The Flatpak ID uses an underscore because Flatpak permits a hyphen only in the last component of an ID; the underscore is Flathub's spelling of a hyphenated GitHub owner. The bundle uses the GNOME 51 runtime, which Flatpak fetches from Flathub when it is missing. It grants riff access to host files so the typed folder picker can index and tag-edit any folder, including external drives and mounts; it also allows audio, desktop notifications and the tray. It has no network permission. riff's library store lives in the app's Flatpak data directory.

**Portable archive.** Extract the `.tar.gz`, keep the `nsh` folder beside the `riff` executable, and run it:

```bash
tar -xzf riff-<tag>-linux-x86_64.tar.gz
./riff/riff
```

### First run

1. Click **Add folder** at the foot of the sidebar and pick the directory your music lives in. Add as many as you have.
2. Let the first scan finish. A folder takes a few seconds, a large archive takes longer, and the library is usable the whole time.
3. Press play.

## What it's like

**Your files stay your files.** riff only indexes what is on disk. It never copies, converts, renames, or reorganizes files, and removing a library folder deletes its index entries without touching the files themselves.

**Folder watching.** With folder watching on, a new album dropped into a directory appears a couple of seconds later. Deleted files leave the index too, so search never points at missing files.

**Fast launch.** The library is indexed once into a local store, so riff opens to a browsable collection without walking your drives again.

**Browsing.** Artists drill into albums and tracks, Genres into artists, albums, and tracks, and Folders mirrors your disk. `Ctrl+K` focuses the search box from anywhere in the app, filtering the open view by artist, album, or track.

**Playlists.** Create named playlists, add tracks from any listing, reorder them, and rename them. A track whose file has gone missing stays visible and struck through, and is skipped during playback.

**Discovery and smart lists.** riff builds discovery lists in the sidebar from your play history, and you can write your own smart playlists from rules over tags and play history. Membership is computed locally. [docs/product/features.md](docs/product/features.md) covers both in full.

**Continuous playback.** Gapless playback across an album, plus optional ReplayGain so quiet and loud tracks play at the same level. A built-in ReplayGain pass can measure tracks and write the tags.

**Tag editing.** Right-click a track to edit its title, artist, album, genre, year, or track number. riff writes the tag into the file and updates the library without a rescan. Editing an album's readout applies to its whole set of tracks at once.

**Compilations.** Albums group by *album artist*, so a various-artists release stays one album instead of scattering across the library.

**Background playback.** On Windows, macOS, and Linux, closing the window keeps playback running, and the tray menu holds show, play/pause, next, and previous. On GNOME, the tray needs the AppIndicator extension. The app works from the keyboard, with a visible focus ring and a high-contrast theme.

Plays MP3, FLAC, AAC (M4A), Opus, OGG Vorbis, and WAV.

<p align="center">
  <img src="docs/assets/readme/playlist-queue.png" alt="A playlist called Night Drive open in riff, with the queue panel showing what is up next" width="440">
  &nbsp;&nbsp;
  <img src="docs/assets/readme/now-playing.png" alt="riff's Now Playing view: large cover art, full metadata, and the up-next list" width="440">
  <br>
  <em>The artists and albums in these screenshots are invented for testing.</em>
</p>

## Who riff is not for

- **No streaming.** No Spotify, no online catalog, no internet radio, no HTTP streams.
- **No cloud and no sync.** Your library lives on one machine. A NAS share works because your operating system shows it as a folder.
- **No accounts, no telemetry, no phone-home.** There are no privacy settings to turn off because none of it exists.
- **No artwork or metadata lookup.** Tags and covers come from your files, the way you wrote them.
- **No DRM files, CDs, or conversion.** riff decodes audio but cannot rip CDs, convert files, or burn discs.

Features that are deferred rather than built, such as an equalizer and lyrics display, are listed under [Deferred / Future](docs/product/features.md#deferred--future) in the feature catalog.

## Your listening stays yours

Your library, playlists, play history, and settings live in one file in your application-data folder. Nothing leaves your machine. Delete that file and riff rebuilds everything from your folders.

## Platform notes

| Platform | What is different |
|---|---|
| Windows, macOS | System tray: closing the window keeps playback running, and the tray menu carries transport and Quit. Native folder picker. |
| Linux | System tray is a StatusNotifierItem: KDE Plasma hosts it natively, and GNOME needs the AppIndicator extension. Closing the window keeps playback running. Adding a folder uses a text field with validation and autocomplete instead of a native dialog. |

## Building from source

riff is a Rust workspace. You need Rust 1.97 or newer, a C toolchain, and on Linux the development headers listed in [CONTRIBUTING.md](CONTRIBUTING.md).

```bash
git clone https://github.com/strawberry-choco/riff
cd riff
cargo run
```

## Contributing

[CONTRIBUTING.md](CONTRIBUTING.md) has the prerequisites, the build and verify commands, and the pull request checklist. Bug reports and feature requests go to [the issue tracker](https://github.com/strawberry-choco/riff/issues). [docs/README.md](docs/README.md) indexes the product specs, the architecture reference, and the engineering conventions.

riff stays offline, so features that would need a server, an account, or a network call are out of scope. [docs/product/decisions/001-offline-first.md](docs/product/decisions/001-offline-first.md) records why.

## License

riff is licensed under the Apache License 2.0; see [LICENSE](LICENSE).

It ships with the [Inter](crates/riff-gui-nsh/assets/fonts/Inter-LICENSE-OFL.txt) typeface (SIL Open Font License) and [Lucide](crates/riff-gui-nsh/assets/icons/LICENSE-Lucide.txt) icons (ISC license). Both are embedded in the executable.
