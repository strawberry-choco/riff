//! The N16 end-to-end flows, driven headless through the real shell over a
//! mutating mock runtime: a playlist's create, rename and delete; a tag
//! edit's submission; the settings toggle's session write; the queue's
//! promote and clear. Selectors address the production `testID`s, so the
//! tests fail when the real controls disappear.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::{MockRuntime, mock_runtime};
use crossbeam_channel::unbounded;
use nsh_base::button;
use nsh_core::prelude::*;
use nsh_engine::EngineConfig;
use nsh_testing::Headless;
use riff_backend::app::MutexExt;
use riff_backend::app::events::BackendEvents;
use riff_backend::app::preferences::Preferences;
use riff_backend::app::state::{LibrarySession, PlaybackSession};
use riff_backend::app::store::{
    CustomSmartPlaylist, PlaylistEntry, PlaylistStore, SmartPlaylistTree, StoreGeneration,
};
use riff_backend::app::tag_edit_service::TagEditOutcome;
use riff_backend::app::transport::{ChannelTransport, Transport};
use riff_backend::app::views::SessionViews;
use riff_backend::domain::Playlist;
use riff_backend::domain::messages::{CommonKey, DetailMessage};
use riff_backend::domain::{
    Album, Combine, Comparison, MatchableField, PlaybackCommand, PlaylistId, RootBox, Rule,
    RuleBox, RuleChild, RuleValue, TagChange, Track, TrackId,
};
use riff_gui_bridge::{UiModel, install};
use riff_persistence::errors::StoreError;

use crate::mocks::{
    FakeTagEdits, MockLibraryMutationStore, MockLibraryQueryStore, MockSettingsStore,
};
use crate::nsh_bridge_tests::{probe_tracks, spawn_command_applier};
use crate::open_properties;

/// A mutating playlist store: creation, rename, delete and reorder land in
/// shared rows and bump the playlist generation, so the projection's cache
/// refetches and the sidebar and stage follow.
#[derive(Clone, Default)]
pub(crate) struct FlowPlaylists {
    rows: Arc<Mutex<Vec<Playlist>>>,
    known: Arc<Mutex<std::collections::HashMap<TrackId, Track>>>,
    generation: StoreGeneration,
}

impl FlowPlaylists {
    fn new(known: Vec<Track>) -> Self {
        Self::seeded(Vec::new(), known)
    }

    /// A store already carrying `rows`, whose entries resolve through
    /// `known` — the fixture the keyboard suites open a playlist from.
    pub(crate) fn seeded(rows: Vec<Playlist>, known: Vec<Track>) -> Self {
        let map = known.into_iter().map(|t| (t.id.clone(), t)).collect();
        Self {
            rows: Arc::new(Mutex::new(rows)),
            known: Arc::new(Mutex::new(map)),
            generation: StoreGeneration::new(),
        }
    }

    /// Record a committed mutation the probe did not perform through the
    /// store's own methods, so the projection's cache refetches and the
    /// pump's sidebar re-reads the custom lists — the way a rename or a
    /// delete committed elsewhere reaches the editor's draft.
    pub(crate) fn bump_generation(&self) {
        self.generation.bump();
    }

    /// One playlist's entries in store order — the order a reorder and a
    /// removal must leave behind.
    pub(crate) fn tracks_of(&self, id: &PlaylistId) -> Vec<TrackId> {
        self.rows
            .lock_or_recover()
            .iter()
            .find(|row| &row.id == id)
            .map_or_else(Vec::new, |row| row.tracks.clone())
    }
}

impl PlaylistStore for FlowPlaylists {
    fn load_playlists(&self) -> Result<Vec<Playlist>, StoreError> {
        Ok(self.rows.lock_or_recover().clone())
    }

    fn load_playlist_entries(&self, id: &PlaylistId) -> Result<Vec<PlaylistEntry>, StoreError> {
        let rows = self.rows.lock_or_recover();
        let Some(playlist) = rows.iter().find(|p| &p.id == id) else {
            return Ok(Vec::new());
        };
        let known = self.known.lock_or_recover();
        Ok(playlist
            .tracks
            .iter()
            .map(|id| PlaylistEntry {
                id: id.clone(),
                track: known.get(id).cloned(),
                valid: known.contains_key(id),
            })
            .collect())
    }

    fn create_playlist(
        &mut self,
        name: &str,
        _initial_tracks: &[TrackId],
    ) -> Result<PlaylistId, StoreError> {
        let name = name.trim().to_owned();
        let id = PlaylistId::new(&name);
        self.rows
            .lock_or_recover()
            .push(Playlist::new(id.clone(), name));
        self.generation.bump();
        Ok(id)
    }

    fn rename_playlist(&mut self, id: &PlaylistId, new_name: &str) -> Result<bool, StoreError> {
        let mut rows = self.rows.lock_or_recover();
        let Some(row) = rows.iter_mut().find(|p| &p.id == id) else {
            return Ok(false);
        };
        new_name.trim().clone_into(&mut row.name);
        drop(rows);
        self.generation.bump();
        Ok(true)
    }

    fn delete_playlist(&mut self, id: &PlaylistId) -> Result<bool, StoreError> {
        let before = self.rows.lock_or_recover().len();
        self.rows.lock_or_recover().retain(|p| &p.id != id);
        let after = self.rows.lock_or_recover().len();
        self.generation.bump();
        Ok(before != after)
    }

    fn add_playlist_entry(&mut self, id: &PlaylistId, track: &TrackId) -> Result<bool, StoreError> {
        let mut rows = self.rows.lock_or_recover();
        let Some(row) = rows.iter_mut().find(|p| &p.id == id) else {
            return Ok(false);
        };
        if row.tracks.contains(track) {
            return Ok(false);
        }
        row.tracks.push(track.clone());
        drop(rows);
        self.generation.bump();
        Ok(true)
    }

    fn remove_playlist_entries(
        &mut self,
        id: &PlaylistId,
        track: &TrackId,
    ) -> Result<bool, StoreError> {
        let mut rows = self.rows.lock_or_recover();
        let Some(row) = rows.iter_mut().find(|p| &p.id == id) else {
            return Ok(false);
        };
        let before = row.tracks.len();
        row.tracks.retain(|t| t != track);
        let removed = before != row.tracks.len();
        drop(rows);
        if removed {
            self.generation.bump();
        }
        Ok(removed)
    }

    fn reorder_playlist_entries(
        &mut self,
        id: &PlaylistId,
        ordered: &[TrackId],
    ) -> Result<bool, StoreError> {
        let mut rows = self.rows.lock_or_recover();
        let Some(row) = rows.iter_mut().find(|p| &p.id == id) else {
            return Ok(false);
        };
        row.tracks.clone_from(&ordered.to_vec());
        drop(rows);
        self.generation.bump();
        Ok(true)
    }

    fn playlist_generation(&self) -> StoreGeneration {
        self.generation.clone()
    }
}

/// The id the flow runtime's smart-list write answers with — the row its query
/// store seeds, so the editor's Save lands on the list the open stage reads
/// back.
fn probe_smart_list_id() -> PlaylistId {
    PlaylistId("spl-probe-picks".to_owned())
}

/// The stored tree the flow runtime answers for its seeded smart list — the
/// one rule the editor writes, so the list's count read has a readable tree.
pub(crate) fn probe_smart_tree() -> SmartPlaylistTree {
    SmartPlaylistTree::new(RootBox::new(RuleBox::new(Combine::All).with_children(
        vec![RuleChild::Rule(Rule::new(
            MatchableField::Artist,
            Comparison::Contains,
            Some(RuleValue::Text("Probe".to_owned())),
        ))],
    )))
}

/// The yes/no answer a saved tree's single Rule holds, as the readout's word:
/// `yes`, `no`, or `other` for anything that is not a whole flag rule.
fn smart_flag_word(tree: &SmartPlaylistTree) -> &'static str {
    match tree.root().children() {
        [RuleChild::Rule(rule)] => match rule.value() {
            Some(RuleValue::YesNo(true)) => "yes",
            Some(RuleValue::YesNo(false)) => "no",
            _ => "other",
        },
        _ => "other",
    }
}

/// The flow probe: the mock runtime with mutating playlists, under the real
/// shell, plus readout buttons for facts only the engine thread holds.
#[component]
pub(crate) fn FlowProbeApp() -> impl IntoElement {
    let (one, two) = probe_tracks();
    let library_ids = vec![one.id.clone(), two.id.clone()];
    let playback = Arc::new(Mutex::new(PlaybackSession::default()));
    let (cmd_tx, cmd_rx) = unbounded::<PlaybackCommand>();
    spawn_command_applier(cmd_rx, Arc::clone(&playback), library_ids.clone());
    let seed_transport = ChannelTransport::new(cmd_tx.clone());

    let backend_events = Arc::new(Mutex::new(BackendEvents::default()));
    let (_change_tx, _notice_tx) = crate::subscribe_backend_events(&backend_events);

    let library = Arc::new(Mutex::new(LibrarySession::default()));
    let settings_store = MockSettingsStore::default();
    let preferences = Preferences::hydrate(
        &playback,
        &library,
        &settings_store,
        &ChannelTransport::new(unbounded().0),
    );

    let tracks = vec![one.clone(), two.clone()];
    let library_map: std::collections::HashMap<TrackId, Track> =
        tracks.iter().map(|t| (t.id.clone(), t.clone())).collect();
    let album = Album {
        title: "Probe Album".to_owned(),
        artist: "Probe Artist".to_owned(),
        tracks: vec![one.id.clone(), two.id.clone()],
        year: None,
        genre: None,
    };
    let playlists = FlowPlaylists::new(tracks.clone());
    // The probe's custom-list rows: a shared cell a probe button can rename
    // or delete, so a change committed elsewhere reaches the open editor's
    // draft through the pump's enumeration and the editor's own reconcile.
    let custom_lists = Arc::new(Mutex::new(vec![CustomSmartPlaylist::new(
        probe_smart_list_id(),
        "Probe Picks".to_owned(),
        std::time::SystemTime::UNIX_EPOCH,
    )]));
    let views = SessionViews::new(
        Box::new(MockLibraryQueryStore {
            library: library_map,
            flat: tracks,
            library_counts: riff_persistence::store::LibraryCounts {
                tracks: 2,
                artists: 1,
                albums: 1,
                genres: 1,
            },
            albums: vec![album.clone()],
            paged_albums: vec![album],
            // One saved smart list, the row the editor's Save answers with —
            // so the stage it opens can show the name and the count. Read
            // through the shared cell the probe buttons mutate.
            custom_smart_playlists_shared: Some(Arc::clone(&custom_lists)),
            custom_page: vec![one.clone(), two.clone()],
            smart_playlist_trees: [(probe_smart_list_id(), probe_smart_tree())]
                .into_iter()
                .collect(),
            tracks_by_album: [(
                ("Probe Artist".to_owned(), "Probe Album".to_owned()),
                vec![one, two],
            )]
            .into_iter()
            .collect(),
            ..MockLibraryQueryStore::default()
        }),
        Box::new(playlists.clone()),
        Box::new(riff_persistence::test_support::StubFingerprintQueryStore::empty()),
        Box::new(riff_persistence::test_support::StubFidelityStore::empty()),
    );

    let tag_edits = FakeTagEdits::new();
    let tags_handle = tag_edits.clone();
    let payload_handle = tag_edits.clone();
    let saved_outcomes = tag_edits.clone();
    let failed_outcomes = tag_edits.clone();
    let smart_lists = MockLibraryMutationStore::with_smart_playlist(probe_smart_list_id());
    let smart_saves = smart_lists.smart_saves();
    // The external-change probes: the shared custom-list rows and the
    // playlist store whose generation the pump's sidebar follows.
    let external_lists = Arc::clone(&custom_lists);
    let external_playlists = playlists.clone();

    let runtime = mock_runtime(MockRuntime {
        playback,
        library: Arc::clone(&library),
        backend_events,
        ui_transport: Box::new(ChannelTransport::new(cmd_tx)),
        preferences,
        settings: Box::new(settings_store),
        playlists: Box::new(playlists.clone()),
        library_mutations: Box::new(smart_lists),
        session_views: views,
        tag_edits: Box::new(tag_edits),
        ..Default::default()
    });

    let model = stored(UiModel::new(runtime, None));
    install(model);
    let state = model.with(|m| m.signals());
    let session_line = signal(String::new());
    let session_out = session_line;
    let tags_line = signal(String::new());
    let tags_out = tags_line;
    let payload_line = signal(String::new());
    let payload_out = payload_line;
    let smart_line = signal(String::new());
    let smart_out = smart_line;
    let smart_flag_line = signal(String::new());
    let smart_flag_out = smart_flag_line;
    let smart_saves_flag = Arc::clone(&smart_saves);
    let queue_len = move || state.playback.get().queue_len;
    let seed_state = state;
    let shell_mounted = signal(true);

    view()
        .flex_1()
        .flex_col()
        .child(
            when(shell_mounted, move || {
                riff_gui_shell::install(model, riff_gui::composition::surfaces())
            })
            .otherwise(move || {
                view()
                    .test_id("flow-shell-unmounted")
                    .child(text("shell unmounted"))
            }),
        )
        .child(
            view()
                .flex_row()
                .gap(px(8.0))
                .child(
                    button()
                        .test_id("flow-toggle-shell")
                        .on_press(move || shell_mounted.update(|shown| *shown = !*shown))
                        .child(text("toggle shell")),
                )
                .child(
                    button()
                        .test_id("flow-read-session")
                        .on_press({
                            let library = Arc::clone(&library);
                            move || {
                                let library = library.lock_or_recover();
                                session_out.set(format!(
                                    "flow session advanced {}",
                                    library.ui_flags.advanced_mode
                                ));
                            }
                        })
                        .child(text("read session")),
                )
                .child(
                    button()
                        .test_id("flow-read-tags")
                        .on_press(move || {
                            tags_out.set(format!("flow tags {}", tags_handle.requests().len()));
                        })
                        .child(text("read tags")),
                )
                .child(
                    button()
                        .test_id("flow-read-tag-payload")
                        .on_press(move || {
                            let requests = payload_handle.requests();
                            let years: Vec<String> = requests
                                .iter()
                                .map(|request| match &request.edit.year {
                                    Some(TagChange::Set(year)) => year.to_string(),
                                    Some(TagChange::Clear) => "clear".to_owned(),
                                    None => "-".to_owned(),
                                })
                                .collect();
                            let titles: Vec<String> = requests
                                .iter()
                                .map(|request| match &request.edit.title {
                                    Some(TagChange::Set(title)) => title.clone(),
                                    Some(TagChange::Clear) => "clear".to_owned(),
                                    None => "-".to_owned(),
                                })
                                .collect();
                            payload_out.set(format!(
                                "flow payload {} year {} title {}",
                                requests.len(),
                                years.join(","),
                                titles.join(",")
                            ));
                        })
                        .child(text("read payload")),
                )
                .child(
                    button()
                        .test_id("flow-serve-tag-saved")
                        .on_press(move || saved_outcomes.serve_outcome(TagEditOutcome::Saved))
                        .child(text("serve tag saved")),
                )
                .child(
                    button()
                        .test_id("flow-serve-tag-failed")
                        .on_press(move || {
                            failed_outcomes.serve_outcome(TagEditOutcome::Failed {
                                message: DetailMessage::new(
                                    CommonKey::MetadataWriteError,
                                    "the store is locked",
                                ),
                            });
                        })
                        .child(text("serve tag failed")),
                )
                .child(
                    button()
                        .test_id("flow-read-smart-save")
                        .on_press(move || {
                            let saves = smart_saves.lock_or_recover();
                            let summary: Vec<String> = saves
                                .iter()
                                .map(|(name, tree)| format!("{name}:{}", tree.rule_count()))
                                .collect();
                            smart_out.set(format!("flow smart saves {}", summary.join(",")));
                        })
                        .child(text("read smart save")),
                )
                .child(
                    button()
                        .test_id("flow-read-smart-flag")
                        .on_press(move || {
                            let saves = smart_saves_flag.lock_or_recover();
                            let word = saves
                                .first()
                                .map_or("none", |(_, tree)| smart_flag_word(tree));
                            smart_flag_out.set(format!("flow smart flag {word}"));
                        })
                        .child(text("read smart flag")),
                )
                .child(
                    button()
                        .test_id("flow-external-rename")
                        .on_press({
                            let lists = Arc::clone(&external_lists);
                            let playlists = external_playlists.clone();
                            move || {
                                for row in lists.lock_or_recover().iter_mut() {
                                    if row.id == probe_smart_list_id() {
                                        row.name = "Renamed Picks".to_owned();
                                    }
                                }
                                playlists.bump_generation();
                            }
                        })
                        .child(text("external rename")),
                )
                .child(
                    button()
                        .test_id("flow-external-delete")
                        .on_press({
                            let lists = Arc::clone(&external_lists);
                            let playlists = external_playlists.clone();
                            move || {
                                lists
                                    .lock_or_recover()
                                    .retain(|row| row.id != probe_smart_list_id());
                                playlists.bump_generation();
                            }
                        })
                        .child(text("external delete")),
                )
                .child(
                    button()
                        .test_id("flow-seed-queue")
                        .on_press(move || {
                            let _ = seed_state;
                            seed_transport
                                .add_many(vec![TrackId("/music/probe/two.wav".to_owned())]);
                        })
                        .child(text("seed queue")),
                ),
        )
        .child(text(move || format!("flow queue {}", queue_len())).test_id("flow-queue"))
        .child(text(move || session_out.get()).test_id("flow-session"))
        .child(text(move || tags_out.get()).test_id("flow-tags"))
        .child(text(move || payload_line.get()).test_id("flow-payload"))
        .child(
            text(move || {
                let toasts = state.toasts.get();
                toasts.last().map_or_else(
                    || "flow no toast".to_owned(),
                    |toast| {
                        format!(
                            "flow toast {:?} {} {} in {}",
                            toast.severity,
                            toast.title,
                            toast.body,
                            toasts.len()
                        )
                    },
                )
            })
            .test_id("flow-toasts"),
        )
        .child(
            text(move || {
                state.tag_status.get().map_or_else(
                    || "flow tag status none".to_owned(),
                    |status| format!("flow tag status {status}"),
                )
            })
            .test_id("flow-tag-status"),
        )
        .child(text(move || smart_line.get()).test_id("flow-smart-save"))
        .child(text(move || smart_flag_line.get()).test_id("flow-smart-flag"))
}

fn flow_desktop() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<FlowProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    config
}

/// Wait for the shell's laid-out box to take the viewport's new width, so the
/// root's resize observer has run before a step that reads the layout.
fn wait_for_layout_width(app: &mut Headless, test_id: &str, width: f32) {
    app.wait_until(
        "the window's layout reaches the new width",
        Duration::from_secs(2),
        |screen| {
            screen.layout_nodes().iter().any(|node| {
                node.test_id.as_deref() == Some(test_id)
                    && (node.bounds.size.width.0 - width).abs() < 0.5
            })
        },
    )
    .unwrap();
}

#[test]
fn a_playlist_is_created_renamed_and_deleted() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app.press("id:rail-tab-playlists").unwrap();
    app.wait_for("id:playlists-pane").unwrap();
    app.wait_for("id:playlists-empty-stage")
        .expect("no playlists yet on a fresh store");

    app.press("id:playlist-create").unwrap();
    app.wait_for("id:playlist-name").unwrap();
    // The plus hands the focus to the field it opens: a key typed at no
    // target lands in the name input, with no click on it first.
    app.press_key("n").unwrap();
    app.wait_for("id:playlist-create-row >> text:n").unwrap();
    app.clear("id:playlist-name").unwrap();
    app.type_text("id:playlist-name", "Night Drive").unwrap();
    app.wait_for("id:playlist-create-commit").unwrap();
    app.press("id:playlist-create-commit").unwrap();
    app.wait_for("id:playlists-pane >> label:Night Drive")
        .unwrap();
    app.wait_for("id:playlist-stage").unwrap();
    assert!(
        app.screen().selected("label:Night Drive").unwrap_or(false),
        "the created playlist row is selected in the Playlists pane"
    );

    app.press("id:playlist-rename").unwrap();
    app.wait_for("id:playlist-rename-input").unwrap();
    // The pencil hands the focus to the band it opens: Backspace at no target
    // edits the prefilled name, with no click on the field first.
    app.press_key("backspace").unwrap();
    app.wait_for("id:playlist-rename-band >> text:Night Driv")
        .unwrap();
    app.clear("id:playlist-rename-input").unwrap();
    app.type_text("id:playlist-rename-input", "Dawn Drive")
        .unwrap();
    app.press("id:playlist-rename-save").unwrap();
    app.wait_for("id:playlists-pane >> label:Dawn Drive")
        .unwrap();

    app.press("id:playlist-delete").unwrap();
    app.wait_for("id:playlist-delete-band").unwrap();
    app.press("id:playlist-delete-confirm").unwrap();
    app.wait_for_gone(
        "id:playlists-pane >> label:Dawn Drive",
        Duration::from_secs(3),
    )
    .expect("the deleted row leaves the pane");
    app.wait_for("id:playlists-empty-stage")
        .expect("the last playlist's stage is the empty state");
    app.wait_for("text:No playlists yet").unwrap();
}

/// The empty Playlists stage explains the collection once: the stage holds
/// the `No playlists yet` guidance, the pane keeps only its New control.
#[test]
fn the_playlists_stage_explains_an_empty_collection_once() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app.press("id:rail-tab-playlists").unwrap();
    app.wait_for("id:playlists-pane").unwrap();
    app.wait_for("id:playlists-empty-stage")
        .expect("the stage carries the empty state");
    app.wait_for("text:No playlists yet").unwrap();
    assert_eq!(
        app.screen()
            .count("id:playlists-pane >> id:empty-state")
            .unwrap_or(0),
        0,
        "the pane does not repeat the empty-state block"
    );
    assert_eq!(
        app.screen()
            .count("id:playlists-empty-stage >> id:playlist-create")
            .unwrap_or(0),
        0,
        "the stage has no action duplicate; New playlist stays in the pane"
    );
    app.wait_for("id:playlist-create").unwrap();
}

/// Creating playlists selects and opens each new list in the Playlists tab;
/// the tab remembers the chosen playlist when another tab and back.
#[test]
fn creating_playlists_selects_and_remembers_the_tab() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app.press("id:rail-tab-playlists").unwrap();
    app.wait_for("id:playlists-pane").unwrap();

    for name in ["First List", "Second List"] {
        app.press("id:playlist-create").unwrap();
        app.wait_for("id:playlist-name").unwrap();
        app.type_text("id:playlist-name", name).unwrap();
        app.press("id:playlist-create-commit").unwrap();
        app.wait_for(&format!("id:playlists-pane >> label:{name}"))
            .unwrap();
        app.wait_for(&format!("id:playlist-header >> text:{name}"))
            .unwrap();
        assert!(
            app.screen()
                .selected(&format!("label:{name}"))
                .unwrap_or(false),
            "the created playlist row is selected"
        );
    }

    app.press("label:First List").unwrap();
    app.wait_for("id:playlist-header >> text:First List")
        .expect("the first playlist opens on its row press");
    app.press("id:rail-tab-library").unwrap();
    app.wait_for("id:track-list").unwrap();
    app.press("id:rail-tab-playlists").unwrap();
    app.wait_for("id:playlist-header >> text:First List")
        .expect("the Playlists tab remembers the chosen playlist");
}

/// A dirty smart-rule draft blocks a tab switch through the existing discard
/// band; Keep editing leaves the draft, Discard closes the editor only.
#[test]
fn a_dirty_smart_editor_blocks_a_tab_switch() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app.press("id:rail-tab-smart-lists").unwrap();
    app.wait_for("id:smart-lists-pane").unwrap();
    app.press("id:smart-list-create").unwrap();
    app.wait_for("id:smart-editor").unwrap();
    app.type_text("id:smart-name", "Draft List").unwrap();

    app.press("id:rail-tab-duplicates").unwrap();
    app.wait_for("id:smart-discard-band")
        .expect("a dirty draft asks before switching to Duplicates");
    app.wait_for("id:smart-editor").unwrap();
    assert!(
        app.screen().selected("id:rail-tab-smart-lists").unwrap(),
        "the tab switch waits on the discard band"
    );

    app.press("id:smart-keep-editing").unwrap();
    app.wait_for_gone("id:smart-discard-band", Duration::from_secs(2))
        .unwrap();
    app.wait_for("id:smart-editor").unwrap();

    app.press("id:rail-tab-duplicates").unwrap();
    app.wait_for("id:smart-discard-band").unwrap();
    app.press("id:smart-discard").unwrap();
    app.wait_for_gone("id:smart-editor", Duration::from_secs(2))
        .expect("Discard closes the editor");
    app.press("id:rail-tab-duplicates").unwrap();
    app.wait_for("id:duplicate-stage")
        .expect("the tab switch lands after the draft is resolved");
}

/// A dirty tag draft blocks a tab switch through the existing tag discard
/// band and keeps the typed value while the question is open.
#[test]
fn a_dirty_tag_draft_blocks_a_tab_switch() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();
    open_properties(&mut app);
    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("id:tag-edit-open").unwrap();
    app.press("id:tag-edit-open").unwrap();
    app.wait_for("id:tag-field-0").unwrap();
    app.clear("id:tag-field-0").unwrap();
    app.type_text("id:tag-field-0", "Renamed").unwrap();

    app.press("id:rail-tab-duplicates").unwrap();
    app.wait_for("id:tag-discard-band")
        .expect("a dirty tag draft asks before switching to Duplicates");
    app.wait_for("id:tag-editor").unwrap();
    assert!(
        app.screen().selected("id:rail-tab-library").unwrap(),
        "the tab switch waits on the tag discard band"
    );
    assert_eq!(
        app.screen().input_text("id:tag-field-0").unwrap(),
        Some("Renamed"),
        "the dirty draft keeps its typed value"
    );

    app.press("id:tag-keep-editing").unwrap();
    app.wait_for_gone("id:tag-discard-band", Duration::from_secs(2))
        .unwrap();
    app.wait_for("id:tag-editor").unwrap();

    app.press("id:rail-tab-duplicates").unwrap();
    app.wait_for("id:tag-discard-band").unwrap();
    app.press("id:tag-discard").unwrap();
    app.wait_for_gone("id:tag-editor", Duration::from_secs(2))
        .expect("Discard closes the tag editor");
    app.press("id:rail-tab-duplicates").unwrap();
    app.wait_for("id:duplicate-stage")
        .expect("the Duplicates tab opens once the draft is resolved");
}

#[test]
fn the_smart_lists_plus_opens_the_editor_over_any_stage() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();

    // The New control lives in the Smart Lists pane, so the editor opens
    // from the Smart Lists tool.
    app.press("id:rail-tab-smart-lists").unwrap();
    app.wait_for("id:smart-lists-pane").unwrap();
    app.press("id:smart-list-create").unwrap();
    app.wait_for("id:smart-editor")
        .expect("the plus puts the editor on the stage");
}

#[test]
fn a_navigation_row_closes_the_smart_list_editor() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app.press("id:rail-tab-smart-lists").unwrap();
    app.wait_for("id:smart-lists-pane").unwrap();
    app.press("id:smart-list-create").unwrap();
    app.wait_for("id:smart-editor").unwrap();

    app.press("id:rail-tab-library").unwrap();
    app.wait_for("id:track-list")
        .expect("the Library tab's stage lands");
    app.wait_for_gone("id:smart-editor", Duration::from_secs(3))
        .expect("the tab switch closes the clean editor");
}

/// The editor's whole authoring loop through the production controls: a name,
/// a field chosen from the searchable popup, a comparison, a typed needle, and
/// one Save that lands on the saved list's own stage.
#[test]
fn a_custom_smart_list_is_authored_and_saved_from_the_editor() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();

    app.press("id:rail-tab-smart-lists").unwrap();
    app.wait_for("id:smart-lists-pane").unwrap();
    app.press("id:smart-list-create").unwrap();
    app.wait_for("id:smart-editor").unwrap();
    app.type_text("id:smart-name", "Probe Picks").unwrap();

    // The field: the popup's search narrows the catalog, then the item chooses.
    app.press("id:smart-rule-field").unwrap();
    app.wait_for("id:smart-field-search").unwrap();
    app.type_text("id:smart-field-search", "Artist").unwrap();
    app.press("role:option[Artist]").unwrap();

    // The comparison: the field's own list.
    app.press("id:smart-rule-comparison").unwrap();
    app.press("role:option[contains]").unwrap();

    // The root row's value well: `smart-rule-{slot}-value`, the root slot `-0`.
    app.clear("id:smart-rule--0-value").unwrap();
    app.type_text("id:smart-rule--0-value", "Probe").unwrap();

    app.press("id:smart-save").unwrap();
    app.wait_for_gone("id:smart-editor", Duration::from_secs(3))
        .expect("a saved draft leaves the editor");
    app.wait_for("id:custom-list-stage")
        .expect("Save opens the list it wrote");
    app.wait_for("id:custom-list-header >> text:Probe Picks")
        .expect("the stage names the saved list");
    app.wait_for("id:custom-list-header >> text:2 tracks")
        .expect("the stage counts the saved list's tracks");
    app.wait_for("id:smart-lists-pane >> label:Probe Picks")
        .expect("the saved list lands selected in the Smart Lists pane");
    assert!(
        app.screen()
            .selected("id:nav-list-spl-probe-picks")
            .unwrap_or(false),
        "the saved custom list's pane row is selected"
    );

    app.press("id:flow-read-smart-save").unwrap();
    app.wait_for("text:flow smart saves Probe Picks:1")
        .expect("one rule reached the store under the typed name");
}

#[test]
fn a_favorite_rule_commits_yes_from_the_boolean_control() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();

    app.press("id:rail-tab-smart-lists").unwrap();
    app.wait_for("id:smart-lists-pane").unwrap();
    app.press("id:smart-list-create").unwrap();
    app.wait_for("id:smart-editor").unwrap();
    app.type_text("id:smart-name", "Probe Picks").unwrap();

    app.press("id:smart-rule-field").unwrap();
    app.wait_for("id:smart-field-search").unwrap();
    app.type_text("id:smart-field-search", "Favorite").unwrap();
    app.press("role:option[Favorite]").unwrap();

    // The field chip and the Boolean choice are separate targets with a real
    // dead gap between them: a near-miss on the button cannot land on the
    // select's box, so the press below is the button's.
    let nodes = app.screen().layout_nodes();
    let bounds = |id: &str| {
        nodes
            .iter()
            .find(|node| node.test_id.as_deref() == Some(id))
            .map(|node| node.bounds)
            .unwrap_or_else(|| panic!("{id} lays out"))
    };
    let field = bounds("smart-rule-field");
    let boolean = bounds("smart-rule-bool-no");
    let gap = boolean.origin.x.0 - (field.origin.x.0 + field.size.width.0);
    assert!(
        gap >= riff_gui_theme::tokens::SPACE_MD,
        "the field chip and the Boolean choice keep a real gap, got {gap}"
    );

    // The Boolean choice owns its own press: if the field select's box still
    // reaches over it, this press lands on the select and the step fails.
    app.press("id:smart-rule-bool-yes")
        .expect("the Boolean choice takes the press, not the field select");
    app.wait_for("text:2 songs")
        .expect("pressing Yes commits `is favorite`, which the count line shows");

    // Save writes the committed answer, not an empty row.
    app.press("id:smart-save").unwrap();
    app.wait_for("id:custom-list-stage").unwrap();
    app.press("id:flow-read-smart-flag").unwrap();
    app.wait_for("text:flow smart flag yes")
        .expect("the saved tree holds YesNo(true)");
}

/// Open the editor on the probe's seeded custom list through the production
/// controls: the Smart Lists pane's row opens the list's stage, and the
/// stage's overflow menu opens its rule editor.
fn open_probe_list_editor(app: &mut Headless) {
    app.press("id:rail-tab-smart-lists").unwrap();
    app.wait_for("id:smart-lists-pane").unwrap();
    app.press("id:nav-list-spl-probe-picks").unwrap();
    app.wait_for("id:custom-list-stage").unwrap();
    app.press("id:custom-list-more").unwrap();
    app.choose_menu_item("Edit rules").unwrap();
    app.wait_for("id:smart-editor").unwrap();
}

/// A list deleted while its editor is open closes the editor: the draft has
/// nothing left to be written against, so it goes the way the discard band's
/// Discard goes, with no confirmation asked and no band left armed.
#[test]
fn deleting_the_open_list_closes_the_editor() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    open_probe_list_editor(&mut app);

    app.press("id:flow-external-delete").unwrap();
    app.wait_for_gone("id:smart-editor", Duration::from_secs(3))
        .expect("the deleted list's draft closes the editor");
    app.wait_for_gone("id:smart-discard-band", Duration::from_secs(2))
        .expect("the close asks no confirmation");
    app.wait_for("id:smart-lists-pane").unwrap();
}

/// A shell remount (the debug readout's return) is not a view-mode move:
/// the open editor and its typed draft survive the remount.
#[test]
fn remounting_the_shell_keeps_an_open_smart_editor_draft() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    open_probe_list_editor(&mut app);
    app.clear("id:smart-name").unwrap();
    app.type_text("id:smart-name", "Draft Name").unwrap();

    app.press("id:flow-toggle-shell").unwrap();
    app.wait_for("id:flow-shell-unmounted").unwrap();
    app.press("id:flow-toggle-shell").unwrap();
    app.wait_for("id:shell").unwrap();

    app.wait_for("id:smart-editor")
        .expect("the shell remount does not close the editor");
    assert_eq!(
        app.screen().input_text("id:smart-name").unwrap(),
        Some("Draft Name"),
        "the typed draft survives the remount"
    );
}

/// A rename committed elsewhere is adopted into the open draft while the
/// listener has typed no name of their own: the editor's name field shows
/// the renamed list's name.
#[test]
fn an_external_rename_is_adopted_while_the_draft_name_is_untouched() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    open_probe_list_editor(&mut app);
    app.wait_until(
        "the editor holds the saved list's name",
        Duration::from_secs(2),
        |screen| screen.input_text("id:smart-name").ok().flatten() == Some("Probe Picks"),
    )
    .unwrap();

    app.press("id:flow-external-rename").unwrap();
    app.wait_until(
        "the untouched draft adopts the rename committed elsewhere",
        Duration::from_secs(2),
        |screen| screen.input_text("id:smart-name").ok().flatten() == Some("Renamed Picks"),
    )
    .unwrap();
    app.wait_for("id:smart-editor").unwrap();
}

/// A rename committed elsewhere does not overwrite a name the listener has
/// typed: the rename still lands in the sidebar, the draft keeps its own.
#[test]
fn an_external_rename_does_not_override_a_typed_name() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    open_probe_list_editor(&mut app);
    app.clear("id:smart-name").unwrap();
    app.type_text("id:smart-name", "My Own Name").unwrap();

    app.press("id:flow-external-rename").unwrap();
    app.wait_for("id:smart-lists-pane >> label:Renamed Picks")
        .expect("the rename committed elsewhere lands in the sidebar");
    // The sidebar row and the editor's reconcile ride the same pump tick, so
    // the row landing means the effect has run; the draft keeps the typed
    // name instead of adopting the rename.
    assert_eq!(
        app.screen().input_text("id:smart-name").unwrap(),
        Some("My Own Name"),
        "the typed name is not overwritten by the external rename"
    );
    app.wait_for("id:smart-editor").unwrap();
}

#[test]
fn a_tag_edit_submits_one_request() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();
    open_properties(&mut app);

    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("id:tag-edit-open").unwrap();
    app.press("id:tag-edit-open").unwrap();
    app.wait_for("id:tag-editor").unwrap();
    app.wait_for("id:tag-field-0").unwrap();
    app.clear("id:tag-field-0").unwrap();
    app.type_text("id:tag-field-0", "Renamed").unwrap();
    app.press("id:tag-save-track").unwrap();
    app.press("id:flow-read-tags").unwrap();
    app.wait_for("text:flow tags 1")
        .expect("one tag-edit request reached the service");
}

#[test]
fn the_tag_editor_shows_each_selections_values() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();
    open_properties(&mut app);

    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("id:tag-edit-open").unwrap();
    app.press("id:tag-edit-open").unwrap();
    app.wait_for("id:tag-field-0").unwrap();
    app.wait_until(
        "the editor holds Probe One",
        Duration::from_secs(2),
        |screen| screen.input_text("id:tag-field-0").ok().flatten() == Some("Probe One"),
    )
    .unwrap();

    app.press("id:tag-cancel").unwrap();
    app.press("id:track-row >> nth=1").unwrap();
    app.wait_for("id:tag-edit-open").unwrap();
    app.press("id:tag-edit-open").unwrap();
    app.wait_for("id:tag-field-0").unwrap();
    app.wait_until(
        "the editor holds Probe Two",
        Duration::from_secs(2),
        |screen| screen.input_text("id:tag-field-0").ok().flatten() == Some("Probe Two"),
    )
    .unwrap();
}

#[test]
fn the_narrow_window_keeps_properties_folded_until_explicitly_opened() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();

    app.set_viewport(size(px(800.0), px(600.0))).unwrap();
    wait_for_layout_width(&mut app, "shell", 800.0);

    app.press("id:track-row >> nth=0").unwrap();
    assert_eq!(
        app.screen().count("id:details-toggle").unwrap(),
        0,
        "the title bar's Details control is gone"
    );
    assert_eq!(
        app.screen().count("id:inspector").unwrap(),
        0,
        "a row press does not open the folded Properties pane"
    );

    app.press("id:rail-tab-properties").unwrap();
    app.wait_for("id:inspector")
        .expect("the Properties tab opens the pane explicitly");

    app.press("id:rail-tab-properties").unwrap();
    app.wait_for_gone("id:inspector", Duration::from_secs(2))
        .expect("a second press folds the pane");
}

/// Gain and peak start behind the disclosure; opening it mounts fields 7-10
/// and the fields accept input.
#[test]
fn the_measurement_fields_open_from_their_disclosure() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();
    open_properties(&mut app);

    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("id:tag-edit-open").unwrap();
    app.press("id:tag-edit-open").unwrap();
    app.wait_for("id:tag-field-6").unwrap();
    assert_eq!(
        app.screen().count("id:tag-field-7").unwrap(),
        0,
        "the measurement fields start hidden"
    );

    app.press("id:tag-measurements-toggle").unwrap();
    app.wait_for("id:tag-field-7").unwrap();
    app.type_text("id:tag-field-7", "1.5").unwrap();
    app.wait_until(
        "the opened gain field accepts input",
        Duration::from_secs(2),
        |screen| screen.input_text("id:tag-field-7").ok().flatten() == Some("1.5"),
    )
    .unwrap();
}

/// The tag editor's Save lives in the pinned footer: at the 600 px floor it
/// lays out inside the Properties pane and above the player bar without scrolling.
#[test]
fn the_tag_editor_footer_stays_inside_the_narrow_window() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();

    app.set_viewport(size(px(800.0), px(600.0))).unwrap();
    wait_for_layout_width(&mut app, "shell", 800.0);

    open_properties(&mut app);
    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("id:inspector").unwrap();
    app.wait_for("id:tag-edit-open").unwrap();
    app.press("id:tag-edit-open").unwrap();
    app.wait_until(
        "the pinned tag save lays out",
        Duration::from_secs(2),
        |screen| {
            screen.layout_nodes().iter().any(|node| {
                node.test_id.as_deref() == Some("tag-save-track") && node.bounds.size.height.0 > 0.0
            })
        },
    )
    .unwrap();

    let nodes = app.screen().layout_nodes();
    let bounds = |id: &str| {
        nodes
            .iter()
            .find(|node| node.test_id.as_deref() == Some(id))
            .map(|node| node.bounds)
            .unwrap_or_else(|| panic!("{id} lays out"))
    };
    let inspector = bounds("inspector");
    let save = bounds("tag-save-track");
    let save_top = save.origin.y.0;
    let save_bottom = save_top + save.size.height.0;
    let inspector_top = inspector.origin.y.0;
    let inspector_bottom = inspector_top + inspector.size.height.0;

    assert!(
        save_top >= inspector_top && save_bottom <= inspector_bottom + 0.5,
        "Save spans {save_top}..{save_bottom} inside the Properties pane's {inspector_top}..{inspector_bottom}"
    );
    assert!(
        save_top >= 0.0 && save_bottom <= 600.0,
        "Save spans {save_top}..{save_bottom} inside the 600 px window"
    );
}

#[test]
fn edit_tags_on_the_open_track_keeps_its_draft_and_fields_together() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();
    open_properties(&mut app);

    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("id:tag-edit-open").unwrap();
    app.press("id:tag-edit-open").unwrap();
    app.wait_for("id:tag-field-0").unwrap();
    app.clear("id:tag-field-0").unwrap();
    app.type_text("id:tag-field-0", "Renamed").unwrap();

    app.right_click("id:track-row >> nth=0").unwrap();
    app.choose_menu_item("Edit Tags").unwrap();
    app.wait_until(
        "the editor still holds the typed title",
        Duration::from_secs(2),
        |screen| screen.input_text("id:tag-field-0").ok().flatten() == Some("Renamed"),
    )
    .unwrap();

    app.press("id:tag-save-track").unwrap();
    app.press("id:flow-read-tag-payload").unwrap();
    app.wait_for("text:flow payload 1 year - title Renamed")
        .expect("the save still carries the text the fields show");
}

#[test]
fn an_album_tag_edit_saves_every_track() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();

    app.press("id:nav-albums").unwrap();
    app.wait_for("id:column-albums >> label:Probe Album")
        .unwrap();
    open_properties(&mut app);
    app.press("id:column-albums >> id:entity-row").unwrap();
    app.wait_for("id:column-tracks >> text:Probe One").unwrap();
    app.wait_for("id:inspector >> text:Probe Album").unwrap();
    app.press("id:tag-edit-open").unwrap();
    app.wait_for("id:tag-editor").unwrap();
    app.wait_for("id:tag-field-5").unwrap();
    app.wait_until(
        "the editor holds the album's shared artist",
        Duration::from_secs(2),
        |screen| screen.input_text("id:tag-field-1").ok().flatten() == Some("Probe Artist"),
    )
    .unwrap();
    assert_eq!(
        app.screen().input_text("id:tag-field-0").unwrap(),
        Some(""),
        "the title the two tracks disagree on starts blank"
    );
    app.type_text("id:tag-field-5", "2001").unwrap();
    app.press("id:tag-save-album").unwrap();
    app.press("id:flow-read-tag-payload").unwrap();
    app.wait_for("text:flow payload 2 year 2001,2001 title -,-")
        .expect("both tracks got the typed year and neither the (different) title");
}

/// A selection move with a dirty tag draft asks before it closes the editor:
/// Keep editing leaves the typed value in place, Escape closes only the ask,
/// and Discard is the move that closes the editor behind its new selection.
#[test]
fn a_dirty_tag_draft_asks_before_the_selection_move_discards_it() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();

    app.press("id:nav-albums").unwrap();
    app.wait_for("id:column-albums >> label:Probe Album")
        .unwrap();
    open_properties(&mut app);
    app.press("id:column-albums >> id:entity-row").unwrap();
    app.wait_for("id:column-tracks >> text:Probe One").unwrap();
    app.wait_for("id:tag-edit-open").unwrap();
    app.press("id:tag-edit-open").unwrap();
    app.wait_for("id:tag-field-5").unwrap();
    app.type_text("id:tag-field-5", "2001").unwrap();

    // The move to a row that is not the session's target asks first and
    // leaves the editor mounted with its fields.
    app.press("id:column-tracks >> id:track-row >> nth=0")
        .unwrap();
    app.wait_for("id:tag-discard-band")
        .expect("a dirty draft arms the ask");
    app.wait_for("id:tag-editor")
        .expect("the editor stays open while the ask shows");

    app.press("id:tag-keep-editing").unwrap();
    app.wait_for_gone("id:tag-discard-band", Duration::from_secs(2))
        .expect("Keep editing closes the ask");
    assert_eq!(
        app.screen().input_text("id:tag-field-5").unwrap(),
        Some("2001"),
        "Keep editing leaves the typed year in the field"
    );

    // A second move asks again, and Escape dismisses the ask alone.
    app.press("id:column-tracks >> id:track-row >> nth=1")
        .unwrap();
    app.wait_for("id:tag-discard-band").unwrap();
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:tag-discard-band", Duration::from_secs(2))
        .expect("Escape closes the ask alone");
    app.wait_for("id:tag-editor")
        .expect("the editor survives the ask's Escape");

    // Discard is the close: the editor goes and the new selection's readout
    // answers.
    app.press("id:column-tracks >> id:track-row >> nth=0")
        .unwrap();
    app.wait_for("id:tag-discard-band").unwrap();
    app.press("id:tag-discard").unwrap();
    app.wait_for_gone("id:tag-editor", Duration::from_secs(2))
        .expect("Discard closes the editor");
    app.wait_for("id:inspector >> text:Probe One")
        .expect("the selection stays on the row the last move picked");
}

/// Edit Tags on another row while a dirty session is open asks before the
/// new target replaces the draft: the open draft survives until Discard, and
/// Discard opens the pending target's fresh session.
#[test]
fn edit_tags_on_another_row_asks_before_it_replaces_the_draft() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();
    open_properties(&mut app);

    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("id:tag-edit-open").unwrap();
    app.press("id:tag-edit-open").unwrap();
    app.wait_for("id:tag-field-0").unwrap();
    app.clear("id:tag-field-0").unwrap();
    app.type_text("id:tag-field-0", "Renamed").unwrap();

    app.right_click("id:track-row >> nth=1").unwrap();
    app.choose_menu_item("Edit Tags").unwrap();
    app.wait_for("id:tag-discard-band")
        .expect("the target swap asks before it replaces the draft");
    assert_eq!(
        app.screen().input_text("id:tag-field-0").unwrap(),
        Some("Renamed"),
        "the open session keeps its typed title while the ask shows"
    );

    app.press("id:tag-discard").unwrap();
    app.wait_until(
        "the pending target's own draft opens",
        Duration::from_secs(2),
        |screen| screen.input_text("id:tag-field-0").ok().flatten() == Some("Probe Two"),
    )
    .unwrap();
    app.wait_for("id:tag-editor")
        .expect("the pending target keeps the editor open");
}

/// One track's saved batch: the pump drains the single outcome, pushes one
/// toast, writes the settled inline line and closes the editor.
#[test]
fn a_single_track_tag_save_settles_one_success_toast() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();
    open_properties(&mut app);

    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("id:tag-edit-open").unwrap();
    app.press("id:tag-edit-open").unwrap();
    app.wait_for("id:tag-field-0").unwrap();
    app.clear("id:tag-field-0").unwrap();
    app.type_text("id:tag-field-0", "Renamed").unwrap();
    app.press("id:tag-save-track").unwrap();
    app.wait_for("text:flow tag status Saving 1...").unwrap();

    app.press("id:flow-serve-tag-saved").unwrap();
    app.wait_for("text:flow toast Success Tags saved 1 track in 1")
        .expect("the settled single-track batch is one success toast");
    app.wait_for("text:flow tag status Saved")
        .expect("the inline line reads the settled save");
    app.wait_for_gone("id:tag-editor", Duration::from_secs(2))
        .expect("a clean save closes the editor");
}

/// An album's batch: every track saves, yet the user sees one toast naming
/// the whole batch rather than one card per track.
#[test]
fn an_album_tag_save_settles_one_toast_for_the_whole_batch() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();

    app.press("id:nav-albums").unwrap();
    app.wait_for("id:column-albums >> label:Probe Album")
        .unwrap();
    open_properties(&mut app);
    app.press("id:column-albums >> id:entity-row").unwrap();
    app.wait_for("id:inspector >> text:Probe Album").unwrap();
    app.press("id:tag-edit-open").unwrap();
    app.wait_for("id:tag-field-5").unwrap();
    app.type_text("id:tag-field-5", "2001").unwrap();
    app.press("id:tag-save-album").unwrap();
    app.wait_for("text:flow tag status Saving 2...").unwrap();

    app.press("id:flow-serve-tag-saved").unwrap();
    app.wait_for("text:flow tag status Saving 1 of 2...")
        .expect("the first outcome leaves a per-track progress line");
    app.wait_for("id:tag-editor")
        .expect("the one remaining track keeps the batch open");

    app.press("id:flow-serve-tag-saved").unwrap();
    app.wait_for("text:flow toast Success Tags saved 2 tracks in 1")
        .expect("two saved tracks still make one toast");
    app.wait_for("text:flow tag status Saved 2 tracks")
        .expect("the inline line names the batch size");
    app.wait_for_gone("id:tag-editor", Duration::from_secs(2))
        .expect("a clean batch closes the editor");
}

/// A failed save reports the service's reason as a sticky Error toast and
/// leaves the editor open so the user can retry or fix the field.
#[test]
fn a_failed_tag_save_reports_the_reason_and_keeps_the_editor_open() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();
    open_properties(&mut app);

    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("id:tag-edit-open").unwrap();
    app.press("id:tag-edit-open").unwrap();
    app.wait_for("id:tag-field-0").unwrap();
    app.clear("id:tag-field-0").unwrap();
    app.type_text("id:tag-field-0", "Renamed").unwrap();
    app.press("id:tag-save-track").unwrap();
    app.wait_for("text:flow tag status Saving 1...").unwrap();

    app.press("id:flow-serve-tag-failed").unwrap();
    app.wait_for("text:/flow toast Error Tags not saved .*the store is locked in 1/")
        .expect("the failure is one Error toast carrying the reason");
    app.wait_for("id:tag-editor")
        .expect("a failed save keeps the editor open");
    app.wait_for("text:/flow tag status Saved 0, 1 failed: .*the store is locked/")
        .expect("the inline line keeps the failure with its track");
}

/// The batch outlives Properties: Save, close the editor and the panel,
/// then serve the outcome. The pump is the drain now, so the toast still
/// lands and the inline signal still settles.
#[test]
fn a_tag_batch_settles_after_properties_closes() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();
    open_properties(&mut app);

    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("id:tag-edit-open").unwrap();
    app.press("id:tag-edit-open").unwrap();
    app.wait_for("id:tag-field-0").unwrap();
    app.clear("id:tag-field-0").unwrap();
    app.type_text("id:tag-field-0", "Renamed").unwrap();
    app.press("id:tag-save-track").unwrap();
    app.wait_for("text:flow tag status Saving 1...").unwrap();

    app.press_key("escape").unwrap();
    app.wait_for_gone("id:tag-editor", Duration::from_secs(2))
        .expect("the first Escape cancels the editor");
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:inspector", Duration::from_secs(2))
        .expect("the second Escape closes Properties");

    // The outcome arrives with no Properties pane mounted to poll it: the pump
    // must still drain it.
    app.press("id:flow-serve-tag-saved").unwrap();
    app.wait_for("text:flow toast Success Tags saved 1 track in 1")
        .expect("the closed pane's batch still settles a toast");
    app.wait_for("text:flow tag status Saved")
        .expect("the settled signal updates with the panel gone");
}

/// The session counter, not just the target, decides the close: reopening
/// the same track after Escape is a new session, so the old batch leaves it
/// open with its draft.
#[test]
fn a_settled_batch_does_not_close_the_same_target_reopened() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();
    open_properties(&mut app);

    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("id:tag-edit-open").unwrap();
    app.press("id:tag-edit-open").unwrap();
    app.wait_for("id:tag-field-0").unwrap();
    app.clear("id:tag-field-0").unwrap();
    app.type_text("id:tag-field-0", "Renamed").unwrap();
    app.press("id:tag-save-track").unwrap();
    app.wait_for("text:flow tag status Saving 1...").unwrap();

    app.press_key("escape").unwrap();
    app.wait_for_gone("id:tag-editor", Duration::from_secs(2))
        .expect("Escape cancels the saving session");

    // Same target, new session: the editor mounts a fresh draft.
    app.press("id:tag-edit-open").unwrap();
    app.wait_for("id:tag-field-0").unwrap();
    app.wait_until(
        "the reopened editor starts from Probe One",
        Duration::from_secs(2),
        |screen| screen.input_text("id:tag-field-0").ok().flatten() == Some("Probe One"),
    )
    .unwrap();
    app.clear("id:tag-field-0").unwrap();
    app.type_text("id:tag-field-0", "Second draft").unwrap();

    app.press("id:flow-serve-tag-saved").unwrap();
    app.wait_for("text:flow toast Success Tags saved 1 track in 1")
        .expect("the first session's outcome still toasts");
    app.wait_for("id:tag-editor")
        .expect("the same-target reopened editor stays open");
    app.wait_until(
        "the new session keeps its draft",
        Duration::from_secs(2),
        |screen| screen.input_text("id:tag-field-0").ok().flatten() == Some("Second draft"),
    )
    .unwrap();
}

/// The settle closes only the editor session that saved: cancel the saving
/// session and open another track's editor before the outcome lands, and
/// the new draft must stay open.
#[test]
fn a_settled_batch_does_not_close_a_reopened_editor() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();
    open_properties(&mut app);

    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("id:tag-edit-open").unwrap();
    app.press("id:tag-edit-open").unwrap();
    app.wait_for("id:tag-field-0").unwrap();
    app.clear("id:tag-field-0").unwrap();
    app.type_text("id:tag-field-0", "Renamed").unwrap();
    app.press("id:tag-save-track").unwrap();
    app.wait_for("text:flow tag status Saving 1...").unwrap();

    app.press_key("escape").unwrap();
    app.wait_for_gone("id:tag-editor", Duration::from_secs(2))
        .expect("Escape cancels the saving session");

    // A different target opens while the first batch is still in flight.
    app.press("id:track-row >> nth=1").unwrap();
    app.wait_for("id:tag-edit-open").unwrap();
    app.press("id:tag-edit-open").unwrap();
    app.wait_for("id:tag-field-0").unwrap();
    app.wait_until(
        "the new editor holds Probe Two",
        Duration::from_secs(2),
        |screen| screen.input_text("id:tag-field-0").ok().flatten() == Some("Probe Two"),
    )
    .unwrap();

    app.press("id:flow-serve-tag-saved").unwrap();
    app.wait_for("text:flow toast Success Tags saved 1 track in 1")
        .expect("the first session's outcome still toasts");
    app.wait_for("id:tag-editor")
        .expect("the reopened editor stays open");
    app.wait_until(
        "the new session keeps its draft",
        Duration::from_secs(2),
        |screen| screen.input_text("id:tag-field-0").ok().flatten() == Some("Probe Two"),
    )
    .unwrap();
}

/// The Properties pane keeps its frame on unsupported views and shows only
/// the `Select track` placeholder there; returning to a supported view
/// restores the selected track's readout.
#[test]
fn properties_shows_the_placeholder_on_unsupported_views_and_restores_the_readout() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();
    app.press("id:rail-tab-properties").unwrap();
    app.wait_for("id:inspector").unwrap();
    app.wait_for("id:inspector-placeholder").unwrap();
    app.wait_for("text:Select track").unwrap();
    app.wait_for("id:inspector-header >> text:PROPERTIES")
        .expect("an empty pane names itself PROPERTIES");
    assert_eq!(
        app.screen().count("id:inspector-title").unwrap(),
        0,
        "the placeholder shows no readout"
    );

    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("id:inspector >> text:Probe One").unwrap();
    app.wait_for("id:inspector-header >> text:TRACK").unwrap();
    assert_eq!(
        app.screen().count("id:inspector-placeholder").unwrap(),
        0,
        "the selected track replaces the placeholder"
    );

    // Settings is unsupported: the pane stays mounted with the placeholder
    // and header fallback even though a selection exists.
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings").unwrap();
    app.wait_for("id:inspector").unwrap();
    app.wait_for("id:inspector-placeholder").unwrap();
    app.wait_for("id:inspector-header >> text:PROPERTIES")
        .unwrap();
    assert_eq!(
        app.screen().count("id:inspector-title").unwrap(),
        0,
        "Settings shows no selection readout"
    );
    app.press_key("escape").unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for("id:inspector >> text:Probe One")
        .expect("returning to Library restores the readout");
    app.wait_for("id:inspector-header >> text:TRACK").unwrap();

    // Now Playing is unsupported too, and closing it restores the readout.
    app.press("id:now-playing-toggle").unwrap();
    app.wait_for("id:now-playing").unwrap();
    app.wait_for("id:inspector-placeholder").unwrap();
    app.wait_for("id:inspector-header >> text:PROPERTIES")
        .unwrap();
    assert_eq!(app.screen().count("id:inspector-title").unwrap(), 0);
    app.press("id:now-playing-close").unwrap();
    app.wait_for_gone("id:now-playing", Duration::from_secs(2))
        .unwrap();
    app.wait_for("id:inspector >> text:Probe One").unwrap();
    app.wait_for("id:inspector-header >> text:TRACK").unwrap();

    // The Smart Playlist editor is unsupported; the Smart Lists stage that
    // returns after Back is supported.
    app.press("id:rail-tab-smart-lists").unwrap();
    app.wait_for("id:smart-lists-pane").unwrap();
    app.press("id:smart-list-create").unwrap();
    app.wait_for("id:smart-editor").unwrap();
    app.wait_for("id:inspector-placeholder").unwrap();
    app.wait_for("id:inspector-header >> text:PROPERTIES")
        .unwrap();
    assert_eq!(app.screen().count("id:inspector-title").unwrap(), 0);
    app.press("id:smart-back").unwrap();
    app.wait_for_gone("id:smart-editor", Duration::from_secs(2))
        .unwrap();
    app.wait_for("id:inspector >> text:Probe One")
        .expect("the supported Smart Lists stage restores the readout");
    app.wait_for("id:inspector-header >> text:TRACK").unwrap();
}

/// An in-progress tag edit stays Properties' content across a tab switch:
/// even a clean session asks through the existing discard guard instead of
/// silently disappearing, and Keep editing leaves the editor mounted.
#[test]
fn an_in_progress_tag_edit_is_guarded_on_a_tab_switch() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();
    open_properties(&mut app);
    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("id:tag-edit-open").unwrap();
    app.press("id:tag-edit-open").unwrap();
    app.wait_for("id:tag-editor").unwrap();

    app.press("id:rail-tab-smart-lists").unwrap();
    app.wait_for("id:tag-discard-band")
        .expect("a tab switch asks before dropping the open tag edit");
    app.wait_for("id:tag-editor").unwrap();
    assert!(
        app.screen().selected("id:rail-tab-library").unwrap(),
        "the tab switch waits for the discard guard"
    );
    app.press("id:tag-keep-editing").unwrap();
    app.wait_for_gone("id:tag-discard-band", Duration::from_secs(2))
        .unwrap();
    app.wait_for("id:tag-editor").unwrap();
    app.press("id:tag-cancel").unwrap();
    app.wait_for_gone("id:tag-editor", Duration::from_secs(2))
        .unwrap();
}

/// Opening the Settings tab while a dirty tag draft exists routes through
/// the existing discard guard: the editor and its typed value stay mounted
/// and the tab switch waits until the draft is resolved.
#[test]
fn a_dirty_tag_draft_blocks_switching_to_the_settings_tab() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();
    open_properties(&mut app);
    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("id:tag-edit-open").unwrap();
    app.press("id:tag-edit-open").unwrap();
    app.wait_for("id:tag-field-5").unwrap();
    app.type_text("id:tag-field-5", "2001").unwrap();

    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:tag-discard-band")
        .expect("switching to Settings asks before discarding the draft");
    assert!(
        app.screen().selected("id:rail-tab-library").unwrap(),
        "the Settings tab waits on the discard guard"
    );
    app.wait_for("id:tag-editor")
        .expect("the open tag edit stays as Properties content while guarded");
    assert_eq!(
        app.screen().input_text("id:tag-field-5").unwrap(),
        Some("2001"),
        "the dirty draft keeps its typed year while the band asks"
    );
    assert_eq!(
        app.screen().count("id:inspector-placeholder").unwrap(),
        0,
        "the editor takes precedence over the unsupported-view placeholder"
    );

    app.press("id:tag-keep-editing").unwrap();
    app.wait_for_gone("id:tag-discard-band", Duration::from_secs(2))
        .unwrap();
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:tag-discard-band").unwrap();
    app.press("id:tag-discard").unwrap();
    app.wait_for_gone("id:tag-editor", Duration::from_secs(2))
        .expect("Discard closes the tag editor");
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings").unwrap();
    app.wait_for("id:inspector-placeholder")
        .expect("the unsupported Settings view shows the placeholder");
}

#[test]
fn the_settings_toggle_writes_the_session() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();

    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings").unwrap();
    app.press("id:settings-page-advanced").unwrap();
    app.wait_for("id:settings-advanced-mode").unwrap();
    app.press("id:settings-advanced-mode-toggle").unwrap();
    app.press("id:flow-read-session").unwrap();
    app.wait_for("text:flow session advanced true")
        .expect("Advanced mode reached the session");

    app.press("id:settings-page-library").unwrap();
    app.wait_for("id:settings-library").unwrap();
    app.press("id:library-add").unwrap();
    app.wait_for("id:settings-status").unwrap();
    app.wait_for("text:Enter a folder path")
        .expect("the empty draft's refusal stands in the page's status line");
}

/// The queue panel edits rows by upcoming position and the Clear verb is
/// scoped: while something plays it reads **Clear upcoming**, removes only
/// the tracks after the current one, and never stops playback (F9, F10).
#[test]
fn the_queue_clear_keeps_the_current_track() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();

    app.press("id:track-row >> nth=0").unwrap();
    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("text:flow queue 1").unwrap();

    // Two upcoming tracks: the pinned current plus two rows.
    app.press("id:flow-seed-queue").unwrap();
    app.press("id:flow-seed-queue").unwrap();
    app.wait_for("text:flow queue 3").unwrap();
    app.press("id:queue-toggle").unwrap();
    app.wait_for("id:queue-panel").unwrap();
    app.wait_for("id:queue-current").unwrap();
    app.wait_for("text:Clear upcoming").unwrap();

    // Per-row remove drops one upcoming track; the current keeps playing.
    app.press("id:queue-remove >> nth=0").unwrap();
    app.wait_for("text:flow queue 2").unwrap();

    // Clear arms its confirmation band first; the remaining upcoming rows
    // stay until the band's own control is pressed, and the current track
    // survives either way.
    app.press("id:queue-clear").unwrap();
    app.wait_for("id:queue-clear-confirm").unwrap();
    assert_eq!(
        app.screen().count("text:flow queue 2").unwrap(),
        1,
        "the first Clear press only arms the confirmation"
    );
    app.press("id:queue-clear-confirm").unwrap();
    app.wait_for("text:flow queue 1").unwrap();
    app.wait_for("id:queue-current").unwrap();
    assert_eq!(
        app.screen().count("text:Queue is empty").unwrap(),
        0,
        "a playing queue's clear keeps the current track, so it is not empty"
    );
}

/// Right from an empty Playlists rail tab (no pane rows and no stage rows)
/// reaches the right rail's Properties tab instead of staying on the rail.
#[test]
fn right_from_an_empty_playlists_tab_reaches_the_right_rail() {
    let mut app = Headless::start(flow_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app.press("id:rail-tab-playlists").unwrap();
    app.wait_for("id:playlists-pane").unwrap();
    app.wait_for("id:playlists-empty-stage").unwrap();

    // From no cursor: twelve Downs land on the rail's first tab, two more
    // walk to Playlists.
    for _ in 0..(11 + 1 + 2) {
        app.press_key("down").unwrap();
    }
    app.press_key("right").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("id:inspector")
        .expect("Right from the empty Playlists tab reaches the Properties tab");
    app.wait_for("id:playlists-pane")
        .expect("the empty pane stays open while Properties toggles");
}
