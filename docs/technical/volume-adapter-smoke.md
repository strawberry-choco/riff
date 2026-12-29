# Volume adapter smoke path

The cross-platform volume observer (`SystemVolumeObserver` in
`crates/riff-infra/src/filesystem/volumes/`) reports the neutral volume shape
from ticket 03 for the current OS. Its conversion rules are unit-tested on
every host by `crates/riff-infra/tests/volume_adapter_tests.rs`; the live
observer is exercised by the ignored smoke test below with one real removable
volume per platform.

## Automated contract checks

```bash
cargo test --locked -p riff-infra --test volume_adapter_tests
```

CI runs this on Windows and Linux as part of the normal legs and on the
`macos-volume-adapters` job, which also compiles the macOS adapter with
`cargo check --locked --all-targets -p riff-infra`. The conversion fixtures
cover:

- Windows: volume GUID paths identify volumes, not drive letters; a reused
  drive letter with a different GUID becomes a `Replaced` event. A drive the OS
  classifies as fixed still reports the GUID it has, so the user can reclassify
  it as Removable.
- macOS: duplicate `/Volumes` names with different filesystem UUIDs are
  different volumes; a `/Volumes` name alone never becomes a removable
  identity.
- Linux: `/dev/disk/by-uuid` gives the stable identity, the sysfs removable
  flag classifies the volume, and label fallback applies only without a UUID.
  A mount the kernel does not flag removable still reports its by-uuid.

## Manual smoke run (one real removable volume)

Prepare one removable volume per platform (a USB thumb drive formatted exFAT
or FAT32 is the simplest). Plug it in, then run the ignored smoke test with
output visible:

```bash
cargo test --locked -p riff-infra --test volume_adapter_tests \
  smoke_system_volume_observer_prints_snapshot_and_changes -- --ignored --nocapture
```

The test prints the current snapshot as lines of the form:

```text
volume mount=<path> kind=<kind> identity=<source>:<value> label=<label> read_only=<bool> policy=<case>:<normalize>
```

It then polls `poll_changes()` every 250 ms for 15 seconds
(`RIFF_VOLUME_SMOKE_SECONDS=<n>` overrides the duration). Unplug the drive
during that window and watch for `Unmounted { mount_path: ... }`; plug it back
in and watch for `Mounted { mount_path: ... }`. If a different volume takes the
same mount point, the event is `Replaced { mount_path: ... }`. Every event is
the neutral `VolumeChangeEvent` type, never a native handle.

### Windows

1. Plug in one exFAT/FAT32 USB drive. It appears as a drive letter (for example
   `E:\`), or under a mounted NTFS folder root.
2. Run the smoke test. Expect `kind=Removable`, `identity=StableVolumeId` with
   a `\\?\Volume{GUID}\` value (the volume GUID path, never `E:\`), and
   `policy=true:false` (case-insensitive, not Unicode-normalizing).
3. Unplug the drive; expect `Unmounted` for that root. Replug it; expect
   `Mounted`. If a different drive takes `E:\`, expect `Replaced`.

### macOS

1. Plug in one exFAT/FAT32 USB drive. It mounts under `/Volumes/<name>`.
2. Run the smoke test. Expect `kind=Removable`, `identity=StableVolumeId` with
   the filesystem UUID reported by `diskutil info -plist` (never the `/Volumes`
   name), and `policy=true:true` (case-insensitive, Unicode-normalizing).
3. Eject the drive (`diskutil eject /Volumes/<name>`); expect `Unmounted`.
   Replug it; expect `Mounted`. Renaming the volume changes `/Volumes/<name>`
   while the UUID identity stays the same; if another drive takes the same name
   while this one is absent, expect `Replaced`.

### Linux

1. Plug in one exFAT/FAT32 USB drive and mount it (udisks2 mounts it under
   `/media/<user>/<label>`; a manual `sudo mount /dev/sdXN /mnt/usb` also
   works). Check that `/sys/block/<disk>/removable` is `1` and that a
   `/dev/disk/by-uuid/<UUID>` link exists.
2. Run the smoke test. Expect `kind=Removable`, `identity=StableVolumeId` with
   the by-uuid value lowered, and `policy=false:false` (case-sensitive, no
   Unicode normalization). A removable volume with no stable UUID falls back to
   `RemovableLabel`; a mount path alone stays `LocalPath`.
3. Unmount the drive; expect `Unmounted`. Mount it again; expect `Mounted`.

A network mount (`nfs`, `cifs`, `smb3`, `smbfs`, ...) must report
`kind=Network` with `identity=NetworkIdentity:<mount source>` and
`is_removable() == false` on every platform.

## Reference

- Port and neutral types: `crates/riff-library/src/domain/volume.rs`,
  `crates/riff-library/src/infra/ports.rs`.
- Adapter and pure conversions: `crates/riff-infra/src/filesystem/volumes/`.
- Contract tests: `crates/riff-infra/tests/volume_adapter_tests.rs`.
- CI job: `macos-volume-adapters` in `.github/workflows/ci.yml`.
