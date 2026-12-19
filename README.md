<h1 align="center">riff</h1>

<h3 align="center">A quiet music player for the collection you already own.</h3>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-blue" alt="Apache 2.0 license"></a>
  <a href="https://github.com/strawberry-choco/riff/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/strawberry-choco/riff/ci.yml?branch=master&label=CI" alt="Build status"></a>
</p>

<p align="center">
  <img src="docs/assets/readme/library.png" alt="riff's library: artists, albums and tracks in one row of columns, with cover art and a detail inspector" width="900">
  <br>
  <em>riff browsing a demo library. The artists and albums in these screenshots are invented for testing.</em>
</p>

riff plays the music on your disks. Point it at your folders (an internal drive, an external SSD, a share mounted from the NAS) and it builds one library out of all of them: cover art, tags, search, playlists, and standard transport controls. It runs fully offline, with no account, no upload, and no subscription.

It is for people who treat their music as a collection: those who tag their own files, keep a playlist for every mood, and would rather not create an account to play a FLAC.

https://github.com/user-attachments/assets/a5ce0d1d-9e03-430f-8e3e-e789ed3ce1bf

<p align="center">
  <em>riff in 37 seconds: the library, search, Now Playing, and playlists, completely offline.</em>
</p>

## Get riff

No packaged build has been published yet. riff is pre-1.0, so the only way to run it is to [build it from source](#building-from-source).

On first run:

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

**Background playback.** On Windows and macOS, closing the window keeps playback running, and the tray menu holds play/pause, next, and previous. The app works from the keyboard, with a visible focus ring and a high-contrast theme.

Plays MP3, FLAC, AAC (M4A), Opus, OGG Vorbis, and WAV.

<p align="center">
  <img src="docs/assets/readme/playlist-queue.png" alt="A playlist called Night Drive open in riff, with the queue panel showing what is up next" width="440">
  &nbsp;&nbsp;
  <img src="docs/assets/readme/now-playing.png" alt="riff's Now Playing view: large cover art, full metadata, and the up-next list" width="440">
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
| Linux | No tray, by design: closing the window quits. Adding a folder uses a text field with validation and autocomplete instead of a native dialog. |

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
