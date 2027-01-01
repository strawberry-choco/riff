# riff — a quiet collection manager for the music you already own

riff catalogs 100,000 to a million tracks across every drive you own — internal, external, a share on the NAS — into one local record. It never uploads anything, and it never touches a file unless you ask.

**Free · Apache-2.0 · macOS, Windows, Linux**

The website's tour video shows the library, search, playback and playlists, all offline.

> This is the Markdown version of the riff website at <https://strawberry-choco.github.io/riff/>. The site's LLM index is [llms.txt](llms.txt); the claims here follow the repository's product docs.

## One record. Every drive.

riff catalogs what is on disk into one local store — artists, albums, tracks, playlists, play history and everything it derives from the audio. The library opens from that record, not by walking your drives again.

- **Built for the hoard.** Designed for 100,000 to a million tracks and 5–20 TB. A large archive scans in batches, and the library stays usable while the scan runs.
- **Seven formats, decoded as they are.** MP3, FLAC, AAC (M4A, including ALAC), Opus, OGG Vorbis and WAV. Decode only — no encoding, ripping or conversion.
- **Read-only until you say otherwise.** No scan, measurement or analysis writes to an audio file. Tag edits and ReplayGain live in the store; the one file action is moving selected copies to the Trash, after confirmation.
- **Nothing leaves your machine.** No account, no telemetry, no phone-home, no online lookups. Everything riff knows about your collection stays on your machine.

## Evidence, not verdicts.

The Fidelity Pass inspects the audio inside each file and records what it finds: clipping, truncation, FLAC checksum mismatches, possible transcodes. Findings are facts and possible readings — riff never labels a file "fake".

Each finding is recorded with its evidence, such as a FLAC checksum mismatch where the STREAMINFO MD5 differs from the decoded audio, or a run of consecutive samples at full scale at a given timestamp.

## Duplicates by the audio, not the tags.

Duplicate Tracks fingerprints the recording itself, so the same song matches across formats and encodings. Review the groups, choose the copies to keep, then confirm the move to the system Trash.

## An absent drive is still part of the collection.

Internal disks, external drives and a NAS share are Library Paths in the same store. A removable disk that comes back at a different mount point is relinked only through one explicit, previewed confirmation.

## It still plays the music.

Gapless playback across an album, optional ReplayGain 2, shuffle and repeat, an explicit queue, playlists and smart lists. Close the window and playback keeps running from the tray.

## Download

riff is free and open source. The install notes cover installation on macOS, Windows and Linux. See the [release notes](https://github.com/strawberry-choco/riff/releases) for what changed in each published build.

The links below are the version-less aliases the release publishes beside every versioned file, so each follows whichever release GitHub marks latest. GitHub never marks a pre-release as latest, so while only pre-releases exist these links return 404; the [Releases page](https://github.com/strawberry-choco/riff/releases) lists the versioned files that are published.

| Platform | Download | Install notes |
|---|---|---|
| macOS | [Universal .dmg](https://github.com/strawberry-choco/riff/releases/latest/download/riff-macos-universal.dmg) | [Install notes](https://github.com/strawberry-choco/riff#macos) |
| Windows | [x86-64 setup .exe](https://github.com/strawberry-choco/riff/releases/latest/download/riff-windows-x86_64-setup.exe) | [Install notes](https://github.com/strawberry-choco/riff#windows) |
| Linux | [Portable .tar.gz](https://github.com/strawberry-choco/riff/releases/latest/download/riff-linux-x86_64.tar.gz) · [.deb](https://github.com/strawberry-choco/riff/releases/latest/download/riff-linux-x86_64.deb) · [.rpm](https://github.com/strawberry-choco/riff/releases/latest/download/riff-linux-x86_64.rpm) · [.flatpak](https://github.com/strawberry-choco/riff/releases/latest/download/riff-linux-x86_64.flatpak) | [Install notes](https://github.com/strawberry-choco/riff#linux) |

---

The Fidelity Passport, duplicate group and Library Path rows shown on the website are synthetic demo data, not a real library.

A local-first collection manager. Your files stay your files.

- [riff on GitHub](https://github.com/strawberry-choco/riff)
- [Install notes](https://github.com/strawberry-choco/riff#download-and-install)
- [Release notes](https://github.com/strawberry-choco/riff/releases)
- [Apache-2.0 license](https://github.com/strawberry-choco/riff/blob/master/LICENSE)
