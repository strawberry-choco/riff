# Development Setup

This guide gets a new contributor from a fresh machine to a running build of riff. riff is a lightweight, offline-first desktop collection manager and player written in Rust. Its frontend renders through the nsh UI stack (ADR 0022). It is a Cargo workspace with no code-generation step and, apart from the nsh frontend's platform features and its default-on `dev-env` feature (both noted under [Notes](#notes)), no feature flags to pass, so the setup is deliberately minimal: install a recent Rust toolchain, clone the repository, and run `cargo`.

## Prerequisites

The only hard requirement is a Rust toolchain. The repository pins the exact version in `rust-toolchain.toml`, the same one CI installs, and rustup reads it inside the tree — so `cargo`, `rustfmt` and `clippy` are the versions CI lints with, with no `+toolchain` argument to remember. Every crate declares `rust-version = "1.97"` in its manifest; that MSRV is the floor, informational only, and no CI job enforces it, so a slightly older compiler may work but is not supported.

Install Rust via [rustup](https://rustup.rs/), which manages the compiler, `cargo`, `rustfmt`, and `clippy`. The first `cargo` command inside the clone downloads the pinned toolchain automatically:

```bash
rustc --version   # run inside the repository: reports the pinned 1.99.0
```

### Platform-specific prerequisites

Audio output is provided by the `cpal` crate, which talks to each operating system's native audio API. Most of these dependencies are present by default, with one common exception on Linux:

| Platform | Native audio backend | Extra setup |
|---|---|---|
| Windows | WASAPI | None — ships with the OS |
| macOS | CoreAudio | None — ships with the OS |
| Linux | ALSA | ALSA development headers are required to compile `cpal` |

Note that ALSA is not the only Linux dependency. `nsh-platform-linux` needs GTK 4.14 development headers, and `cpal` needs `libudev-dev`, so a first build of the GUI fails without them too — the ALSA headers are just the most commonly-missing piece. The full list CI installs on its Linux runners, which is authoritative, is in [../../CONTRIBUTING.md](../../CONTRIBUTING.md#prerequisites):

```bash
sudo apt-get install pkg-config libasound2-dev libudev-dev \
  libx11-dev libxcursor-dev libxcb1-dev libxcb-render0-dev libxcb-shape0-dev \
  libxcb-xfixes0-dev libxi-dev libxkbcommon-dev libxkbcommon-x11-dev \
  libwayland-dev libssl-dev \
  libgtk-4-dev clang libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev
```

The list has one home, [`.github/actions/linux-deps/action.yml`](../../.github/actions/linux-deps/action.yml), which both workflows call. `tests/repo_invariant_tests.rs` fails if the copy above drifts from it. `libgtk-3-dev` is not required. The tray and native dialogs go through nsh, and the Linux folder picker is a text input. `libgtk-4-dev` is required because `nsh-platform-linux` builds the frontend against GTK 4.14. `clang` and the two GStreamer packages are a superset in the shared list.

The exact package names vary by distribution (for example `alsa-lib-devel` on Fedora). If the build fails inside `cpal` or `alsa-sys` on Linux, missing ALSA headers are almost always the cause; if it fails inside the `gtk4` bindings, it is the GTK 4 development headers. Note that the audio stack lives only in `riff-infra`: the pure-Rust crates (`riff-persistence`, `riff-library`, `riff-playback`) build and their tests run without any native audio libraries.

## Clone and Build

Clone the repository and build in debug mode:

```bash
git clone https://github.com/strawberry-choco/riff riff
cd riff
cargo build
```

The first build downloads and compiles all dependencies. Subsequent builds are incremental and much faster. To run the application during development, use `cargo run`, which builds (if needed) and launches the player in one step.

Commit messages are validated locally too, so a malformed message is caught while the change is still fresh. One command wires the hook in:

```bash
git config core.hooksPath .githooks
```

The hook is a thin shim over `tools/validate-commit-msg.py` and needs `python3` on your `PATH`; without it the hook prints a notice and steps aside — CI (the `commit-lint` job in `ci.yml`) is the real gate.

The same hooks directory also carries a `pre-commit` hook: it runs the architecture gates and the diff-scoped quality gates — `cargo fmt` over the changed `.rs` files, then `cargo clippy` and `cargo test` over the crates the changed files belong to and their dependents. The clippy/test step uses [`cargo-delta`](https://github.com/tekian/cargo-delta) (`cargo install cargo-delta --locked`). The tool is required, not optional: the hook aborts the commit when it is missing rather than silently skipping the two gates it carries. CI remains the unconditional gate.

## Commands

The full day-to-day command set is below. There is no project script runner, task runner, or Makefile — everything goes through `cargo`. The one project script is the commit-message validator (`tools/validate-commit-msg.py`); neither it nor its git hook is part of the build workflow. Run from the workspace root; add `-p <crate>` to scope a build to one member.

| Command | Purpose | Notes |
|---|---|---|
| `cargo run` | Build and launch in dev mode | Uses the workspace `dev` profile (`opt-level = 1`) |
| `cargo check --workspace` | Fast type-check without codegen | Preferred for quick feedback while editing |
| `cargo build --release` | Optimized release binary | LTO + strip; slow to compile, small binary |
| `cargo fmt` | Format all source files | No `rustfmt.toml`; uses default style |
| `cargo clippy --all-targets` | Lint the codebase | Pedantic lints enabled as warnings |
| `cargo test --all-targets` | Run the test suites | `riff-infra/tests/` plus the root `tests/` crate; see [testing-strategy.md](./testing-strategy.md) |
| `cargo run --release -p riff-backend --example perf -- run --profile smoke` | Check the manual core benchmark harness | Fast correctness check. See [performance-benchmarking.md](./performance-benchmarking.md) for the real profiles. |
| `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace --document-private-items` | Build the documentation | Runs in CI on the Linux leg; every rustdoc warning is an error |
| `cargo test -p riff-infra` | Run the adapter/store suite | Real SQLite and real adapters, without building the UI |
| `cargo test -p riff-tests` | Run the workspace-root suite | Cross-crate integration plus the nsh bridge, shell and flow suites |
| `cargo test -p riff-gui` | Run the frontend's suite | Scaffold, palette, cover-decision and token-sweep tests; no window and no engine |

A typical inner loop is `cargo check` while editing, `cargo fmt` and `cargo clippy` before committing, and `cargo test` before opening a pull request. See [coding-standards.md](./coding-standards.md) for the lint and formatting conventions in detail, and [testing-strategy.md](./testing-strategy.md) for how the suites are organized.

One practical note: because the workspace splits pure logic from the adapter stack, you can type-check and test the pure crates (`cargo test -p riff-playback -p riff-library -p riff-persistence`) without a C compiler or platform audio libraries — only `riff-infra` (bundled SQLite) and `riff-gui` need the native toolchain.

The `dev` profile builds quickly at `opt-level = 1`; the workspace-level `release` profile uses LTO, `codegen-units = 1`, and strips the binary.

## Notes

A few facts about the project shape that simplify expectations:

- **Development data stays out of production.** A debug build of `riff` keeps its Application Store, its Thumbnail cache and the nsh engine's data under `<workspace>/.tmp` (gitignored), so running `cargo run` never touches the production data in the platform's data-local directory. Put `RIFF_DATA_DIR=<some path>` in a workspace `.env` (gitignored) to point it somewhere else; the file is read as data, never applied to the process environment, and a release build ignores it entirely. Release builds pass `--no-default-features`, which removes the `dotenvy` dependency the development loader uses.
- **No feature flags to toggle.** `riff-gui` declares `default-features = false` and selects the `shader` and `svg` features on each target-gated `nsh-platform-*` dependency. Those features are set in the manifest, not toggled by the person building. The frontend's own `dev-env` feature is on by default, so a plain `cargo run` is the development build and `--release` is the production one.
- **No codegen step.** There is no build script output, no schema generation, and no asset pipeline to run before compiling.
- **Embedded migrations.** State persists in the Application Store (`riff.sqlite3` via rusqlite, bundled — in `riff-infra`). Schema evolution runs through ordered, checksummed migrations applied automatically on open — there is no external migration tooling to run.
- **CI pipeline.** `.github/workflows/ci.yml` runs the quality gate (`cargo fmt --check`, `cargo clippy --all-targets`, `cargo test`) on push and pull requests to master, on Linux and Windows runners, plus a warning-free rustdoc build (`RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace --document-private-items`) on the Linux leg. A commit-message hook is available locally (`git config core.hooksPath .githooks`) — optional, with the CI jobs as the real gate; see [commit-conventions.md](./commit-conventions.md). Pull requests are merged with rebase-and-merge only, and the `commit messages (pull request)` job (`commit-lint`) is the required branch-protection check behind it — every commit lands on `master` as written, so each must be well-formed. The full story is in [CONTRIBUTING.md](../../CONTRIBUTING.md#merge-strategy).
