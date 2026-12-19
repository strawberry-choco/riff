#!/usr/bin/env bash
# Package the Linux nsh output as .deb, .rpm and a single-file .flatpak.
#
# Usage: packaging/linux/package.sh <tag> <dist-dir>
#
# Run from the repository root after `nsh package --target linux` has written
# crates/riff-gui-nsh/.nsh/out/riff/, with nfpm and flatpak-builder on PATH.
# <tag> is the release tag (v0.2.0); nfpm records it without the leading `v`,
# which the release workflow's tag/version guard has already matched to the
# workspace version.
set -euo pipefail

if [ "$#" -ne 2 ]; then
  echo "usage: $0 <tag> <dist-dir>" >&2
  exit 2
fi

tag="$1"
dist="$2"
version="${tag#v}"
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# The nsh/GTK application id (and the desktop/metainfo basenames it emits).
app_id="io.github.strawberry-choco.riff"
# Flatpak app IDs permit a hyphen only in the last component; the underscore
# is the same form Flathub uses for GitHub owners whose names carry a hyphen.
flatpak_id="io.github.strawberry_choco.riff"
app_dir="$repo_root/crates/riff-gui-nsh/.nsh/out/riff"

for required in \
  "$app_dir/riff" \
  "$app_dir/nsh/app.json" \
  "$app_dir/$app_id.desktop"; do
  if [ ! -e "$required" ]; then
    echo "error: missing $required; run \`nsh package --target linux\` in crates/riff-gui-nsh first" >&2
    exit 1
  fi
done

mkdir -p "$dist"
dist="$(cd "$dist" && pwd)"
stem="riff-${tag}-linux-x86_64"

echo "==> Debian package"
(
  cd "$repo_root"
  VERSION="$version" nfpm package \
    --config packaging/linux/nfpm.yaml \
    --packager deb \
    --target "$dist/$stem.deb"
)
test -f "$dist/$stem.deb"

echo "==> RPM package"
(
  cd "$repo_root"
  VERSION="$version" nfpm package \
    --config packaging/linux/nfpm.yaml \
    --packager rpm \
    --target "$dist/$stem.rpm"
)
test -f "$dist/$stem.rpm"

echo "==> Flatpak bundle"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

# flatpak-builder resolves the manifest's local sources relative to the
# manifest file, and --install-deps-from needs the remote to exist. The runtime
# and SDK are the GNOME 51 pair named in the manifest; users installing the
# bundle get the runtime from Flathub through the runtime-repo the bundle
# carries.
flatpak --user remote-add --if-not-exists flathub \
  https://flathub.org/repo/flathub.flatpakrepo >/dev/null
# --disable-rofiles-fuse avoids a /dev/fuse requirement: the only source is
# the already-built app directory, so the read-only overlay buys nothing and
# would make the build fail in containers without FUSE.
flatpak-builder --user --force-clean --disable-rofiles-fuse \
  --install-deps-from=flathub \
  --repo="$work/repo" \
  "$work/build" \
  "$repo_root/packaging/linux/$app_id.yml"
flatpak build-bundle \
  --runtime-repo=https://flathub.org/repo/flathub.flatpakrepo \
  "$work/repo" "$dist/$stem.flatpak" "$flatpak_id"
test -f "$dist/$stem.flatpak"

echo "Packed $stem.deb, $stem.rpm and $stem.flatpak in $dist"
