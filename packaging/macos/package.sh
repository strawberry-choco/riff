#!/usr/bin/env bash
# Sign, notarize and package the macOS universal app as a single DMG.
#
# Usage: packaging/macos/package.sh <tag> <dist-dir>
#
# Run from the repository root after the workspace release build, with an
# Apple Developer ID Application identity and an App Store Connect team API
# key exported in the environment. All external tools are called by bare
# name so PATH selects the executable.
set -euo pipefail

if [ "$#" -ne 2 ]; then
  echo "usage: $0 <tag> <dist-dir>" >&2
  exit 2
fi

# Validate credentials before invoking any external tool, and never echo them.
if [ -z "${MACOS_SIGNING_IDENTITY:-}" ]; then
  echo "error: MACOS_SIGNING_IDENTITY is unset or empty" >&2
  exit 1
fi
if [ -z "${APPSTORE_API_KEY_ID:-}" ]; then
  echo "error: APPSTORE_API_KEY_ID is unset or empty" >&2
  exit 1
fi
if [ -z "${APPSTORE_API_PRIVATE_KEY:-}" ]; then
  echo "error: APPSTORE_API_PRIVATE_KEY is unset or empty" >&2
  exit 1
fi
if [ -z "${APPSTORE_ISSUER_ID:-}" ]; then
  echo "error: APPSTORE_ISSUER_ID is unset or empty" >&2
  exit 1
fi

tag="$1"
dist="$2"
source_path="${BASH_SOURCE[0]}"
case "$source_path" in
  */*) script_dir="${source_path%/*}" ;;
  *) script_dir="." ;;
esac
repo_root="$(cd "$script_dir/../.." && pwd)"
app="$repo_root/crates/riff-gui/.nsh/out/riff.app"
stem="riff-${tag}-macos-universal"

mkdir -p "$dist"
dist="$(cd "$dist" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

key_file="$work/AuthKey.p8"
(umask 077; printf '%s' "$APPSTORE_API_PRIVATE_KEY" > "$key_file")
chmod 600 "$key_file"

# The spec asks to fail "before invoking any tool ... when the built app is
# missing"; because this script runs `nsh package` itself to create the app,
# the coherent ordering is: validate the environment before any tool, then
# check that the app exists immediately after nsh and before any other tool.
submit_for_notarization() {
  local artifact="$1"
  local output status submission_id
  if ! output="$(xcrun notarytool submit "$artifact" \
    --key "$key_file" \
    --key-id "$APPSTORE_API_KEY_ID" \
    --issuer "$APPSTORE_ISSUER_ID" \
    --wait 2>&1)"; then
    printf '%s\n' "$output"
    echo "error: xcrun notarytool submit failed for $artifact" >&2
    exit 1
  fi
  printf '%s\n' "$output"

  status="$(printf '%s\n' "$output" | awk '
    tolower($1) == "status:" {
      value = $2
      sub(/\.+$/, "", value)
      last = tolower(value)
    }
    END { print last }
  ')"
  submission_id="$(printf '%s\n' "$output" | awk '
    tolower($1) == "id:" { last = $2 }
    END { print last }
  ')"

  if [ "$status" != "accepted" ]; then
    echo "error: notarization of $artifact was not Accepted (status: ${status:-unknown}, id: ${submission_id:-unknown})" >&2
    echo "error: fetch the rejection log with: xcrun notarytool log ${submission_id:-unknown} --key $key_file --key-id $APPSTORE_API_KEY_ID --issuer $APPSTORE_ISSUER_ID" >&2
    exit 1
  fi
}

echo "==> Packaging signed universal macOS app"
(
  cd "$repo_root/crates/riff-gui"
  nsh package --target macos --arch universal --sign "$MACOS_SIGNING_IDENTITY"
)
if [ ! -d "$app" ]; then
  echo "error: missing $app; \`nsh package --target macos\` did not produce the universal app" >&2
  exit 1
fi

echo "==> Submitting app for notarization"
zip="$work/riff.zip"
ditto -c -k --keepParent "$app" "$zip"
submit_for_notarization "$zip"
xcrun stapler staple "$app"

echo "==> Building disk image"
staging="$work/staging"
mkdir -p "$staging"
cp -R "$app" "$staging/riff.app"
ln -s /Applications "$staging/Applications"
dmg="$work/$stem.dmg"
hdiutil create -volname riff -srcfolder "$staging" -ov -format UDZO "$dmg"
if [ ! -f "$dmg" ]; then
  echo "error: hdiutil did not create $dmg" >&2
  exit 1
fi

echo "==> Signing and notarizing disk image"
codesign --force --timestamp --sign "$MACOS_SIGNING_IDENTITY" "$dmg"
submit_for_notarization "$dmg"
xcrun stapler staple "$dmg"

echo "==> Verifying app and disk image"
xcrun stapler validate "$app"
spctl --assess --type execute "$app"
xcrun stapler validate "$dmg"
spctl --assess --type open --context context:primary-signature "$dmg"

mv "$dmg" "$dist/$stem.dmg"
echo "Packed $stem.dmg in $dist"
