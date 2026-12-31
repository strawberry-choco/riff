# Splitting `riff-gui`: what established Rust GUI teams do

Research memo, 2026-12-31. Every external claim links to the primary source it came
from (workspace manifest, framework documentation, Cargo/rustc reference, or a
maintainer's own write-up). Two tags are used throughout:

- **[OBSERVED]** — read directly from the manifest or source cited.
- **[INFERENCE]** — my judgement applied to riff's code; not sourced.

---

## 1. Executive summary

1. **Nobody splits a GUI application one-crate-per-widget.** Established projects
   split at three seams: framework core vs platform/render backends, state/model vs
   widgets vs app shell, and binary/composition crate vs feature crates. The
   *shape* is consistent from a 248-member editor workspace (Zed) down to a
   4-crate terminal (Alacritty). [OBSERVED — see §2]
2. **Feature/screen code has two accepted shapes.** Either one crate per
   screen-sized feature (Zed's `editor`, `project_panel`, `git_ui`, `agent_ui`;
   rust-analyzer's `ide-assists`, `ide-completion`, `ide-diagnostics`), or one
   crate for the whole UI (Lapce's `lapce-app`, egui's `egui`). Both ship. What
   distinguishes them is whether the features share a lower *state* crate they all
   depend on, and whether a facade crate composes them. [OBSERVED]
3. **The rule that survives is about the dependency graph, not the crate count.**
   A wide DAG — a small stable vocabulary crate at the bottom, independent feature
   crates in the middle, one composition root on top — compiles in parallel and
   rebuilds little. A chain (`A -> B -> C -> D`) buys nothing. [matklad, *Fast Rust
   Builds*; mmapped.blog, *Rust at scale*]
4. **A split is paid for in API surface, coherence and test time.** Cross-crate
   items must be `pub`, which defeats dead-code analysis; the orphan rule restricts
   trait impls; each integration test file is a separately linked binary; and every
   new crate adds a manifest, a doc target and a rust-analyzer unit. Split for a
   reason you can name (rate of change, dependency set, publishability, or
   enforcement), not to mirror folders. [kpreid; rusthacks; matklad; Cargo Targets]
5. **For `riff-gui` the first obstacle is not crate count — it is a module cycle.**
   `shell/` renders and calls into `screens/` (`shell/layout.rs`, `shell/actions.rs`,
   `shell/escape.rs`, `shell/focus.rs`), while `screens/` call back into `shell/`
   (`shell::Focus`, `shell::Slot`, `shell::tool_tabs`, `shell::sidebar::pane_shell`,
   `shell::actions::RowVerb`). [OBSERVED — grep of `crates/riff-gui/src`] Cargo
   forbids crate cycles, so the first split has to invert that edge: `shell` takes
   intents/contracts and stops naming screens; an app-level crate composes screens
   into the shell. §4 maps this onto the existing modules. [INFERENCE]

---

## 2. What established projects do

### 2.1 Observed workspace shapes

| Project | Workspace layout (observed) | Split pattern |
|---|---|---|
| **Zed** | 248 members (240 under `crates/*`, `default-members = ["crates/zed"]`, `publish = false` workspace-wide) | Framework (`gpui*`) in a separate workspace; app = ~180 small crates: theme → component → ui → feature crates → `workspace` (shell) → `zed` binary. [Zed root manifest](https://github.com/zed-industries/zed/blob/main/Cargo.toml), [GPUI manifest](https://github.com/zed-industries/gpui/blob/main/Cargo.toml) |
| **Lapce** | 4 members: `lapce-app`, `lapce-proxy`, `lapce-rpc`, `lapce-core`; root package `lapce` is a thin binary over `lapce-app` | Domain (`lapce-core`), protocol (`lapce-rpc`), backend process (`lapce-proxy`), **one** UI+state crate (`lapce-app`). [Lapce manifest](https://github.com/lapce/lapce/blob/master/Cargo.toml) |
| **Helix** | `helix-core`, `helix-view`, `helix-term`, `helix-tui`, plus `lsp`, `dap`, `vcs`, `loader`, `stdx` | `helix-view` = "UI abstractions for use in backends" (editor state); `helix-tui` = widgets; `helix-term` = binary `hx`. [Helix manifest](https://github.com/helix-editor/helix/blob/master/Cargo.toml), [helix-view](https://github.com/helix-editor/helix/blob/master/helix-view/Cargo.toml) |
| **Bevy** | `members = ["crates/*", ...]`; root package `bevy` is a facade with feature collections | `bevy_ecs`/`bevy_app`/`bevy_window`/`bevy_input` → `bevy_ui` (layout + widget logic) → `bevy_ui_render` (renderer). [Bevy manifest](https://github.com/bevyengine/bevy/blob/main/Cargo.toml), [bevy_ui](https://github.com/bevyengine/bevy/blob/main/crates/bevy_ui/Cargo.toml), [bevy_ui_render](https://github.com/bevyengine/bevy/blob/main/crates/bevy_ui_render/Cargo.toml) |
| **egui** | `emath`, `ecolor`, `epaint` → `egui`; `egui-winit`, `egui-wgpu`, `egui_glow`, `eframe`, `egui_extras` | Geometry/colour/paint below `egui`; platform and renderer crates above it; `eframe` is the app runner. [egui manifest](https://github.com/emilk/egui/blob/main/Cargo.toml) |
| **Iced** | `core`, `widget`, `runtime`, `winit`, `renderer`, `wgpu`, `graphics`, `futures`, …; root package `iced` is a facade that re-exports them | Elm architecture split across crates: `iced_core` (types), `iced_widget` (widgets), `iced_runtime` (runtime), `iced_winit` (platform shell). [Iced manifest](https://github.com/iced-rs/iced/blob/master/Cargo.toml) |
| **Slint** | `api/rs/slint` facade; `internal/core`, `internal/compiler`, `internal/interpreter`, `internal/backends/*`, `internal/renderers/*`, `helper_crates/*`; examples/demos/tests are **separate workspaces** | Backends and renderers each their own crate behind a selector crate; facade on top. [Slint manifest](https://github.com/slint-ui/slint/blob/master/Cargo.toml) |
| **Dioxus** | `packages/dioxus` facade; `core`, `vdom`, `signals`, `stores`, `hooks`, `router`; `desktop`, `web`, `ssr`; `dx` CLI crates | Signals/stores as their own crates; one crate per render target. [Dioxus manifest](https://github.com/DioxusLabs/dioxus/blob/main/Cargo.toml) |
| **Tauri** | `tauri`, `tauri-runtime`, `tauri-runtime-wry`, `tauri-macros`, `tauri-utils`, `tauri-codegen`, `tauri-build`, `tauri-cli`, `tauri-bundler` | API crate → runtime abstraction crate → wry implementation crate; codegen/macros/build split out. [Tauri manifest](https://github.com/tauri-apps/tauri/blob/dev/Cargo.toml) |
| **Alacritty** | `alacritty`, `alacritty_terminal`, `alacritty_config`, `alacritty_config_derive` | UI binary + terminal core + config crate. [Alacritty manifest](https://github.com/alacritty/alacritty/blob/master/Cargo.toml) |
| **rust-analyzer** | flat `crates/*`; `syntax` → `hir-*` → `hir` → `ide-db` + `ide-assists`/`ide-completion`/`ide-diagnostics` → `ide` → `rust-analyzer` binary | Feature crates depend on the shared `ide-db`, not on each other; `ide` is the facade; the binary is the only crate that knows LSP/JSON. [architecture doc](https://github.com/rust-lang/rust-analyzer/blob/master/docs/book/src/contributing/architecture.md), [ide manifest](https://github.com/rust-lang/rust-analyzer/blob/master/crates/ide/Cargo.toml), [ide-assists manifest](https://github.com/rust-lang/rust-analyzer/blob/master/crates/ide-assists/Cargo.toml) |
| **Servo** | small root member list; engine components are path dependencies under `components/`; `default-members = ["ports/servoshell"]` | Engine components (`script`, `layout`, `paint`, `net`, `constellation`, …) as separate crates; the shell is a port crate. [Servo manifest](https://github.com/servo/servo/blob/main/Cargo.toml) |

### 2.2 Framework core vs app level

The framework cores are split the same way everywhere: *types and paint* below,
*platform integration* and *render backends* above, and the user-facing facade in
the middle.

- egui: `emath`/`ecolor`/`epaint` sit under `egui`; `egui-winit` and `egui-wgpu`
  sit above it; `eframe` is the app runner. [egui manifest](https://github.com/emilk/egui/blob/main/Cargo.toml)
- GPUI (Zed's framework, now its own workspace): `gpui` plus
  `gpui_platform_{apple,ios,linux,macos,web,windows}` and
  `gpui_renderer_{d3d11,metal,wgpu}` — platform and renderer are separate crates,
  not modules of `gpui`. [GPUI manifest](https://github.com/zed-industries/gpui/blob/main/Cargo.toml)
- Slint: `internal/backends/{winit,qt,android-activity,linuxkms,testing}` and
  `internal/renderers/{software,skia,femtovg,anyrender}`, each a crate.
  [Slint manifest](https://github.com/slint-ui/slint/blob/master/Cargo.toml)
- Bevy: `bevy_ui` depends on `bevy_ecs`, `bevy_app`, `bevy_window`, `bevy_input`,
  `bevy_text`; the renderer is the separate `bevy_ui_render`, which depends on
  `bevy_ui` and `bevy_render`. [bevy_ui](https://github.com/bevyengine/bevy/blob/main/crates/bevy_ui/Cargo.toml), [bevy_ui_render](https://github.com/bevyengine/bevy/blob/main/crates/bevy_ui_render/Cargo.toml)
- Tauri: `tauri` (app API) → `tauri-runtime` (abstraction) →
  `tauri-runtime-wry` (implementation). [Tauri manifest](https://github.com/tauri-apps/tauri/blob/dev/Cargo.toml)

The app level of Zed then stacks *above* that core:

- `component` depends only on `gpui`, `theme`, `collections`, `strum`,
  `parking_lot` — no app state, no shell. [component manifest](https://github.com/zed-industries/zed/blob/main/crates/component/Cargo.toml)
- `ui` is "a collection of UI components and common patterns used throughout Zed"
  and depends on `gpui`, `theme`, `component`, `icons`, `menu`, `ui_macros`.
  [ui manifest](https://github.com/zed-industries/zed/blob/main/crates/ui/Cargo.toml), [Zed development docs](https://zed.dev/docs/development)
- `theme` "defines the theme system and provides a default theme".
  [Zed development docs](https://zed.dev/docs/development)
- `workspace` "handles local state serialization and groups projects together";
  `project` "manages files and navigation within the filetree"; `editor` "contains
  the core `Editor` type that drives both the code editor and all various input
  fields"; `zed` "is where all things come together, and the `main` entry point".
  [Zed development docs](https://zed.dev/docs/development)

### 2.3 State/model vs render vs platform vs shell

- **State/model vs widgets.** Helix keeps editor state in `helix-view`
  ("UI abstractions for use in backends") and widgets in `helix-tui`, which depends
  on `helix-view` and `helix-core`; the `helix-term` binary depends on both.
  [helix-view](https://github.com/helix-editor/helix/blob/master/helix-view/Cargo.toml), [helix-tui](https://github.com/helix-editor/helix/blob/master/helix-tui/Cargo.toml), [helix-term](https://github.com/helix-editor/helix/blob/master/helix-term/Cargo.toml)
- **Platform vs app.** `platform` crates are leaves at the top of the graph, never
  depended on by the framework: `gpui_platform_windows`, `egui-winit`,
  `iced_winit`, `nsh-platform-*` in riff's own tree.
- **Shell vs screens.** Zed's `workspace` crate is the shell: it owns panels,
  modals and layout, and depends on `project`, `ui`, `theme`, `component`,
  `zed_actions` — but **not** on `editor` or `project_panel`.
  [workspace manifest](https://github.com/zed-industries/zed/blob/main/crates/workspace/Cargo.toml)
  The feature crates depend on `workspace` instead: `project_panel` depends on
  `workspace`, `editor`, `project`, `ui`; `editor` depends on `workspace`.
  [project_panel](https://github.com/zed-industries/zed/blob/main/crates/project_panel/Cargo.toml), [editor](https://github.com/zed-industries/zed/blob/main/crates/editor/Cargo.toml)
  The `zed` binary is the only place that registers everything:
  `workspace::init(...)`, `editor::init`, `collab_ui::init`, `git_ui::init`,
  `project_panel::init`, `outline_panel::init`, `terminal_view::init`,
  `agent_ui::init` are all called from `crates/zed/src/zed.rs`.
  [zed.rs](https://github.com/zed-industries/zed/blob/main/crates/zed/src/zed.rs)
- **Shared action vocabulary.** Zed keeps action definitions in their own
  `zed_actions` crate (`Action` structs for `OpenSettings`, `Quit`, editor actions,
  …), with an explicit `pub fn init() {}` because inventory-registered actions can
  be optimized away if nothing references them. [zed_actions](https://github.com/zed-industries/zed/blob/main/crates/zed_actions/src/lib.rs)
  This is the "shared intent enum" made a crate so feature crates can share
  commands without depending on each other.
- **rust-analyzer's version of the same rule.** `ide-assists` depends on `ide-db`
  and `hir` (not on `ide`); `ide` depends on all the feature crates and is the
  facade; the architecture doc states: "Internally, `ide` is split across several
  crates. `ide-assists`, `ide-completion`, `ide-diagnostics` and `ide-ssr`
  implement large isolated features. `ide-db` implements common IDE functionality".
  [architecture doc](https://github.com/rust-lang/rust-analyzer/blob/master/docs/book/src/contributing/architecture.md)
  The same doc requires the binary to be the only crate that knows the wire format
  ("`rust-analyzer` is the only crate that knows about LSP and JSON serialization").
- **A warning about workspace size.** Slint's root manifest explains why examples,
  demos, tests and the UI library are kept out of the library workspace: "so that
  rust-analyzer / cargo does not have to load the ~70 crates that pull in the
  `slint!` proc-macro just to work on the libraries." [Slint manifest](https://github.com/slint-ui/slint/blob/master/Cargo.toml)

---

## 3. Consensus heuristics

### 3.1 Crate vs module: what actually changes

- A crate is the unit of compilation and linking; modules are the unit of code
  organisation. "You must recompile all the modules in a crate even if you change
  only one… Cargo parallelizes compilations across crates, not within a crate."
  [mmapped.blog, *Rust at scale: packages, crates, and modules*](https://mmapped.blog/posts/03-rust-packages-crates-modules)
- Modules are more flexible: "modules in the same crate can form a dependency
  cycle… the package dependency graph must be acyclic", and "you don't have to
  modify your `Cargo.toml` every time you rearrange your modules." [same]
- Splitting pays when a part "changes much less often than its neighbors", "needs
  a different dependency set", or "you need to publish, test or version it on its
  own". A `utils` crate "fails all three: it changes constantly, depends on
  everything and is published by nobody, so it becomes the file everyone
  recompiles." [rusthacks, *When to Split a Rust Project Into Cargo Workspaces*](https://rusthacks.dev/library/cargo-workspaces-explained)
- Test before creating a crate: "name the one thing it exports… If the short answer
  is 'various helpers', leave the code where it is and use a module." [same]
- Kevin Reid: "Dividing projects into many crates can create the opportunity for
  compilation performance improvements, but each additional crate has its own
  overhead, so it makes sense only once you have fairly large crates, and when you
  can anticipate or measure an actual improvement (perhaps with use of the build
  timings report)." [Rust forum, *Design patterns: opinions required!*](https://users.rust-lang.org/t/design-patterns-opinions-required/108084)

### 3.2 The graph, not the count

- "The first advice you get when complaining about compile times in Rust is: 'split
  the code into crates'. It is not *that* easy — if you ended up with a graph like
  [a chain], you are not winning much. It is important to architect the applications
  to look like [a wide DAG] — a common vocabulary crate, a number of independent
  features, and a leaf crate to tie everything together. **The most important
  property of a crate is which crates it doesn't (transitively) depend on.**"
  [matklad, *Fast Rust Builds*](https://matklad.github.io/2021/09/04/fast-rust-builds.html)
- "Split dependency hubs": packages with many dependencies, and packages with many
  reverse dependencies (`types`, `interfaces`). "If you modify a package with many
  reverse dependencies (e.g., `types`), cargo must recompile all those
  dependencies to check your change." Where a hub must stay, "the best you can do
  is to localize the hubs and make them small and stable." [mmapped.blog](https://mmapped.blog/posts/03-rust-packages-crates-modules)
- "Consider using generics and associated types to eliminate dependencies" —
  the `types` crate existed only to break a cycle between `interfaces` and
  `replicated_state`. [same]
- "Do not put generic code at the boundaries between the crates… architect it as a
  set of components where each of the components does something concrete and has
  non-generic interface." Monomorphization happens per crate, so generics at seams
  duplicate code into every consumer. [matklad, *Fast Rust Builds*](https://matklad.github.io/2021/09/04/fast-rust-builds.html)
- Quasi-circular test-utility crates ("`foo` dev-depends on `foo-test-utils` which
  depends on `foo`") compile `foo` twice with different type identities and
  "increase the incremental compilation time considerably." [mmapped.blog](https://mmapped.blog/posts/03-rust-packages-crates-modules)

### 3.3 Costs a split imposes

- **Visibility.** Everything a sibling crate touches must be `pub` all the way from
  the crate root; `pub(crate)`/`pub(in path)` stop at the crate boundary. [Rust
  Reference, *Visibility and privacy*](https://doc.rust-lang.org/reference/visibility-and-privacy.html)
- **Dead-code analysis.** "By using multiple crates rather than single crates, you
  lose the benefit of dead-code analysis (anything publicly exported can't be
  detected as unused)." [kpreid, Rust forum](https://users.rust-lang.org/t/design-patterns-opinions-required/108084)
- **Orphan rule.** A trait impl is valid only if the trait or a type in the impl is
  local to the crate; otherwise two crates could implement the same trait for the
  same type incompatibly. [Rust Reference, *Implementations*](https://doc.rust-lang.org/reference/items/implementations.html#orphan-rules)
  Splitting a crate routinely turns "impl backend trait for nsh type" into an
  orphan violation; the fix is a local newtype or moving the impl to the crate
  that owns the type. [Rust API Guidelines, C-COMMON-TRAITS](https://rust-lang.github.io/api-guidelines/interoperability.html)
- **LTO and cross-crate optimization.** "Not as much optimization is possible across
  crates, unless you use link-time optimization (LTO), which slows down compilation
  overall." [kpreid, Rust forum](https://users.rust-lang.org/t/design-patterns-opinions-required/108084)
- **Test and doc-test binaries.** Each file under `tests/` is compiled as its own
  binary that re-links the library; "each doc test is linked as a separate binary";
  matklad recommends one integration-test crate for a workspace and `doctest = false`
  in internal libraries. [matklad, *Delete Cargo Integration Tests*](https://matklad.github.io/2021/02/27/delete-cargo-integration-tests.html), [Cargo Targets](https://doc.rust-lang.org/cargo/reference/cargo-targets.html)
- **Workspace/IDE load.** Each member is a rust-analyzer unit and a manifest to
  keep; Slint explicitly moves examples and tests into other workspaces for this
  reason. [Slint manifest](https://github.com/slint-ui/slint/blob/master/Cargo.toml)

### 3.4 What the Cargo/Rust docs themselves say

- Workspaces share one `Cargo.lock`, one `target/` directory, and can share
  `[workspace.package]`, `[workspace.dependencies]` and `[workspace.lints]`; the
  Cargo book's tip is "Keep all member packages in a flat directory (commonly
  `crates/`) and use a glob pattern for the `members` field". [Cargo Book,
  *Workspaces*](https://doc.rust-lang.org/cargo/reference/workspaces.html)
- `[profile.*]` is read only from the workspace root; "Profile settings defined in
  dependencies will be ignored." [Cargo Book, *Profiles*](https://doc.rust-lang.org/cargo/reference/profiles.html)
- "Incremental compilation is only used for workspace members and 'path'
  dependencies." [Cargo Book, *Profiles*](https://doc.rust-lang.org/cargo/reference/profiles.html)
- Features are a union across the graph: "features should be *additive*. That is,
  enabling a feature should not disable functionality." [Cargo Book, *Features*](https://doc.rust-lang.org/cargo/reference/features.html)
- A package can have one library and any number of binaries; "Binaries can use the
  public API of the package's library." [Cargo Book, *Cargo Targets*](https://doc.rust-lang.org/cargo/reference/cargo-targets.html)
  A binary is a separate crate from its package's library and cannot reach
  private items — matklad's "confusing crates and packages" pitfall. [mmapped.blog](https://mmapped.blog/posts/03-rust-packages-crates-modules)
- `publish = false` is the explicit "never publish this" switch; docs.rs "documents
  all libraries published to crates.io", so unpublished workspace crates have no
  docs.rs page and need `cargo doc --document-private-items` locally. [Cargo Book,
  *Manifest*](https://doc.rust-lang.org/cargo/reference/manifest.html), [docs.rs
  About](https://docs.rs/about)

---

## 4. Recommended boundary model mapped to `riff-gui`

Today `riff-gui` is one crate (~41k lines of Rust under `src/`) over `riff-backend`, with
internal modules `screens` (~19.1k), `shell` (~6.5k), `cli` (~5.3k), `bridge` (~5.0k),
`model.rs` (~3.0k), `platform` (~0.7k), `menus` (~0.6k), `components` (~0.1k). [OBSERVED - `wc -l`
over `crates/riff-gui/src`]
The two frontend leaves already match the Zed pattern: `riff-gui-theme` (design
tokens, no `riff-*` edge) ≈ Zed's `theme`; `riff-gui-components` (state-free
primitives) ≈ Zed's `component`. [OBSERVED — `strata.toml`; Zed manifests above]

### 4.1 The cycle that blocks a split

`shell/` and `screens/` currently depend on each other in both directions:

- `shell/layout.rs` builds screen elements (`screens::queue::panel`,
  `screens::duplicate_tracks::screen`, `screens::settings::screen`, …);
  `shell/actions.rs` dispatches into `screens::library::list`,
  `screens::playlists`, `screens::smart_playlists`, `screens::now_playing`;
  `shell/escape.rs` asks each screen to `dismiss_escape`. [OBSERVED — grep of
  `crates/riff-gui/src/shell`]
- `screens/*` use `shell::Focus`, `shell::Slot`, `shell::tool_tabs::*`,
  `shell::sidebar::pane_shell`, `shell::actions::RowVerb`. [OBSERVED — grep of
  `crates/riff-gui/src/screens`]

Zed avoids this by making `workspace` the *lower* crate and feature crates depend
on it, with the binary wiring panels in. rust-analyzer avoids it by putting shared
state in `ide-db` below all feature crates. [OBSERVED — §2.3] A crate split of
`riff-gui` therefore needs one of two inversions before shell and screens can be
separate crates: shell exposes a small contract (`Focus`/`Slot`, the tab
enumeration, `pane_shell`) that screens depend on while the *composition* of
screens into the layout moves up into the app crate; or the screen-facing calls in
`shell/actions.rs`, `shell/escape.rs` and `shell/focus.rs` move into the screens
and are reached through a trait/dispatch table owned by the app crate. [INFERENCE]

### 4.2 Candidate crates (proposal, [INFERENCE])

| Proposed crate | Contents (current modules) | May depend on | Must not depend on |
|---|---|---|---|
| `riff-gui-theme` (exists) | `palette`, `tokens`, `type_roles`, `motion`, `fonts`, `icons`, `brand`, `ring` | nsh-core/base | anything `riff-*` |
| `riff-gui-components` (exists) | `button`, `cover`, `empty_state`, `sort_header`, `time`, `track_row` | theme, `riff-persistence` contract, nsh-core | bridge, model, shell, screens |
| `riff-gui-model` (new) | `model.rs` view vocabulary, projection reads, nav enums (`LeftTab`, `RightTab`, `DuplicateView`) | theme, `riff-backend` domain DTOs | nsh runtime, screens, shell |
| `riff-gui-bridge` (new) | `bridge/` — `UiState` signals, `UiModel`, `pump`, `rows`, `sort`, `covers`, `toasts`, `fidelity` | model, `riff-backend`, `riff-i18n` | shell, screens, platform, cli |
| `riff-gui-platform` (new) | `platform/` — tray, notifications, window_state, duplicate_files, library_paths, dev_env | `riff-backend` (events, domain), nsh-platform-* | bridge signals, shell, screens |
| `riff-gui-shell` (new) | `shell/` chrome: title bar, sidebar, player bar, layout, focus traversal, shortcuts, tool tabs, menus | model, bridge (read signals + dispatch intents), theme, components | screens (see §4.1) |
| `riff-gui-screen-*` (optional, per screen) | one crate per large screen: `screens/library`, `screens/smart_playlists`, `screens/duplicate_tracks`, `screens/settings`, `screens/inspector`, `screens/fidelity`, `screens/playlists`, `screens/queue`, `screens/now_playing` | model, bridge, theme, components, shell contract | each other, shell internals |
| `riff-gui-app` (new) | `app.rs`, `lib.rs`, `i18n.rs`, the layout that mounts screens into shell slots, the binary entry | all of the above | — |
| `riff-cli` (new) | `cli/` — the one-shot console path | `riff-backend`, `riff-i18n` | bridge, shell, screens |

Dependency direction, bottom to top:

```
riff-backend  riff-i18n
      |           |
  riff-gui-model ---------- riff-gui-platform
      |                        |
  riff-gui-bridge         riff-gui-theme
      |                        |
      +--> riff-gui-shell <----+
      |        |
      +--> riff-gui-screen-* --+
               |
          riff-gui-app  (binary `riff`, mounts screens into shell)
               |
          riff-cli      (console path; does not initialise the UI)
```

This is the same shape as Zed (`theme`/`component` → `ui` → feature crates →
`workspace` → `zed`) and rust-analyzer (`hir` → `ide-db` → `ide-*` → `ide` →
binary). [INFERENCE, modelled on §2]

### 4.3 What belongs where (and what commonly fails)

- **Design-system / primitives crate.** State-free, takes props, emits intents as
  data. `riff-gui-components` already does this: `track_row` "takes its display
  facts, mode, column, focus, selection, playback facts and intents as props and
  names no shell or bridge type", with `bridge/rows.rs` supplying props. [OBSERVED —
  `docs/technical/architecture.md`, `crates/riff-gui-components/src/track_row.rs`]
  The failure mode is letting it read app signals "just this once", which turns
  the leaf into a second state owner; riff fences this with
  `rules/components-names-no-app-state.yml`. [OBSERVED — `strata.toml`, `rules/`]
- **State/bridge crate.** Owns `AppRuntime`, the signals and the pump — the one
  signal writer. This is the "common lower state crate" of rust-analyzer's
  `ide-db` and Zed's `project`/`workspace`. It must not depend on chrome or
  screens. The failure mode is the reverse edge: a screen mutating signals directly
  or bridge reaching into a screen to read its local state. [INFERENCE]
- **Shell/chrome crate.** Chrome reads signals and dispatches intents; it must not
  render screens or call screen functions (the current cycle). The failure mode is
  the "god shell": Zed's `workspace` crate is large but its manifest is the tell —
  it depends on `project`, `ui`, `theme`, `component`, `zed_actions`, and feature
  crates depend on *it*. [OBSERVED — workspace manifest]
- **Screen/feature crates.** Depend on model + bridge + theme + components; never
  on each other; communicate through shared intents/actions defined below them
  (Zed's `zed_actions`, rust-analyzer's `ide-db`). The failure mode is "widget crate
  sprawl": one crate per small component, each adding a manifest, a test target and
  an API. Only split a screen when it has its own dependency set or changes on its
  own cadence. [kpreid; rusthacks]
- **Platform crate.** Wraps OS services behind plain functions/types; depends on
  backend DTOs and nsh-platform crates, not on signals. Today `platform/*.rs` name
  `riff_backend::app::events::{NoticeSeverity, NoticePayload}` and
  `riff_backend::domain::messages::*`, so a split keeps that edge and adds no
  cycle. [OBSERVED — grep of `crates/riff-gui/src/platform`]
- **CLI.** Already a separate path inside the binary that runs before UI init;
  its only shared surface is the backend view session, the dictionaries and the
  report types (`output.rs`, `messages.rs`). It does not need the bridge or shell,
  so it is the cheapest module to lift out. [OBSERVED — `src/cli/mod.rs`,
  `docs/technical/architecture.md`] The cost is the second binary target and its
  re-link; matklad notes linking cost scales with `binaries × libraries`.
  [matklad, *Fast Rust Builds*](https://matklad.github.io/2021/09/04/fast-rust-builds.html)
- **Binary/composition crate.** Keeps `main.rs` thin: parse args, pick CLI or GUI,
  mount the app. Zed's `zed` crate and rust-analyzer's binary both do this.
  [OBSERVED — §2.3]

### 4.4 How features share state without a god crate

The sourced patterns, in order of fit for riff:

1. **Downward data, upward events / typed intents.** GPUI: entities are owned by
   `App`; a child holds `Entity<Parent>`/`WeakEntity` and calls
   `cx.emit(event)`; a parent subscribes with `cx.subscribe`. Events are queued and
   delivered after the update, so handlers do not re-enter. [GPUI docs, *Entities
   and Data Flow*](https://gpui.rs/docs/concepts/entities/), [Zed blog, *Ownership
   and data flow in GPUI*](https://zed.dev/blog/gpui-ownership)
   This is the Rust-native version of props + callbacks, and it maps onto riff's
   "screens read signals, write intents; bridge owns the one writer".
2. **Reducer/action enum below the feature crates.** Iced's Elm architecture:
   state, messages, update, view. [Iced Book, *Architecture*](https://book.iced.rs/architecture.html)
   Zed's `zed_actions` is the crate-level version: a shared `Action` vocabulary so
   features do not import each other. [zed_actions](https://github.com/zed-industries/zed/blob/main/crates/zed_actions/src/lib.rs)
3. **Signals passed down, not globals.** Dioxus: a `Signal<T>` is `Copy`; a
   component subscribes only where it reads, and signals are passed through props
   or context. [dioxus-signals README](https://github.com/DioxusLabs/dioxus/blob/main/packages/signals/README.md)
   Slint's callbacks are the same idea in the view language: a component declares
   `callback name;`, a parent sets the handler. [Slint docs, *Callbacks*](https://docs.slint.dev/latest/docs/slint/reference/language/callbacks.md)
4. **Facade re-exports.** `ide` re-exports feature crates' APIs; `iced` re-exports
   `iced_core`/`iced_widget`/`iced_runtime`; `bevy` is a facade with feature
   collections; `slint` is a facade over `internal/core`. [rust-analyzer
   architecture](https://github.com/rust-lang/rust-analyzer/blob/master/docs/book/src/contributing/architecture.md),
   [Iced manifest](https://github.com/iced-rs/iced/blob/master/Cargo.toml),
   [Bevy manifest](https://github.com/bevyengine/bevy/blob/main/Cargo.toml),
   [Slint manifest](https://github.com/slint-ui/slint/blob/master/Cargo.toml)
   For riff this means the app crate (or a `riff-gui` facade) re-exports screens
   so tests and the binary have one import path, while the internal crates stay
   unpublished.
5. **Tests at the workspace root.** `riff-tests` already exists as the one
   integration-test crate that sees every production crate (`strata.toml`
   `tests` layer). That matches matklad's "one integration-test crate with several
   modules" and Cargo's note that each `tests/*.rs` file becomes its own binary.
   [Cargo Targets](https://doc.rust-lang.org/cargo/reference/cargo-targets.html),
   [matklad](https://matklad.github.io/2021/02/27/delete-cargo-integration-tests.html)
   Per-crate unit tests stay in the crate that owns the logic; per-crate
   integration tests are where the re-link cost comes from.

---

## 5. Risks and anti-patterns

- **Too many tiny crates.** "Each additional crate has its own overhead";
  kpreid's rule is to split only once crates are "fairly large" and an improvement
  is measured. A 2017 forum rule of thumb: if the source is smaller than its
  README/build config, it is too small. [kpreid](https://users.rust-lang.org/t/design-patterns-opinions-required/108084),
  [*Small dependencies in rust?*](https://users.rust-lang.org/t/small-dependencies-in-rust-do-or-dont/14718)
- **The `common`/`utils` crate.** It "changes constantly, depends on everything and
  is published by nobody, so it becomes the file everyone recompiles." [rusthacks](https://rusthacks.dev/library/cargo-workspaces-explained)
- **Shared model types as a hub.** A `types` crate with many reverse dependencies
  is "doomed to be a type-two dependency hub"; keep it "small and stable", or use
  generics/associated types to remove the edge. [mmapped.blog](https://mmapped.blog/posts/03-rust-packages-crates-modules)
  In riff terms: `riff-gui-model` must stay vocabulary + pure projections, not
  grow into a second `model.rs` that names bridge internals.
- **Circular and quasi-circular dependencies.** Cargo forbids crate cycles
  outright; the "escape hatch" is a test-utils crate that depends back on its
  subject, which compiles the subject twice and costs incremental time.
  [mmapped.blog](https://mmapped.blog/posts/03-rust-packages-crates-modules)
  Zed instead threads a `test-support` feature through every crate (`workspace/test-support`
  enables `project/test-support`, `editor/test-support`, …). [workspace manifest](https://github.com/zed-industries/zed/blob/main/crates/workspace/Cargo.toml),
  [project manifest](https://github.com/zed-industries/zed/blob/main/crates/project/Cargo.toml)
- **Chain-shaped dependency graphs.** A linear chain serialises compilation and
  rebuilds everything downstream on any change. [matklad](https://matklad.github.io/2021/09/04/fast-rust-builds.html)
  A frontend split that goes `model → bridge → shell → screens → app` is exactly
  that chain; the screens should hang off model/bridge in parallel.
- **Exposing internals to satisfy a sibling.** Moving code across a crate boundary
  forces `pub`; once public it is part of the API and cannot be flagged as unused.
  [kpreid](https://users.rust-lang.org/t/design-patterns-opinions-required/108084)
  Riff's `public_modules` entries in `strata.toml` are the mitigation; keep the
  list short.
- **Orphan-rule breakage.** Splitting a crate often moves an `impl ForeignTrait for
  ForeignType` out of the crate that owns one of them. [Rust Reference](https://doc.rust-lang.org/reference/items/implementations.html#orphan-rules)
- **Feature leakage.** Features unify across the workspace, so a feature enabled
  for one screen crate is enabled for every consumer of the shared dependency;
  features must stay additive. [Cargo Book, *Features*](https://doc.rust-lang.org/cargo/reference/features.html)
  Screen-gating features are a poor substitute for a crate boundary when the
  dependency sets are the real difference. [INFERENCE]
- **Build-time regressions from a split that was never measured.** Use the build
  timings report before and after; kpreid's advice is to measure. [kpreid](https://users.rust-lang.org/t/design-patterns-opinions-required/108084),
  [matklad](https://matklad.github.io/2021/09/04/fast-rust-builds.html)
- **Ownership friction.** Small crates mean more manifests, more owners, more
  cross-crate PRs; the 2017 forum thread's counterpoint was that a monolithic
  design "reduces the issues you have when there are lots of different crates
  which all have their own error types, as well as other 'fun' coherence/dependency
  problems." [*Strategies for managing microcrate hierarchies*](https://users.rust-lang.org/t/strategies-for-managing-microcrate-heirarchies/13966)
- **No docs.rs for private crates.** Unpublished crates are not built by docs.rs;
  internal docs need `cargo doc --document-private-items` and the workspace's
  `private_intra_doc_links = "allow"` already reflects that. [docs.rs About](https://docs.rs/about),
  [Cargo Book, *Manifest*](https://doc.rust-lang.org/cargo/reference/manifest.html)
- **A binary cannot see its library's private items.** `src/main.rs` is a separate
  crate from `src/lib.rs`; anything `main.rs` or the CLI needs must be `pub`.
  [mmapped.blog](https://mmapped.blog/posts/03-rust-packages-crates-modules),
  [Cargo Targets](https://doc.rust-lang.org/cargo/reference/cargo-targets.html)

### 5.1 Enforcement options (observed in the wild)

| Mechanism | What it enforces | Source |
|---|---|---|
| `[workspace.lints]` + `[lints] workspace = true` | one lint set across members; `unsafe_code = "deny"`, `missing_docs`, etc. | [Cargo Book, *Workspaces*](https://doc.rust-lang.org/cargo/reference/workspaces.html) |
| `[lints.cargo] unused_dependencies = "deny"` | catches edges left behind after a move | [Cargo Book, *Lints*](https://doc.rust-lang.org/cargo/reference/lints.html), [Tauri manifest](https://github.com/tauri-apps/tauri/blob/dev/Cargo.toml) |
| `cargo deny check bans` (`allow`/`deny`, `wrappers`, `workspace-dependencies`) | crate allow/deny lists, "only this crate may use X", workspace-dependency hygiene | [cargo-deny bans](https://embarkstudios.github.io/cargo-deny/checks/bans/index.html), [bans config](https://embarkstudios.github.io/cargo-deny/checks/bans/cfg.html) |
| `cargo modules dependencies --acyclic` | module-level cycles inside a crate; `structure`/`orphans` for visibility and dead files | [cargo-modules README](https://github.com/regexident/cargo-modules/blob/main/README.md) |
| `cargo shear` / `[package.metadata.cargo-shear]` | unused dependencies (Zed runs it per crate) | [project manifest](https://github.com/zed-industries/zed/blob/main/crates/project/Cargo.toml) |
| `cargo build -Z timings` | where the graph serialises | [matklad](https://matklad.github.io/2021/09/04/fast-rust-builds.html) |
| `riff-arch` (`strata.toml` + `sgconfig.yml`) | the layer DAG, per-crate external allowlists, module visibility, authority rules | [OBSERVED — `strata.toml`, `tools/arch`] |

Cargo-deny's `bans` covers whole-crate allow/deny and "wrappers" (one named crate
may depend on a banned crate; all transitive users are denied), but there is no
built-in per-layer rule; an open issue asks for "per-layer (crate-group)
dependency boundaries within a workspace". [cargo-deny issue #891](https://github.com/EmbarkStudios/cargo-deny/issues/891)
That gap is why riff carries its own `strata.toml` gate.

---

## 6. Sources

**Workspace manifests / source (primary, read 2026-12-31)**

- Zed: [root Cargo.toml](https://github.com/zed-industries/zed/blob/main/Cargo.toml), [crates/zed](https://github.com/zed-industries/zed/blob/main/crates/zed/Cargo.toml), [crates/workspace](https://github.com/zed-industries/zed/blob/main/crates/workspace/Cargo.toml), [crates/ui](https://github.com/zed-industries/zed/blob/main/crates/ui/Cargo.toml), [crates/component](https://github.com/zed-industries/zed/blob/main/crates/component/Cargo.toml), [crates/editor](https://github.com/zed-industries/zed/blob/main/crates/editor/Cargo.toml), [crates/project_panel](https://github.com/zed-industries/zed/blob/main/crates/project_panel/Cargo.toml), [crates/project](https://github.com/zed-industries/zed/blob/main/crates/project/Cargo.toml), [crates/zed_actions](https://github.com/zed-industries/zed/blob/main/crates/zed_actions/src/lib.rs), [crates/zed/src/zed.rs](https://github.com/zed-industries/zed/blob/main/crates/zed/src/zed.rs)
- GPUI: [root Cargo.toml](https://github.com/zed-industries/gpui/blob/main/Cargo.toml)
- Zed docs: [Developing Zed](https://zed.dev/docs/development)
- Lapce: [root Cargo.toml](https://github.com/lapce/lapce/blob/master/Cargo.toml), [lapce-app](https://github.com/lapce/lapce/blob/master/lapce-app/Cargo.toml)
- Helix: [root Cargo.toml](https://github.com/helix-editor/helix/blob/master/Cargo.toml), [helix-view](https://github.com/helix-editor/helix/blob/master/helix-view/Cargo.toml), [helix-tui](https://github.com/helix-editor/helix/blob/master/helix-tui/Cargo.toml), [helix-term](https://github.com/helix-editor/helix/blob/master/helix-term/Cargo.toml)
- Bevy: [root Cargo.toml](https://github.com/bevyengine/bevy/blob/main/Cargo.toml), [bevy_ui](https://github.com/bevyengine/bevy/blob/main/crates/bevy_ui/Cargo.toml), [bevy_ui_render](https://github.com/bevyengine/bevy/blob/main/crates/bevy_ui_render/Cargo.toml)
- egui: [root Cargo.toml](https://github.com/emilk/egui/blob/main/Cargo.toml)
- Iced: [root Cargo.toml](https://github.com/iced-rs/iced/blob/master/Cargo.toml), [Iced Book — Architecture](https://book.iced.rs/architecture.html)
- Slint: [root Cargo.toml](https://github.com/slint-ui/slint/blob/master/Cargo.toml), [Callbacks](https://docs.slint.dev/latest/docs/slint/reference/language/callbacks.md)
- Dioxus: [root Cargo.toml](https://github.com/DioxusLabs/dioxus/blob/main/Cargo.toml), [dioxus-signals README](https://github.com/DioxusLabs/dioxus/blob/main/packages/signals/README.md)
- Tauri: [root Cargo.toml](https://github.com/tauri-apps/tauri/blob/dev/Cargo.toml)
- Alacritty: [root Cargo.toml](https://github.com/alacritty/alacritty/blob/master/Cargo.toml)
- rust-analyzer: [root Cargo.toml](https://github.com/rust-lang/rust-analyzer/blob/master/Cargo.toml), [architecture](https://github.com/rust-lang/rust-analyzer/blob/master/docs/book/src/contributing/architecture.md), [ide](https://github.com/rust-lang/rust-analyzer/blob/master/crates/ide/Cargo.toml), [ide-assists](https://github.com/rust-lang/rust-analyzer/blob/master/crates/ide-assists/Cargo.toml)
- Servo: [root Cargo.toml](https://github.com/servo/servo/blob/main/Cargo.toml)

**Framework documentation**

- GPUI: [Entities and Data Flow](https://gpui.rs/docs/concepts/entities/)
- Zed blog: [Ownership and data flow in GPUI](https://zed.dev/blog/gpui-ownership)
- Iced Book: [Architecture](https://book.iced.rs/architecture.html)

**Cargo / Rust reference**

- [The Cargo Book — Workspaces](https://doc.rust-lang.org/cargo/reference/workspaces.html)
- [The Cargo Book — Profiles](https://doc.rust-lang.org/cargo/reference/profiles.html)
- [The Cargo Book — Cargo Targets](https://doc.rust-lang.org/cargo/reference/cargo-targets.html)
- [The Cargo Book — Features](https://doc.rust-lang.org/cargo/reference/features.html)
- [The Cargo Book — Lints](https://doc.rust-lang.org/cargo/reference/lints.html)
- [The Cargo Book — Manifest](https://doc.rust-lang.org/cargo/reference/manifest.html)
- [The Cargo Book — Optimizing Build Performance](https://doc.rust-lang.org/cargo/guide/build-performance.html)
- [The Rust Reference — Implementations / orphan rules](https://doc.rust-lang.org/reference/items/implementations.html#orphan-rules)
- [The Rust Reference — Visibility and privacy](https://doc.rust-lang.org/reference/visibility-and-privacy.html)
- [Rust API Guidelines](https://rust-lang.github.io/api-guidelines/) ([Interoperability / C-COMMON-TRAITS](https://rust-lang.github.io/api-guidelines/interoperability.html))
- [Rust Compiler Dev Guide — Incremental compilation](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation.html)
- [docs.rs — About](https://docs.rs/about)

**Maintainer writing**

- matklad: [One Hundred Thousand Lines of Rust](https://matklad.github.io/2021/09/05/Rust100k.html), [Large Rust Workspaces](https://matklad.github.io/2021/08/22/large-rust-workspaces.html), [Fast Rust Builds](https://matklad.github.io/2021/09/04/fast-rust-builds.html), [Delete Cargo Integration Tests](https://matklad.github.io/2021/02/27/delete-cargo-integration-tests.html)
- Roman Kashitsyn: [Rust at scale: packages, crates, and modules](https://mmapped.blog/posts/03-rust-packages-crates-modules)
- Rust forum: [Design patterns: opinions required!](https://users.rust-lang.org/t/design-patterns-opinions-required/108084), [Strategies for managing microcrate hierarchies](https://users.rust-lang.org/t/strategies-for-managing-microcrate-heirarchies/13966), [Small dependencies in rust? do or don't?](https://users.rust-lang.org/t/small-dependencies-in-rust-do-or-dont/14718)
- [RustHacks — When to Split a Rust Project Into Cargo Workspaces](https://rusthacks.dev/library/cargo-workspaces-explained)

**Tooling**

- [cargo-deny — bans](https://embarkstudios.github.io/cargo-deny/checks/bans/index.html), [bans config](https://embarkstudios.github.io/cargo-deny/checks/bans/cfg.html), [issue #891](https://github.com/EmbarkStudios/cargo-deny/issues/891)
- [cargo-modules](https://github.com/regexident/cargo-modules/blob/main/README.md)
