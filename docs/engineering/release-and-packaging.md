# Release and Packaging

This document describes how riff is built for distribution. For the development build workflow, see [development-setup.md](./development-setup.md); for the feature catalog the release ships, see [../product/features.md](../product/features.md).

riff is a Cargo workspace that compiles to one frontend binary (`riff` in `riff-gui-nsh`). The artifact shape is nsh's: `nsh package --target <slug>` writes `.nsh/out/riff/` with the executable, its `nsh/` folder, the desktop entry and icon, plus a zip and (on Windows) an Inno Setup script. The release workflow archives that output under the stable asset name per platform: a zip for Windows and macOS, a tarball for Linux, and three Linux package wrappers (`.deb`, `.rpm`, `.flatpak`) built by `packaging/linux/package.sh`. There is no code signing, and that omission is deliberate. The README's [Download and install](../../README.md#download-and-install) section states the per-platform caveats. macOS keeps its ad-hoc-signed `.app` bundle inside the zip.

## The release pipeline

Distribution is automated. `.github/workflows/release.yml` runs on a pushed tag and does everything from version check to published GitHub release, so nobody builds a distributable binary on a laptop.

### Trigger

The workflow triggers on `push` to a tag matching `v*`. The tag is the only input: the artifact names, the release title, and the release notes header are all derived from `github.ref_name`. No version string is written literally anywhere in the workflow, so cutting `0.3.0` is a change to one line in `Cargo.toml` and one tag, not an edit to CI.

### The version guard

The first job, `verify`, compares the pushed tag against the workspace version and exits non-zero on a mismatch, before any build starts. The version is read with `cargo metadata --no-deps`, piped to a parser, **not** by grepping a manifest: the version is single-sourced in `[workspace.package]` and every member inherits it with `version.workspace = true`, so no member manifest contains a literal `version = "..."` any more and a grep-based guard would match nothing and pass vacuously.

The rule is that the tag is `v` plus the workspace version, optionally followed by a SemVer pre-release and/or build suffix (`v0.1.0`, `v0.1.0-rc.1`, `v0.1.0+20260928`). The numeric core must match exactly; anything that is not a release tag at all — `vfoo`, `v1.2`, `v1.2.3.4` — is rejected separately. The failure message names both the tag and the version cargo reported.

This guard lives in `release.yml` and not in `ci.yml` on purpose. CI triggers only on pushes to `master` and on pull requests, so a tag-versus-version check there would never execute: it would be a guard that always passes because it never runs.

### Targets and artifacts

`build` is a three-way matrix, each leg packaging on its own OS runner:

| Runner | Artifact slug | Format | Contents |
|---|---|---|---|
| `macos-15` | `macos-universal` | `zip` | universal `riff.app` (arm64 and x86_64, brand icon) |
| `ubuntu-24.04` | `linux-x86_64` | `tar.gz`, `deb`, `rpm`, `flatpak` | `riff` executable, `nsh/` folder, desktop entry and icon, plus the three Linux packages |
| `windows-latest` | `windows-x86_64` | `exe` | per-user Inno Setup installer |

The macOS runner label is pinned to a currently-GA image, and keeping it current is a maintenance task rather than a preference. GitHub supports the latest two macOS releases and deprecates the rest, which means a deprecated image goes through announced brownouts and then disappears. Because `release` needs all three legs, one retired label blocks the release with no partial publish. `macos-15` is arm64; the workflow installs the `x86_64-apple-darwin` Rust target and runs `nsh package --target macos --arch universal`, so the one `riff.app` carries both slices and there is no separate Intel runner. When bumping, check the current table in `actions/runner-images`.

The published names are `riff-<tag>-<slug>.<ext>`, where the extension is `.zip` on macOS and `.tar.gz`, `.deb`, `.rpm` or `.flatpak` on Linux, for example `riff-v0.1.0-linux-x86_64.tar.gz` or `riff-v0.1.0-macos-universal.zip`. Windows publishes `riff-<tag>-windows-x86_64-setup.exe`.

The Linux leg runs on `ubuntu-24.04`, which ships GTK 4.14, the floor nsh's Linux backend requires. Its apt list comes from the shared `.github/actions/linux-deps` action. The glibc 2.39 claim for Ubuntu 24.04 remains unconfirmed. Release-only packaging tools live in `.github/actions/linux-package-deps` (flatpak, flatpak-builder and elfutils, whose `eu-strip` flatpak-builder's debuginfo pass invokes) and a pinned nfpm binary (`v2.49.2`) installed by the workflow, so contributor prerequisites do not grow.

**The artifact is nsh's directory, not a bare executable.** The Inter faces are embedded, the Lucide icons are embedded, and the brand icon travels in the packaged directory. `nsh package` writes `.nsh/out/riff/` (`riff`, `nsh/`, `io.github.strawberry-choco.riff.desktop`, `io.github.strawberry-choco.riff.png`), `.nsh/out/riff.zip` and `.nsh/out/riff.iss` on Windows, and compiles the Inno Setup script to `.nsh/out/riff-setup.exe` when Inno Setup 6 is installed (the `windows-latest` image has it); Linux writes the directory plus `.nsh/out/riff.tar.gz`; macOS writes `.nsh/out/riff.app`. The workflow publishes the Windows installer, the Linux archive and packages, and the macOS zip, because GitHub assets must be single files.

### Linux packages

The pinned nsh CLI (0.6.1) predates `nsh package --target linux --format deb|rpm|flatpak` (nsh 0.10+), so the Linux leg wraps the same `.nsh/out/riff/` output itself. `bash packaging/linux/package.sh <tag> <dist-dir>` runs after `nsh package --target linux` and writes `riff-<tag>-linux-x86_64.{deb,rpm,flatpak}` beside the tarball. When nsh is upgraded, nsh's own formats should replace these wrappers rather than leaving two packaging paths.

- **Debian and RPM.** `packaging/linux/nfpm.yaml` is the one manifest for both, with nfpm translating the workspace version and architecture (`amd64`/`x86_64`) and the `${VERSION}` environment expansion supplied by `package.sh`. Both install the executable and `nsh/` under `/usr/lib/io.github.strawberry-choco.riff/`, link `/usr/bin/riff`, and install the desktop entry, the 256x256 icon (`packaging/linux/icon-256.png` under `/usr/share/icons/hicolor/256x256/apps/`) and AppStream metainfo (`/usr/share/metainfo/`) under `/usr/share`. They depend on GTK 4 and ALSA: the deb uses `libgtk-4-1 (>= 4.14)` and `libasound2`; the rpm uses the distro-neutral sonames `libgtk-4.so.1()(64bit)` and `libasound.so.2()(64bit)` so the same package resolves on Fedora and openSUSE. cpal is ALSA-only on Linux and WebKitGTK is not linked because nsh's `webview` feature is off. No maintainer scripts are shipped: desktop/icon cache triggers are the distributions' job, matching nsh's own package output.
- **Flatpak.** `packaging/linux/io.github.strawberry-choco.riff.yml` builds on the GNOME 51 runtime and SDK from Flathub, then installs the prebuilt nsh output the same way `/usr/lib` does inside the app prefix. Its Flatpak app ID is `io.github.strawberry_choco.riff`, not `io.github.strawberry-choco.riff`: Flatpak permits a hyphen only in the last ID component, and Flathub's ID demangling maps the underscore back to the hyphenated GitHub owner. Because nsh 0.6.1's runner reads the GTK application id, program name and notification desktop-entry hint from `nsh/app.json`, the Flatpak build rewrites `nsh/app.json`'s id, the desktop entry's `Icon`/`StartupWMClass` and the metainfo id to the underscore ID; otherwise Wayland app ids, notifications and the installed `io.github.strawberry_choco.riff.desktop` would disagree. The finish-args are deliberate: no `--share=network` (riff is offline-only); `--filesystem=host` because the typed Linux folder picker must reach arbitrary libraries, external drives and mounts, and tag editing writes back through them; `--socket=pulseaudio` because cpal talks only ALSA (`--socket=pulseaudio` also dev-binds `/dev/snd` into the sandbox in Flatpak, so no `--device=all` is needed); `--talk-name=org.freedesktop.Notifications` because nsh-platform-linux 0.6.1 calls the notification daemon directly instead of the portal; and `--talk-name=org.kde.StatusNotifierWatcher` with `--own-name=org.kde.*` because nsh 0.6.1's tray owns a `org.kde.StatusNotifierItem-<pid>-<generation>` bus name. The KDE ownership wildcard is broader than ideal and should be narrowed when an nsh upgrade stops taking that name. The manifest is for the GitHub Releases bundle; a Flathub submission needs a source-building manifest with the release URL and SHA-256, not this local `type: dir` source.

The macOS leg takes nsh's ad-hoc-signed universal `riff.app` (identifier `io.github.strawberry-choco.riff`, the brand icon from `crates/riff-gui-nsh/assets/brand/`) and zips it. Gatekeeper still quarantines the download because the bundle is not identified with Apple; the README's Download and install section carries the `xattr` instructions.

`if-no-files-found: error` on the upload step is the backstop: a packaging step that silently produced nothing must fail the leg rather than publish a zero-byte download.

### Why `build` and `release` are two jobs

`build` only ever produces artifacts. `release` is a separate job with `needs: [build]` that downloads them and creates the GitHub release. A single matrix job that also published would have a race built into it: the first leg to finish would create the release and the other two would fail with "release already exists", so the outcome would depend on which platform's runner was fastest. Splitting them means the three legs cannot interfere with each other, and a build failure stops the publish.

`release` runs on `ubuntu-latest` and downloads the build artifacts into one flat staging directory with `merge-multiple: true`, correct precisely because the six names are distinct, so flattening cannot collide. It then checks that all six expected files are present (naming the directory listing on failure) before calling `gh release create` with the six paths. That check is what turns a stale list into a clear error rather than a release quietly missing an asset.

The job never checks the repository out, so `GH_REPO` is set explicitly: `gh` cannot infer the target repository from a git remote that is not there.

### Token scope

The workflow-level default is `permissions: contents: read`. Exactly one job — `release` — widens it to `contents: write`, because `gh release create` is the only write in the whole pipeline. The build matrix compiles a large dependency graph and runs its build scripts; it has no write access at all, so a compromised dependency cannot push to the repository or cut a release.

### Release notes and the pre-release policy

The "what changed" part of the release notes is generated in a dedicated `notes` job by git-cliff, from the tag range and `cliff.toml` — the commit log is the only source of the change list, and there is no separate changelog file to keep in sync with it. The hand-written parts stay a literal template in the workflow: a short offline-first introduction that links to the README's download and installation instructions, and the pre-release statement. The README owns the per-platform artifact descriptions and caveats, so each release links to one copy instead of repeating them.

**Every release is published as a GitHub pre-release**, unconditionally, whatever the tag says. riff is pre-1.0 and the binaries are unsigned — no identified Apple signature, no Windows Authenticode certificate; promoting a release out of pre-release is a deliberate manual act, not a side effect of a tag. The notes also state that this is the first public release and that riff is offline-only by design.

## Cutting a release

1. Set the version in the root `Cargo.toml` `[workspace.package]` block. The ten member manifests inherit it and must not be edited.
2. Merge to `master` and let CI pass. The release workflow does not re-run the quality gate, so a red `master` will not be caught by tagging it.
3. Push the tag: `git push origin v<version>`. The `verify` job fails in under a minute if the tag and the workspace version disagree, which is the intended moment to notice a version bump that was forgotten. The `notes` job then renders the release notes' change section from the commit range `v0.1.0..<tag>` with `cliff.toml`; an empty section — no conventional commits in the range — fails the release before the build matrix, because a release with no change entries is a tagging mistake rather than notes to publish.
4. Open the published release and confirm all six assets are listed. The README already links to the Releases page and carries the installation instructions, so cutting a release does not edit `README.md`.

The pipeline is not idempotent, and it does not pretend to be: re-running the `release` job after a successful publish fails, because the release for that tag exists. Edit or delete the existing release and re-run.

## Current State

### Release profile

The release build is configured in the root `Cargo.toml` (workspace-level, so it applies to every member) for maximum optimization and a small binary:

```toml
[profile.release]
opt-level = 3
lto = true
codegen-units = 1
strip = true
```

- `opt-level = 3` — full optimizations.
- `lto = true` — link-time optimization across all crates for whole-program optimization.
- `codegen-units = 1` — a single codegen unit, which gives the optimizer the most visibility at the cost of parallelism.
- `strip = true` — debug symbols are stripped from the final binary.

The `dev` profile is the mirror image for iteration speed: it sets
`opt-level = 1`, which keeps debug builds reasonably fast to compile while still
producing a binary responsive enough for interactive UI work. The trade-off is
compile time — a release build is significantly slower than a debug build because
LTO and `codegen-units = 1` defeat incremental parallel codegen. This is expected
and normal: use `cargo run` while iterating and reserve
`cargo build --release` for producing distributable binaries, which is
exactly the command the release workflow's three legs run.

### Build command

Produce a release binary with:

```bash
cargo build --release
```

The resulting binary is written to `target/release/` (for example `target/release/riff` on Linux/macOS or `target/release/riff.exe` on Windows).

### Binary characteristics

- **Single executable.** riff ships one executable per platform. The Linux build links the system GTK4 and ALSA libraries, which the README names.
- **One workspace, one shipped artifact.** One member produces a binary: `riff-gui-nsh`'s `riff` package target. The pipeline ships that one program, packaged per platform by nsh.
- **No feature flags on the shipped binary.** Every `riff` build includes the same set of capabilities. The only conditional compilation is per-target-OS for system integration (the platform backend and the native folder picker). The nsh platform crates carry a trimmed feature list (`shader` and `svg`), single-sourced in the root manifest, and it never reaches the `riff` build.
- **No companion assets.** Fonts and icons are compiled into the executable. The one deliberate addition is the macOS app bundle's brand icon (`assets/brand/riff.icns`), which is packaging, not a runtime asset.
- **Stripped.** Debug symbols are removed, reducing binary size.

### Not automated

Signing (an identified Apple Developer ID plus notarization, or a Windows Authenticode certificate), checksums, and per-platform asset hosting are all absent, and each absence is a documented limitation rather than a gap in the pipeline. The Linux packages are unsigned and live only as release downloads: there is no apt/dnf repository, no `.deb`/`.rpm` signing key, no Flathub listing, and no aarch64 Linux build yet. `.github/workflows/ci.yml` still owns the quality gate (`fmt`, `clippy`, `test` on Linux and Windows, plus `doc` on the Linux leg); the release workflow builds and publishes, and assumes the tag points at a commit that already passed CI.
