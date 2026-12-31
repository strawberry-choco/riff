//! External-behavior tests for `packaging/macos/package.sh`, driven by stub
//! Apple/nsh tools on PATH. The script runs in a copied fake repository tree so
//! nothing in the real workspace is touched, and each test owns its own
//! `TempDir` so parallel runs cannot interfere.

#![cfg(unix)]

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

const TAG: &str = "v0.9.9";
const IDENTITY: &str = "Developer ID Application: Example Inc (TEAMID)";
const KEY_ID: &str = "ABCDEF1234";
const ISSUER_ID: &str = "11111111-2222-3333-4444-555555555555";
const KEY_SECRET: &str =
    "-----BEGIN PRIVATE KEY-----\nSTUB-SENTINEL-KEY-DO-NOT-LEAK\n-----END PRIVATE KEY-----";
const DMG_NAME: &str = "riff-v0.9.9-macos-universal.dmg";
const TOOLS: &[&str] = &[
    "nsh", "ditto", "xcrun", "codesign", "hdiutil", "stapler", "spctl",
];

struct Harness {
    _root: TempDir,
    repo: PathBuf,
    dist: PathBuf,
    log: PathBuf,
    tmp_dir: PathBuf,
    stub_bin: PathBuf,
}

impl Harness {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("a temporary directory");
        // On macOS $TMPDIR (/var/folders/...) is a symlink to /private/var/...;
        // canonicalize so the test's paths match the physical paths the script
        // resolves via `cd ... && pwd`.
        let base = root.path().canonicalize().expect("canonical temp root");
        let repo = base.join("repo");
        let macos_dir = repo.join("packaging/macos");
        let gui_dir = repo.join("crates/riff-gui");
        fs::create_dir_all(&macos_dir).expect("fake packaging/macos dir");
        fs::create_dir_all(&gui_dir).expect("fake crates/riff-gui dir");

        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("the test crate lives in the workspace root")
            .join("packaging/macos/package.sh");
        fs::copy(&script, macos_dir.join("package.sh")).expect("copy the real script");

        let stub_bin = base.join("stub-bin");
        let tmp_dir = base.join("tmp");
        let dist = base.join("dist");
        fs::create_dir_all(&stub_bin).expect("stub bin dir");
        fs::create_dir_all(&tmp_dir).expect("controlled TMPDIR");
        fs::create_dir_all(&dist).expect("dist dir");
        let log = base.join("calls.log");
        write_stubs(&stub_bin);

        Harness {
            _root: root,
            repo,
            dist,
            log,
            tmp_dir,
            stub_bin,
        }
    }

    fn run(&self, extra_env: &[(&str, &str)], omit: &[&str]) -> Output {
        let system_path = std::env::var("PATH").unwrap_or_default();
        let path = format!("{}:{}", self.stub_bin.display(), system_path);
        let mut cmd = Command::new("bash");
        cmd.arg(self.repo.join("packaging/macos/package.sh"))
            .arg(TAG)
            .arg(&self.dist)
            .current_dir(&self.repo)
            .env("PATH", path)
            .env("TMPDIR", &self.tmp_dir)
            .env("STUB_LOG", &self.log)
            .env("MACOS_SIGNING_IDENTITY", IDENTITY)
            .env("APPSTORE_API_KEY_ID", KEY_ID)
            .env("APPSTORE_API_PRIVATE_KEY", KEY_SECRET)
            .env("APPSTORE_ISSUER_ID", ISSUER_ID);
        for name in omit {
            cmd.env_remove(name);
        }
        for (name, value) in extra_env {
            cmd.env(name, value);
        }
        cmd.output().expect("run the macOS packaging script")
    }

    fn log_text(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }

    /// Tab-separated stub calls, excluding the `info` annotations the stubs
    /// append about the key file and the staging directory.
    fn calls(&self) -> Vec<Vec<String>> {
        self.log_text()
            .lines()
            .map(|line| line.split('\t').map(str::to_owned).collect::<Vec<_>>())
            .filter(|fields| {
                fields
                    .first()
                    .is_some_and(|name| TOOLS.contains(&name.as_str()))
            })
            .collect()
    }

    fn infos(&self) -> Vec<Vec<String>> {
        self.log_text()
            .lines()
            .map(|line| line.split('\t').map(str::to_owned).collect::<Vec<_>>())
            .filter(|fields| fields.first().is_some_and(|name| name == "info"))
            .collect()
    }

    fn dist_files(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&self.dist)
            .expect("dist dir")
            .map(|entry| {
                entry
                    .expect("dist entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }

    fn tmp_leftovers(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&self.tmp_dir)
            .expect("TMPDIR")
            .map(|entry| {
                entry
                    .expect("temp entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }
}

fn combined(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn args_of(call: &[String]) -> Vec<&str> {
    call[1..].iter().map(String::as_str).collect()
}

fn tool_names(calls: &[Vec<String>]) -> Vec<&str> {
    calls.iter().map(|call| call[0].as_str()).collect()
}

fn has_arg(call: &[String], flag: &str) -> bool {
    call.iter().any(|arg| arg == flag)
}

fn arg_after<'a>(call: &'a [String], flag: &str) -> Option<&'a str> {
    call.iter()
        .position(|arg| arg == flag)
        .and_then(|index| call.get(index + 1))
        .map(String::as_str)
}

fn info_value<'a>(infos: &'a [Vec<String>], key: &str) -> Option<&'a str> {
    infos
        .iter()
        .find(|fields| fields.get(1).map(String::as_str) == Some(key))
        .and_then(|fields| fields.get(2))
        .map(String::as_str)
}

fn stub_header(name: &str) -> String {
    format!(
        "#!/usr/bin/env bash\n\
         line={name}\n\
         for arg in \"$@\"; do line+=$'\\t'\"$arg\"; done\n\
         printf '%s\\n' \"$line\" >> \"$STUB_LOG\"\n"
    )
}

fn write_stub(bin: &Path, name: &str, body: &str) {
    let path = bin.join(name);
    let mut file = fs::File::create(&path).expect("create stub");
    file.write_all(stub_header(name).as_bytes())
        .expect("write stub header");
    file.write_all(body.as_bytes()).expect("write stub body");
    drop(file);
    let mut perms = fs::metadata(&path).expect("stub metadata").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).expect("make stub executable");
}

fn write_stubs(bin: &Path) {
    write_stub(
        bin,
        "nsh",
        "if [ \"${STUB_NSH_NO_APP:-}\" != \"1\" ]; then\n  \
         mkdir -p .nsh/out/riff.app\n  \
         printf 'stub app bundle\\n' > .nsh/out/riff.app/Contents\nfi\n",
    );
    write_stub(
        bin,
        "ditto",
        "last=\"\"\nfor arg in \"$@\"; do last=\"$arg\"; done\n: > \"$last\"\n",
    );
    write_stub(
        bin,
        "xcrun",
        r#"if [ "${1:-}" = "notarytool" ] && [ "${2:-}" = "submit" ]; then
  key=""
  prev=""
  for arg in "$@"; do
    if [ "$prev" = "--key" ]; then key="$arg"; fi
    prev="$arg"
  done
  if [ -f "$key" ]; then
    mode="$(stat -c '%A' "$key" 2>/dev/null || stat -f '%Sp' "$key")"
    printf 'info\tkeymode\t%s\n' "$mode" >> "$STUB_LOG"
  else
    printf 'info\tkeymode\tmissing\n' >> "$STUB_LOG"
  fi
  printf 'Submitting files for notarization...\n'
  printf '  id: %s\n' "${STUB_SUBMISSION_ID:-SUBMISSION-ID-1234}"
  printf '  status: In Progress\n'
  printf '  status: %s\n' "${STUB_NOTARY_STATUS:-Accepted}"
  exit 0
fi
if [ "${1:-}" = "notarytool" ] && [ "${2:-}" = "log" ]; then
  printf '{"summary":"Invalid"}\n'
  exit 0
fi
if [ "${1:-}" = "stapler" ] && [ "${2:-}" = "validate" ] && [ "${STUB_FAIL_STAPLER_VALIDATE:-}" = "1" ]; then
  echo "stub: stapler validate rejected" >&2
  exit 1
fi
exit 0
"#,
    );
    write_stub(
        bin,
        "hdiutil",
        r#"srcfolder=""
prev=""
for arg in "$@"; do
  if [ "$prev" = "-srcfolder" ]; then srcfolder="$arg"; fi
  prev="$arg"
done
if [ -n "$srcfolder" ]; then
  printf 'info\tstaging\t%s\n' "$(ls -1 "$srcfolder" | tr '\n' ',')" >> "$STUB_LOG"
  if [ -L "$srcfolder/Applications" ]; then
    printf 'info\tapplications_link\t%s\n' "$(readlink "$srcfolder/Applications")" >> "$STUB_LOG"
  fi
fi
last=""
for arg in "$@"; do last="$arg"; done
: > "$last"
"#,
    );
    write_stub(bin, "codesign", "exit 0\n");
    write_stub(
        bin,
        "spctl",
        r#"if [ "${STUB_FAIL_SPCTL:-}" = "1" ]; then
  echo "stub: spctl rejected" >&2
  exit 1
fi
printf 'stub: accepted\n'
exit 0
"#,
    );
    write_stub(bin, "stapler", "exit 0\n");
}

#[test]
fn successful_run_packages_verified_dmg_and_nothing_else() {
    let harness = Harness::new();
    let output = harness.run(&[], &[]);
    let text = combined(&output);
    assert!(output.status.success(), "packaging failed:\n{text}");

    assert_eq!(harness.dist_files(), vec![DMG_NAME]);
    assert!(
        fs::metadata(harness.dist.join(DMG_NAME))
            .expect("final DMG")
            .is_file()
    );
    assert!(harness.tmp_leftovers().is_empty(), "temp dirs left behind");
    assert!(!text.contains(KEY_SECRET), "key leaked into output");

    let calls = harness.calls();
    assert_eq!(
        tool_names(&calls),
        vec![
            "nsh", "ditto", "xcrun", "xcrun", "hdiutil", "codesign", "xcrun", "xcrun", "xcrun",
            "spctl", "xcrun", "spctl"
        ]
    );

    let app = harness.repo.join("crates/riff-gui/.nsh/out/riff.app");
    let app_s = app.to_str().expect("UTF-8 path");
    let zip_path = args_of(&calls[1])[4];
    let staging = arg_after(&calls[4], "-srcfolder").expect("staging dir");
    let temp_dmg = *args_of(&calls[4]).last().expect("temp DMG path");

    // 1. nsh builds the universal, signed app.
    assert_eq!(
        args_of(&calls[0]),
        vec![
            "package",
            "--target",
            "macos",
            "--arch",
            "universal",
            "--sign",
            IDENTITY
        ]
    );

    // 2. ditto zips the app and notarytool submits that zip with key auth.
    assert_eq!(&args_of(&calls[1])[..3], &["-c", "-k", "--keepParent"]);
    assert_eq!(args_of(&calls[1])[3], app_s);
    assert!(zip_path.ends_with("/riff.zip"));
    assert_eq!(&args_of(&calls[2])[..2], &["notarytool", "submit"]);
    assert_eq!(args_of(&calls[2])[2], zip_path);
    assert!(has_arg(&calls[2], "--wait"));
    assert_eq!(arg_after(&calls[2], "--key-id"), Some(KEY_ID));
    assert_eq!(arg_after(&calls[2], "--issuer"), Some(ISSUER_ID));
    let key_path = arg_after(&calls[2], "--key").expect("notary key path");

    // 3. The app is stapled before the image is built.
    assert_eq!(args_of(&calls[3]), vec!["stapler", "staple", app_s]);

    // 4. hdiutil builds UDZO from a staging dir containing the app and shortcut.
    assert_eq!(args_of(&calls[4])[0], "create");
    assert_eq!(arg_after(&calls[4], "-volname"), Some("riff"));
    assert!(Path::new(staging).starts_with(&harness.tmp_dir));
    assert!(has_arg(&calls[4], "-ov"));
    assert_eq!(arg_after(&calls[4], "-format"), Some("UDZO"));
    assert!(temp_dmg.ends_with(&format!("/{DMG_NAME}")));
    assert!(!temp_dmg.starts_with(harness.dist.to_str().expect("UTF-8 path")));
    let infos = harness.infos();
    let staging_entries = info_value(&infos, "staging").expect("staging listing");
    assert!(
        staging_entries.contains("riff.app"),
        "staging missing app: {staging_entries}"
    );
    assert!(
        staging_entries.contains("Applications"),
        "staging missing shortcut: {staging_entries}"
    );
    assert_eq!(
        info_value(&infos, "applications_link"),
        Some("/Applications")
    );

    // 5. The DMG is signed with the identity and a timestamp, no runtime option.
    let codesign_args = args_of(&calls[5]);
    assert_eq!(
        codesign_args,
        vec!["--force", "--timestamp", "--sign", IDENTITY, temp_dmg]
    );
    assert!(
        !codesign_args
            .iter()
            .any(|arg| arg.contains("--options") || *arg == "runtime")
    );

    // 6. The DMG is notarized with the same key auth and then stapled.
    assert_eq!(&args_of(&calls[6])[..2], &["notarytool", "submit"]);
    assert_eq!(args_of(&calls[6])[2], temp_dmg);
    assert!(has_arg(&calls[6], "--wait"));
    assert_eq!(arg_after(&calls[6], "--key-id"), Some(KEY_ID));
    assert_eq!(arg_after(&calls[6], "--issuer"), Some(ISSUER_ID));
    assert_eq!(arg_after(&calls[6], "--key"), Some(key_path));
    assert_eq!(args_of(&calls[7]), vec!["stapler", "staple", temp_dmg]);

    // 8. Verification runs last, in the required order.
    assert_eq!(args_of(&calls[8]), vec!["stapler", "validate", app_s]);
    assert_eq!(
        args_of(&calls[9]),
        vec!["--assess", "--type", "execute", app_s]
    );
    assert_eq!(args_of(&calls[10]), vec!["stapler", "validate", temp_dmg]);
    assert_eq!(
        args_of(&calls[11]),
        vec![
            "--assess",
            "--type",
            "open",
            "--context",
            "context:primary-signature",
            temp_dmg
        ]
    );

    // Both submissions saw an owner-only key file, removed on exit.
    let key_modes: Vec<&str> = infos
        .iter()
        .filter(|fields| fields.get(1).map(String::as_str) == Some("keymode"))
        .map(|fields| fields[2].as_str())
        .collect();
    assert_eq!(key_modes, vec!["-rw-------", "-rw-------"]);
    assert!(
        !Path::new(key_path).exists(),
        "temporary key file was not removed"
    );
}

#[test]
fn invalid_notary_status_fails_with_submission_id_and_log_command() {
    let harness = Harness::new();
    let output = harness.run(
        &[
            ("STUB_NOTARY_STATUS", "Invalid"),
            ("STUB_SUBMISSION_ID", "INVALID-SUB-777"),
        ],
        &[],
    );
    let text = combined(&output);
    assert!(
        !output.status.success(),
        "Invalid status must fail the script"
    );
    assert!(harness.dist_files().is_empty(), "no DMG should reach dist");
    assert!(
        harness.tmp_leftovers().is_empty(),
        "temp dir should be cleaned"
    );
    assert!(!text.contains(KEY_SECRET), "key leaked into output");
    assert!(
        text.contains("INVALID-SUB-777"),
        "submission ID missing: {text}"
    );
    let log_command =
        format!("xcrun notarytool log INVALID-SUB-777 --key-id {KEY_ID} --issuer {ISSUER_ID}");
    assert!(
        text.contains(&log_command),
        "notarytool log command missing: {text}"
    );
    assert!(
        text.contains("--key "),
        "log command must include the key path: {text}"
    );

    let calls = harness.calls();
    assert_eq!(tool_names(&calls), vec!["nsh", "ditto", "xcrun"]);
    let key_path = arg_after(&calls[2], "--key").expect("notary key path");
    assert!(
        text.contains(&format!(
            "xcrun notarytool log INVALID-SUB-777 --key {key_path}"
        )),
        "exact log command missing: {text}"
    );
    assert!(
        !Path::new(key_path).exists(),
        "temporary key file was not removed"
    );
}

#[test]
fn spctl_failure_leaves_no_dmg_and_cleans_temp() {
    let harness = Harness::new();
    let output = harness.run(&[("STUB_FAIL_SPCTL", "1")], &[]);
    assert!(
        !output.status.success(),
        "spctl failure must fail the script"
    );
    assert!(harness.dist_files().is_empty());
    assert!(harness.tmp_leftovers().is_empty());
    assert_eq!(
        tool_names(&harness.calls()),
        vec![
            "nsh", "ditto", "xcrun", "xcrun", "hdiutil", "codesign", "xcrun", "xcrun", "xcrun",
            "spctl"
        ]
    );
}

#[test]
fn stapler_validate_failure_leaves_no_dmg_and_cleans_temp() {
    let harness = Harness::new();
    let output = harness.run(&[("STUB_FAIL_STAPLER_VALIDATE", "1")], &[]);
    assert!(
        !output.status.success(),
        "stapler validate failure must fail the script"
    );
    assert!(harness.dist_files().is_empty());
    assert!(harness.tmp_leftovers().is_empty());
    assert_eq!(
        tool_names(&harness.calls()),
        vec![
            "nsh", "ditto", "xcrun", "xcrun", "hdiutil", "codesign", "xcrun", "xcrun", "xcrun"
        ]
    );
}

#[test]
fn missing_required_env_vars_fail_before_any_tool() {
    for var in [
        "MACOS_SIGNING_IDENTITY",
        "APPSTORE_API_KEY_ID",
        "APPSTORE_API_PRIVATE_KEY",
        "APPSTORE_ISSUER_ID",
    ] {
        let harness = Harness::new();
        let output = harness.run(&[], &[var]);
        let text = combined(&output);
        assert!(!output.status.success(), "missing {var} must fail");
        assert!(text.contains(var), "error should name {var}: {text}");
        assert!(
            !harness.log.exists(),
            "no stub should be invoked when {var} is missing"
        );
        assert!(harness.dist_files().is_empty());
        assert!(harness.tmp_leftovers().is_empty());
    }
}

#[test]
fn missing_app_fails_before_downstream_tools() {
    let harness = Harness::new();
    let output = harness.run(&[("STUB_NSH_NO_APP", "1")], &[]);
    let text = combined(&output);
    assert!(!output.status.success(), "missing app must fail");
    let lower = text.to_lowercase();
    assert!(
        lower.contains("missing") && text.contains("riff.app"),
        "unclear error: {text}"
    );
    assert_eq!(tool_names(&harness.calls()), vec!["nsh"]);
    assert!(harness.dist_files().is_empty());
    assert!(harness.tmp_leftovers().is_empty());
}

#[test]
fn both_notary_submissions_use_the_ephemeral_owner_only_key() {
    let harness = Harness::new();
    let output = harness.run(&[], &[]);
    assert!(
        output.status.success(),
        "packaging failed:\n{}",
        combined(&output)
    );

    let calls = harness.calls();
    let submits: Vec<&[String]> = calls
        .iter()
        .filter(|call| call.len() > 2 && call[1] == "notarytool" && call[2] == "submit")
        .map(Vec::as_slice)
        .collect();
    assert_eq!(submits.len(), 2);
    let mut keys = Vec::new();
    for submit in submits {
        assert_eq!(arg_after(submit, "--key-id"), Some(KEY_ID));
        assert_eq!(arg_after(submit, "--issuer"), Some(ISSUER_ID));
        let key = arg_after(submit, "--key").expect("--key is required");
        assert!(key.ends_with("/AuthKey.p8"));
        keys.push(key.to_owned());
    }
    assert_eq!(keys[0], keys[1]);
    assert!(!Path::new(&keys[0]).exists(), "key file removed on exit");
    let infos = harness.infos();
    let key_modes: Vec<&str> = infos
        .iter()
        .filter(|fields| fields.get(1).map(String::as_str) == Some("keymode"))
        .map(|fields| fields[2].as_str())
        .collect();
    assert_eq!(key_modes, vec!["-rw-------", "-rw-------"]);
    assert!(!combined(&output).contains(KEY_SECRET));
}
