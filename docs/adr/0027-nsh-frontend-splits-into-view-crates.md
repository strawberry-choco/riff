# The nsh Frontend Splits Into View Crates

**Status**: Accepted
**Date**: 2026-12-31

`riff-gui` held ~41k lines of Rust in one crate: the bridge (the one signal writer over the Application Store), the shell (tool rails, title bar, player bar, focus traversal, window geometry), the View surfaces (Library, Playlists, Smart Lists, Duplicates, Flagged Tracks, Settings, Properties, Fidelity, the queue panel, Now Playing), the view vocabulary, the menus, the platform adapters and the one-shot console front end. Every boundary the architecture doc stated between bridge, shell and screens was enforced only by module convention: nothing stopped the pump from calling a View's editor, the shell from naming a View's path, or the CLI from initialising the UI toolkit.

The frontend splits into sibling crates on the nsh stack: **`riff-cli`** (the one-shot console library, with no nsh UI-stack dependency), **`riff-gui-model`** (the view vocabulary, the translation helpers, the Smart Playlist draft vocabulary and the intent enums), **`riff-gui-bridge`** (the one signal writer, the pump, the menus, the shortcuts and the intent registry), **`riff-gui-shell`** (chrome, traversal contracts and window geometry), **`riff-gui-screens`** (every View surface), and **`riff-gui`** — the app crate, which keeps the `riff` binary, `nsh.json`, the assets, the platform adapters and the composition that wires the View surfaces into the shell's slots.

The shape is a **wide DAG, not a chain** — the model at the bottom, the bridge above it, the shell above that, the View surfaces beside the shell (both depending on the vocabulary and the bridge, never on each other), and the app crate on top of all of them. That is the shape the research memo (`docs/research/splitting-riff-gui.md`) found Zed's 248-crate workspace, rust-analyzer's `ide-db`-below-features arrangement and Helix's view/widgets/term layering all converge on, with Lapce and Tokio as the counterexamples against over-splitting. The memo is the evidence base: it also names the single blocking fact for riff — the shell↔screens and bridge↔screens module cycles, which Cargo would forbid as crate edges. The inversions below exist to break exactly those cycles *before* the crates are cut.

## Considered Options

- **Keep one crate and the module convention.** Costs nothing and works until it doesn't: the compiler cannot see the boundary, so a View calling the pump or the shell naming a View path is a review comment rather than an error. Rejected for the same reason ADR 0026 rejected the file-name sweep — a rule that grades names is not a boundary.
- **Per-View-surface crates** (one crate per screen, Zed's `zed-*` shape). Rejected for now: the View surfaces share the vocabulary, the bridge and the shell, so each would gain the same five edges and the workspace would pay for a dozen manifests without a single new compiler-visible boundary. One View-surfaces crate is the resting point; a View earns its own crate only when it grows its own dependency set or changes on its own cadence.
- **A re-export façade at the app crate's old paths.** It would keep every call site compiling while the boundary stayed soft. Rejected for the same reason ADR 0026 rejected it: the crate path is the boundary, so no moved module survives under the app crate's path.
- **A chain** (model → bridge → shell → screens → app). Simpler to draw, but it would force the shell to depend on the View surfaces to satisfy the chain direction, which is the cycle the split is meant to remove. The wide DAG is the only shape that lets the shell stay a contract owner the features depend on.

## Consequences

- **The workspace gains five members and five layers.** `strata.toml` adds `frontend-model`, `frontend-bridge`, `frontend-shell`, `frontend-screens` and `cli`, and widens the app's `frontend` layer to all of them. The layer edges are the wide DAG:

  | Layer | Crate | `may_depend_on` |
  |---|---|---|
  | `cli` | `riff-cli` | `backend`, `i18n` |
  | `frontend-model` | `riff-gui-model` | `backend`, `i18n`, `frontend-theme` |
  | `frontend-bridge` | `riff-gui-bridge` | `backend`, `i18n`, `frontend-model`, `frontend-theme`, `frontend-components` |
  | `frontend-shell` | `riff-gui-shell` | `backend`, `i18n`, `frontend-model`, `frontend-theme`, `frontend-components`, `frontend-bridge` |
  | `frontend-screens` | `riff-gui-screens` | `backend`, `frontend-model`, `frontend-theme`, `frontend-components`, `frontend-bridge`, `frontend-shell` |
  | `frontend` | `riff-gui` | `backend`, `frontend-model`, `frontend-theme`, `frontend-components`, `frontend-bridge`, `frontend-shell`, `frontend-screens`, `cli` |

  `require_layer` is already on, so a new member without a layer fails the gate.
- **Every new library crate declares its public surface.** `public_modules` on `riff-cli`, `riff-gui-model`, `riff-gui-bridge`, `riff-gui-shell` and `riff-gui-screens` lists the modules a dependent may reach, so a path into a private submodule fails the gate with the crate and the offending path. The `Palette` authority's `crates` list is extended to every crate that can reach the theme crate (`riff-gui`, `riff-gui-shell`, `riff-gui-screens`, `riff-gui-components`, `riff-gui-model`, `riff-gui-bridge`).
- **Each new crate carries a manifest fence.** The scaffold-test pattern is extended to `riff-cli`, `riff-gui-model`, `riff-gui-bridge`, `riff-gui-shell` and `riff-gui-screens`, so each layer edge is asserted twice — by strata at the architecture gate and by the crate's own `tests/fence_tests.rs` at `cargo test`. The app crate's fence asserts the final seven-`riff-*` edge set and the CLI-only dependency rule: no GUI crate's manifest or source names `clap` or `serde_json`.
- **Three source rules fence the new edges, and the existing rules are re-globbed.** `bridge-names-no-screens-or-platform`, `shell-names-no-screens` and `model-names-no-bridge-shell-or-screens` reject a path into the crate's forbidden neighbours; `components-names-no-app-state` and `theme-names-no-app-types` gain the new crate roots; `frontend-names-no-egui-and-only-riff-backend`, `no-blocking-ui`, `no-adapter-construction-outside-composition-root`, `platform-services-only-in-platform-module`, `no-translated-literals-outside-i18n` and `no-native-crate-outside-infra` are re-globbed over the new crates. Each rule has a fixture that proves it fires on a violation and stays silent on the allowed form, and the `Palette` authority fixture keeps passing.

### The inversions that broke the module cycles

- **Intent vocabulary and the effect registry.** The row verbs, the Track-menu intents, the queue-row intents and the platform intents live in `riff-gui-model::intent`; the registry that dispatches them lives in `riff-gui-bridge::intent`; the handlers that answer them live in the app crate's `intent_registry.rs`. The menus and the shortcuts moved to the bridge with the vocabulary, so no View surface names an effect. The `PlatformIntent` seam (`RevealPath`, `AddLibraryPath`) was added last, when the platform adapters stopped being reachable from the screens crate: a surface asks for a platform effect by name and the app composition's handler calls the adapter that owns it.
- **Notification intents.** The pump classifies a notice into an intent in the bridge; the platform adapter is the sink, installed by the composition, so the bridge names no adapter.
- **The Smart Playlist editor's reconcile.** It became an nsh effect over the `custom_lists` signal: the pump writes the rows it already builds, and the editor runs its reconcile as its own effect on that signal. nsh runs effects in the write batch, so the effect reads the rows the pump has just written, and the pump stays the one writer of the rows.
- **Stage composition, the Escape chain, row dispatch and the install hook** moved into the app crate's `composition/`, behind the shell's `Surfaces` trait seam. The shell asks for the stage's occupant, the Escape layers, the row verbs and the View-owned panes through the seam and names no View surface.
- **The traversal shape and the folder tree** are supplied by `composition/shape.rs`, which builds the per-surface row counts and the folder tree's rows and reveal offsets from the signal bundle. The shell keeps `Focus`, `Slot`, `Dir`, `ChromeSlot`, `Shape`, the step and the normalize contracts — the contract owner the features depend on.
- **Contracts on signals live in the bridge**: the focus-request payload (`state::FocusRequest`) and the right-pane-supported predicate (`fidelity::supports_right_pane_*`) carry no shell-crate type.
- **The runtime spawn takes the store path as a parameter**: `AppRuntime::spawn(store_path)` and `AppProps { store_path }`. The app's store-location rules (the env-file override, the development data directory, the platform default) stay in the app crate and are handed down, so the CLI never reaches back up.
- **The CLI receives the store-location resolver as a parameter**: `riff_cli::run(args, riff_gui::cli_store_path)`. The CLI crate owns the command grammar, the report and the keyed sentences; the app owns the store location and passes it in.
- **`APP_NAME` moved to the shell** and is re-exported by the app crate, so the binary and the scaffold tests keep naming one constant.
- **The screens crate's `shared` module and the `loading` move** carry the presentation helpers every View shares, and `duplicate_tracks/pane.rs` was renamed `pane_view.rs` so the private module no longer collides with the public `pane` function the surface rule reads.

### Deviations from the spec's layer sketch

- **`riff-gui-bridge` has a `riff-gui-components` edge.** The row-facts and sort-header builders construct the components crate's views, so the bridge depends on the presentation primitives as well as the theme.
- **`riff-gui-screens` has no direct `i18n` edge.** The surfaces render keyed sentences through the model crate's `i18n` re-exports, so the screens crate reaches the dictionaries through `riff-gui-model` rather than directly.
- **`riff-gui-model` depends on `frontend-theme`** (the `apply_language` and appearance helpers), on `chrono` and on `nsh-core` — the vocabulary renders and formats values, so it needs the locale and the date types.

### What did not change

No listener-visible change, no backend surface change, no nsh upgrade. The `dev-env` feature, `RIFF_N3_STORE`, `RIFF_DATA_DIR` and the release `--no-default-features` flow are unchanged (with the pre-existing dev-env gating fix `5024afa`, which compiles the env reader only under the `dev-env` feature). The single `riff` binary, `nsh.json` and the assets are untouched.

### The landing order

Five phases, each ending with the full gate green (fmt, check, clippy with warnings as errors, the whole test suite, the workspace bins link, the rustdoc gate with warnings as errors, and `riff-arch check`), so `master` stays shippable after every phase:

1. **CLI lift** — `riff-cli`, its layer, its fence, and the app's `src/cli` tree deleted.
2. **Vocabulary lift** — `riff-gui-model`, its layer and fence, and the model/translation/intent modules moved.
3. **Bridge lift** — `riff-gui-bridge`, its layer, fence and edge rule, with the intent registry and the notification and Smart Playlist inversions.
4. **Shell lift** — `riff-gui-shell`, its layer, fence and edge rule, with the composition moved into the app crate and the traversal shape supplied from there.
5. **View-surfaces lift and final cleanup** — `riff-gui-screens`, the old module paths deleted, the rules and fences finalised, and this ADR with the workspace docs landed.

The pre-existing fixes that landed along the way: the dev-env reader compiles only under the `dev-env` feature (`5024afa`); the dictionary guard and the token sweeps moved beside their crates (`303684d`); the cover decision-half suite moved beside its port (`c571492`); the architecture gate grew the frontend layers and rules one phase at a time; and the workspace-wide rustdoc gate was made warning-free (the persistence message-vocabulary links, the backend's `MetadataWriter` link, and the theme crate's `ui_family` and `tokens`/`motion` links).
