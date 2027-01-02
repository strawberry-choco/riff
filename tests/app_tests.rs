// Bring the crate-root prelude (re-exported types) into this module so the
// inner `use super::*` can see the bare type names used in the tests.
use super::*;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{Continuation, Trigger};
    use crate::domain::{CoverSource, GenreCount};
    use riff_backend::app::playlist_manager;
    use riff_backend::app::state::AppearanceMode;
    use riff_backend::app::traits::{MetadataWriter, TagEdit};
    use riff_backend::domain::TagChange;
    use riff_library::app::errors::LibraryError;
    use riff_library::app::traits::{AudioFormatInfo, MetadataReader};
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    #[test]
    fn test_mutex_ext_lock_or_recover() {
        let mutex = Mutex::new(42);
        let guard = mutex.lock_or_recover();
        assert_eq!(*guard, 42);

        // Test that the guard properly releases the lock when dropped
        drop(guard);
        let guard2 = mutex.lock_or_recover();
        assert_eq!(*guard2, 42);
    }

    #[test]
    fn test_app_state_advanced_mode_defaults_to_false() {
        // Progressive disclosure (REQ-UI-006): the UI starts minimal; power
        // features stay hidden until the user opts in via the toggle.
        let state = LibrarySession::default();
        assert!(!state.ui_flags.advanced_mode);
    }

    #[test]
    fn test_app_state_appearance_defaults_to_dark() {
        // Accessibility (REQ-UI-007): the high-contrast variant is opt-in;
        // the app starts on the regular dark palette.
        let state = LibrarySession::default();
        assert_eq!(state.ui_flags.appearance, AppearanceMode::Dark);
    }

    // --- Browser drill-down path (elastic column navigation) -------------------
    //
    // The ordered path of entity selections that replaces the single
    // `browser_selection`: select-at truncates deeper entries, reset clears,
    // and `current_selection` reads the deepest entry.

    #[test]
    fn test_browser_path_select_at_appends_at_each_level() {
        use riff_backend::app::state::BrowserSelection;

        let mut state = LibrarySession::default();
        assert!(
            state.current_selection().is_none(),
            "a fresh session has no selection"
        );

        // Genres → Artist → Album: each selection lands one level deeper.
        state.select_at(0, BrowserSelection::Genre("Electronic".to_string()));
        assert_eq!(
            state.current_selection(),
            Some(&BrowserSelection::Genre("Electronic".to_string()))
        );
        state.select_at(1, BrowserSelection::Artist("Autechre".to_string()));
        assert_eq!(
            state.current_selection(),
            Some(&BrowserSelection::Artist("Autechre".to_string()))
        );
        state.select_at(
            2,
            BrowserSelection::Album {
                artist: "Autechre".to_string(),
                title: "Tri Repetae".to_string(),
            },
        );
        assert_eq!(
            state.browser_path,
            vec![
                BrowserSelection::Genre("Electronic".to_string()),
                BrowserSelection::Artist("Autechre".to_string()),
                BrowserSelection::Album {
                    artist: "Autechre".to_string(),
                    title: "Tri Repetae".to_string(),
                },
            ],
            "a fully drilled path keeps every level, deepest last"
        );
    }

    #[test]
    fn test_browser_path_select_at_truncates_deeper_entries() {
        use riff_backend::app::state::BrowserSelection;

        let mut state = LibrarySession::default();
        state.select_at(0, BrowserSelection::Genre("Electronic".to_string()));
        state.select_at(1, BrowserSelection::Artist("Autechre".to_string()));
        state.select_at(
            2,
            BrowserSelection::Album {
                artist: "Autechre".to_string(),
                title: "Tri Repetae".to_string(),
            },
        );

        // Re-selecting an artist at level 1 drops the album: the path
        // becomes [Genre, Artist(new)] until a new album is selected.
        state.select_at(1, BrowserSelection::Artist("Boards of Canada".to_string()));
        assert_eq!(
            state.browser_path,
            vec![
                BrowserSelection::Genre("Electronic".to_string()),
                BrowserSelection::Artist("Boards of Canada".to_string()),
            ],
            "re-selecting at a shallower level truncates the deeper entries"
        );
        // The current selection follows the truncated path, not the one that
        // was there before: the dropped album is no longer the deepest entry,
        // and it is the deepest entry the Tracks column resolves.
        assert_eq!(
            state.current_selection(),
            Some(&BrowserSelection::Artist("Boards of Canada".to_string())),
            "the current selection is the truncated path's deepest entry"
        );

        // Level 0 replaces the whole path.
        state.select_at(0, BrowserSelection::Genre("Ambient".to_string()));
        assert_eq!(
            state.browser_path,
            vec![BrowserSelection::Genre("Ambient".to_string())],
            "selecting at level 0 replaces the path"
        );
    }

    #[test]
    fn test_browser_path_reset_clears_the_path() {
        use riff_backend::app::state::BrowserSelection;

        let mut state = LibrarySession::default();
        state.select_at(0, BrowserSelection::Genre("Electronic".to_string()));
        state.select_at(1, BrowserSelection::Artist("Autechre".to_string()));

        // A section or browse-mode switch starts navigation over.
        state.reset_browser_path();
        assert!(
            state.browser_path.is_empty(),
            "reset clears the drill-down path"
        );
        assert!(
            state.current_selection().is_none(),
            "reset leaves no current selection"
        );
    }

    #[test]
    fn test_select_at_clears_the_selected_track() {
        use riff_backend::app::state::BrowserSelection;

        // A track row was single-clicked; the detail panel shows its readout.
        let mut state = LibrarySession {
            selected_track: Some(TrackId("song.flac".to_string())),
            ..LibrarySession::default()
        };

        // Selecting an entity row deselects the track: the two selections are
        // mutually exclusive, so the detail panel follows whichever the user
        // clicked last.
        state.select_at(0, BrowserSelection::Genre("Electronic".to_string()));
        assert!(
            state.selected_track.is_none(),
            "an entity selection clears the selected track"
        );
    }

    #[test]
    fn test_app_state_muted_defaults_to_false() {
        // Mute (REQ-UI-003-08): the app starts unmuted.
        let state = PlaybackSession::default();
        assert!(!state.muted);
    }

    #[test]
    fn test_app_state_replaygain_defaults_to_disabled() {
        // ReplayGain (Task 4.3) is opt-in.
        let state = PlaybackSession::default();
        assert!(!state.replaygain_enabled);
    }

    #[test]
    fn test_replaygain_factor_disabled_is_neutral() {
        for mode in [ReplayGainMode::Track, ReplayGainMode::Album] {
            let f = replaygain_factor(false, mode, Some(-6.0), Some(0.9), Some(-1.0), Some(0.5));
            assert!((f - 1.0).abs() < f32::EPSILON);
        }
    }

    #[test]
    fn test_replaygain_factor_missing_gain_is_neutral() {
        let f = replaygain_factor(true, ReplayGainMode::Track, None, Some(0.9), None, None);
        assert!((f - 1.0).abs() < f32::EPSILON);
        let f = replaygain_factor(true, ReplayGainMode::Track, None, None, None, None);
        assert!((f - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn test_replaygain_factor_converts_db_to_linear() {
        // -6 dB ≈ 0.5012, +6 dB ≈ 1.9953, 0 dB → exactly 1.0.
        let f = replaygain_factor(true, ReplayGainMode::Track, Some(-6.0), None, None, None);
        assert!((f - 0.5012).abs() < 1e-3);
        let f = replaygain_factor(true, ReplayGainMode::Track, Some(6.0), None, None, None);
        assert!((f - 1.9953).abs() < 1e-3);
        let f = replaygain_factor(true, ReplayGainMode::Track, Some(0.0), None, None, None);
        assert!((f - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn test_replaygain_factor_peak_caps_positive_gain() {
        // +6 dB wants ≈1.995, but peak 0.8 caps the factor at 1/0.8 = 1.25 so
        // factor * peak <= 1.0 (no clipping).
        let f = replaygain_factor(
            true,
            ReplayGainMode::Track,
            Some(6.0),
            Some(0.8),
            None,
            None,
        );
        assert!((f - 1.25).abs() < 1e-6);
        assert!(f * 0.8 <= 1.0 + 1e-6);
    }

    #[test]
    fn test_replaygain_factor_peak_does_not_raise_attenuation() {
        // Negative gain (≈0.5012) sits below the 1/0.9 ≈ 1.111 cap → uncapped.
        let f = replaygain_factor(
            true,
            ReplayGainMode::Track,
            Some(-6.0),
            Some(0.9),
            None,
            None,
        );
        assert!((f - 0.5012).abs() < 1e-3);
    }

    #[test]
    fn test_replaygain_factor_zero_or_missing_peak_no_divide_by_zero() {
        // peak 0.0 is not positive, so it is ignored (no 1/0 division).
        let f = replaygain_factor(
            true,
            ReplayGainMode::Track,
            Some(6.0),
            Some(0.0),
            None,
            None,
        );
        assert!((f - 1.9953).abs() < 1e-3);
        let f = replaygain_factor(true, ReplayGainMode::Track, Some(6.0), None, None, None);
        assert!((f - 1.9953).abs() < 1e-3);
    }

    /// A Track with no signal carries an infinite gain and a 0.0 peak, so the
    /// peak cap cannot bound it (`1.0 / 0.0` is infinite too). The factor must
    /// stay finite: it is multiplied into every sample in the audio callback,
    /// and `0.0 * inf` is NaN — non-finite samples handed to the output device.
    #[test]
    fn test_replaygain_factor_non_finite_gain_is_neutral() {
        let silent = (f32::INFINITY, 0.0);
        for (gain, peak) in [silent, (f32::NEG_INFINITY, 0.0), (f32::NAN, 0.9)] {
            let f = replaygain_factor(
                true,
                ReplayGainMode::Track,
                Some(gain),
                Some(peak),
                None,
                None,
            );
            assert!(
                (f - 1.0).abs() < f32::EPSILON,
                "a {gain} dB gain carries no loudness information, so it must play unadjusted, got {f}"
            );
        }

        // Album mode resolves the Album's own infinite pair, and the pair the
        // Track-mode path would have used never reaches the factor.
        let f = replaygain_factor(
            true,
            ReplayGainMode::Album,
            Some(-6.0),
            Some(0.9),
            Some(f32::INFINITY),
            Some(0.0),
        );
        assert!((f - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn test_replaygain_mode_defaults_to_track() {
        // ReplayGain Mode defaults to Track: existing behavior changes only
        // for the better, never surprisingly.
        let state = PlaybackSession::default();
        assert_eq!(state.replaygain_mode, ReplayGainMode::Track);
    }

    #[test]
    fn test_replaygain_factor_track_mode_uses_the_track_pair() {
        // Album values sit on the Track but Track mode ignores them.
        let f = replaygain_factor(
            true,
            ReplayGainMode::Track,
            Some(-6.0),
            Some(0.9),
            Some(-1.0),
            Some(0.5),
        );
        assert!(
            (f - 0.5012).abs() < 1e-3,
            "track gain decides, not album gain"
        );
    }

    #[test]
    fn test_replaygain_factor_album_mode_applies_the_album_pair() {
        // Album mode applies the album gain, and the peak that caps it is the
        // album peak — Album Mode is protected against clipping exactly as
        // Track Mode is.
        let f = replaygain_factor(
            true,
            ReplayGainMode::Album,
            Some(-6.0),
            Some(0.9),
            Some(6.0),
            Some(0.8),
        );
        assert!(
            (f - 1.25).abs() < 1e-6,
            "album gain, capped by the album peak"
        );
        assert!(f * 0.8 <= 1.0 + 1e-6);
    }

    #[test]
    fn test_replaygain_factor_album_mode_falls_back_to_the_track_pair_when_album_gain_is_absent() {
        let f = replaygain_factor(
            true,
            ReplayGainMode::Album,
            Some(-6.0),
            Some(0.9),
            None,
            None,
        );
        assert!(
            (f - 0.5012).abs() < 1e-3,
            "no album value → the track pair plays"
        );
    }

    #[test]
    fn test_replaygain_factor_album_mode_missing_album_gain_is_neutral_like_track_mode() {
        // Neither pair carries a gain → no adjustment in either mode.
        let f = replaygain_factor(
            true,
            ReplayGainMode::Album,
            None,
            Some(0.9),
            None,
            Some(0.5),
        );
        assert!((f - 1.0).abs() < f32::EPSILON);
    }

    // --- Gapless-playback helpers (Task 4.1) ----------------------------------
    //
    // The engine's gapless DECISIONS are delegated to these pure helpers —
    // testing them IS testing that decision logic. The engine loop itself is
    // exercised through its ports in the `audio_engine_tests` module below.

    #[test]
    fn test_gapless_elapsed_from_samples_exact_math() {
        // 1 s of stereo 44.1 kHz = 88_200 interleaved samples.
        assert_eq!(
            elapsed_from_samples(88_200, 44_100, 2),
            Duration::from_secs(1)
        );
        // Mono: samples == frames.
        assert_eq!(
            elapsed_from_samples(48_000, 48_000, 1),
            Duration::from_secs(1)
        );
        // Half a second at stereo 44.1 kHz.
        assert_eq!(
            elapsed_from_samples(44_100, 44_100, 2),
            Duration::from_millis(500)
        );
    }

    #[test]
    fn test_gapless_elapsed_zero_samples_is_zero() {
        assert_eq!(elapsed_from_samples(0, 44_100, 2), Duration::ZERO);
    }

    #[test]
    fn test_gapless_elapsed_truncates_partial_frame() {
        // 5 interleaved stereo samples = 2 full frames (1 leftover truncated).
        let elapsed = elapsed_from_samples(5, 44_100, 2);
        assert_eq!(elapsed, elapsed_from_samples(4, 44_100, 2));
    }

    #[test]
    fn test_gapless_elapsed_degenerate_rate_or_channels_no_div_by_zero() {
        // Zero rate clamps to 1 Hz: 20 samples / 2 ch = 10 frames / 1 Hz = 10 s.
        assert_eq!(elapsed_from_samples(20, 0, 2), Duration::from_secs(10));
        // Zero channels clamp to 1: frames == samples, 5 frames / 5 Hz = 1 s.
        assert_eq!(elapsed_from_samples(5, 5, 0), Duration::from_secs(1));
        // Both zero: still defined, no panic.
        assert_eq!(elapsed_from_samples(3, 0, 0), Duration::from_secs(3));
    }

    #[test]
    fn test_gapless_pre_buffer_cap_math() {
        // 4 s at 48 kHz stereo = 384_000 interleaved samples.
        assert_eq!(pre_buffer_cap(48_000, 2, 4.0), 384_000);
        // 4 s at 44.1 kHz stereo.
        assert_eq!(pre_buffer_cap(44_100, 2, 4.0), 352_800);
        // Mono halves the cap.
        assert_eq!(pre_buffer_cap(48_000, 1, 4.0), 192_000);
        // Zero seconds buffers nothing.
        assert_eq!(pre_buffer_cap(48_000, 2, 0.0), 0);
    }

    #[test]
    fn test_gapless_pre_buffer_cap_negative_or_nonfinite_is_zero() {
        assert_eq!(pre_buffer_cap(48_000, 2, -1.0), 0);
        assert_eq!(pre_buffer_cap(48_000, 2, f32::INFINITY), 0);
        assert_eq!(pre_buffer_cap(48_000, 2, f32::NEG_INFINITY), 0);
        assert_eq!(pre_buffer_cap(48_000, 2, f32::NAN), 0);
    }

    /// Build the gapless-conditions struct used by [`is_gapless_eligible`].
    fn gapless_conditions(
        shuffle: bool,
        formats_compatible: bool,
        has_successor: bool,
    ) -> GaplessConditions {
        GaplessConditions {
            shuffle,
            format_compatible: formats_compatible,
            has_successor,
        }
    }

    #[test]
    fn test_gapless_eligible_true_only_when_all_conditions_hold() {
        assert!(is_gapless_eligible(gapless_conditions(false, true, true)));
    }

    #[test]
    fn test_gapless_eligible_false_when_shuffling() {
        // The successor is not predictable far enough ahead in shuffle mode.
        assert!(!is_gapless_eligible(gapless_conditions(true, true, true)));
    }

    #[test]
    fn test_gapless_eligible_false_when_formats_incompatible() {
        // A format change requires the gapped path (stream reinit).
        assert!(!is_gapless_eligible(gapless_conditions(false, false, true)));
    }

    #[test]
    fn test_gapless_eligible_false_without_successor() {
        // Nothing pre-buffered: the seamless handoff has nothing to flush.
        assert!(!is_gapless_eligible(gapless_conditions(false, true, false)));
    }

    #[test]
    fn test_gapless_eligible_false_when_multiple_conditions_fail() {
        assert!(!is_gapless_eligible(gapless_conditions(true, false, false)));
        assert!(!is_gapless_eligible(gapless_conditions(true, false, true)));
        assert!(!is_gapless_eligible(gapless_conditions(
            false, false, false
        )));
        assert!(!is_gapless_eligible(gapless_conditions(true, true, true)));
    }

    // The former repeat-one handoff predicate folds onto `is_gapless_eligible`
    // (the engine makes one call for sequential and repeat-one handoffs alike),
    // so its live-term cases assert the same disqualifiers here.

    #[test]
    fn test_gapless_handoff_ineligible_when_shuffling() {
        // Shuffled: the successor is not predictable far enough ahead.
        assert!(!is_gapless_eligible(gapless_conditions(true, true, true)));
    }

    #[test]
    fn test_gapless_handoff_ineligible_when_formats_incompatible() {
        // A format change requires the gapped path (stream reinit).
        assert!(!is_gapless_eligible(gapless_conditions(false, false, true)));
    }

    #[test]
    fn test_gapless_handoff_ineligible_without_successor() {
        // Nothing pre-buffered: the seamless handoff has nothing to flush.
        assert!(!is_gapless_eligible(gapless_conditions(false, true, false)));
    }

    #[test]
    fn test_effective_volume_zeroed_while_muted_and_restored_on_unmute() {
        let mut state = PlaybackSession {
            current_volume: 0.7,
            ..PlaybackSession::default()
        };

        // Unmuted: the engine receives the slider value.
        assert!((state.effective_volume() - 0.7).abs() < f32::EPSILON);

        // Muted: silence, without moving the slider.
        state.muted = true;
        assert!((state.effective_volume() - 0.0).abs() < f32::EPSILON);
        assert!((state.current_volume - 0.7).abs() < f32::EPSILON);

        // Unmuted: the slider's value is restored.
        state.muted = false;
        assert!((state.effective_volume() - 0.7).abs() < f32::EPSILON);
    }

    // --- playlists: entry validity (read-time, app layer) -------------------------
    //
    // Playlist persistence and CRUD moved behind the `PlaylistStore` port;
    // their behavior is tested against real SQL in `infra_tests.rs`. What
    // stays here is the read-time validity rule the UI plays by, applied on
    // top of the store's LEFT JOIN entries-with-validity query.

    #[test]
    fn test_track_is_valid_and_valid_tracks_filter_invalid_entries() {
        use riff_backend::app::store::PlaylistEntry;

        let root = tempfile::tempdir().unwrap();
        let real_file = root.path().join("real.mp3");
        std::fs::write(&real_file, b"not really audio").unwrap();
        let missing_file = root.path().join("missing.mp3");

        let make_entry = |path: &std::path::Path| PlaylistEntry {
            id: TrackId(path.to_string_lossy().into_owned()),
            track: Some(crate::test_utils::create_test_track(
                &path.to_string_lossy(),
                &path.to_string_lossy(),
            )),
            valid: true,
        };
        let real_entry = make_entry(&real_file);
        let missing_entry = make_entry(&missing_file);
        let dangling_entry = PlaylistEntry {
            id: TrackId("never scanned.flac".to_string()),
            track: None,
            valid: false,
        };

        // Valid: in the Library AND the file exists on disk.
        assert!(playlist_manager::track_is_valid(&real_entry));
        // Invalid: file gone on disk (though the Library still knows it), or
        // track never scanned (dangling reference).
        assert!(!playlist_manager::track_is_valid(&missing_entry));
        assert!(!playlist_manager::track_is_valid(&dangling_entry));

        // Loading a playlist keeps only playable entries, in playlist order.
        assert_eq!(
            playlist_manager::valid_tracks(&[missing_entry, real_entry, dangling_entry,]),
            vec![TrackId(real_file.to_string_lossy().into_owned())]
        );
    }

    // --- build_tracks with a mock MetadataReader ---------------------------------

    /// Minimal [`MetadataReader`](riff_backend::app::traits::MetadataReader) for
    /// exercising scan-side Track construction without real audio files.
    /// `fail` simulates unreadable/corrupt input.
    struct MockMetadataReader {
        fail: bool,
    }

    impl MetadataReader for MockMetadataReader {
        fn read_cover_source(&self, _path: &Path) -> Result<CoverSource, LibraryError> {
            Ok(CoverSource::None)
        }

        fn read_all(
            &self,
            path: &Path,
        ) -> Result<(TrackMetadata, Duration, CoverSource, AudioFormatInfo), LibraryError> {
            if self.fail {
                return Err(LibraryError::MetadataRead(format!(
                    "mock failure: {path:?}"
                )));
            }
            let title = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Unknown")
                .to_string();
            let metadata = TrackMetadata {
                title: Some(title),
                artist: Some("Mock Artist".to_string()),
                album: Some("Mock Album".to_string()),
                ..Default::default()
            };
            Ok((
                metadata,
                Duration::from_secs(90),
                CoverSource::None,
                AudioFormatInfo {
                    sample_rate: 44_100,
                    channels: 2,
                },
            ))
        }
    }

    // --- build_tracks over a mock MetadataReader (scan-side Track construction) ----
    //
    // The former mirror's `scan_and_add_tracks` is gone; what survives is the
    // app-layer Track construction the store-backed scan flow commits.

    #[test]
    fn test_build_tracks_reads_metadata_and_audio_format() {
        let reader = MockMetadataReader { fail: false };
        let tracks = riff_backend::app::scan::build_tracks(
            vec![PathBuf::from("scan/a.mp3"), PathBuf::from("scan/b.mp3")],
            &reader,
        );

        assert_eq!(tracks.len(), 2, "every readable path becomes a Track");
        let scanned = &tracks[0];
        assert_eq!(scanned.id.0, "scan/a.mp3", "the id is the full file path");
        assert_eq!(scanned.file_path, PathBuf::from("scan/a.mp3"));
        // Metadata and audio-format info from the reader land on the track.
        assert_eq!(scanned.metadata.title.as_deref(), Some("a"));
        assert_eq!(scanned.metadata.artist.as_deref(), Some("Mock Artist"));
        assert_eq!(scanned.duration, Some(Duration::from_secs(90)));
        assert_eq!(scanned.sample_rate, Some(44_100));
        assert_eq!(scanned.channels, Some(2));
    }

    #[test]
    fn test_build_tracks_skips_unreadable_files() {
        let reader = MockMetadataReader { fail: true };
        let tracks = riff_backend::app::scan::build_tracks(
            vec![PathBuf::from("bad/a.mp3"), PathBuf::from("bad/b.mp3")],
            &reader,
        );
        assert!(
            tracks.is_empty(),
            "unreadable files are skipped, never aborting the scan"
        );
    }

    #[test]
    fn test_build_tracks_stamps_date_added_and_zero_plays() {
        let reader = MockMetadataReader { fail: false };
        let tracks =
            riff_backend::app::scan::build_tracks(vec![PathBuf::from("scan/fresh.mp3")], &reader);

        let track = &tracks[0];
        assert_eq!(track.play_count, 0);
        assert!(track.last_played.is_none());
        assert!(
            track.date_added.is_some(),
            "first-add time is stamped once at scan time (drives Recently Added)"
        );
    }

    #[test]
    fn test_scanner_yields_nothing_for_an_unavailable_path() {
        // An unavailable (missing or removed) library path must degrade to
        // "nothing scanned", not an error: the scanner skips the unreadable
        // root entry and yields no files for build_tracks to read.
        let temp_dir = tempfile::tempdir().unwrap();
        let missing = temp_dir.path().join("does-not-exist");
        assert!(!missing.exists());

        let scanner = AudioFileScanner::new();
        let cancel = riff_load_balancer::app::cancel_token::CancelToken::new();
        assert!(
            scanner
                .scan(
                    &missing,
                    &ScanOptions::default(),
                    &cancel,
                    &riff_load_balancer::app::work_budget::WorkBudget::default()
                )
                .is_empty()
        );
    }
    // --- metadata writing with a mock MetadataWriter --------------------------------

    use crate::mocks::MockMetadataWriter;

    #[test]
    fn test_metadata_writer_success_records_path_and_edit() {
        let writer = MockMetadataWriter::recording();
        let path = PathBuf::from("music/artist/album/song.flac");
        let edit = TagEdit {
            title: Some(TagChange::Set("New Title".to_string())),
            year: Some(TagChange::Set(1999)),
            ..Default::default()
        };

        assert!(writer.write_tags(&path, &edit).is_ok());

        let recorded = writer.recorded();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].0, path);
        assert_eq!(
            recorded[0].1.title,
            Some(TagChange::Set("New Title".to_string()))
        );
        assert_eq!(recorded[0].1.year, Some(TagChange::Set(1999)));
        // Unset fields stay `None` (partial-edit contract).
        assert!(recorded[0].1.artist.is_none());
        assert!(recorded[0].1.track_number.is_none());
    }

    #[test]
    fn test_metadata_writer_failure_returns_metadata_write_error() {
        let writer = MockMetadataWriter::failing();

        let result = writer.write_tags(&PathBuf::from("locked.mp3"), &TagEdit::default());

        let err = result.expect_err("failing writer must return an error");
        assert!(matches!(
            err,
            riff_library::app::errors::LibraryError::MetadataWrite(_)
        ));
        assert!(err.to_string().contains("Failed to write tags"));
        assert!(writer.recorded().is_empty());
    }

    #[test]
    fn test_tag_edit_default_is_all_none() {
        let edit = TagEdit::default();
        assert!(edit.title.is_none());
        assert!(edit.artist.is_none());
        assert!(edit.album.is_none());
        assert!(edit.album_artist.is_none());
        assert!(edit.genre.is_none());
        assert!(edit.year.is_none());
        assert!(edit.track_number.is_none());
    }

    #[test]
    fn test_tag_edit_apply_to_updates_only_some_fields() {
        let mut metadata = TrackMetadata {
            title: Some("Old Title".to_string()),
            artist: Some("Keep Me".to_string()),
            ..Default::default()
        };
        let edit = TagEdit {
            title: Some(TagChange::Set("New Title".to_string())),
            year: Some(TagChange::Set(2020)),
            track_number: Some(TagChange::Set(7)),
            ..Default::default()
        };

        edit.apply_to(&mut metadata);

        // `Set` fields overwrite...
        assert_eq!(metadata.title.as_deref(), Some("New Title"));
        assert_eq!(metadata.year, Some(2020));
        assert_eq!(metadata.track_number, Some(7));
        // ...`None` fields leave existing values untouched.
        assert_eq!(metadata.artist.as_deref(), Some("Keep Me"));
        assert!(metadata.album.is_none());
        assert!(metadata.genre.is_none());
    }

    // --- SettingsStore port orchestration (mock-driven) -------------------------

    #[test]
    fn test_mock_settings_store_drives_hydration_and_persistence() {
        use riff_backend::app::store::SettingsStore;
        // App-layer orchestration through the port: the same flow the
        // `Preferences` round-trip uses, driven by a mock so no real SQL is
        // involved.
        let mut mock = crate::mocks::MockSettingsStore::default();

        // Hydration: the mock starts with defaults.
        let settings = mock.load_settings().unwrap();
        assert_eq!(settings.scalars.volume, None);
        assert!(settings.library_paths.is_empty());

        // The app saves each change as its own small transaction; the mock
        // records the call sequence.
        mock.save_scalars(&riff_backend::app::state::ScalarSettings {
            volume: Some(0.3),
            ..Default::default()
        })
        .unwrap();
        mock.save_library_paths(&[PathBuf::from("music")]).unwrap();
        let mut states = HashMap::new();
        states.insert(PathBuf::from("music"), WatchState::Enabled);
        mock.save_watch_states(&states).unwrap();

        assert_eq!(
            mock.calls,
            vec![
                crate::mocks::SettingsCall::Scalars,
                crate::mocks::SettingsCall::LibraryPaths,
                crate::mocks::SettingsCall::WatchStates,
            ]
        );

        // A failing port surfaces its error instead of being swallowed.
        mock.fail = true;
        assert!(
            mock.save_scalars(&riff_backend::app::state::ScalarSettings::default())
                .is_err()
        );
        assert!(mock.save_library_paths(&[]).is_err());
        assert!(mock.save_watch_states(&HashMap::new()).is_err());
    }

    // --- Session Views seam: bounded views with generation invalidation ---
    //
    // The UI's single read seam over the Application Store (ADR 0002). Every
    // scenario drives `SessionViews` through its public interface: a shared
    // [`MockLibraryQueryStore`] stands in for the store port and a real
    // `StoreGeneration` handle plays the mutation adapter's bumps.

    use crate::mocks::{FailingQuery, LibraryQueryCall, MockLibraryQueryStore, MockPlaylistStore};
    use riff_backend::app::state::TrackSort;
    use riff_backend::app::store::{LibraryQueryStore, PlaylistStore, StoreGeneration};
    use riff_backend::app::views::SessionViews;

    /// Deterministic fixture row for a window slot.
    fn projection_track(n: usize) -> Track {
        crate::test_utils::create_test_track(&n.to_string(), &format!("f:\\{n}.mp3"))
    }

    /// A flat fixture library of `rows` deterministic tracks.
    fn flat_library(rows: usize) -> Vec<Track> {
        (0..rows).map(projection_track).collect()
    }

    /// The flat track list, by row index, against the mock query port.
    ///
    /// The count read and the row read are two reads, and this pins both
    /// halves of what a caller no longer does for itself: it never names an
    /// offset, never learns a window start, and never decides when a refetch
    /// is due — it says "row *i*" and receives that row.
    #[test]
    fn test_the_seam_answers_row_at_i_and_the_count_as_two_reads() {
        let (mut views, mock, _gen) = wire(MockLibraryQueryStore {
            flat: flat_library(120),
            ..Default::default()
        });

        // The count is its own read: the store is asked for the total and
        // no rows at all, so nothing is fetched and thrown away.
        assert_eq!(views.track_count("", TrackSort::default()), 120);
        assert_eq!(
            mock.lock().unwrap().count_calls(),
            vec![(0, 0)],
            "the count read asks the listing for its total alone — zero rows"
        );
        assert!(
            mock.lock().unwrap().window_calls().is_empty(),
            "and a count read is never a window read"
        );

        // Row 0 is the first row of the first window, and one row read
        // serves every row of that window.
        assert_eq!(
            views.track_row("", TrackSort::default(), 0).unwrap().id.0,
            "0"
        );
        assert_eq!(
            views.track_row("", TrackSort::default(), 49).unwrap().id.0,
            "49"
        );
        assert_eq!(
            views.track_row("", TrackSort::default(), 50).unwrap().id.0,
            "50"
        );
        assert_eq!(
            views.track_row("", TrackSort::default(), 119).unwrap().id.0,
            "119"
        );
        assert_eq!(
            mock.lock().unwrap().window_calls(),
            vec![(0, 50), (50, 50), (100, 50)],
            "three windows, each read exactly once, at the projection's own window size"
        );

        // A repeat read of a row the seam already holds costs nothing.
        let before = mock.lock().unwrap().window_calls().len();
        assert_eq!(
            views.track_row("", TrackSort::default(), 7).unwrap().id.0,
            "7"
        );
        assert_eq!(
            mock.lock().unwrap().window_calls().len(),
            before,
            "a row inside the window in hand is served from cache"
        );
    }

    /// The off-by-one this whole change exists to make a seam failure: a row
    /// at a window's first position, at its last, and at the position one
    /// past a window's end each resolve to their own row. An alignment that
    /// is off by one, or a page-start subtraction that is, shows up here and
    /// not six weeks later in the rendered UI.
    #[test]
    fn test_a_listing_boundary_resolves_to_the_right_row_at_every_edge() {
        let (mut views, _mock, _gen) = wire(MockLibraryQueryStore {
            flat: flat_library(120),
            ..Default::default()
        });
        let at = |views: &mut SessionViews, i: usize| {
            views
                .track_row("", TrackSort::default(), i)
                .map(|track| track.id.0.clone())
        };

        // First position of the first window.
        assert_eq!(at(&mut views, 0).as_deref(), Some("0"));
        // Last position of the first window, and the row just past it: two
        // different windows, two different rows, no gap and no repeat.
        assert_eq!(at(&mut views, 49).as_deref(), Some("49"));
        assert_eq!(at(&mut views, 50).as_deref(), Some("50"));
        // First and last of the second window, and the row just past it.
        assert_eq!(at(&mut views, 99).as_deref(), Some("99"));
        assert_eq!(at(&mut views, 100).as_deref(), Some("100"));
        // A partially filled final window: its last row is the listing's
        // last row, and the row past the end of the listing is `None`
        // rather than a wrong row from somewhere else.
        assert_eq!(at(&mut views, 119).as_deref(), Some("119"));
        assert_eq!(at(&mut views, 120), None, "past the end is no row at all");
        assert_eq!(at(&mut views, 400), None);
    }

    #[test]
    fn test_cache_is_bounded_fifo() {
        let (mut views, mock, _gen) = wire(MockLibraryQueryStore {
            flat: flat_library(500),
            ..Default::default()
        });

        for index in (0..450).step_by(50) {
            let _ = views.track_row("", TrackSort::default(), index);
        }

        assert_eq!(
            mock.lock().unwrap().window_calls().len(),
            9,
            "all requested windows load"
        );

        // Asking for the oldest window again must fetch it anew: it was
        // evicted once the bound was exceeded.
        let _ = views.track_row("", TrackSort::default(), 0);
        assert_eq!(
            mock.lock().unwrap().window_calls().last(),
            Some(&(0, 50)),
            "the oldest window was evicted once the bound was exceeded"
        );

        // The newest window remains cached.
        let calls_before = mock.lock().unwrap().window_calls().len();
        let _ = views.track_row("", TrackSort::default(), 400);
        assert_eq!(
            mock.lock().unwrap().window_calls().len(),
            calls_before,
            "the newest window remains cached"
        );
    }

    #[test]
    fn test_scrolling_fetches_only_the_missing_window_when_fresh() {
        let (mut views, mock, _gen) = wire(MockLibraryQueryStore {
            flat: flat_library(200),
            ..Default::default()
        });
        let _ = views.track_row("", TrackSort::default(), 0);
        let calls_after_load = mock.lock().unwrap().window_calls().len();

        // Scrolling brings one new window into view while staying fresh.
        let _ = views.track_row("", TrackSort::default(), 100);

        assert_eq!(
            &mock.lock().unwrap().window_calls()[calls_after_load..],
            &[(100, 50)],
            "only the missing window is fetched when fresh"
        );
    }

    #[test]
    fn test_the_count_read_refreshes_after_a_mutation_with_the_rows() {
        let (mut views, mock, generation) = wire(MockLibraryQueryStore {
            flat: flat_library(120),
            ..Default::default()
        });
        assert_eq!(views.track_count("", TrackSort::default()), 120);

        // A committed mutation adds ten tracks and bumps the generation.
        // Both halves are invalidated, so the next frame recounts rather
        // than trusting the stale count, and the row read alongside it
        // serves the new collection.
        {
            let mut mock = mock.lock().unwrap();
            for n in 120..130 {
                mock.flat.push(projection_track(n));
            }
        }
        generation.bump();

        assert_eq!(
            views.track_count("", TrackSort::default()),
            130,
            "the invalidated frame recounts"
        );
        assert_eq!(
            views.track_row("", TrackSort::default(), 49).unwrap().id.0,
            "49",
            "and the rows come back refreshed alongside the recounted total"
        );
        assert_eq!(
            mock.lock().unwrap().count_of(&LibraryQueryCall::TracksPage(
                riff_persistence::store::TrackListOrder::default(),
                0,
                0
            )),
            2,
            "the invalidated frame ran a second count read, whose total the view just reported"
        );
    }

    #[test]
    fn test_a_failed_count_read_keeps_the_last_good_total_beside_the_last_good_rows() {
        let (mut views, mock, generation) = wire(MockLibraryQueryStore {
            flat: flat_library(120),
            ..Default::default()
        });
        assert_eq!(views.track_count("", TrackSort::default()), 120);
        assert_eq!(
            views.track_row("", TrackSort::default(), 0).unwrap().id.0,
            "0"
        );

        // A mutation invalidates the listing and the count read fails this
        // time. The header must not blank over rows still on screen, so the
        // last good total survives — which is the reason the count has a
        // last-good fallback at all.
        mock.lock().unwrap().failing.push(FailingQuery::TracksCount);
        generation.bump();

        assert_eq!(
            views.track_count("", TrackSort::default()),
            120,
            "the failed reload keeps the last good total"
        );
        assert_eq!(
            views.track_row("", TrackSort::default(), 0).unwrap().id.0,
            "0",
            "while the rows, which did refresh, move on to the new collection"
        );
    }

    #[test]
    fn test_a_failed_row_read_keeps_the_last_good_row() {
        let (mut views, mock, generation) = wire(MockLibraryQueryStore {
            flat: flat_library(120),
            ..Default::default()
        });
        assert_eq!(
            views.track_row("", TrackSort::default(), 0).unwrap().id.0,
            "0"
        );

        // A committed mutation whose window read fails: the seam warns and
        // answers the last good row — stale-but-present beats blank, and the
        // retry on the next frame heals it.
        mock.lock()
            .unwrap()
            .failing
            .push(FailingQuery::TracksWindow);
        generation.bump();
        assert_eq!(
            views.track_row("", TrackSort::default(), 0).unwrap().id.0,
            "0",
            "stale rows survive the failed refresh"
        );

        mock.lock().unwrap().failing.clear();
        assert_eq!(views.track_count("", TrackSort::default()), 120);
        assert_eq!(
            views.track_row("", TrackSort::default(), 0).unwrap().id.0,
            "0"
        );
    }

    // --- Browsing views: artist/album levels over store queries --------------

    /// Canned browsing fixture: one artist with one album.
    fn browsing_fixtures() -> (Vec<Artist>, Vec<Album>, Vec<Track>) {
        (
            vec![Artist {
                name: "Alpha".to_string(),
                albums: vec!["Alpha - One".to_string()],
            }],
            vec![Album {
                title: "One".to_string(),
                artist: "Alpha".to_string(),
                tracks: vec![TrackId("f:\\a\\1.mp3".to_string())],
                year: Some(1999),
                genre: None,
            }],
            vec![crate::test_utils::create_test_track_with_metadata(
                "f:\\a\\1.mp3",
                "f:\\a\\1.mp3",
                "Alpha",
                "One",
                "Song",
            )],
        )
    }

    /// What browsing reaches *past* a listing: one artist's albums and one
    /// album's tracks. The Artists listing itself is a paged browse root
    /// and is read by row index, so it is not in this test.
    #[test]
    fn test_browsing_levels_fetch_each_once_per_generation() {
        let (_artists, albums, tracks) = browsing_fixtures();
        let (mut views, mock, _gen) = wire(MockLibraryQueryStore {
            albums,
            album_tracks: tracks,
            ..Default::default()
        });

        // Every level queried twice at the same generation serves the cache.
        assert_eq!(views.artist_albums("Alpha")[0].title, "One");
        assert_eq!(views.artist_albums("Alpha").len(), 1);
        assert_eq!(views.album_tracks("Alpha", "One").len(), 1);
        assert_eq!(views.album_tracks("Alpha", "One").len(), 1);

        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::ArtistAlbums("Alpha".to_string())),
            1,
            "one artist's albums fetch once per generation"
        );
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::AlbumTracks(
                    "Alpha".to_string(),
                    "One".to_string()
                )),
            1,
            "one album's tracks fetch once per generation"
        );
    }

    // --- Genre views: aggregation + genre-filtered browsing levels -----------

    #[test]
    fn test_genre_counts_view_fetches_once_per_generation_and_serves_the_cache() {
        let (mut views, mock, _gen) = wire(MockLibraryQueryStore {
            genre_counts: vec![
                GenreCount {
                    genre: "Jazz".to_string(),
                    tracks: 1,
                },
                GenreCount {
                    genre: "Rock".to_string(),
                    tracks: 2,
                },
            ],
            ..Default::default()
        });

        // Two frames at the same generation: the second serves the cache.
        assert_eq!(views.genres()[0].genre, "Jazz");
        assert_eq!(views.genres().len(), 2, "the sidebar's total-genres count");
        assert_eq!(views.genres()[1].tracks, 2);

        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::GenreCounts),
            1,
            "genre counts fetch once per generation"
        );
    }

    #[test]
    fn test_genre_views_refetch_after_a_generation_bump() {
        let (mut views, mock, generation) = wire(MockLibraryQueryStore {
            genre_counts: vec![GenreCount {
                genre: "Jazz".to_string(),
                tracks: 1,
            }],
            ..Default::default()
        });
        let _ = views.genres();

        // A committed mutation bumps the generation: the stale rows drop and
        // the next frame refetches.
        generation.bump();
        let _ = views.genres();

        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::GenreCounts),
            2,
            "a generation bump drops the cached genre rows"
        );
    }

    #[test]
    fn test_genre_filtered_browsing_views_fetch_each_level_once_per_generation() {
        let (mut views, mock, _gen) = wire(MockLibraryQueryStore {
            genre_artists: vec![Artist {
                name: "Alpha".to_string(),
                albums: vec!["Alpha - One".to_string()],
            }],
            genre_albums: vec![Album {
                title: "One".to_string(),
                artist: "Alpha".to_string(),
                tracks: vec![TrackId("f:\\a\\1.mp3".to_string())],
                year: Some(1999),
                genre: Some("Rock".to_string()),
            }],
            genre_album_tracks: vec![crate::test_utils::create_test_track_with_metadata(
                "f:\\a\\1.mp3",
                "f:\\a\\1.mp3",
                "Alpha",
                "One",
                "Song",
            )],
            ..Default::default()
        });

        // Every genre-filtered level queried twice at the same generation
        // serves the cache.
        assert_eq!(views.artists_in_genre("Rock")[0].name, "Alpha");
        assert_eq!(views.artists_in_genre("Rock").len(), 1);
        assert_eq!(
            views.artist_albums_in_genre("Alpha", "Rock")[0].title,
            "One"
        );
        assert_eq!(views.artist_albums_in_genre("Alpha", "Rock").len(), 1);
        assert_eq!(views.album_tracks_in_genre("Alpha", "One", "Rock").len(), 1);
        assert_eq!(views.album_tracks_in_genre("Alpha", "One", "Rock").len(), 1);

        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::ArtistsInGenre("Rock".to_string())),
            1,
            "genre-filtered artists fetch once per generation"
        );
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::ArtistAlbumsInGenre(
                    "Alpha".to_string(),
                    "Rock".to_string()
                )),
            1,
            "one artist's genre-filtered albums fetch once per generation"
        );
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::AlbumTracksInGenre(
                    "Alpha".to_string(),
                    "One".to_string(),
                    "Rock".to_string()
                )),
            1,
            "one album's genre-filtered tracks fetch once per generation"
        );
    }

    // --- Hit views: query-keyed entity search across Library sections --------
    //
    // The entity-level hit reads the section columns render under a query
    // (spec "Entity-level search across Library sections"). The two root
    // listings (albums, artists) are paged: a count read and a row read,
    // keyed by the query text, mirroring the flat track-list projection — a
    // keystroke retarget drops stale rows even at an unchanged generation,
    // cached windows are FIFO-capped, and a generation bump refetches. The
    // scoped hit reads are bounded, generation-cached reads like the
    // browsing/genre projections. Every read warns and degrades to a default
    // on store error.

    /// A canned hit-album fixture: `rows` deterministic albums in canonical
    /// order.
    fn hit_album_fixture(rows: usize) -> Vec<Album> {
        (0..rows)
            .map(|n| Album {
                title: format!("Album {n}"),
                artist: "Alpha".to_string(),
                tracks: vec![TrackId(format!("f:\\a\\{n}.mp3"))],
                year: Some(2000),
                genre: None,
            })
            .collect()
    }

    /// A canned hit-artist fixture: `rows` deterministic artists in canonical
    /// order, each with one hit album.
    fn hit_artist_fixture(rows: usize) -> Vec<Artist> {
        (0..rows)
            .map(|n| Artist {
                name: format!("Artist {n}"),
                albums: vec![format!("Artist {n} - One")],
            })
            .collect()
    }

    #[test]
    fn test_hit_albums_answers_row_at_i_and_the_count() {
        let (mut views, mock, _gen) = wire(MockLibraryQueryStore {
            hit_albums: hit_album_fixture(120),
            ..Default::default()
        });

        assert_eq!(views.hit_album_count("q"), 120);
        assert_eq!(
            mock.lock().unwrap().count_calls(),
            vec![(0, 0)],
            "the count is its own read"
        );

        assert_eq!(views.hit_album_row("q", 0).unwrap().title, "Album 0");
        assert_eq!(views.hit_album_row("q", 49).unwrap().title, "Album 49");
        assert_eq!(views.hit_album_row("q", 50).unwrap().title, "Album 50");
        assert_eq!(views.hit_album_row("q", 99).unwrap().title, "Album 99");
        assert_eq!(views.hit_album_row("q", 119).unwrap().title, "Album 119");
        assert!(
            views.hit_album_row("q", 120).is_none(),
            "past the end of the listing is no row at all"
        );

        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::HitAlbumsPage("q".to_string(), 0, 50)),
            1,
            "each window is read by one row read at the projection's window size"
        );
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::HitAlbumsPage("q".to_string(), 50, 50)),
            1
        );
    }

    #[test]
    fn test_hit_albums_retargets_on_keystroke() {
        let (mut views, mock, _gen) = wire(MockLibraryQueryStore {
            hit_albums: hit_album_fixture(10),
            ..Default::default()
        });
        let _ = views.hit_album_row("q", 0);

        // The next keystroke retargets at an unchanged generation: the stale
        // query's rows must drop and the new query refetch.
        let _ = views.hit_album_row("qu", 0);

        // Returning to the first query proves its rows were dropped by the
        // retarget — a fresh fetch, not a cache hit.
        let _ = views.hit_album_row("q", 0);
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::HitAlbumsPage("q".to_string(), 0, 50)),
            2,
            "returning to a dropped query is a fresh read, not a cache hit: \
             a keystroke retarget clears the stale query's rows even at an \
             unchanged generation"
        );
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::HitAlbumsPage("qu".to_string(), 0, 50)),
            1,
            "the intervening query is its own listing, read once"
        );
    }

    #[test]
    fn test_hit_albums_cache_is_bounded_fifo() {
        let (mut views, mock, _gen) = wire(MockLibraryQueryStore {
            hit_albums: hit_album_fixture(500),
            ..Default::default()
        });

        for index in (0..450).step_by(50) {
            let _ = views.hit_album_row("q", index);
        }
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::HitAlbumsPage("q".to_string(), 0, 50)),
            1,
            "all requested windows load"
        );

        // Asking for the oldest window again must fetch it anew: it was
        // evicted once the bound was exceeded.
        let _ = views.hit_album_row("q", 0);
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::HitAlbumsPage("q".to_string(), 0, 50)),
            2,
            "the oldest window was evicted once the bound was exceeded"
        );

        // The newest window remains cached.
        let before = mock
            .lock()
            .unwrap()
            .count_of(&LibraryQueryCall::HitAlbumsPage("q".to_string(), 400, 50));
        let _ = views.hit_album_row("q", 400);
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::HitAlbumsPage("q".to_string(), 400, 50)),
            before,
            "the newest window remains cached"
        );
    }

    #[test]
    fn test_hit_albums_refetch_after_a_generation_bump() {
        let (mut views, mock, generation) = wire(MockLibraryQueryStore {
            hit_albums: hit_album_fixture(10),
            ..Default::default()
        });
        assert_eq!(views.hit_album_count("q"), 10);

        // A committed mutation bumps the generation: the stale rows and the
        // stale total drop, and the next frame refetches both.
        mock.lock().unwrap().hit_albums = hit_album_fixture(12);
        generation.bump();
        assert_eq!(
            views.hit_album_count("q"),
            12,
            "an invalidated frame recounts from the store, not from a window it did not read"
        );
        assert_eq!(
            views.hit_album_row("q", 9).unwrap().title,
            "Album 9",
            "and the rows are the new listing's own"
        );

        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::HitAlbumsPage("q".to_string(), 0, 50)),
            1,
            "a generation bump drops the cached hit windows, so one read per frame"
        );
    }

    #[test]
    fn test_hit_albums_query_actually_filters_rows() {
        let (mut views, _mock, _gen) = wire(MockLibraryQueryStore {
            hit_albums: hit_album_fixture(10),
            matching_searches: vec!["q".to_string()],
            ..Default::default()
        });

        // A matching query serves its rows; a non-matching query serves
        // none. An implementation that silently made the query handling
        // unconditional would mix the two — serving canned rows for a
        // non-matching query, or no rows for a matching one.
        assert_eq!(views.hit_album_count("q"), 10);
        assert_eq!(views.hit_album_row("q", 9).unwrap().title, "Album 9");
        assert_eq!(
            views.hit_album_count("none"),
            0,
            "a non-matching query degrades to an empty listing"
        );
        assert!(views.hit_album_row("none", 0).is_none());
    }

    #[test]
    fn test_scoped_hit_reads_pass_the_query_through() {
        let (mut views, _mock, _gen) = wire(MockLibraryQueryStore {
            album_hit_tracks: vec![projection_track(1)],
            album_name_hits: vec!["Alpha - One".to_string()],
            matching_searches: vec!["q".to_string()],
            ..Default::default()
        });

        // Query "q" matches; "none" does not — an implementation that
        // silently made the query handling unconditional would answer
        // identically for both.
        assert_eq!(views.album_hit_tracks("Alpha", "One", "q").len(), 1);
        assert!(views.album_is_name_hit("Alpha", "One", "q"));

        assert!(views.album_hit_tracks("Alpha", "One", "none").is_empty());
        assert!(!views.album_is_name_hit("Alpha", "One", "none"));
    }

    #[test]
    fn test_hit_albums_degrades_on_store_error() {
        let (mut views, _mock, _gen) = wire(MockLibraryQueryStore {
            hit_albums: hit_album_fixture(10),
            failing: vec![FailingQuery::HitAlbums, FailingQuery::HitAlbumsCount],
            ..Default::default()
        });

        assert_eq!(
            views.hit_album_count("q"),
            0,
            "a failed count read degrades the total to zero"
        );
        assert!(
            views.hit_album_row("q", 0).is_none(),
            "a failed row read degrades to no row — the UI never sees a Result"
        );
    }

    #[test]
    fn test_hit_albums_keeps_stale_rows_after_a_failed_refetch() {
        let (mut views, mock, generation) = wire(MockLibraryQueryStore {
            hit_albums: hit_album_fixture(10),
            ..Default::default()
        });
        assert_eq!(views.hit_album_row("q", 0).unwrap().title, "Album 0");
        assert_eq!(views.hit_album_count("q"), 10);

        // The store starts failing mid-session: the next read cannot refresh,
        // but the previously served rows and total stay readable
        // (stale-but-present) rather than blanking the column under a header.
        mock.lock().unwrap().failing = vec![FailingQuery::HitAlbums, FailingQuery::HitAlbumsCount];
        generation.bump();
        assert_eq!(views.hit_album_count("q"), 10);
        assert_eq!(
            views.hit_album_row("q", 0).unwrap().title,
            "Album 0",
            "stale-but-present beats blank"
        );
    }

    #[test]
    fn test_hit_artists_answers_row_at_i_and_the_count() {
        let (mut views, mock, _gen) = wire(MockLibraryQueryStore {
            hit_artists: hit_artist_fixture(120),
            ..Default::default()
        });

        assert_eq!(views.hit_artist_count("q"), 120);
        assert_eq!(
            mock.lock().unwrap().count_calls(),
            vec![(0, 0)],
            "the count is its own read"
        );

        assert_eq!(views.hit_artist_row("q", 0).unwrap().name, "Artist 0");
        assert_eq!(views.hit_artist_row("q", 50).unwrap().name, "Artist 50");
        assert_eq!(views.hit_artist_row("q", 119).unwrap().name, "Artist 119");
        assert!(views.hit_artist_row("q", 120).is_none());

        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::HitArtistsPage("q".to_string(), 0, 50)),
            1,
            "each window is read by one row read at the projection's window size"
        );
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::HitArtistsPage("q".to_string(), 50, 50)),
            1
        );
    }

    #[test]
    fn test_hit_artists_retargets_on_keystroke() {
        let (mut views, mock, _gen) = wire(MockLibraryQueryStore {
            hit_artists: hit_artist_fixture(10),
            ..Default::default()
        });
        let _ = views.hit_artist_row("q", 0);

        // A keystroke at an unchanged generation must refetch, not serve the
        // previous query's rows.
        let _ = views.hit_artist_row("qu", 0);
        let _ = views.hit_artist_row("q", 0);
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::HitArtistsPage("q".to_string(), 0, 50)),
            2,
            "returning to a dropped query is a fresh read, not a cache hit: \
             a keystroke retarget clears the stale query's rows even at an \
             unchanged generation"
        );
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::HitArtistsPage("qu".to_string(), 0, 50)),
            1,
            "the intervening query is its own listing, read once"
        );
    }

    #[test]
    fn test_hit_artists_degrades_on_store_error() {
        let (mut views, _mock, _gen) = wire(MockLibraryQueryStore {
            hit_artists: hit_artist_fixture(10),
            failing: vec![FailingQuery::HitArtists, FailingQuery::HitArtistsCount],
            ..Default::default()
        });

        assert_eq!(
            views.hit_artist_count("q"),
            0,
            "a failed count read degrades the total to zero"
        );
        assert!(
            views.hit_artist_row("q", 0).is_none(),
            "a failed row read degrades to no row — the UI never sees a Result"
        );
    }

    #[test]
    fn test_album_hit_tracks_cached_per_album_and_query() {
        let (mut views, mock, _gen) = wire(MockLibraryQueryStore {
            album_hit_tracks: vec![projection_track(1)],
            ..Default::default()
        });
        assert_eq!(views.album_hit_tracks("Alpha", "One", "q").len(), 1);
        assert_eq!(
            views.album_hit_tracks("Alpha", "One", "q").len(),
            1,
            "an album's hit tracks serve the cache at the same (album, query)"
        );
        assert_eq!(
            views.album_hit_tracks("Alpha", "One", "qu").len(),
            1,
            "a new query refetches at the unchanged generation"
        );
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::AlbumHitTracks(
                    "Alpha".to_string(),
                    "One".to_string()
                )),
            2,
            "one fetch per (album, query)"
        );

        // Degrade-on-error: the UI never sees a Result.
        let (mut views, _mock, _gen) = wire(MockLibraryQueryStore {
            failing: vec![FailingQuery::AlbumHitTracks],
            ..Default::default()
        });
        assert!(
            views.album_hit_tracks("Alpha", "One", "q").is_empty(),
            "a store error degrades to an empty track list"
        );
    }

    #[test]
    fn test_album_name_hit_cached_per_album_and_query() {
        let (mut views, mock, _gen) = wire(MockLibraryQueryStore {
            album_name_hits: vec!["Alpha - One".to_string()],
            ..Default::default()
        });
        assert!(views.album_is_name_hit("Alpha", "One", "q"));
        assert!(views.album_is_name_hit("Alpha", "One", "q"), "cached");
        assert!(
            !views.album_is_name_hit("Beta", "Two", "q"),
            "an unknown album yields false"
        );
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::AlbumIsNameHit(
                    "Alpha".to_string(),
                    "One".to_string()
                )),
            1,
            "the boolean fetches once per (album, query)"
        );

        // Degrade-on-error: the UI never sees a Result.
        let (mut views, _mock, _gen) = wire(MockLibraryQueryStore {
            failing: vec![FailingQuery::AlbumIsNameHit],
            ..Default::default()
        });
        assert!(
            !views.album_is_name_hit("Alpha", "One", "q"),
            "a store error degrades to false"
        );
    }

    #[test]
    fn test_artist_name_hit_cached_per_artist_and_query() {
        let (mut views, mock, generation) = wire(MockLibraryQueryStore {
            artist_name_hits: vec!["Alpha".to_string()],
            ..Default::default()
        });
        assert!(views.artist_is_name_hit("Alpha", "q"));
        assert!(views.artist_is_name_hit("Alpha", "q"), "cached");
        assert!(
            !views.artist_is_name_hit("Beta", "q"),
            "an unknown artist yields false"
        );
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::ArtistIsNameHit("Alpha".to_string())),
            1,
            "the boolean fetches once per (artist, query)"
        );
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::ArtistIsNameHit("Beta".to_string())),
            1,
            "a different artist re-asks the store"
        );

        // A committed store mutation bumps the generation, which drops the
        // cached answer: no frame can serve a pre-edit name-hit decision.
        generation.bump();
        assert!(views.artist_is_name_hit("Alpha", "q"));
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::ArtistIsNameHit("Alpha".to_string())),
            2,
            "a generation bump drops the cached answer"
        );

        // Degrade-on-error: the UI never sees a Result.
        let (mut views, _mock, _gen) = wire(MockLibraryQueryStore {
            failing: vec![FailingQuery::ArtistIsNameHit],
            ..Default::default()
        });
        assert!(
            !views.artist_is_name_hit("Alpha", "q"),
            "a store error degrades to false"
        );
    }

    #[test]
    fn test_album_hit_tracks_in_genre_cached_and_degrades_on_error() {
        let (mut views, mock, _gen) = wire(MockLibraryQueryStore {
            album_hit_tracks_in_genre: vec![projection_track(1)],
            ..Default::default()
        });
        assert_eq!(
            views
                .album_hit_tracks_in_genre("Alpha", "One", "Rock", "q")
                .len(),
            1
        );
        assert_eq!(
            views
                .album_hit_tracks_in_genre("Alpha", "One", "Rock", "q")
                .len(),
            1,
            "cached at the same (album, genre, query)"
        );
        assert_eq!(
            views
                .album_hit_tracks_in_genre("Alpha", "One", "Rock", "qu")
                .len(),
            1,
            "a new query refetches at the unchanged generation"
        );
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::AlbumHitTracksInGenre(
                    "Alpha".to_string(),
                    "One".to_string(),
                    "Rock".to_string()
                )),
            2,
            "one fetch per (album, genre, query)"
        );

        // Degrade-on-error: the UI never sees a Result.
        let (mut views, _mock, _gen) = wire(MockLibraryQueryStore {
            failing: vec![FailingQuery::AlbumHitTracksInGenre],
            ..Default::default()
        });
        assert!(
            views
                .album_hit_tracks_in_genre("Alpha", "One", "Rock", "q")
                .is_empty(),
            "a store error degrades to an empty track list"
        );
    }
    // --- Folder views: five folder query shapes over store queries -----------

    #[test]
    fn test_folder_views_fetch_each_level_once_per_generation() {
        let (mut views, mock, _gen) = wire(MockLibraryQueryStore {
            folder_tree_ids: vec![TrackId("f:\\lib\\a\\1.mp3".to_string())],
            folder_direct_tracks: vec![crate::test_utils::create_test_track(
                "f:\\lib\\1.mp3",
                "f:\\lib\\1.mp3",
            )],
            folder_children: vec![PathBuf::from("f:\\lib\\child")],
            ..Default::default()
        });
        let folder = Path::new("f:\\lib");

        for _ in 0..2 {
            assert!(views.folder_has_audio(folder));
            assert!(views.folder_search_match(folder, "q"));
            assert_eq!(views.folder_subtree_ids(folder).len(), 1);
            assert_eq!(views.folder_direct_tracks(folder).len(), 1);
            assert_eq!(
                views.folder_children(folder).as_ref(),
                [PathBuf::from("f:\\lib\\child")]
            );
        }

        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::FolderHasAudio(folder.to_path_buf())),
            1
        );
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::FolderHasSearchMatch(
                    folder.to_path_buf(),
                    "q".to_string()
                )),
            1
        );
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::TrackIdsInFolderTree(
                    folder.to_path_buf()
                )),
            1
        );
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::TracksInFolder(folder.to_path_buf())),
            1
        );
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::SubdirsWithAudio(folder.to_path_buf())),
            1
        );
    }

    // --- Smart playlist views: read-only lists over store queries ------------

    #[test]
    fn test_smart_list_refetches_after_generation_bump_and_limit_increase() {
        let (mut views, mock, generation) = wire(MockLibraryQueryStore {
            smart: vec![crate::test_utils::create_test_track(
                "f:\\sm\\1.mp3",
                "f:\\sm\\1.mp3",
            )],
            ..Default::default()
        });
        let _ = views.smart_list(SmartPlaylistKind::MostPlayed, 50);

        // A committed mutation bumps the generation: refetch.
        generation.bump();
        let _ = views.smart_list(SmartPlaylistKind::MostPlayed, 50);

        // A larger limit than the cache holds also refetches even when fresh.
        let _ = views.smart_list(SmartPlaylistKind::MostPlayed, 100);

        assert_eq!(
            mock.lock().unwrap().calls(),
            vec![
                LibraryQueryCall::SmartPlaylist(SmartPlaylistKind::MostPlayed, 50),
                LibraryQueryCall::SmartPlaylist(SmartPlaylistKind::MostPlayed, 50),
                LibraryQueryCall::SmartPlaylist(SmartPlaylistKind::MostPlayed, 100),
            ],
            "bumps and limit growth refetch; equal limits do not"
        );
    }

    #[test]
    fn test_recently_played_list_refreshes_on_generation_like_other_smart_lists() {
        let (mut views, mock, generation) = wire(MockLibraryQueryStore {
            smart: vec![
                crate::test_utils::create_test_track("f:\\rp\\newest.mp3", "f:\\rp\\newest.mp3"),
                crate::test_utils::create_test_track("f:\\rp\\older.mp3", "f:\\rp\\older.mp3"),
            ],
            ..Default::default()
        });

        // The list serves the store rows in store order (newest-played
        // first, already bounded by the store).
        let first = views.smart_list(SmartPlaylistKind::RecentlyPlayed, 50);
        assert_eq!(
            first.iter().map(|t| t.id.0.as_str()).collect::<Vec<_>>(),
            ["f:\\rp\\newest.mp3", "f:\\rp\\older.mp3"],
            "store ordering passes through untouched"
        );

        // Repeat frames within a generation are served from cache; a
        // committed mutation bumps the generation: refetch.
        generation.bump();
        let _ = views.smart_list(SmartPlaylistKind::RecentlyPlayed, 50);

        // A larger limit than the cache holds also refetches even when
        // fresh, and the requested limit reaches the store verbatim.
        let _ = views.smart_list(SmartPlaylistKind::RecentlyPlayed, 100);

        assert_eq!(
            mock.lock().unwrap().calls(),
            vec![
                LibraryQueryCall::SmartPlaylist(SmartPlaylistKind::RecentlyPlayed, 50),
                LibraryQueryCall::SmartPlaylist(SmartPlaylistKind::RecentlyPlayed, 50),
                LibraryQueryCall::SmartPlaylist(SmartPlaylistKind::RecentlyPlayed, 100),
            ],
            "bumps and limit growth refetch; equal limits do not"
        );
    }

    // --- Sidebar counts: one read model for every sidebar row -----------------
    //
    // One aggregate read model serves every count the sidebar renders (and
    // the per-folder counts the Settings pane adds). Library-side counts
    // cache per Library generation; playlist counts ride the playlist
    // generation; folder roots arrive from the caller (the UI holds them).

    /// Wire a `SessionViews` seam over the given Library mock and an
    /// explicit Playlists section (the playlist mock behind its own shared
    /// cell, so a test can mutate its rows behind the seam's back), returning
    /// both session generations read through the widened ports from the
    /// doubles the seam was wired to — so a test can bump either
    /// independently and always move the counters the projections observe.
    fn wire_with_playlists(
        mock: MockLibraryQueryStore,
        playlists: Arc<Mutex<crate::mocks::MockPlaylistStore>>,
    ) -> (
        SessionViews,
        Arc<Mutex<MockLibraryQueryStore>>,
        StoreGeneration,
        StoreGeneration,
    ) {
        let mock = Arc::new(Mutex::new(mock));
        let views = SessionViews::new(
            Box::new(Arc::clone(&mock)),
            Box::new(Arc::clone(&playlists)),
            Box::new(riff_persistence::test_support::StubFingerprintQueryStore::empty()),
            Box::new(riff_persistence::test_support::StubFidelityStore::empty()),
        );
        let generation = mock.library_generation();
        let playlist_generation = playlists.playlist_generation();
        (views, mock, generation, playlist_generation)
    }

    #[test]
    fn test_sidebar_counts_answers_every_count_the_sidebar_needs() {
        let (mut views, mock, _gen) = wire(MockLibraryQueryStore {
            library_counts: riff_backend::app::store::LibraryCounts {
                tracks: 42,
                artists: 7,
                albums: 12,
                genres: 5,
            },
            smart_list_counts: vec![
                (SmartPlaylistKind::Favorites, 3),
                (SmartPlaylistKind::RecentlyAdded, 10),
                (SmartPlaylistKind::MostPlayed, 8),
                (SmartPlaylistKind::RecentlyPlayed, 6),
                (SmartPlaylistKind::NeverPlayed, 4),
                (SmartPlaylistKind::LostGems, 2),
            ],
            ..Default::default()
        });

        let counts = views.sidebar_counts(2);

        assert_eq!(counts.tracks, 42);
        assert_eq!(counts.artists, 7);
        assert_eq!(counts.albums, 12);
        assert_eq!(counts.genres, 5);
        assert_eq!(
            counts.folder_roots, 2,
            "the folder-roots count passes through from the caller"
        );
        assert_eq!(
            counts.smart_lists.to_vec(),
            vec![
                (SmartPlaylistKind::Favorites, 3),
                (SmartPlaylistKind::RecentlyAdded, 10),
                (SmartPlaylistKind::MostPlayed, 8),
                (SmartPlaylistKind::RecentlyPlayed, 6),
                (SmartPlaylistKind::NeverPlayed, 4),
                (SmartPlaylistKind::LostGems, 2),
            ]
        );
        assert!(
            counts.playlists.is_empty(),
            "no playlists are registered in this fixture"
        );
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::LibraryCounts),
            1,
            "the whole library side costs ONE counts query"
        );
    }

    #[test]
    fn test_sidebar_counts_refetch_after_a_generation_bump() {
        let (mut views, mock, generation) = wire(MockLibraryQueryStore {
            library_counts: riff_backend::app::store::LibraryCounts {
                tracks: 42,
                ..Default::default()
            },
            ..Default::default()
        });

        assert_eq!(views.sidebar_counts(0).tracks, 42);
        generation.bump();
        {
            let mut mock = mock.lock().unwrap();
            mock.library_counts.tracks = 50;
        }
        assert_eq!(
            views.sidebar_counts(0).tracks,
            50,
            "a committed mutation drops the cached counts"
        );
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::LibraryCounts),
            2,
            "the invalidated frame refetched the counts"
        );
    }

    #[test]
    fn test_sidebar_counts_serve_the_cache_while_fresh() {
        let (mut views, mock, _gen) = wire(MockLibraryQueryStore {
            library_counts: riff_backend::app::store::LibraryCounts {
                tracks: 42,
                ..Default::default()
            },
            ..Default::default()
        });

        views.sidebar_counts(1);
        views.sidebar_counts(1);
        views.sidebar_counts(1);

        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::LibraryCounts),
            1,
            "fresh frames serve the cached counts"
        );
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::SmartListCounts),
            1,
            "smart-list counts fetch once per generation"
        );
    }

    #[test]
    fn test_sidebar_counts_carry_per_playlist_sizes() {
        let playlist_a = Playlist {
            id: PlaylistId("alpha-mix".to_string()),
            name: "Alpha Mix".to_string(),
            tracks: vec![
                TrackId("f:\\a\\1.mp3".to_string()),
                TrackId("f:\\a\\2.mp3".to_string()),
            ],
            created: None,
        };
        let playlist_b = Playlist {
            id: PlaylistId("beta-mix".to_string()),
            name: "Beta Mix".to_string(),
            tracks: vec![TrackId("f:\\b\\1.mp3".to_string())],
            created: None,
        };
        let playlists = Arc::new(Mutex::new(crate::mocks::MockPlaylistStore {
            playlists: Arc::new(Mutex::new(vec![playlist_a, playlist_b])),
            ..Default::default()
        }));
        let (mut views, mock, _library_gen, playlist_generation) =
            wire_with_playlists(MockLibraryQueryStore::default(), Arc::clone(&playlists));

        let counts = views.sidebar_counts(0);
        assert_eq!(
            counts
                .playlists
                .iter()
                .map(|(id, size)| (id.clone(), *size))
                .collect::<Vec<_>>(),
            vec![
                (PlaylistId("alpha-mix".to_string()), 2),
                (PlaylistId("beta-mix".to_string()), 1),
            ],
            "per-playlist counts ride the playlists read model, in creation order"
        );

        // Adding a track to a playlist bumps the PLAYLIST generation: the
        // sizes refresh without a library-side refetch.
        playlists.lock().unwrap().playlists.lock().unwrap()[0]
            .tracks
            .push(TrackId("f:\\a\\3.mp3".to_string()));
        playlist_generation.bump();
        let counts = views.sidebar_counts(0);
        assert_eq!(
            counts.playlists[0].1, 3,
            "the playlist count followed the edit"
        );
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::LibraryCounts),
            1,
            "a playlist edit does not refetch the library counts"
        );
    }

    #[test]
    fn test_folder_track_count_reads_through_the_store_once_per_generation() {
        let (mut views, mock, generation) = wire(MockLibraryQueryStore {
            folder_track_counts: HashMap::from([(PathBuf::from("f:\\music"), 12)]),
            ..Default::default()
        });

        assert_eq!(views.folder_track_count(Path::new("f:\\music")), 12);
        assert_eq!(
            views.folder_track_count(Path::new("f:\\music")),
            12,
            "a fresh frame serves the cached count"
        );
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::FolderTrackCount(PathBuf::from(
                    "f:\\music"
                ))),
            1,
            "the per-folder count costs one query per generation"
        );

        generation.bump();
        assert_eq!(
            views.folder_track_count(Path::new("f:\\music")),
            12,
            "the invalidated frame refetches"
        );
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::FolderTrackCount(PathBuf::from(
                    "f:\\music"
                ))),
            2
        );
    }

    #[test]
    fn test_folder_track_count_answers_zero_for_an_unknown_folder() {
        let (mut views, _mock, _gen) = wire(MockLibraryQueryStore::default());
        assert_eq!(
            views.folder_track_count(Path::new("f:\\nowhere")),
            0,
            "a folder the store knows nothing about counts nothing"
        );
    }

    #[test]
    fn test_last_scan_reads_through_the_store_and_refreshes_per_generation() {
        let first = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let (mut views, mock, generation) = wire(MockLibraryQueryStore {
            last_full_scan: Some(first),
            ..Default::default()
        });

        assert_eq!(views.last_scan(), Some(first));
        assert_eq!(views.last_scan(), Some(first), "fresh frames stay cached");
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::LastFullScan),
            1,
            "one store read per generation"
        );

        // A recorded scan bumps the generation and stamps a later time.
        let second = first + Duration::from_secs(60);
        {
            let mut mock = mock.lock().unwrap();
            mock.last_full_scan = Some(second);
        }
        generation.bump();
        assert_eq!(
            views.last_scan(),
            Some(second),
            "the invalidated frame reads the new stamp"
        );
    }

    #[test]
    fn test_last_scan_answers_none_before_any_scan_completes() {
        let (mut views, _mock, _gen) = wire(MockLibraryQueryStore::default());
        assert_eq!(
            views.last_scan(),
            None,
            "a store that has never scanned answers no timestamp"
        );
    }

    // --- Playback-side reads: current track + Up Next window -----------------
    //
    // Serves the window title, the playerbar cover, the Now Playing stage,
    // and the track-details panel off cached store rows. Invalidated by
    // generation bumps AND Playback Queue changes (a TrackChanged advance,
    // Next/Previous/PlayNext/AddToQueue).

    /// A four-track queue playing the first entry.
    fn playback_queue() -> PlaybackQueue {
        let mut queue = PlaybackQueue::default();
        for i in 1..=4 {
            queue.append(TrackId(format!("t{i}.mp3")));
        }
        queue.current_index = Some(0);
        queue
    }

    /// The matching canned library: four tagged tracks keyed by id.
    fn playback_library() -> HashMap<TrackId, Track> {
        (1..=4)
            .map(|i| {
                let track = crate::test_utils::create_test_track_with_metadata(
                    &format!("t{i}.mp3"),
                    &format!("music/t{i}.mp3"),
                    "Artist",
                    &format!("Song {i}"),
                    "Album",
                );
                (track.id.clone(), track)
            })
            .collect()
    }

    #[test]
    fn test_playback_slots_load_current_and_up_next_once_per_inputs() {
        let (mut views, mock, _gen) = wire(MockLibraryQueryStore {
            library: playback_library(),
            ..Default::default()
        });
        let queue = playback_queue();

        for _ in 0..2 {
            views.sync_playback(&queue, 5);
        }

        assert_eq!(
            views.playback_current().map(|t| t.id.0.as_str()),
            Some("t1.mp3")
        );
        let up_next: Vec<&str> = views
            .playback_up_next()
            .iter()
            .map(|t| t.id.0.as_str())
            .collect();
        assert_eq!(
            up_next,
            vec!["t2.mp3", "t3.mp3", "t4.mp3"],
            "Up Next lists the tracks after the current one, in queue order"
        );
        assert_eq!(
            mock.lock().unwrap().get_track_calls().len(),
            4,
            "one load per distinct id (current + window); the fresh frame refetches nothing"
        );
    }

    #[test]
    fn test_playback_slots_refetch_when_the_queue_advances() {
        let (mut views, mock, _gen) = wire(MockLibraryQueryStore {
            library: playback_library(),
            ..Default::default()
        });
        let mut queue = playback_queue();
        views.sync_playback(&queue, 5);
        let calls_after_load = mock.lock().unwrap().get_track_calls().len();

        // A queue change moves the stamp while the generation stays put, so
        // the slots reload: the same forward answer the arbiter gives a
        // listener's Next.
        Continuation::after(&mut queue, Trigger::ManualNext);
        views.sync_playback(&queue, 5);

        assert!(
            mock.lock().unwrap().get_track_calls().len() > calls_after_load,
            "a queue change invalidates the playback slots even at the same generation"
        );
        assert_eq!(
            views.playback_current().map(|t| t.id.0.as_str()),
            Some("t2.mp3")
        );
    }

    #[test]
    fn test_playback_slots_follow_the_queue_shuffle_order() {
        let (mut views, _mock, _gen) = wire(MockLibraryQueryStore {
            library: playback_library(),
            ..Default::default()
        });
        let mut queue = playback_queue();
        queue.shuffle = true;
        // A hand-seeded shuffle order (indices into tracks): t4 then t2 —
        // the window must mirror the QUEUE's order, not the append order.
        queue.shuffled_indices = std::collections::VecDeque::from(vec![3, 1]);

        views.sync_playback(&queue, 5);

        let up_next: Vec<&str> = views
            .playback_up_next()
            .iter()
            .map(|t| t.id.0.as_str())
            .collect();
        assert_eq!(up_next, vec!["t4.mp3", "t2.mp3"]);
    }

    #[test]
    fn test_playback_slots_skip_ids_missing_from_the_store() {
        let mut library = playback_library();
        library.remove(&TrackId("t3.mp3".to_string()));
        let (mut views, _mock, _gen) = wire(MockLibraryQueryStore {
            library,
            ..Default::default()
        });
        let queue = playback_queue();

        views.sync_playback(&queue, 5);

        let up_next: Vec<&str> = views
            .playback_up_next()
            .iter()
            .map(|t| t.id.0.as_str())
            .collect();
        assert_eq!(
            up_next,
            vec!["t2.mp3", "t4.mp3"],
            "entries whose files left the library are skipped, not rendered blank"
        );
    }

    #[test]
    fn test_playback_slots_empty_queue_load_nothing() {
        let (mut views, mock, _gen) = wire(MockLibraryQueryStore {
            library: playback_library(),
            ..Default::default()
        });
        let queue = PlaybackQueue::default();

        views.sync_playback(&queue, 5);

        assert!(views.playback_current().is_none());
        assert!(views.playback_up_next().is_empty());
        assert!(
            mock.lock().unwrap().get_track_calls().is_empty(),
            "nothing to resolve, nothing asked"
        );
    }

    #[test]
    fn test_selected_track_caches_until_selection_or_generation_moves() {
        let (mut views, mock, generation) = wire(MockLibraryQueryStore {
            library: playback_library(),
            ..Default::default()
        });
        let t1 = TrackId("t1.mp3".to_string());

        for _ in 0..2 {
            assert!(views.selected_track(&t1).is_some(), "selection resolves");
        }
        assert_eq!(
            mock.lock().unwrap().get_track_calls().len(),
            1,
            "an unchanged selection at an unchanged generation never requeries"
        );

        // A different selection refetches…
        let other = TrackId("t2.mp3".to_string());
        let _ = views.selected_track(&other);
        assert_eq!(mock.lock().unwrap().get_track_calls().len(), 2);

        // …and so does the same selection after a committed mutation.
        generation.bump();
        let _ = views.selected_track(&other);
        assert_eq!(mock.lock().unwrap().get_track_calls().len(), 3);

        // An absent track caches its negative result too.
        let missing = TrackId("gone.mp3".to_string());
        for _ in 0..2 {
            assert!(views.selected_track(&missing).is_none(), "absence resolves");
        }
        assert_eq!(
            mock.lock().unwrap().get_track_calls().len(),
            4,
            "a dangling selection is asked once"
        );
    }

    // --- Playlist drag-reorder math (Issue 12) ---------------------------------
    //
    // The pure move semantics behind the playlist view's drag-and-drop:
    // removing the dragged entry and reinserting it at the drop index, with
    // everything else shifting to close/open the gaps.

    use riff_backend::app::playlist_manager::reorder_tracks;

    fn ids<const N: usize>(paths: [&str; N]) -> Vec<TrackId> {
        paths.iter().map(|p| TrackId(p.to_string())).collect()
    }

    #[test]
    fn test_reorder_tracks_moves_an_entry_down_between_others() {
        let tracks = ids(["a", "b", "c", "d"]);
        assert_eq!(
            reorder_tracks(&tracks, 0, 2),
            Some(ids(["b", "c", "a", "d"])),
            "dragging A onto C's slot shifts B and C up"
        );
    }

    #[test]
    fn test_reorder_tracks_moves_an_entry_up() {
        let tracks = ids(["a", "b", "c", "d"]);
        assert_eq!(
            reorder_tracks(&tracks, 3, 0),
            Some(ids(["d", "a", "b", "c"])),
            "dragging the last entry to the top shifts the rest down"
        );
    }

    #[test]
    fn test_reorder_tracks_adjacent_swap_and_noop() {
        let tracks = ids(["a", "b", "c"]);
        assert_eq!(
            reorder_tracks(&tracks, 1, 2),
            Some(ids(["a", "c", "b"])),
            "dropping on the next row swaps the pair"
        );
        assert_eq!(
            reorder_tracks(&tracks, 1, 1),
            None,
            "dropping an entry back onto itself is a no-op"
        );
    }

    #[test]
    fn test_reorder_tracks_rejects_out_of_bounds_indices() {
        let tracks = ids(["a", "b"]);
        assert_eq!(reorder_tracks(&tracks, 2, 0), None, "from out of range");
        assert_eq!(reorder_tracks(&tracks, 0, 2), None, "to out of range");
        assert_eq!(reorder_tracks(&[], 0, 0), None, "empty list has no rows");
    }

    // --- Per-projection staleness contracts ----------------------------------
    //
    // Every Session Projection's staleness contract, proven through the
    // `SessionViews` seam (ADR 0002): a fresh view returns the mock's
    // deterministic rows, an unchanged generation serves the same rows
    // without refetching, a committed mutation (a `StoreGeneration` bump)
    // makes the next call refetch, and a failed load surfaces the seam's
    // default while the projection keeps its previous rows readable for the
    // retry. One section per projection; the mock stands in for the store
    // port and the test holds the generation handle the mutation adapter
    // would bump.

    #[test]
    fn staleness_tracks_fresh_serves_then_caches_then_refetches_after_a_bump() {
        let (mut views, mock, generation) = wire(MockLibraryQueryStore {
            flat: flat_library(120),
            ..Default::default()
        });

        // Fresh: the count and the visible window each load once.
        assert_eq!(views.track_count("", TrackSort::default()), 120);
        assert_eq!(
            views.track_row("", TrackSort::default(), 0).unwrap().id.0,
            "0"
        );
        assert_eq!(mock.lock().unwrap().window_calls(), vec![(0, 50)]);
        assert_eq!(mock.lock().unwrap().count_calls(), vec![(0, 0)]);

        // Unchanged generation: both are served from cache.
        assert_eq!(views.track_count("", TrackSort::default()), 120);
        let _ = views.track_row("", TrackSort::default(), 0);
        assert_eq!(
            mock.lock().unwrap().window_calls(),
            vec![(0, 50)],
            "a fresh frame refetches no window"
        );
        assert_eq!(
            mock.lock().unwrap().count_calls(),
            vec![(0, 0)],
            "and re-counts nothing"
        );

        // A committed mutation bumps the generation: the next call refetches
        // the window and recounts, so the view shows committed state.
        {
            let mut mock = mock.lock().unwrap();
            for n in 120..125 {
                mock.flat.push(projection_track(n));
            }
        }
        generation.bump();
        assert_eq!(
            views.track_count("", TrackSort::default()),
            125,
            "the invalidated frame recounts"
        );
        assert_eq!(
            views.track_row("", TrackSort::default(), 0).unwrap().id.0,
            "0",
            "and the window refetches"
        );
        assert_eq!(
            mock.lock().unwrap().window_calls(),
            vec![(0, 50), (0, 50)],
            "the window refetches"
        );
    }

    #[test]
    fn staleness_tracks_failed_load_keeps_the_stale_window_readable_for_the_retry() {
        let (mut views, mock, generation) = wire(MockLibraryQueryStore {
            flat: flat_library(120),
            ..Default::default()
        });
        let _ = views.track_row("", TrackSort::default(), 0);

        // A committed mutation whose window load fails: the refresh errors
        // (the seam warns and moves on) but the stale-but-present window
        // stays readable — the UI keeps rendering last good rows.
        mock.lock()
            .unwrap()
            .failing
            .push(FailingQuery::TracksWindow);
        generation.bump();
        assert_eq!(
            views.track_row("", TrackSort::default(), 0).unwrap().id.0,
            "0",
            "stale rows survive the failed refresh"
        );

        // The retry heals: the next call refetches and the view is fresh.
        mock.lock().unwrap().failing.clear();
        assert_eq!(views.track_count("", TrackSort::default()), 120);
        assert_eq!(
            views.track_row("", TrackSort::default(), 0).unwrap().id.0,
            "0"
        );
        assert_eq!(
            mock.lock().unwrap().window_calls().len(),
            3,
            "load, failed load, retry"
        );
    }

    #[test]
    fn staleness_browsing_fresh_serves_then_caches_then_refetches_after_a_bump() {
        let (mut views, mock, generation) = wire(MockLibraryQueryStore {
            albums: vec![Album {
                title: "One".to_string(),
                artist: "Alpha".to_string(),
                tracks: Vec::new(),
                year: None,
                genre: None,
            }],
            ..Default::default()
        });

        // Fresh: one artist's albums load once; a repeat frame is served from
        // cache.
        assert_eq!(views.artist_albums("Alpha").len(), 1);
        assert_eq!(views.artist_albums("Alpha").len(), 1);
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::ArtistAlbums("Alpha".to_string())),
            1
        );

        // A committed mutation bumps the generation: the list refetches and
        // shows the committed rows.
        mock.lock().unwrap().albums.push(Album {
            title: "Two".to_string(),
            artist: "Alpha".to_string(),
            tracks: Vec::new(),
            year: None,
            genre: None,
        });
        generation.bump();
        assert_eq!(views.artist_albums("Alpha").len(), 2);
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::ArtistAlbums("Alpha".to_string())),
            2
        );
    }

    #[test]
    fn staleness_browsing_failed_load_defaults_then_the_retry_recovers() {
        let (mut views, mock, generation) = wire(MockLibraryQueryStore {
            albums: vec![Album {
                title: "One".to_string(),
                artist: "Alpha".to_string(),
                tracks: Vec::new(),
                year: None,
                genre: None,
            }],
            ..Default::default()
        });
        assert_eq!(views.artist_albums("Alpha").len(), 1);

        // A committed mutation whose albums load fails: the seam answers
        // its default (an empty list) — the projection keeps its rows
        // internally, the UI never sees the error.
        mock.lock()
            .unwrap()
            .failing
            .push(FailingQuery::ArtistAlbums);
        generation.bump();
        assert!(
            views.artist_albums("Alpha").is_empty(),
            "a failed load renders the default, never a Result"
        );

        // The retry heals: the next call refetches the artist's albums.
        mock.lock().unwrap().failing.clear();
        assert_eq!(views.artist_albums("Alpha").len(), 1);
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::ArtistAlbums("Alpha".to_string())),
            3
        );
    }

    #[test]
    fn staleness_folders_fresh_serves_then_caches_then_refetches_after_a_bump() {
        let folder = Path::new("f:\\lib");
        let (mut views, mock, generation) = wire(MockLibraryQueryStore {
            folder_tree_ids: vec![TrackId("f:\\lib\\a\\1.mp3".to_string())],
            ..Default::default()
        });

        // Fresh then cached: the subtree listing loads once per generation.
        assert_eq!(views.folder_subtree_ids(folder).len(), 1);
        assert_eq!(views.folder_subtree_ids(folder).len(), 1);
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::TrackIdsInFolderTree(
                    folder.to_path_buf()
                )),
            1
        );

        // A committed mutation bumps the generation: the listing refetches.
        mock.lock()
            .unwrap()
            .folder_tree_ids
            .push(TrackId("f:\\lib\\b\\2.mp3".to_string()));
        generation.bump();
        assert_eq!(views.folder_subtree_ids(folder).len(), 2);
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::TrackIdsInFolderTree(
                    folder.to_path_buf()
                )),
            2
        );
    }

    #[test]
    fn staleness_folders_failed_load_defaults_then_the_retry_recovers() {
        let folder = Path::new("f:\\lib");
        let (mut views, mock, generation) = wire(MockLibraryQueryStore {
            folder_tree_ids: vec![TrackId("f:\\lib\\a\\1.mp3".to_string())],
            ..Default::default()
        });
        assert_eq!(views.folder_subtree_ids(folder).len(), 1);

        // A committed mutation whose listing fails: the seam's default (an
        // empty list) renders.
        mock.lock()
            .unwrap()
            .failing
            .push(FailingQuery::TrackIdsInFolderTree);
        generation.bump();
        assert!(views.folder_subtree_ids(folder).is_empty());

        // The retry heals.
        mock.lock().unwrap().failing.clear();
        assert_eq!(views.folder_subtree_ids(folder).len(), 1);
    }

    #[test]
    fn staleness_smart_playlists_fresh_serves_then_caches_then_refetches_after_a_bump() {
        let (mut views, mock, generation) = wire(MockLibraryQueryStore {
            smart: vec![crate::test_utils::create_test_track(
                "f:\\sm\\1.mp3",
                "f:\\sm\\1.mp3",
            )],
            ..Default::default()
        });

        // Fresh then cached: one computation per (generation, limit).
        assert_eq!(views.smart_list(SmartPlaylistKind::MostPlayed, 50).len(), 1);
        assert_eq!(views.smart_list(SmartPlaylistKind::MostPlayed, 50).len(), 1);
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::SmartPlaylist(
                    SmartPlaylistKind::MostPlayed,
                    50
                )),
            1
        );

        // A committed mutation bumps the generation: the list recomputes and
        // shows the committed rows.
        mock.lock()
            .unwrap()
            .smart
            .push(crate::test_utils::create_test_track(
                "f:\\sm\\2.mp3",
                "f:\\sm\\2.mp3",
            ));
        generation.bump();
        assert_eq!(views.smart_list(SmartPlaylistKind::MostPlayed, 50).len(), 2);
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::SmartPlaylist(
                    SmartPlaylistKind::MostPlayed,
                    50
                )),
            2
        );
    }

    #[test]
    fn staleness_smart_playlists_failed_load_defaults_then_the_retry_recovers() {
        let (mut views, mock, generation) = wire(MockLibraryQueryStore {
            smart: vec![crate::test_utils::create_test_track(
                "f:\\sm\\1.mp3",
                "f:\\sm\\1.mp3",
            )],
            ..Default::default()
        });
        assert_eq!(views.smart_list(SmartPlaylistKind::MostPlayed, 50).len(), 1);

        // A committed mutation whose computation fails: the seam's default
        // (an empty list) renders.
        mock.lock()
            .unwrap()
            .failing
            .push(FailingQuery::SmartPlaylist);
        generation.bump();
        assert!(
            views
                .smart_list(SmartPlaylistKind::MostPlayed, 50)
                .is_empty()
        );

        // The retry heals.
        mock.lock().unwrap().failing.clear();
        assert_eq!(views.smart_list(SmartPlaylistKind::MostPlayed, 50).len(), 1);
    }

    #[test]
    fn staleness_genres_fresh_serves_then_caches_then_refetches_after_a_bump() {
        let (mut views, mock, generation) = wire(MockLibraryQueryStore {
            genre_counts: vec![GenreCount {
                genre: "Jazz".to_string(),
                tracks: 1,
            }],
            ..Default::default()
        });

        // Fresh then cached: one aggregation per generation.
        assert_eq!(views.genres()[0].genre, "Jazz");
        assert_eq!(views.genres().len(), 1);
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::GenreCounts),
            1
        );

        // A committed mutation bumps the generation: the aggregation refetches.
        mock.lock().unwrap().genre_counts.push(GenreCount {
            genre: "Soul".to_string(),
            tracks: 4,
        });
        generation.bump();
        assert_eq!(views.genres().len(), 2);
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::GenreCounts),
            2
        );
    }

    #[test]
    fn staleness_genres_failed_load_defaults_then_the_retry_recovers() {
        let (mut views, mock, generation) = wire(MockLibraryQueryStore {
            genre_counts: vec![GenreCount {
                genre: "Jazz".to_string(),
                tracks: 1,
            }],
            ..Default::default()
        });
        assert_eq!(views.genres().len(), 1);

        // A committed mutation whose aggregation fails: the seam's default
        // (an empty list) renders.
        mock.lock().unwrap().failing.push(FailingQuery::GenreCounts);
        generation.bump();
        assert!(views.genres().is_empty());

        // The retry heals.
        mock.lock().unwrap().failing.clear();
        assert_eq!(views.genres().len(), 1);
    }

    #[test]
    fn staleness_counts_fresh_serves_then_caches_then_refetches_after_a_bump() {
        let (mut views, mock, generation) = wire(MockLibraryQueryStore {
            library_counts: riff_backend::app::store::LibraryCounts {
                tracks: 42,
                artists: 7,
                albums: 12,
                genres: 5,
            },
            smart_list_counts: vec![(SmartPlaylistKind::Favorites, 3)],
            ..Default::default()
        });

        // Fresh then cached: one totals query per generation.
        assert_eq!(views.sidebar_counts(0).tracks, 42);
        assert_eq!(views.sidebar_counts(0).tracks, 42);
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::LibraryCounts),
            1
        );
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::SmartListCounts),
            1
        );

        // A committed mutation bumps the generation: the totals refetch.
        mock.lock().unwrap().library_counts.tracks = 50;
        generation.bump();
        assert_eq!(views.sidebar_counts(0).tracks, 50);
        assert_eq!(
            mock.lock()
                .unwrap()
                .count_of(&LibraryQueryCall::LibraryCounts),
            2
        );
    }

    #[test]
    fn staleness_counts_failed_load_defaults_then_the_retry_recovers() {
        let (mut views, mock, generation) = wire(MockLibraryQueryStore {
            library_counts: riff_backend::app::store::LibraryCounts {
                tracks: 42,
                ..Default::default()
            },
            smart_list_counts: vec![(SmartPlaylistKind::Favorites, 3)],
            ..Default::default()
        });
        assert_eq!(views.sidebar_counts(0).tracks, 42);

        // A committed mutation whose totals query fails: the affected count
        // answers its default (0) while the rest of the sidebar still renders.
        mock.lock()
            .unwrap()
            .failing
            .push(FailingQuery::LibraryCounts);
        generation.bump();
        let counts = views.sidebar_counts(0);
        assert_eq!(counts.tracks, 0, "the failed totals query defaults to zero");
        assert_eq!(
            counts.smart_lists.len(),
            1,
            "the sibling count still renders"
        );

        // The retry heals.
        mock.lock().unwrap().failing.clear();
        assert_eq!(views.sidebar_counts(0).tracks, 42);
    }

    #[test]
    fn staleness_playlists_fresh_serves_then_caches_then_refetches_after_a_bump() {
        let state = MockPlaylistStore::with_playlists(vec![(
            PlaylistId("mix".to_string()),
            "Mix".to_string(),
            Vec::new(),
        )]);
        let playlist_queries = Box::new(state.clone());
        // The bump handle is the counter read through the widened port from
        // the double being wired — the very counter the projections observe.
        let playlist_generation = state.playlist_generation();
        let mut views = SessionViews::new(
            Box::new(Arc::new(Mutex::new(MockLibraryQueryStore::default()))),
            playlist_queries,
            Box::new(riff_persistence::test_support::StubFingerprintQueryStore::empty()),
            Box::new(riff_persistence::test_support::StubFidelityStore::empty()),
        );

        // Fresh then cached: one listing per playlist generation.
        assert_eq!(views.playlists()[0].name, "Mix");
        assert_eq!(views.playlists()[0].name, "Mix");
        assert_eq!(state.load_calls(), 1);

        // A committed playlist mutation bumps the playlist generation: the
        // listing refetches and shows the committed rows.
        state.playlists.lock().unwrap().push(Playlist::new(
            PlaylistId("gym".to_string()),
            "Gym".to_string(),
        ));
        playlist_generation.bump();
        assert_eq!(views.playlists().len(), 2);
        assert_eq!(state.load_calls(), 2);
    }

    #[test]
    fn staleness_playlists_failed_load_keeps_the_stale_list_readable_for_the_retry() {
        let state = MockPlaylistStore::with_playlists(vec![(
            PlaylistId("mix".to_string()),
            "Mix".to_string(),
            Vec::new(),
        )]);
        let playlist_queries = Box::new(state.clone());
        // The bump handle is the counter read through the widened port from
        // the double being wired — the very counter the projections observe.
        let playlist_generation = state.playlist_generation();
        let mut views = SessionViews::new(
            Box::new(Arc::new(Mutex::new(MockLibraryQueryStore::default()))),
            playlist_queries,
            Box::new(riff_persistence::test_support::StubFingerprintQueryStore::empty()),
            Box::new(riff_persistence::test_support::StubFidelityStore::empty()),
        );
        assert_eq!(views.playlists().len(), 1);

        // A committed playlist mutation whose listing fails: the seam keeps
        // the last good list — stale-but-present beats blanking the sidebar.
        *state.fail_loads.lock().unwrap() = true;
        playlist_generation.bump();
        let playlists = views.playlists();
        assert_eq!(playlists.len(), 1, "the stale-but-present list renders");
        assert_eq!(playlists[0].name, "Mix");

        // The retry heals: the next call refetches the committed rows.
        *state.fail_loads.lock().unwrap() = false;
        state.playlists.lock().unwrap().push(Playlist::new(
            PlaylistId("gym".to_string()),
            "Gym".to_string(),
        ));
        let playlists = views.playlists();
        assert_eq!(playlists.len(), 2);
        assert_eq!(state.load_calls(), 3);
    }
}

// --- Library Scan Service tests ----------------------------------------------
//
// The extracted scan flow (`src/app/scan_service.rs`) is exercised end to end
// through its public seam (ADR 0006): real tempdir fixtures with dummy
// audio-extension files, the canned metadata reader below, and a REAL SQLite
// Application Store in a scratch dir wired through the same infra adapters the
// composition root uses. A helper thread runs `ScanWorker::run()`; every wait
// spins on the public interface only, bounded by TIMEOUT so a wedged worker
// fails an assertion instead of hanging CI.
mod scan_service_tests {
    use super::*;
    use riff_backend::app::scan_service::{ScanOutcome, ScanService, ScanTrigger, Scans};
    use riff_backend::app::store::{LibraryMutationStore, LibraryQueryStore};
    use riff_backend::domain::CoverSource;
    use riff_infra::store::SqliteStore;
    use riff_library::app::errors::LibraryError;
    use riff_library::app::traits::{AudioFormatInfo, MetadataReader};
    use riff_persistence::test_support::{StubLibraryMutationStore, StubLibraryQueryStore};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant, SystemTime};

    /// How long any single wait on the worker may take before the test
    /// declares it wedged.
    const TIMEOUT: Duration = Duration::from_secs(10);

    // --- Fixtures --------------------------------------------------------------

    /// Canned [`MetadataReader`] for scan fixtures: derives title/artist/
    /// album from each file's path (bytes on disk are irrelevant). When
    /// `gate` is `Some`, `read_all` calls beyond `permit_first` BLOCK until
    /// the flag flips — lets the cancel test freeze the worker mid-scan
    /// deterministically, after the first batch's Progress is observable.
    struct FixtureReader {
        permit_first: usize,
        served: AtomicUsize,
        gate: Option<std::sync::Arc<AtomicBool>>,
    }

    impl FixtureReader {
        /// A reader that serves every call immediately.
        fn open() -> Self {
            Self {
                permit_first: usize::MAX,
                served: AtomicUsize::new(0),
                gate: None,
            }
        }

        /// A reader whose first `permit_first` reads pass and every later
        /// read blocks until the returned flag is set.
        fn gated_after(permit_first: usize) -> (Self, std::sync::Arc<AtomicBool>) {
            let gate = std::sync::Arc::new(AtomicBool::new(false));
            (
                Self {
                    permit_first,
                    served: AtomicUsize::new(0),
                    gate: Some(std::sync::Arc::clone(&gate)),
                },
                gate,
            )
        }

        fn canned_read(
            &self,
            path: &Path,
        ) -> (TrackMetadata, Duration, CoverSource, AudioFormatInfo) {
            let n = self.served.fetch_add(1, Ordering::SeqCst);
            if n >= self.permit_first {
                let gate = self.gate.as_ref().expect("gated reader has a gate");
                while !gate.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            let title = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Unknown")
                .to_string();
            (
                TrackMetadata {
                    title: Some(title),
                    artist: Some("Scan Artist".to_string()),
                    album: Some("Scan Album".to_string()),
                    ..Default::default()
                },
                Duration::from_secs(90),
                CoverSource::None,
                AudioFormatInfo {
                    sample_rate: 44_100,
                    channels: 2,
                },
            )
        }
    }

    impl MetadataReader for FixtureReader {
        fn read_cover_source(&self, _path: &Path) -> Result<CoverSource, LibraryError> {
            Ok(CoverSource::None)
        }

        fn read_all(
            &self,
            path: &Path,
        ) -> Result<(TrackMetadata, Duration, CoverSource, AudioFormatInfo), LibraryError> {
            Ok(self.canned_read(path))
        }
    }

    /// One scratch Application Store (real `SQLite` in a tempdir) plus the two
    /// Library ports wired over its shared connection, mirroring the
    /// composition root's wiring.
    struct ScratchStore {
        /// Keeps the database file alive for the whole test.
        _dir: tempfile::TempDir,
        mutations: SqliteStore,
        queries: SqliteStore,
    }

    impl ScratchStore {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let db_path = dir.path().join("riff.sqlite3");
            let (changes_tx, _changes_rx) =
                crossbeam_channel::unbounded::<riff_backend::app::store::StoreChanged>();
            let store = SqliteStore::open_and_migrate(&db_path, changes_tx)
                .expect("fresh store must open and migrate");
            let mutations = store.clone();
            let queries = store;
            Self {
                _dir: dir,
                mutations,
                queries,
            }
        }

        /// Rows currently committed in the Library collection, read through
        /// the query port.
        fn track_count(&self) -> usize {
            self.queries
                .tracks_page(
                    riff_persistence::store::TrackListOrder::default(),
                    0,
                    usize::MAX,
                )
                .expect("page reads")
                .total()
        }
    }

    /// Create `n` dummy audio-extension files under a fresh tempdir and
    /// return the directory plus the root to scan.
    fn seed_audio_dir(name: &str, n: usize) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join(name);
        std::fs::create_dir_all(&root).unwrap();
        for i in 0..n {
            std::fs::write(root.join(format!("song_{i:03}.mp3")), b"not really audio").unwrap();
        }
        (dir, root)
    }

    /// Wire a real service/worker pair over the given ports and run the
    /// blocking coordinator on its own thread, exactly like the composition
    /// root (ADR 0006). The walk closure binds a real [`AudioFileScanner`]
    /// and receives each root's child cancel token.
    fn spawn_service(reader: impl MetadataReader + 'static, scratch: &ScratchStore) -> ScanService {
        let scanner = AudioFileScanner::new();
        let (service, worker) = ScanService::new(
            Box::new(reader),
            Box::new(scratch.queries.clone()),
            Box::new(scratch.mutations.clone()),
            Arc::new(riff_library::test_support::AlwaysAvailable),
            riff_load_balancer::app::cancel_token::CancelToken::new(),
            riff_load_balancer::app::work_budget::WorkBudget::default(),
            inert_stop_flag(),
            move |path, cancel, budget| scanner.scan(path, &ScanOptions::default(), cancel, budget),
        );
        std::thread::spawn(move || worker.run());
        service
    }

    /// Poll until `pred` holds over the accumulated outcome stream, or panic
    /// with everything that did arrive. Spins on the public interface only.
    fn poll_until(service: &dyn Scans, pred: impl Fn(&[ScanOutcome]) -> bool) -> Vec<ScanOutcome> {
        let start = Instant::now();
        let mut outcomes = Vec::new();
        while start.elapsed() < TIMEOUT {
            outcomes.extend(service.poll());
            if pred(&outcomes) {
                return outcomes;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("condition not met within {TIMEOUT:?}; outcomes so far: {outcomes:?}");
    }

    /// Poll until the `Complete` outcome for `root` arrives.
    fn poll_until_complete(service: &dyn Scans, root: &Path) -> Vec<ScanOutcome> {
        poll_until(service, |outcomes| {
            outcomes
                .iter()
                .any(|o| matches!(o, ScanOutcome::Complete { path, .. } if path.as_path() == root))
        })
    }

    // --- Tests -------------------------------------------------------------------

    #[test]
    fn test_cancel_mid_scan_keeps_committed_batches_and_never_completes() {
        let scratch = ScratchStore::new();
        let (_dir, root) = seed_audio_dir("cancel-me", 25);
        // Reads 1..=10 pass (batch one); read #11 blocks until the gate
        // opens, freezing the worker inside the SECOND batch.
        let (reader, gate) = FixtureReader::gated_after(10);
        let scans = spawn_service(reader, &scratch);

        scans.request(root.clone());

        // Wait until the FIRST batch's Progress is observable: by then batch
        // one is durably committed (the commit precedes the Progress send).
        let first = poll_until(&scans, |outcomes| {
            outcomes.iter().any(|o| {
                matches!(
                    o,
                    ScanOutcome::Progress {
                        files_found: 10,
                        ..
                    }
                )
            })
        });
        assert_eq!(
            first,
            vec![ScanOutcome::Progress {
                path: root.clone(),
                files_found: 10
            }],
            "exactly the first batch's progress before cancel"
        );

        // Cancel while the second batch is blocked mid-read, then release it.
        scans.cancel();
        gate.store(true, Ordering::SeqCst);

        // Quiesce: the worker finishes the in-flight batch, sees the flag
        // BETWEEN batches, and stops without publishing anything further.
        let start = Instant::now();
        while scans.is_scanning(&root) && start.elapsed() < TIMEOUT {
            std::thread::sleep(Duration::from_millis(2));
        }
        let rest = scans.poll();

        assert!(
            !rest
                .iter()
                .any(|o| matches!(o, ScanOutcome::Complete { .. })),
            "a cancelled scan must never publish Complete: {rest:?}"
        );
        assert!(
            !rest.iter().any(|o| matches!(o, ScanOutcome::Failed { .. })),
            "cancellation is not failure: {rest:?}"
        );
        assert!(!scans.is_scanning(&root), "the cancelled scan ended");

        // Committed batches survive the cancel: batch one always, batch two
        // too unless the cancel landed between the batches (either way the
        // third batch never ran).
        let committed = scratch.track_count();
        assert!(
            (10..25).contains(&committed),
            "committed batches survive cancel, got {committed}"
        );
    }

    #[test]
    fn test_freshness_check_failure_fails_open_and_still_commits() {
        let scratch = ScratchStore::new();
        let (_dir, root) = seed_audio_dir("fail-open", 3);

        let scanner = AudioFileScanner::new();
        let (scans, worker) = ScanService::new(
            Box::new(FixtureReader::open()),
            Box::new(StubLibraryQueryStore::empty().with_failing_get_track("freshness probe boom")),
            Box::new(scratch.mutations.clone()),
            Arc::new(riff_library::test_support::AlwaysAvailable),
            riff_load_balancer::app::cancel_token::CancelToken::new(),
            riff_load_balancer::app::work_budget::WorkBudget::default(),
            inert_stop_flag(),
            move |path, cancel, budget| scanner.scan(path, &ScanOptions::default(), cancel, budget),
        );
        std::thread::spawn(move || worker.run());

        scans.request(root.clone());
        let outcomes = poll_until_complete(&scans, &root);

        assert_eq!(
            scratch.track_count(),
            3,
            "the scan committed even though EVERY freshness query failed"
        );
        assert!(
            outcomes
                .iter()
                .all(|o| !matches!(o, ScanOutcome::Failed { .. })),
            "a fail-open scan is not a failure: {outcomes:?}"
        );
    }

    #[test]
    fn test_rescan_through_the_service_is_idempotent_and_keeps_play_history() {
        let mut scratch = ScratchStore::new();
        let (_dir, root) = seed_audio_dir("rescan", 3);
        let scans = spawn_service(FixtureReader::open(), &scratch);

        scans.request(root.clone());
        poll_until_complete(&scans, &root);
        assert_eq!(scratch.track_count(), 3, "first scan indexed every file");

        // Play one track, then rescan the SAME directory through the service.
        let played_id = TrackId::from_path(&root.join("song_000.mp3"));
        scratch
            .mutations
            .record_track_played(&played_id, SystemTime::now())
            .expect("play records");

        scans.request(root.clone());
        poll_until_complete(&scans, &root);

        // No duplicate rows, and the play history survived the upserts.
        assert_eq!(scratch.track_count(), 3, "rescan must not duplicate rows");
        let played = scratch
            .queries
            .get_track(&played_id)
            .expect("read works")
            .expect("track still indexed");
        assert_eq!(played.play_count, 1, "rescan preserves play history");
        assert!(
            played.last_played.is_some(),
            "last_played survives the rescan"
        );
    }

    #[test]
    fn test_outcome_stream_reports_progress_cadence_then_complete_total() {
        let scratch = ScratchStore::new();
        // 23 files over the ~10-track batch size: chunks of 10 / 10 / 3.
        let (_dir, root) = seed_audio_dir("cadence", 23);
        let scans = spawn_service(FixtureReader::open(), &scratch);

        scans.request(root.clone());
        let outcomes = poll_until_complete(&scans, &root);

        let progress: Vec<usize> = outcomes
            .iter()
            .filter_map(|o| match o {
                ScanOutcome::Progress { files_found, .. } => Some(*files_found),
                _ => None,
            })
            .collect();
        assert_eq!(
            progress,
            vec![10, 20, 23],
            "one cumulative Progress per committed batch"
        );
        assert_eq!(
            outcomes.len(),
            4,
            "three Progress outcomes then one Complete"
        );
        assert_eq!(
            outcomes.last(),
            Some(&ScanOutcome::Complete {
                path: root.clone(),
                total_files: 23,
                trigger: ScanTrigger::Automatic,
            }),
            "Complete carries the exact discovered total"
        );
    }

    #[test]
    fn test_commit_failure_surfaces_as_failed_outcome() {
        let (_dir, root) = seed_audio_dir("broken-commit", 12);

        let scanner = AudioFileScanner::new();
        let (scans, worker) = ScanService::new(
            Box::new(FixtureReader::open()),
            Box::new(StubLibraryQueryStore::empty().with_failing_get_track("freshness probe boom")),
            Box::new(
                StubLibraryMutationStore::default()
                    .with_failing_scan_batches("scan batch commit boom"),
            ),
            Arc::new(riff_library::test_support::AlwaysAvailable),
            riff_load_balancer::app::cancel_token::CancelToken::new(),
            riff_load_balancer::app::work_budget::WorkBudget::default(),
            inert_stop_flag(),
            move |path, cancel, budget| scanner.scan(path, &ScanOptions::default(), cancel, budget),
        );
        std::thread::spawn(move || worker.run());

        scans.request(root.clone());
        let outcomes = poll_until(&scans, |outcomes| {
            outcomes
                .iter()
                .any(|o| matches!(o, ScanOutcome::Failed { .. }))
        });

        match outcomes.first() {
            Some(ScanOutcome::Failed { path, reason, .. }) => {
                assert_eq!(path, &root, "the failure names the scanned root");
                assert!(
                    reason.contains("scan batch commit boom"),
                    "the reason carries the store error: {reason}"
                );
            }
            other => panic!("expected Failed first, got {other:?}"),
        }
        assert!(
            !outcomes
                .iter()
                .any(|o| matches!(o, ScanOutcome::Complete { .. })),
            "a scan whose commit failed must not report Complete: {outcomes:?}"
        );
    }

    #[test]
    fn test_completed_scan_records_the_last_scan_timestamp() {
        let scratch = ScratchStore::new();
        assert!(
            scratch.queries.last_full_scan().unwrap().is_none(),
            "a fresh store has no last-scan timestamp"
        );

        let (_dir, root) = seed_audio_dir("stamped", 3);
        let scans = spawn_service(FixtureReader::open(), &scratch);
        scans.request(root.clone());
        poll_until_complete(&scans, &root);

        let summary = scratch
            .queries
            .last_full_scan()
            .expect("the last-scan read must not fail")
            .expect("a completed scan records the last-scan timestamp");
        assert!(
            summary.at.elapsed().unwrap() < Duration::from_secs(10),
            "the recorded stamp is the scan that just finished: {summary:?}"
        );
        assert_eq!(
            summary.files, 3,
            "the summary counts the files the scan discovered"
        );
    }

    /// A reader whose metadata reads fail for files whose stem starts with
    /// `fail_prefix` — the unreadable-file injection for the error-count
    /// tests.
    struct PartiallyFailingReader {
        fail_prefix: &'static str,
    }

    impl MetadataReader for PartiallyFailingReader {
        fn read_cover_source(&self, _path: &Path) -> Result<CoverSource, LibraryError> {
            Ok(CoverSource::None)
        }

        fn read_all(
            &self,
            path: &Path,
        ) -> Result<(TrackMetadata, Duration, CoverSource, AudioFormatInfo), LibraryError> {
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            if stem.starts_with(self.fail_prefix) {
                return Err(LibraryError::MetadataRead(format!("unreadable: {stem}")));
            }
            let metadata = TrackMetadata {
                title: Some(stem.to_string()),
                ..TrackMetadata::default()
            };
            Ok((
                metadata,
                Duration::from_secs(180),
                CoverSource::None,
                AudioFormatInfo {
                    sample_rate: 44100,
                    channels: 2,
                },
            ))
        }
    }

    #[test]
    fn test_completed_scan_counts_unreadable_files_as_errors() {
        let scratch = ScratchStore::new();

        // Four discoverable files, two of whose metadata reads fail.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("errors");
        std::fs::create_dir_all(&root).unwrap();
        for name in ["good_1.mp3", "good_2.mp3", "bad_1.mp3", "bad_2.mp3"] {
            std::fs::write(root.join(name), b"content irrelevant").unwrap();
        }

        let scans = spawn_service(
            PartiallyFailingReader {
                fail_prefix: "bad_",
            },
            &scratch,
        );
        scans.request(root.clone());
        poll_until_complete(&scans, &root);

        let summary = scratch
            .queries
            .last_full_scan()
            .expect("the last-scan read must not fail")
            .expect("a completed scan records its summary");
        assert_eq!(
            summary.files, 4,
            "the file count is what the walk discovered, failures included"
        );
        assert_eq!(
            summary.errors, 2,
            "the files that could not be indexed are the error count"
        );
        assert_eq!(
            scratch.track_count(),
            2,
            "only the readable files are committed"
        );
    }

    #[test]
    fn test_cancelled_scan_never_records_the_last_scan_timestamp() {
        let scratch = ScratchStore::new();
        let (_dir, root) = seed_audio_dir("cancel-stamp", 25);
        // Freeze the worker inside the SECOND batch (see the cancel test
        // above), then cancel before any Complete can publish.
        let (reader, gate) = FixtureReader::gated_after(10);
        let scans = spawn_service(reader, &scratch);

        scans.request(root.clone());
        poll_until(&scans, |outcomes| {
            outcomes.iter().any(|o| {
                matches!(
                    o,
                    ScanOutcome::Progress {
                        files_found: 10,
                        ..
                    }
                )
            })
        });
        scans.cancel();
        gate.store(true, Ordering::SeqCst);

        // Quiesce.
        let start = Instant::now();
        while scans.is_scanning(&root) && start.elapsed() < TIMEOUT {
            std::thread::sleep(Duration::from_millis(2));
        }

        assert_eq!(
            scratch.queries.last_full_scan().unwrap(),
            None,
            "a cancelled scan never counts as the last full scan"
        );
    }

    /// Album gain the fixture's files report, standing in for the
    /// `REPLAYGAIN_ALBUM_GAIN` tag a file carries.
    const FILE_ALBUM_GAIN: f32 = -7.12;

    /// [`MetadataReader`] that answers every read with an album gain (which a
    /// re-read must not import) and a caller-chosen album title, so a re-read
    /// of an already-known Track is visible in the stored row through the
    /// descriptive field.
    struct AlbumGainReader {
        album: &'static str,
    }

    impl MetadataReader for AlbumGainReader {
        fn read_all(
            &self,
            path: &Path,
        ) -> Result<(TrackMetadata, Duration, CoverSource, AudioFormatInfo), LibraryError> {
            let title = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Unknown")
                .to_string();
            Ok((
                TrackMetadata {
                    title: Some(title),
                    artist: Some("Scan Artist".to_string()),
                    album: Some(self.album.to_string()),
                    replaygain_album_gain: Some(FILE_ALBUM_GAIN),
                    ..Default::default()
                },
                Duration::from_secs(90),
                CoverSource::None,
                AudioFormatInfo {
                    sample_rate: 44_100,
                    channels: 2,
                },
            ))
        }

        fn read_cover_source(&self, _path: &Path) -> Result<CoverSource, LibraryError> {
            Ok(CoverSource::None)
        }
    }

    #[test]
    fn test_a_lagging_metadata_version_re_reads_known_tracks_exactly_once() {
        use riff_persistence::track::METADATA_VERSION;

        let mut scratch = ScratchStore::new();
        let (_dir, root) = seed_audio_dir("backfill", 2);
        let stored = |scratch: &ScratchStore, name: &str| -> TrackMetadata {
            let id = TrackId::from_path(&root.join(name));
            scratch
                .queries
                .get_track(&id)
                .expect("the row resolves")
                .expect("the row exists")
                .metadata
        };
        let stored_gain = |scratch: &ScratchStore, name: &str| -> Option<f32> {
            stored(scratch, name).replaygain_album_gain
        };
        let wipe_gain = |scratch: &mut ScratchStore| {
            scratch
                .mutations
                .with_connection(|conn| {
                    conn.execute("UPDATE tracks SET replaygain_album_gain = NULL", [])
                })
                .expect("wiping the column must work")
        };

        // First scan: nothing is known yet, and completing it stamps the
        // store current.
        let service = spawn_service(FixtureReader::open(), &scratch);
        service.request(root.clone());
        poll_until_complete(&service, &root);
        assert_eq!(
            scratch.queries.metadata_version().unwrap(),
            METADATA_VERSION,
            "a completed scan stamps the version forward"
        );

        // The store falls behind the binary — what a library indexed before
        // the column existed really is.
        scratch
            .mutations
            .stamp_metadata_version(0)
            .expect("falling behind is a plain write");
        wipe_gain(&mut scratch);

        // Lagging: the known paths are re-read, so the descriptive field
        // lands — but the file's album gain never does (a re-read imports no
        // `ReplayGain`).
        let service = spawn_service(
            AlbumGainReader {
                album: "Retagged Album",
            },
            &scratch,
        );
        service.request(root.clone());
        poll_until_complete(&service, &root);
        assert_eq!(
            stored(&scratch, "song_000.mp3").album.as_deref(),
            Some("Retagged Album"),
            "a lagging store re-reads a path it already knows"
        );
        assert_eq!(
            stored_gain(&scratch, "song_000.mp3"),
            None,
            "a re-read never imports the file's album gain"
        );
        assert_eq!(
            scratch.queries.metadata_version().unwrap(),
            METADATA_VERSION,
            "the completed backfill scan stamps itself away"
        );

        // Current: the same files are skipped again, so the cost is paid once.
        wipe_gain(&mut scratch);
        let service = spawn_service(
            AlbumGainReader {
                album: "Second Retag",
            },
            &scratch,
        );
        service.request(root.clone());
        poll_until_complete(&service, &root);
        assert_eq!(
            stored_gain(&scratch, "song_000.mp3"),
            None,
            "a current store goes back to skipping known paths — the re-read is not permanent"
        );
        assert_eq!(
            stored_gain(&scratch, "song_001.mp3"),
            None,
            "every track of the lagging scan is skipped once the version is current"
        );
        assert_eq!(
            stored(&scratch, "song_000.mp3").album.as_deref(),
            Some("Retagged Album"),
            "a current store never re-reads the descriptive field again"
        );
    }

    #[test]
    fn test_a_cancelled_scan_leaves_the_metadata_version_lagging() {
        // The stamp is the promise that the work is finished. A scan that
        // stops early must not make it, or the next scan would skip the
        // tracks the interrupted one never reached.
        let scratch = ScratchStore::new();
        // Three batches, so the worker can be frozen inside the second and
        // still have a batch boundary left to see the cancellation at.
        let (_dir, root) = seed_audio_dir("cancelled_backfill", 25);
        let (reader, gate) = FixtureReader::gated_after(10);
        let service = spawn_service(reader, &scratch);
        service.request(root.clone());
        poll_until(&service, |outcomes| {
            outcomes.iter().any(|o| {
                matches!(
                    o,
                    ScanOutcome::Progress {
                        files_found: 10,
                        ..
                    }
                )
            })
        });
        service.cancel();
        gate.store(true, Ordering::SeqCst);
        let start = Instant::now();
        while service.is_scanning(&root) && start.elapsed() < TIMEOUT {
            std::thread::sleep(Duration::from_millis(2));
        }

        assert_ne!(
            scratch.queries.metadata_version().unwrap(),
            riff_persistence::track::METADATA_VERSION,
            "a cancelled scan must leave the store behind so the next scan finishes the job"
        );
    }
}

// --- Audio Engine loop tests -------------------------------------------------
//
// The extracted engine (`src/app/audio_engine.rs`) is exercised through its
// ports only: a scripted [`MockAudioDecoder`] factory, the recording
// [`MockAudioOutput`], and a two-method [`PlaybackLibrary`] fake standing in
// for the Application Store. A helper thread runs `AudioEngine::new(..).run()`
// over unbounded crossbeam channels; every receive uses a timeout so a wedged
// engine fails an assertion instead of hanging CI.
//
// The shared-handle adapters below exist because the engine takes ownership
// of its ports: they delegate every call to the real mocks behind a mutex so
// the mocks' recording counters remain inspectable after (and while) the
// engine runs — the counters are what prove the substitutes were driven.
mod audio_engine_tests {
    use super::*;
    use crossbeam_channel::{Receiver, unbounded};
    use riff_backend::app::audio_engine::AudioEngine;
    use riff_backend::app::errors::StoreError;
    use riff_playback::infra::ports::{AudioFormatInfo, DecoderFactory, PlaybackLibrary};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    // The shared mocks under test (crate-root mocks module), which implement
    // the same audio ports the engine consumes in production.
    use crate::mocks::{MockAudioDecoder, MockAudioOutput};

    // The one arbiter the harness stands in for when a track ends.
    use crate::domain::{Continuation, Trigger};

    /// How long any single wait on the engine may take before the test
    /// declares it wedged.
    const TIMEOUT: Duration = Duration::from_secs(30);

    /// The one format every scripted decoder in these tests reports.
    const RATE: u32 = 48_000;
    const CHANNELS: u16 = 2;

    /// What the scripted sources report: the stream format plus the duration
    /// the decoder's `duration()` answers with.
    #[derive(Clone)]
    struct ScriptedSource {
        format: AudioFormatInfo,
        duration: Option<Duration>,
    }

    fn source_with_duration(duration: Option<Duration>) -> ScriptedSource {
        ScriptedSource {
            format: AudioFormatInfo {
                sample_rate: RATE,
                channels: CHANNELS,
            },
            duration,
        }
    }

    /// One decode batch: `frames` stereo frames of interleaved silence.
    fn batch(frames: usize) -> Vec<f32> {
        vec![0.0; frames * usize::from(CHANNELS)]
    }

    /// Every decoder the factory mints, in mint order (primary first,
    /// gapless pre-decode second). Each entry is a handle to a minted
    /// decoder's recording state, so the counters stay readable after the
    /// engine has taken ownership.
    type DecoderLog = Arc<Mutex<Vec<MockAudioDecoder>>>;

    /// Scripted [`DecoderFactory`]: mints fresh [`MockAudioDecoder`]s that
    /// report `source`, registering each in `log`. The first mint (the
    /// primary slot) replays `primary`; every later mint (the gapless
    /// pre-decode slot) replays `successor` — mirroring reality, where the
    /// successor is a different track.
    fn scripted_factory(
        primary: Vec<Vec<f32>>,
        successor: Vec<Vec<f32>>,
        source: ScriptedSource,
        log: DecoderLog,
    ) -> DecoderFactory {
        let call_index = AtomicUsize::new(0);
        Box::new(move || {
            let script = if call_index.fetch_add(1, Ordering::Relaxed) == 0 {
                primary.clone()
            } else {
                successor.clone()
            };
            let decoder = MockAudioDecoder::new(source.format.clone())
                .with_duration(source.duration)
                .with_batches(script);
            log.lock().unwrap().push(decoder.clone());
            Box::new(decoder) as Box<_>
        })
    }

    /// The Library as the Audio Engine reads it: the narrowed
    /// [`PlaybackLibrary`] port over a canned Track list, and nothing else — no
    /// listing window, no count, no artist/album/genre/folder read, because the
    /// engine asks for none. Two methods stand in for a two-method port, which
    /// is the whole point of the narrowing: satisfied through a blanket
    /// `impl<T: LibraryQueryStore> PlaybackLibrary for T`, this fake would have
    /// to implement all 35 store queries to drive the engine at all (ADR 0012).
    ///
    /// The ids come back in the order the fixture wrote them. The Application
    /// Store's own canonical path-ascending order is deliberately *not*
    /// re-derived here: it is the store's contract (ADR 0003) and it is pinned
    /// against real `SQLite` by
    /// `riff-infra/tests/store_tests.rs::test_all_track_ids_are_canonically_path_ordered`.
    /// What these tests are about is what the engine does with the list it is
    /// handed, not where that order came from.
    struct FakeLibrary {
        tracks: Vec<Track>,
    }

    impl FakeLibrary {
        /// The Library as given, in the order it was given.
        fn holding<'a>(tracks: impl IntoIterator<Item = &'a Track>) -> Self {
            Self {
                tracks: tracks.into_iter().cloned().collect(),
            }
        }
    }

    impl PlaybackLibrary for FakeLibrary {
        fn get_track(&self, id: &TrackId) -> Result<Option<Track>, StoreError> {
            Ok(self.tracks.iter().find(|t| &t.id == id).cloned())
        }

        fn library_track_ids(&self) -> Result<Vec<TrackId>, StoreError> {
            Ok(self.tracks.iter().map(|t| t.id.clone()).collect())
        }
    }

    // --- Harness --------------------------------------------------------------

    /// A running engine plus every handle the tests need to observe it.
    struct Harness {
        cmd_tx: crossbeam_channel::Sender<PlaybackCommand>,
        updates: Receiver<PlaybackUpdate>,
        state: Arc<Mutex<PlaybackSession>>,
        output: MockAudioOutput,
        decoders: DecoderLog,
    }

    /// Spawn the engine exactly like `main.rs` does (blocking `run()` on its
    /// own thread, ports boxed inside the closure) over mock ports.
    fn spawn_engine(
        state: Arc<Mutex<PlaybackSession>>,
        library: FakeLibrary,
        primary_script: Vec<Vec<f32>>,
        successor_script: Vec<Vec<f32>>,
        source: ScriptedSource,
    ) -> Harness {
        let (cmd_tx, cmd_rx) = unbounded::<PlaybackCommand>();
        let (update_tx, update_rx) = unbounded::<PlaybackUpdate>();

        let output = MockAudioOutput::new();
        let decoders: DecoderLog = Arc::new(Mutex::new(Vec::new()));

        let out_handle = output.clone();
        let dec_handle = Arc::clone(&decoders);
        let thread_state = Arc::clone(&state);
        let thread_cmd_tx = cmd_tx.clone();
        std::thread::spawn(move || {
            let factory = scripted_factory(primary_script, successor_script, source, dec_handle);
            let engine = AudioEngine::new(
                cmd_rx,
                thread_cmd_tx,
                update_tx,
                Box::new(library),
                factory,
                Box::new(out_handle),
                thread_state,
                inert_stop_flag(),
            );
            engine.run();
        });
        Harness {
            cmd_tx,
            updates: update_rx,
            state,
            output,
            decoders,
        }
    }

    /// End the test's involvement with the engine. `run()` is a daemon loop
    /// by design — the engine holds its own `cmd_tx` re-dispatch handle, so
    /// its `recv()` never disconnects (in production the process lifetime
    /// bounds the thread) — hence the thread is intentionally left parked
    /// rather than joined.
    fn release(_h: Harness) {}

    /// Receive one update, mirroring main.rs's update processor along the
    /// way: on `TrackEnded` it asks the same **Continuation** arbiter the
    /// Playback Coordinator asks and re-dispatches `Play(new current)` — the
    /// exact duplicate the gapless dedup guard must swallow — or marks
    /// playback stopped when nothing follows.
    fn next_update(h: &Harness) -> PlaybackUpdate {
        let update = h.updates.recv_timeout(TIMEOUT).expect("update in time");
        if matches!(update, PlaybackUpdate::TrackEnded) {
            let next = {
                let mut s = h.state.lock_or_recover();
                Continuation::after(&mut s.queue, Trigger::TrackEnded)
            };
            match next {
                Continuation::Play(track_id) => {
                    let _ = h.cmd_tx.send(PlaybackCommand::Play(track_id));
                }
                Continuation::Stop => {
                    h.state.lock_or_recover().playback_state = PlaybackState::Stopped;
                }
            }
        }
        update
    }

    /// Collect updates until one satisfies `want` (inclusive).
    fn collect_until(h: &Harness, want: impl Fn(&PlaybackUpdate) -> bool) -> Vec<PlaybackUpdate> {
        let mut collected = Vec::new();
        loop {
            let update = next_update(h);
            let done = want(&update);
            collected.push(update);
            if done {
                return collected;
            }
        }
    }

    fn count(updates: &[PlaybackUpdate], want: impl Fn(&PlaybackUpdate) -> bool) -> usize {
        updates.iter().filter(|u| want(u)).count()
    }

    /// Poll until `pred` holds (commands that produce no update — volume,
    /// seek — need this to prove the engine consumed them).
    fn wait_until(pred: impl Fn() -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        while !pred() {
            assert!(Instant::now() < deadline, "condition not reached in time");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn is_track_changed(u: &PlaybackUpdate, id: &TrackId) -> bool {
        matches!(u, PlaybackUpdate::TrackChanged(t) if t == id)
    }

    fn is_state(u: &PlaybackUpdate, s: PlaybackState) -> bool {
        matches!(u, PlaybackUpdate::StateChanged(x) if *x == s)
    }

    /// Pre-populate the queue so Queue Fill never fires, and register the
    /// matching canned library entries.
    fn queued_state_and_library(paths: &[&str]) -> (Arc<Mutex<PlaybackSession>>, FakeLibrary) {
        let mut state = PlaybackSession::default();
        let tracks: Vec<Track> = paths
            .iter()
            .map(|path| crate::test_utils::create_test_track(path, path))
            .collect();
        for track in &tracks {
            state.queue.append(track.id.clone());
        }
        state.queue.current_index = Some(0);
        (Arc::new(Mutex::new(state)), FakeLibrary::holding(&tracks))
    }

    // --- Red 1 tests -----------------------------------------------------------

    /// The engine's observable behavior through one scripted track: the shape
    /// and content of everything it offered the output port, and what it
    /// announced while doing so.
    #[derive(Debug, PartialEq)]
    struct WriteFingerprint {
        /// Every chunk the engine offered, in order — samples as well as sizes,
        /// so neither a truncation nor a re-offer can hide.
        offered: Vec<Vec<f32>>,
        track_changes: usize,
        position_changes: usize,
        track_ended: usize,
        state_changes: usize,
        stream_starts: Vec<(u32, u16)>,
        settled_state: PlaybackState,
    }

    /// Run one scripted track through the engine and fingerprint what it did.
    ///
    /// The script is two 2,400-frame batches, so each splits across the
    /// engine's 4,096-sample decode chunk: 4,096 samples then the 704-sample
    /// remainder, twice over.
    fn write_fingerprint() -> WriteFingerprint {
        let (state, library) = queued_state_and_library(&["music/t1.wav"]);
        let script = vec![batch(2_400), batch(2_400)];
        let source = source_with_duration(Some(Duration::from_secs(1)));
        let h = spawn_engine(state.clone(), library, script, Vec::new(), source);

        h.cmd_tx
            .send(PlaybackCommand::Play(TrackId("music/t1.wav".into())))
            .unwrap();
        let updates = collect_until(&h, |u| matches!(u, PlaybackUpdate::TrackEnded));

        let fingerprint = WriteFingerprint {
            offered: h.output.written(),
            track_changes: count(&updates, |u| {
                is_track_changed(u, &TrackId("music/t1.wav".into()))
            }),
            position_changes: count(&updates, |u| {
                matches!(u, PlaybackUpdate::PositionChanged(_))
            }),
            track_ended: count(&updates, |u| matches!(u, PlaybackUpdate::TrackEnded)),
            state_changes: count(&updates, |u| matches!(u, PlaybackUpdate::StateChanged(_))),
            stream_starts: h.output.started(),
            settled_state: state.lock_or_recover().playback_state,
        };

        // End the session the way the tests below do, then wait for the engine
        // to settle it rather than assume the drain already ran.
        h.cmd_tx.send(PlaybackCommand::Stop).unwrap();
        wait_until(|| state.lock_or_recover().playback_state == PlaybackState::Stopped);
        release(h);
        fingerprint
    }

    /// What the engine offers the output port, and what it announces, through
    /// one scripted track — pinned so the port can lose a value without the
    /// engine's behavior moving.
    ///
    /// The value it loses is the short-write count, which both production call
    /// sites already dropped: this fingerprint is what a fully accepted write,
    /// a ring that never frees, and a device that is gone all had to cost the
    /// engine, and it is the same for all three. The ring-full and device-gone
    /// verdicts themselves are locked where they are decided, in `riff-infra`'s
    /// `audio_output` policy tests, over a real sealed ring.
    #[test]
    fn the_engine_offers_the_same_samples_and_announces_the_same_updates() {
        // 2,048 stereo frames fill one decode chunk; the 352-frame remainder
        // rides the next; the script repeats, so four writes in all.
        let expected_offered: Vec<Vec<f32>> =
            vec![batch(2_048), batch(352), batch(2_048), batch(352)];

        assert_eq!(
            write_fingerprint(),
            WriteFingerprint {
                offered: expected_offered,
                track_changes: 1,
                position_changes: 4,
                track_ended: 1,
                state_changes: 1,
                stream_starts: vec![(RATE, CHANNELS)],
                settled_state: PlaybackState::Stopped,
            },
            "the engine's writes and announcements are unchanged"
        );
    }

    /// Play(track) → `TrackChanged` + `StateChanged(Playing)` + position
    /// updates as the script decodes, then the gapped EOF path emits
    /// `TrackEnded`.
    #[test]
    fn engine_plays_track_and_emits_updates() {
        let (state, library) = queued_state_and_library(&["music/t1.wav"]);
        // Two small batches: well under the backpressure threshold, so the
        // decode loop writes both and then hits EOF. No successor is
        // scripted, so the pre-decode slot stays silent.
        let script = vec![batch(2_400), batch(2_400)];
        let source = source_with_duration(Some(Duration::from_secs(1)));
        let h = spawn_engine(state.clone(), library, script, Vec::new(), source);

        h.cmd_tx
            .send(PlaybackCommand::Play(TrackId("music/t1.wav".into())))
            .unwrap();

        let updates = collect_until(&h, |u| matches!(u, PlaybackUpdate::TrackEnded));

        assert!(
            updates
                .iter()
                .any(|u| is_track_changed(u, &TrackId("music/t1.wav".into()))),
            "expected TrackChanged(t1), got {updates:?}"
        );
        assert!(
            updates.iter().any(|u| is_state(u, PlaybackState::Playing)),
            "expected StateChanged(Playing), got {updates:?}"
        );
        assert!(
            updates
                .iter()
                .any(|u| matches!(u, PlaybackUpdate::PositionChanged(_))),
            "expected position updates while decoding, got {updates:?}"
        );

        // Mock substitution proof: the primary decoder was opened for the
        // requested track and the output mock recorded the writes. (Decoders
        // are minted on demand: with no successor queued, the gapless
        // pre-decode slot never mints its decoder.)
        let decoders = h.decoders.lock().unwrap();
        assert_eq!(
            decoders.len(),
            1,
            "primary only - no successor to pre-decode"
        );
        let d = &decoders[0];
        assert_eq!(d.opened(), vec![PathBuf::from("music/t1.wav")]);
        assert_eq!(d.seeks().len(), 0, "no seek without Resume/Seek commands");
        drop(decoders);
        let out = &h.output;
        assert_eq!(out.started(), vec![(RATE, CHANNELS)]);
        assert_eq!(out.start_count(), 1, "the stream started exactly once");
        // Each scripted batch holds 4800 samples, so both split across the
        // engine's 4096-sample decode chunk: four writes cover the two
        // batches (4096 + 704 remainder, twice).
        assert_eq!(out.written().len(), 4, "both scripted batches were written");

        // End the session: the drain loop swallows this Stop without
        // dispatching it, which is the documented gapped-path behavior.
        h.cmd_tx.send(PlaybackCommand::Stop).unwrap();
        release(h);
        assert_eq!(
            state.lock_or_recover().playback_state,
            PlaybackState::Stopped
        );
    }

    /// The stream-ownership invariant (C24): `output_started` is engine-local
    /// state with ONE writer pair — `start_stream` for the up transition,
    /// `stop_stream` for the down one — and it is true **iff** a cpal output
    /// stream is running.
    ///
    /// The failure half is what the fold bought: a `start` the port refuses
    /// leaves the stream down, so the flag is written false and can never be
    /// stale-true from an earlier run. Through the port that is observable as
    /// three things at once — no stream was opened, no samples were offered
    /// to one, and the recovery `Play` opens a stream without first tearing
    /// one down (a stale-true flag would make it stop a stream that never
    /// came up).
    ///
    /// The only intended behavior change is that failure path: the happy
    /// path's started-stream counts are the ones pinned above — one start
    /// per format change, gapless handoffs adding none.
    #[test]
    fn a_failed_stream_start_leaves_no_stream_running() {
        let (state, library) = queued_state_and_library(&["music/t1.wav"]);
        // Two small batches, and the same script in both slots: every `Play`
        // mints a fresh decoder, so the recovery load decodes the same two
        // batches. One decode chunk per command tick means the engine settles
        // deterministically instead of racing the assertions below.
        let script = vec![batch(2_400), batch(2_400)];
        let source = source_with_duration(Some(Duration::from_secs(1)));
        let h = spawn_engine(state.clone(), library, script.clone(), script, source);

        // The port refuses to open a stream while this switch is on.
        h.output.set_fail_starts(true);
        h.cmd_tx
            .send(PlaybackCommand::Play(TrackId("music/t1.wav".into())))
            .unwrap();
        let refused = collect_until(&h, |u| matches!(u, PlaybackUpdate::Error(_)));

        assert!(
            refused
                .iter()
                .any(|u| matches!(u, PlaybackUpdate::Error(_))),
            "the refused start is reported to the coordinator, got {refused:?}"
        );
        assert!(
            !refused
                .iter()
                .any(|u| is_track_changed(u, &TrackId("music/t1.wav".into()))),
            "nothing was announced playing: the load never got past the stream"
        );
        assert!(
            h.output.started().is_empty(),
            "the refused start opened no stream"
        );
        assert_eq!(
            h.output.failed_starts(),
            vec![(RATE, CHANNELS)],
            "the start was attempted at the track's own format"
        );
        assert!(
            h.output.written().is_empty(),
            "no samples were offered to a stream that is not running"
        );
        assert_eq!(
            h.output.stop_count(),
            0,
            "and nothing was torn down — there was no stream to stop"
        );

        // A second attempt while the port still refuses changes none of it:
        // the engine does not believe a stream is already up.
        h.cmd_tx
            .send(PlaybackCommand::Play(TrackId("music/t1.wav".into())))
            .unwrap();
        collect_until(&h, |u| matches!(u, PlaybackUpdate::Error(_)));
        assert_eq!(h.output.failed_starts().len(), 2, "it tried again");
        assert!(
            h.output.started().is_empty(),
            "still no stream, and nothing was written to one"
        );

        // Recovery: the same command with the port working again runs its one
        // stream through to the gapped EOF, which is the session's single
        // teardown. A flag left stale-true would have made this Play stop a
        // stream that never came up first — a second teardown.
        h.output.set_fail_starts(false);
        h.cmd_tx
            .send(PlaybackCommand::Play(TrackId("music/t1.wav".into())))
            .unwrap();
        collect_until(&h, |u| is_track_changed(u, &TrackId("music/t1.wav".into())));
        collect_until(&h, |u| matches!(u, PlaybackUpdate::TrackEnded));
        h.cmd_tx.send(PlaybackCommand::Stop).unwrap();
        collect_until(&h, |u| is_state(u, PlaybackState::Stopped));

        assert_eq!(
            h.output.started(),
            vec![(RATE, CHANNELS)],
            "the recovery Play opened exactly one stream, across the session"
        );
        assert_eq!(
            h.output.stop_count(),
            1,
            "the one stream that ran was torn down once — nothing was torn down for the stream that never came up"
        );
        assert_eq!(
            h.output.written().len(),
            4,
            "the decode loop wrote to a live stream once it was up"
        );
        let decoders = h.decoders.lock().unwrap();
        assert_eq!(
            decoders.len(),
            3,
            "one decoder minted per Play: two loads that never reached a stream, then the recovery load"
        );
        assert_eq!(
            decoders[2].opened(),
            vec![PathBuf::from("music/t1.wav")],
            "the recovery load opened the track once"
        );
        drop(decoders);

        release(h);
    }

    /// The same invariant on the `Resume` path, whose refusal has its own
    /// reader of the flag: the decode loop. A refused resume leaves the
    /// stream down, so the "resumed" half (re-opening the decoder, seeking
    /// back, announcing) is skipped and no further samples are offered; the
    /// retry restarts the stream exactly once.
    #[test]
    fn a_failed_resume_start_offers_no_samples_and_reopens_nothing() {
        let (state, library) = queued_state_and_library(&["music/t1.wav"]);
        // A long script, and one decode chunk per command tick: the session
        // is parked mid-track while the test holds the floor.
        let script: Vec<Vec<f32>> = (0..200).map(|_| batch(2_400)).collect();
        let source = source_with_duration(Some(Duration::from_secs(80)));
        let h = spawn_engine(state.clone(), library, script, Vec::new(), source);

        h.cmd_tx
            .send(PlaybackCommand::Play(TrackId("music/t1.wav".into())))
            .unwrap();
        collect_until(&h, |u| is_state(u, PlaybackState::Playing));
        wait_until(|| !h.output.started().is_empty());
        h.cmd_tx.send(PlaybackCommand::Pause).unwrap();
        collect_until(&h, |u| is_state(u, PlaybackState::Paused));
        let offered_while_paused = h.output.written().len();
        assert!(
            offered_while_paused > 0,
            "the stream ran before the pause, so a later write is observable"
        );

        h.output.set_fail_starts(true);
        h.cmd_tx.send(PlaybackCommand::Resume).unwrap();
        let refused = collect_until(&h, |u| matches!(u, PlaybackUpdate::Error(_)));

        assert!(
            !refused
                .iter()
                .any(|u| is_track_changed(u, &TrackId("music/t1.wav".into()))),
            "a refused resume announces no resumption, got {refused:?}"
        );
        assert_eq!(
            h.output.started(),
            vec![(RATE, CHANNELS)],
            "the refused resume opened no new stream"
        );
        assert_eq!(
            h.output.failed_starts(),
            vec![(RATE, CHANNELS)],
            "the resume's start was attempted at the kept format"
        );

        // The stream being down, no further samples are offered to it and
        // the parked decoder is not re-opened.
        let offered_before = h.output.written().len();
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(
            h.output.written().len(),
            offered_before,
            "nothing is written to a stream that is not running"
        );
        let decoders = h.decoders.lock().unwrap();
        assert_eq!(
            decoders[0].opened().len(),
            1,
            "the decoder was not re-opened for a start that failed"
        );
        assert!(
            decoders[0].seeks().is_empty(),
            "and the pause position was not re-sought"
        );
        drop(decoders);

        // Recovery: the same resume with the port working restarts the
        // stream once, and only then re-opens and seeks the decoder.
        h.output.set_fail_starts(false);
        h.cmd_tx.send(PlaybackCommand::Resume).unwrap();
        collect_until(&h, |u| is_track_changed(u, &TrackId("music/t1.wav".into())));

        assert_eq!(
            h.output.started(),
            vec![(RATE, CHANNELS), (RATE, CHANNELS)],
            "the retried resume restarted the stream exactly once"
        );
        let decoders = h.decoders.lock().unwrap();
        assert_eq!(
            decoders[0].opened().len(),
            2,
            "resume re-opened the decoder"
        );
        assert_eq!(
            decoders[0].seeks().len(),
            1,
            "and seeked back to the pause position exactly once"
        );
        drop(decoders);

        h.cmd_tx.send(PlaybackCommand::Stop).unwrap();
        release(h);
    }

    /// Regression (Queue Fill restoration): playing into an EMPTY queue
    /// loads the whole Library from the store's own list and resets
    /// shuffle — so the UI resolves the current track and Next/Previous and
    /// auto-advance have a queue to walk. The mock decodes instantly, so the
    /// asserted state is read after the whole deterministic event chain
    /// (play b → EOF → auto-advance c → EOF → stop) has drained.
    ///
    /// The list is the fake's, written in ascending path order and taken
    /// verbatim; the store's own canonical ordering is not re-derived here (see
    /// [`FakeLibrary`]).
    #[test]
    fn engine_play_into_empty_queue_fills_from_store() {
        let state = Arc::new(Mutex::new(PlaybackSession::default()));
        let tracks: Vec<Track> = ["music/a.wav", "music/b.wav", "music/c.wav"]
            .iter()
            .map(|path| crate::test_utils::create_test_track(path, path))
            .collect();
        let library = FakeLibrary::holding(&tracks);

        let script = vec![batch(2_400), batch(2_400)];
        let source = source_with_duration(Some(Duration::from_secs(1)));
        let h = spawn_engine(state.clone(), library, script, Vec::new(), source);

        h.cmd_tx
            .send(PlaybackCommand::Play(TrackId("music/b.wav".into())))
            .unwrap();

        let updates = collect_until(&h, |u| is_track_changed(u, &TrackId("music/c.wav".into())));
        assert!(
            updates
                .iter()
                .any(|u| is_track_changed(u, &TrackId("music/b.wav".into()))),
            "expected TrackChanged(b), got {updates:?}"
        );
        // Ride out c's EOF: the harness's auto-advance finds nothing after c
        // and marks playback stopped on the session (no update is emitted).
        collect_until(&h, |u| matches!(u, PlaybackUpdate::TrackEnded));
        assert_eq!(
            state.lock_or_recover().playback_state,
            PlaybackState::Stopped,
            "the queue end after auto-advance stops playback"
        );

        let s = state.lock_or_recover();
        assert_eq!(
            s.queue.tracks,
            vec![
                TrackId("music/a.wav".into()),
                TrackId("music/b.wav".into()),
                TrackId("music/c.wav".into()),
            ],
            "the empty queue was filled from the store in canonical order"
        );
        assert_eq!(
            s.queue.current_index,
            Some(2),
            "the queue walked b then auto-advanced to c before stopping"
        );
        assert!(!s.queue.shuffle, "queue fill resets shuffle");
        drop(s);
        release(h);
    }

    /// PlayRandom from a stopped session with a parked queue and a populated
    /// Library: the pick is announced like any selection play, and the fresh
    /// Fill materializes — the whole Library becomes the queue with the pick
    /// current, the parked queue discarded.
    #[test]
    fn engine_play_random_starts_a_fresh_random_session() {
        let state = Arc::new(Mutex::new(PlaybackSession::default()));
        {
            let mut s = state.lock_or_recover();
            s.playback_state = PlaybackState::Stopped;
            s.queue.set_shuffle(true);
            s.queue.append(TrackId("music/parked1.wav".into()));
            s.queue.append(TrackId("music/parked2.wav".into()));
            s.queue.current_index = Some(0);
        }
        let tracks: Vec<Track> = ["music/a.wav", "music/b.wav", "music/c.wav"]
            .iter()
            .map(|path| crate::test_utils::create_test_track(path, path))
            .collect();
        let library = FakeLibrary::holding(&tracks);

        let script = vec![batch(2_400), batch(2_400)];
        let source = source_with_duration(Some(Duration::from_secs(1)));
        let h = spawn_engine(state.clone(), library, script, Vec::new(), source);

        h.cmd_tx.send(PlaybackCommand::PlayRandom).unwrap();

        let updates = collect_until(&h, |u| is_state(u, PlaybackState::Playing));
        let picked = updates
            .iter()
            .find_map(|u| match u {
                PlaybackUpdate::TrackChanged(t) => Some(t.clone()),
                _ => None,
            })
            .expect("the fresh random session announces its pick");
        assert!(
            ["music/a.wav", "music/b.wav", "music/c.wav"].contains(&picked.0.as_str()),
            "the announced Track is a Library Track, not {picked:?}"
        );
        assert!(
            updates.iter().all(|u| matches!(
                u,
                PlaybackUpdate::TrackChanged(_) | PlaybackUpdate::StateChanged(_)
            )),
            "the start is indistinguishable from a selection play's announcements: {updates:?}"
        );

        let s = state.lock_or_recover();
        assert_eq!(
            s.queue.tracks,
            vec![
                TrackId("music/a.wav".into()),
                TrackId("music/b.wav".into()),
                TrackId("music/c.wav".into()),
            ],
            "the fresh Fill materializes: the whole Library is the queue, parked leftovers gone"
        );
        assert_eq!(
            s.queue.current_index,
            s.queue.tracks.iter().position(|t| *t == picked),
            "the pick is current in that order"
        );
        assert!(
            !s.queue.shuffle,
            "a fresh Fill resets shuffle, even from a parked shuffled queue"
        );
        drop(s);
        release(h);
    }

    /// PlayRandom with an empty Library is a graceful no-op: nothing is
    /// announced, the session stays stopped, and the parked queue survives
    /// the no-op. The `Pause` sent after it is the FIFO marker: once it
    /// announces, the PlayRandom has been fully processed — and said nothing.
    #[test]
    fn engine_play_random_with_an_empty_library_changes_nothing() {
        let state = Arc::new(Mutex::new(PlaybackSession::default()));
        {
            let mut s = state.lock_or_recover();
            s.playback_state = PlaybackState::Stopped;
            s.queue.append(TrackId("music/parked.wav".into()));
            s.queue.current_index = Some(0);
        }
        let library = FakeLibrary::holding(&Vec::<Track>::new());
        let script = vec![batch(2_400)];
        let source = source_with_duration(Some(Duration::from_secs(1)));
        let h = spawn_engine(state.clone(), library, script, Vec::new(), source);

        h.cmd_tx.send(PlaybackCommand::PlayRandom).unwrap();
        h.cmd_tx.send(PlaybackCommand::Pause).unwrap();
        let updates = collect_until(&h, |u| is_state(u, PlaybackState::Paused));
        assert_eq!(
            updates.len(),
            1,
            "an empty Library starts nothing — no TrackChanged, no Playing: {updates:?}"
        );

        let s = state.lock_or_recover();
        assert_eq!(s.playback_state, PlaybackState::Stopped, "still stopped");
        assert_eq!(
            s.queue.tracks,
            vec![TrackId("music/parked.wav".into())],
            "the parked queue survives the no-op"
        );
        assert_eq!(s.queue.current_index, Some(0));
        drop(s);
        release(h);
    }

    /// Manual skips from a known idle position walk the session queue and
    /// re-dispatch Play for the new current track: Previous from the last
    /// entry lands one back, Next from the middle lands one ahead.
    #[test]
    fn engine_skips_walk_the_queue_and_announce_the_target() {
        // Previous from the queue's end announces the second track.
        let (state, library) =
            queued_state_and_library(&["music/t1.wav", "music/t2.wav", "music/t3.wav"]);
        state.lock_or_recover().queue.current_index = Some(2);
        let script = vec![batch(2_400), batch(2_400)];
        let source = source_with_duration(Some(Duration::from_secs(1)));
        let h = spawn_engine(
            state.clone(),
            library,
            script.clone(),
            Vec::new(),
            source.clone(),
        );

        h.cmd_tx.send(PlaybackCommand::Previous).unwrap();
        let updates = collect_until(&h, |u| is_track_changed(u, &TrackId("music/t2.wav".into())));
        assert!(
            updates
                .iter()
                .any(|u| is_track_changed(u, &TrackId("music/t2.wav".into()))),
            "expected Previous to announce t2, got {updates:?}"
        );
        release(h);

        // Next from the middle announces the third track.
        let (state, library) =
            queued_state_and_library(&["music/t1.wav", "music/t2.wav", "music/t3.wav"]);
        state.lock_or_recover().queue.current_index = Some(1);
        let h = spawn_engine(state.clone(), library, script, Vec::new(), source.clone());

        h.cmd_tx.send(PlaybackCommand::Next).unwrap();
        let updates = collect_until(&h, |u| is_track_changed(u, &TrackId("music/t3.wav".into())));
        assert!(
            updates
                .iter()
                .any(|u| is_track_changed(u, &TrackId("music/t3.wav".into()))),
            "expected Next to announce t3, got {updates:?}"
        );
        release(h);
    }

    /// A manual Next past the queue's end stops playback instead of
    /// silently dropping the command (the engine owns stop-at-queue-end for
    /// skips, mirroring the coordinator's TrackEnded behavior).
    #[test]
    fn engine_next_past_queue_end_stops() {
        let (state, library) = queued_state_and_library(&["music/t1.wav"]);
        let script: Vec<Vec<f32>> = (0..200).map(|_| batch(2_400)).collect();
        let source = source_with_duration(Some(Duration::from_secs(1)));
        let h = spawn_engine(state.clone(), library, script, Vec::new(), source);

        h.cmd_tx
            .send(PlaybackCommand::Play(TrackId("music/t1.wav".into())))
            .unwrap();
        collect_until(&h, |u| is_track_changed(u, &TrackId("music/t1.wav".into())));

        h.cmd_tx.send(PlaybackCommand::Next).unwrap();
        let updates = collect_until(&h, |u| is_state(u, PlaybackState::Stopped));
        assert!(
            updates.iter().any(|u| is_state(u, PlaybackState::Stopped)),
            "expected StateChanged(Stopped) at the queue end, got {updates:?}"
        );

        release(h);
    }

    /// The hardest invariant: when a compatible successor was pre-decoded,
    /// EOF hands off WITHOUT stopping/restarting the stream, and the update
    /// processor's automatic `Play(successor)` is swallowed — exactly one
    /// decode/start of the successor survives the handoff.
    #[test]
    fn engine_survives_gapless_handoff_with_single_play() {
        let (state, library) = queued_state_and_library(&["music/t1.wav", "music/t2.wav"]);
        // Primary script: 30 × 2400-frame batches = 144k interleaved samples
        // (~1.5 s @48 kHz stereo) — enough to trigger pre-encode early and,
        // together with the flushed successor pre-buffer, strictly under the
        // 192k-sample backpressure threshold, so the loop always reaches EOF
        // instead of parking.
        let primary: Vec<Vec<f32>> = (0..30).map(|_| batch(2_400)).collect();
        // Successor script: 5 batches = 24k samples fully pre-buffered at
        // pre-encode time, then flushed at the handoff.
        let successor: Vec<Vec<f32>> = (0..5).map(|_| batch(2_400)).collect();
        let source = source_with_duration(Some(Duration::from_secs(1)));
        let h = spawn_engine(state.clone(), library, primary, successor, source);

        h.cmd_tx
            .send(PlaybackCommand::Play(TrackId("music/t1.wav".into())))
            .unwrap();

        // Through the handoff: TrackEnded #1 triggers the simulated
        // processor's Play(t2) re-dispatch, which the engine must swallow.
        let mut updates =
            collect_until(&h, |u| is_track_changed(u, &TrackId("music/t2.wav".into())));
        // Then ride out the successor's (script-exhausted) tail to EOF #2.
        let tail = collect_until(&h, |u| matches!(u, PlaybackUpdate::TrackEnded));
        updates.extend(tail);

        // Snapshot BEFORE releasing the drain: through the whole handoff the
        // cpal stream must never have been torn down. One start total (a
        // teardown+restart would need a second), and exactly one stop — the
        // pre-play stop every handle_play issues before opening. Any stop
        // across the handoff itself would push this to 2+.
        {
            let out = &h.output;
            assert_eq!(
                out.start_count(),
                1,
                "gapless handoff never restarts the stream"
            );
            assert_eq!(
                out.stop_count(),
                1,
                "only the pre-play stop; none across the handoff"
            );
            let total_written: usize = out.written().iter().map(Vec::len).sum();
            assert_eq!(
                total_written,
                30 * 4_800 + 5 * 4_800,
                "primary script + flushed pre-buffer, nothing re-decoded"
            );
        }

        // Exactly one announcement per track: the auto-Play(t2) duplicate
        // must not produce a second TrackChanged(t2) or a reopen.
        assert_eq!(
            count(&updates, |u| is_track_changed(
                u,
                &TrackId("music/t1.wav".into())
            )),
            1
        );
        assert_eq!(
            count(&updates, |u| is_track_changed(
                u,
                &TrackId("music/t2.wav".into())
            )),
            1,
            "the post-handoff auto-Play duplicate is swallowed"
        );
        assert_eq!(
            count(&updates, |u| matches!(u, PlaybackUpdate::TrackEnded)),
            2,
            "handoff TrackEnded + successor-tail TrackEnded"
        );

        // Exactly two decoders were ever minted: primary + pre-decode slot.
        // A third mint would mean the dup tore down and re-opened the track;
        // the open logs prove which decoder served which track.
        let decoders = h.decoders.lock().unwrap();
        assert_eq!(decoders.len(), 2, "no decoder is minted across the handoff");
        assert_eq!(decoders[0].opened(), vec![PathBuf::from("music/t1.wav")]);
        assert_eq!(
            decoders[1].opened(),
            vec![PathBuf::from("music/t2.wav")],
            "the successor opened exactly once (during pre-decode)"
        );
        drop(decoders);

        h.cmd_tx.send(PlaybackCommand::Stop).unwrap();
        release(h);
    }

    /// Command→update contract: Pause/Resume round-trip through the decode
    /// loop (Resume re-opens and seeks back to the pause point), `Seek` and
    /// `SetVolume` apply mid-session and while idle.
    #[test]
    fn engine_pause_resume_seek_volume_contract() {
        let (state, library) = queued_state_and_library(&["music/t1.wav"]);
        // A long script so the first session parks in backpressure (buffer
        // full) instead of hitting EOF — that parked loop is where mid-
        // session commands are consumed deterministically. No successor is
        // scripted.
        let script: Vec<Vec<f32>> = (0..4_000).map(|_| batch(480)).collect();
        let source = source_with_duration(Some(Duration::from_secs(80)));
        let h = spawn_engine(state.clone(), library, script, Vec::new(), source);

        h.cmd_tx
            .send(PlaybackCommand::Play(TrackId("music/t1.wav".into())))
            .unwrap();
        collect_until(&h, |u| is_state(u, PlaybackState::Playing));

        // Mid-session contract, consumed by the decode loop's polling:
        h.cmd_tx.send(PlaybackCommand::SetVolume(0.5)).unwrap();
        h.cmd_tx
            .send(PlaybackCommand::Seek(Duration::from_secs(1)))
            .unwrap();
        h.cmd_tx.send(PlaybackCommand::Pause).unwrap();
        let paused = collect_until(&h, |u| is_state(u, PlaybackState::Paused));
        assert!(
            !paused
                .iter()
                .any(|u| matches!(u, PlaybackUpdate::TrackEnded)),
            "pause itself ends the session — no track-end may precede it"
        );

        // Resume re-dispatches Play(current): a second open+start of the
        // SAME track, seeking back to the recorded pause position.
        h.cmd_tx.send(PlaybackCommand::Resume).unwrap();
        let resumed = collect_until(&h, |u| is_state(u, PlaybackState::Playing));
        assert_eq!(
            count(&resumed, |u| is_track_changed(
                u,
                &TrackId("music/t1.wav".into())
            )),
            1,
            "resume announces the same track again"
        );

        // Idle-command contract after stopping the resumed session. Neither
        // command produces an update, so poll for their observable effects.
        h.cmd_tx.send(PlaybackCommand::Stop).unwrap();
        collect_until(&h, |u| is_state(u, PlaybackState::Stopped));
        h.cmd_tx.send(PlaybackCommand::SetVolume(0.25)).unwrap();
        h.cmd_tx
            .send(PlaybackCommand::Seek(Duration::from_secs(2)))
            .unwrap();
        wait_until(|| h.output.volumes().last() == Some(&0.25));
        wait_until(|| {
            let decoders = h.decoders.lock().unwrap();
            decoders[0].seeks().contains(&Duration::from_secs(2))
        });

        let out = &h.output;
        assert_eq!(
            out.started(),
            vec![(RATE, CHANNELS), (RATE, CHANNELS)],
            "initial start + resume restart"
        );
        assert_eq!(out.start_count(), 2);
        assert!(
            out.volumes().contains(&0.5),
            "mid-session SetVolume reached the output"
        );
        assert_eq!(
            out.volumes().last(),
            Some(&0.25),
            "idle SetVolume reached the output"
        );

        let decoders = h.decoders.lock().unwrap();
        // Decoders are minted on demand: with no successor queued, only the
        // primary exists (the resume re-opens it rather than minting one).
        assert_eq!(decoders.len(), 1, "primary only");
        let d = &decoders[0];
        assert_eq!(d.opened().len(), 2, "initial open + resume re-open");
        assert!(
            d.seeks().contains(&Duration::from_secs(1)),
            "mid-session Seek reached the decoder"
        );
        assert!(
            d.seeks().contains(&Duration::from_secs(2)),
            "idle Seek reached the decoder"
        );
        assert!(
            d.seeks().len() >= 3,
            "resume also re-seeked to the recorded pause position"
        );
        drop(decoders);

        release(h);
    }
}

// --- Tag Edit Service tests ---------------------------------------------------
//
// The extracted service (`src/app/tag_edit_service.rs`) is exercised through
// its public interface only: `submit` a [`TagEditRequest`], `poll` for the
// combined [`TagEditOutcome`], and assert on the mocks' recordings. A helper
// thread runs the blocking `TagEditWorker::run()` over the paired channels —
// exactly how the composition root will spawn it (ADR 0006); every wait uses
// a deadline so a wedged worker fails an assertion instead of hanging CI.
//
// The worker takes ownership of its ports, so the tests hand it the shared
// lock cell over each mock — the shared-ownership forwarding implementations
// (in `riff_persistence::test_support` and `riff_library::test_support`)
// carry the ports across — and keep the other handle, so the mocks'
// recordings remain inspectable after the worker has run: the recordings are
// what prove the substitutes were driven.
mod tag_edit_service_tests {
    use super::*;
    use crate::mocks::{MockLibraryMutationStore, MockLibraryQueryStore};
    use riff_backend::app::tag_edit_service::{
        TagEditOutcome, TagEditRequest, TagEditService, TagEdits,
    };
    use riff_backend::app::traits::TagEdit;
    use riff_backend::domain::messages::{CommonKey, DetailMessage};
    use riff_backend::domain::{ReplayGainTags, TagChange};
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    /// How long any single wait on the worker may take before the test
    /// declares it wedged.
    const TIMEOUT: Duration = Duration::from_secs(10);

    /// Ports under test plus the front-end handle to drive them with.
    struct Harness {
        service: TagEditService,
        queries: Arc<Mutex<MockLibraryQueryStore>>,
        mutations: MockLibraryMutationStore,
    }

    /// Wire a real service/worker pair over injected mocks and run the
    /// blocking worker on its own thread, exactly like the composition root
    /// will (ADR 0006). Dropping `Harness.service` ends the thread.
    fn spawn_service(
        library: HashMap<TrackId, Track>,
        mutations: MockLibraryMutationStore,
    ) -> Harness {
        let queries = Arc::new(Mutex::new(MockLibraryQueryStore {
            library,
            ..Default::default()
        }));
        let (service, worker) = TagEditService::new(Box::new(mutations.clone()), inert_stop_flag());
        std::thread::spawn(move || worker.run());
        Harness {
            service,
            queries,
            mutations,
        }
    }

    /// Poll until an outcome arrives or `TIMEOUT` elapses. Spins on the
    /// public interface only — the worker is fast and the deadline exists so
    /// a missing outcome fails instead of hanging.
    fn poll_outcome(service: &dyn TagEdits) -> Option<TagEditOutcome> {
        let start = Instant::now();
        while start.elapsed() < TIMEOUT {
            if let Some(outcome) = service.poll() {
                return Some(outcome);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        None
    }

    /// A store Track at `/music/t1.mp3` with artist/title/album set.
    fn stored_track() -> Track {
        crate::test_utils::create_test_track_with_metadata(
            "/music/t1.mp3",
            "/music/t1.mp3",
            "Artist",
            "Old Title",
            "Album",
        )
    }

    /// An edit that only renames the title.
    fn title_edit(new_title: &str) -> TagEdit {
        TagEdit {
            title: Some(TagChange::Set(new_title.to_string())),
            ..Default::default()
        }
    }

    #[test]
    fn test_tag_edit_success_records_the_edit_and_reports_saved() {
        let track = stored_track();
        let track_id = track.id.clone();
        let h = spawn_service(
            HashMap::from([(track.id.clone(), track)]),
            MockLibraryMutationStore::new(),
        );

        let edit = TagEdit {
            title: Some(TagChange::Set("New Title".to_string())),
            year: Some(TagChange::Clear),
            ..Default::default()
        };
        h.service.submit(TagEditRequest {
            track_id: track_id.clone(),
            edit: edit.clone(),
            replaygain: ReplayGainTags::default(),
        });

        assert_eq!(poll_outcome(&h.service), Some(TagEditOutcome::Saved));

        let recorded = h.mutations.tag_edits();
        assert_eq!(recorded.len(), 1, "exactly one store commit");
        assert_eq!(recorded[0].0, track_id);
        assert_eq!(recorded[0].1, edit);
        assert_eq!(recorded[0].2, ReplayGainTags::default());
        assert!(
            h.queries.lock().unwrap().get_track_calls().is_empty(),
            "the store-only edit never resolves the Track first"
        );
    }

    #[test]
    fn test_replaygain_only_edit_passes_sparse_facts_and_saves() {
        let track = stored_track();
        let track_id = track.id.clone();
        let h = spawn_service(
            HashMap::from([(track.id.clone(), track)]),
            MockLibraryMutationStore::new(),
        );
        let replaygain = ReplayGainTags {
            track_gain: Some(-6.54),
            track_peak: Some(0.98),
            album_gain: Some(-7.12),
            album_peak: Some(0.81),
        };

        h.service.submit(TagEditRequest {
            track_id: track_id.clone(),
            edit: TagEdit::default(),
            replaygain,
        });

        assert_eq!(poll_outcome(&h.service), Some(TagEditOutcome::Saved));
        let recorded = h.mutations.tag_edits();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].1, TagEdit::default());
        assert_eq!(recorded[0].2, replaygain);
    }

    #[test]
    fn test_empty_edit_reaches_the_store_and_saves() {
        let track = stored_track();
        let track_id = track.id.clone();
        let h = spawn_service(
            HashMap::from([(track.id.clone(), track)]),
            MockLibraryMutationStore::new(),
        );

        h.service.submit(TagEditRequest {
            track_id: track_id.clone(),
            edit: TagEdit::default(),
            replaygain: ReplayGainTags::default(),
        });

        assert_eq!(poll_outcome(&h.service), Some(TagEditOutcome::Saved));
        let recorded = h.mutations.tag_edits();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].1, TagEdit::default());
    }

    #[test]
    fn test_tag_edit_store_failure_reports_failed_invalid_operation() {
        let track = stored_track();
        let h = spawn_service(
            HashMap::from([(track.id.clone(), track)]),
            MockLibraryMutationStore::failing_tag_edit(),
        );

        h.service.submit(TagEditRequest {
            track_id: stored_track().id,
            edit: title_edit("New Title"),
            replaygain: Default::default(),
        });

        match poll_outcome(&h.service) {
            Some(TagEditOutcome::Failed { message }) => {
                assert_eq!(message.key, CommonKey::InvalidOperation.into());
                assert!(
                    message.detail.contains("mock tag edit failure"),
                    "unexpected failure detail: {}",
                    message.detail
                );
            }
            other => panic!("expected Failed with a keyed message, got {other:?}"),
        }
        assert!(
            h.mutations.tag_edits().is_empty(),
            "a failed commit records nothing"
        );
    }

    #[test]
    fn test_tag_edit_unknown_track_reports_track_no_longer_in_library() {
        let h = spawn_service(
            HashMap::new(),
            MockLibraryMutationStore::track_unknown_tag_edit(),
        );

        h.service.submit(TagEditRequest {
            track_id: stored_track().id,
            edit: title_edit("New Title"),
            replaygain: Default::default(),
        });

        assert_eq!(
            poll_outcome(&h.service),
            Some(TagEditOutcome::Failed {
                message: DetailMessage::new(CommonKey::TrackNoLongerInLibrary, "")
            }),
            "the detail-less key for an unknown track"
        );
        assert!(
            h.mutations.tag_edits().is_empty(),
            "an unknown track records nothing"
        );
    }

    #[test]
    fn test_tag_edit_poll_returns_none_when_idle_and_delivers_each_outcome_once() {
        // First edit succeeds, second fails: the two outcomes are
        // distinguishable, so exactly-once delivery is observable.
        let track = stored_track();
        let track_id = track.id.clone();
        let h = spawn_service(
            HashMap::from([(track.id.clone(), track)]),
            MockLibraryMutationStore::failing_after(1),
        );

        assert!(h.service.poll().is_none(), "idle service must not yield");

        h.service.submit(TagEditRequest {
            track_id: track_id.clone(),
            edit: title_edit("New Title"),
            replaygain: Default::default(),
        });
        h.service.submit(TagEditRequest {
            track_id,
            edit: title_edit("Doomed"),
            replaygain: Default::default(),
        });

        assert_eq!(
            poll_outcome(&h.service),
            Some(TagEditOutcome::Saved),
            "first edit saved"
        );
        match poll_outcome(&h.service) {
            Some(TagEditOutcome::Failed { .. }) => {}
            other => panic!("expected the second outcome to be Failed, got {other:?}"),
        }

        assert!(
            h.service.poll().is_none(),
            "each completed edit is delivered exactly once"
        );
    }
}

// --- Cover Service tests -------------------------------------------------------
//
// The extracted service (`src/app/cover_service.rs`) is exercised through
// its public interface only: `request` a cover, `poll` for drained results,
// and assert on the resolver mocks' interaction counts. A helper thread runs
// the blocking `CoverWorker::run()` over the paired channels — exactly how
// the composition root will spawn it (ADR 0006); every wait uses a deadline
// so a wedged worker fails an assertion instead of hanging CI.
//
// The counting port fakes below are local to this module (precedent:
// `FakeLibrary` in the audio-engine tests) because the shared mocks in
// `tests/mod.rs` carry no call counters; the counters are what prove the
// dedup/negative-cache discipline actually suppressed disk I/O.
mod cover_service_tests {
    use super::*;
    use crate::mocks::MockCoverLoader;
    use riff_backend::app::cover_service::{COVER_CACHE_CAP, CoverService, Covers};
    use riff_backend::domain::CoverSource;
    use riff_infra::media::FileThumbnailCache;
    use riff_library::app::errors::LibraryError;
    use riff_library::app::traits::{
        AudioFormatInfo, CoverLoader, DecodedCover, MetadataReader, RequestedSize,
    };
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    /// How long any single wait on the worker may take before the test
    /// declares it wedged.
    const TIMEOUT: Duration = Duration::from_secs(10);

    /// The two boxes the dedup tests alternate between. Their only requirement
    /// is that they differ, since `(track, size)` is what a job is keyed by.
    const SMALL: RequestedSize = RequestedSize {
        width: 64,
        height: 64,
    };
    const LARGE: RequestedSize = RequestedSize {
        width: 256,
        height: 256,
    };

    /// One decoded cover, distinct enough to assert identity.
    fn test_image() -> DecodedCover {
        DecodedCover {
            rgba: vec![7; 4 * 4 * 4],
            width: 4,
            height: 4,
        }
    }

    /// A cover Source that really exists on disk, plus the cache root its
    /// Thumbnails are filed under.
    ///
    /// Both halves have to be real for a cache hit to be reachable at all: the
    /// entry is named from the Source's `(mtime, len)`, so a path that cannot be
    /// `stat`ed — like every `/music/t1.mp3` the dedup tests use — can only ever
    /// miss, which is what leaves those tests' semantics untouched. Cloning is
    /// cheap and the scratch directory outlives the last clone.
    #[derive(Clone)]
    struct CoverScratch {
        dir: Arc<tempfile::TempDir>,
        track: PathBuf,
        cache_root: PathBuf,
    }

    impl CoverScratch {
        fn new() -> Self {
            let dir = Arc::new(tempfile::tempdir().expect("a scratch directory"));
            let track = dir.path().join("t1.mp3");
            std::fs::write(&track, b"a track file with an embedded picture").expect("writable");
            let cache_root = dir.path().join("covers");
            Self {
                dir,
                track,
                cache_root,
            }
        }

        fn cache(&self) -> FileThumbnailCache {
            FileThumbnailCache::with_root(self.cache_root.clone())
        }

        fn track_id(&self) -> TrackId {
            TrackId::from_path(&self.track)
        }
    }

    /// [`MetadataReader`] fake whose only live query is `read_cover_source`
    /// (the only one `CoverResolver` issues): it counts invocations and
    /// serves a canned [`CoverSource`].
    struct SharedReader {
        source: CoverSource,
        calls: Arc<AtomicUsize>,
    }

    impl MetadataReader for SharedReader {
        fn read_cover_source(&self, _path: &Path) -> Result<CoverSource, LibraryError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.source.clone())
        }

        fn read_all(
            &self,
            _path: &Path,
        ) -> Result<(TrackMetadata, Duration, CoverSource, AudioFormatInfo), LibraryError> {
            Err(LibraryError::Io(
                "not exercised by CoverResolver".to_string(),
            ))
        }
    }

    /// [`CoverLoader`] fake serving one canned result and counting every
    /// load. When `gate` is set, each call blocks until a token arrives on
    /// the paired sender — a deterministic in-flight window for the dedup
    /// test (the test observes `calls == 1` before releasing).
    struct SharedLoader {
        result: Result<Option<DecodedCover>, String>,
        calls: Arc<AtomicUsize>,
        /// Every box the service asked for, in arrival order — proves the
        /// requested size reaches the port instead of being dropped on the way.
        sizes: Arc<Mutex<Vec<RequestedSize>>>,
        gate: Option<Mutex<crossbeam_channel::Receiver<()>>>,
    }

    impl CoverLoader for SharedLoader {
        fn load_cover(
            &self,
            _source: &CoverSource,
            size: RequestedSize,
        ) -> Result<Option<DecodedCover>, LibraryError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.sizes.lock().unwrap().push(size);
            if let Some(ref gate) = self.gate {
                let _ = gate.lock().unwrap().recv();
            }
            self.result.clone().map_err(LibraryError::CoverLoad)
        }

        fn decode_thumbnail(
            &self,
            bytes: &[u8],
            size: RequestedSize,
        ) -> Result<DecodedCover, LibraryError> {
            crate::fake_decode_thumbnail(bytes, size)
        }

        fn encode_thumbnail(
            &self,
            cover: &DecodedCover,
        ) -> Result<riff_persistence::thumbnail::EncodedThumbnail, LibraryError> {
            crate::fake_encode_thumbnail(cover)
        }
    }

    // --- Harness ---------------------------------------------------------------

    /// Counters plus the front-end handle to drive them with.
    struct Harness {
        service: CoverService,
        reader_calls: Arc<AtomicUsize>,
        loader_calls: Arc<AtomicUsize>,
        loader_sizes: Arc<Mutex<Vec<RequestedSize>>>,
        /// The Source and cache root this pair is wired to. Tests that resolve a
        /// path which does not exist never touch it; the restart test shares it
        /// with a second service.
        scratch: CoverScratch,
    }

    /// Wire a real service/worker pair over the counting fakes and run the
    /// blocking worker on its own thread, exactly like the composition root
    /// will (ADR 0006). Dropping `Harness.service` ends the thread.
    fn spawn_service(
        source: CoverSource,
        loader_result: Result<Option<DecodedCover>, String>,
    ) -> Harness {
        spawn_with_gate(source, loader_result, None)
    }

    /// Like [`spawn_service`], but with an optional load gate for tests that
    /// must hold a resolve open mid-flight.
    fn spawn_with_gate(
        source: CoverSource,
        loader_result: Result<Option<DecodedCover>, String>,
        gate: Option<crossbeam_channel::Receiver<()>>,
    ) -> Harness {
        let scratch = CoverScratch::new();
        let harness = spawn_over(&scratch, source, loader_result, gate, true);
        Harness { scratch, ..harness }
    }

    /// The same pair over a caller-owned Source, cache root and artwork policy —
    /// the entry point a test needs when the cache itself is what is under
    /// observation.
    fn spawn_over(
        scratch: &CoverScratch,
        source: CoverSource,
        loader_result: Result<Option<DecodedCover>, String>,
        gate: Option<crossbeam_channel::Receiver<()>>,
        read_embedded_artwork: bool,
    ) -> Harness {
        let reader_calls = Arc::new(AtomicUsize::new(0));
        let loader_calls = Arc::new(AtomicUsize::new(0));
        let loader_sizes = Arc::new(Mutex::new(Vec::new()));
        let (service, worker) = CoverService::new(
            Box::new(SharedReader {
                source,
                calls: Arc::clone(&reader_calls),
            }),
            Box::new(SharedLoader {
                result: loader_result,
                calls: Arc::clone(&loader_calls),
                sizes: Arc::clone(&loader_sizes),
                gate: gate.map(Mutex::new),
            }),
            Arc::new(scratch.cache()),
            Box::new(move || read_embedded_artwork),
            inert_stop_flag(),
        );
        std::thread::spawn(move || worker.run());
        Harness {
            service,
            reader_calls,
            loader_calls,
            loader_sizes,
            scratch: CoverScratch {
                dir: Arc::clone(&scratch.dir),
                track: scratch.track.clone(),
                cache_root: scratch.cache_root.clone(),
            },
        }
    }

    /// Poll until at least `expected` results have drained or `TIMEOUT`
    /// elapses, accumulating across polls (results are delivered once, so
    /// accumulation cannot double-count). Spins on the public interface
    /// only; returning short of `expected` fails the caller's assertion
    /// instead of hanging CI.
    fn poll_until(
        service: &dyn Covers,
        expected: usize,
    ) -> Vec<(TrackId, RequestedSize, Option<DecodedCover>)> {
        let mut collected: Vec<(TrackId, RequestedSize, Option<DecodedCover>)> = Vec::new();
        let start = Instant::now();
        while collected.len() < expected && start.elapsed() < TIMEOUT {
            collected.extend(service.poll());
            if collected.len() < expected {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        collected
    }

    #[test]
    fn test_cover_request_resolves_and_poll_yields_image() {
        let image = test_image();
        let h = spawn_service(
            CoverSource::Embedded(vec![1, 2, 3].into()),
            Ok(Some(image.clone())),
        );

        let path = PathBuf::from("/music/t1.mp3");
        h.service.request(TrackId::from_path(&path), path, SMALL);

        let results = poll_until(&h.service, 1);
        assert_eq!(results.len(), 1, "exactly one resolved result");
        assert_eq!(results[0].0, TrackId::from_path(Path::new("/music/t1.mp3")));
        assert_eq!(
            results[0].1, SMALL,
            "the result reports back the box it was requested at"
        );
        let delivered = results[0].2.as_ref().expect("cover should resolve");
        assert_eq!(
            delivered, &image,
            "the decoded pixels and their dimensions survive the worker-to-poll trip intact"
        );

        // The resolver chain drove the real ports: one tag read, one load.
        assert_eq!(h.reader_calls.load(Ordering::SeqCst), 1);
        assert_eq!(h.loader_calls.load(Ordering::SeqCst), 1);
    }

    /// The feature in one sentence: a Thumbnail survives the process that made
    /// it. Resolve a Cover, drop the entire service, build a second one over the
    /// same cache root, ask again — and the loader, the only thing in the chain
    /// that can read a file and decode it, is never reached.
    #[test]
    fn test_a_resolved_thumbnail_survives_the_service_that_made_it() {
        let scratch = CoverScratch::new();
        let image = test_image();
        let source = || CoverSource::Embedded(vec![1, 2, 3].into());

        let first = spawn_over(&scratch, source(), Ok(Some(image.clone())), None, true);
        first
            .service
            .request(first.scratch.track_id(), first.scratch.track.clone(), SMALL);
        let results = poll_until(&first.service, 1);
        assert_eq!(
            results[0].2.as_ref(),
            Some(&image),
            "the first request has nothing cached, so it resolves the slow way"
        );
        assert_eq!(first.loader_calls.load(Ordering::SeqCst), 1);
        drop(first);

        let second = spawn_over(&scratch, source(), Ok(Some(image.clone())), None, true);
        second.service.request(
            second.scratch.track_id(),
            second.scratch.track.clone(),
            SMALL,
        );
        let results = poll_until(&second.service, 1);
        assert_eq!(
            results[0].2.as_ref(),
            Some(&image),
            "the stored rung decodes back to the same pixels"
        );
        assert_eq!(
            second.loader_calls.load(Ordering::SeqCst),
            0,
            "a restart must not read the source or decode it again"
        );
    }

    /// The fingerprint is the invalidation policy, so replacing the Source file
    /// has to force a re-read rather than serve the rung filed under the old one.
    #[test]
    fn test_replacing_the_source_forces_a_rebuild() {
        let scratch = CoverScratch::new();
        let image = test_image();
        let source = || CoverSource::Embedded(vec![1, 2, 3].into());

        let first = spawn_over(&scratch, source(), Ok(Some(image.clone())), None, true);
        first
            .service
            .request(first.scratch.track_id(), first.scratch.track.clone(), SMALL);
        poll_until(&first.service, 1);
        drop(first);

        // A different file length moves the entry name on its own, so this needs
        // no pause for mtime granularity.
        std::fs::write(&scratch.track, b"a different track file entirely").unwrap();

        let second = spawn_over(&scratch, source(), Ok(Some(image.clone())), None, true);
        second.service.request(
            second.scratch.track_id(),
            second.scratch.track.clone(),
            SMALL,
        );
        poll_until(&second.service, 1);
        assert_eq!(
            second.loader_calls.load(Ordering::SeqCst),
            1,
            "a changed source is read and decoded again rather than served stale"
        );
    }

    /// Turning "Read embedded artwork" off moves the key from the Track's own
    /// file to the folder image beside it, so the embedded rung cannot be served
    /// — which is the live bug the negative cache has, keyed on a bare `TrackId`
    /// and cleared by nothing.
    #[test]
    fn test_turning_off_embedded_artwork_does_not_serve_the_cached_embedded_rung() {
        let scratch = CoverScratch::new();
        let embedded = test_image();
        let mut folder_art = test_image();
        folder_art.rgba[0] = 200;

        let cached = spawn_over(
            &scratch,
            CoverSource::Embedded(vec![1, 2, 3].into()),
            Ok(Some(embedded.clone())),
            None,
            true,
        );
        cached.service.request(
            cached.scratch.track_id(),
            cached.scratch.track.clone(),
            SMALL,
        );
        poll_until(&cached.service, 1);
        drop(cached);

        let after_toggle = spawn_over(
            &scratch,
            CoverSource::None,
            Ok(Some(folder_art.clone())),
            None,
            false,
        );
        after_toggle.service.request(
            after_toggle.scratch.track_id(),
            after_toggle.scratch.track.clone(),
            SMALL,
        );
        let results = poll_until(&after_toggle.service, 1);
        assert_eq!(
            results[0].2.as_ref(),
            Some(&folder_art),
            "the folder Cover is what the toggle asks for"
        );
        assert_eq!(
            after_toggle.loader_calls.load(Ordering::SeqCst),
            1,
            "and it is resolved, not served from the rung cached under the track's own file"
        );
    }

    /// A cache that cannot be written must not fail the resolution: the pixels
    /// still come back, and the only cost is that the next request decodes again.
    #[test]
    fn test_a_failed_cache_write_still_delivers_the_cover() {
        let scratch = CoverScratch::new();
        // Occupied by a regular file, so every write under it fails.
        std::fs::write(&scratch.cache_root, b"not a directory at all").unwrap();
        let image = test_image();

        let harness = spawn_over(
            &scratch,
            CoverSource::Embedded(vec![1, 2, 3].into()),
            Ok(Some(image.clone())),
            None,
            true,
        );
        harness.service.request(
            harness.scratch.track_id(),
            harness.scratch.track.clone(),
            SMALL,
        );
        let results = poll_until(&harness.service, 1);

        assert_eq!(
            results[0].2.as_ref(),
            Some(&image),
            "the resolve is not failed by the cache"
        );
        assert_eq!(harness.loader_calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn test_cover_artless_track_negative_cached_until_eviction() {
        // No embedded art, no filesystem fallback hit: the resolve comes
        // back None and the track must be negative-cached — a repeat
        // request triggers no further resolver I/O.
        let h = spawn_service(CoverSource::None, Ok(None));

        let path = PathBuf::from("/music/t1.mp3");
        h.service
            .request(TrackId::from_path(&path), path.clone(), SMALL);

        let results = poll_until(&h.service, 1);
        assert_eq!(results.len(), 1, "the artless resolve is still delivered");
        assert!(results[0].2.is_none(), "no cover found");
        assert_eq!(h.reader_calls.load(Ordering::SeqCst), 1);
        assert_eq!(h.loader_calls.load(Ordering::SeqCst), 1);

        // Repeat request for the same artless track: suppressed at intake.
        h.service.request(TrackId::from_path(&path), path, SMALL);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(
            h.reader_calls.load(Ordering::SeqCst),
            1,
            "negative cache did not suppress the tag read"
        );
        assert_eq!(
            h.loader_calls.load(Ordering::SeqCst),
            1,
            "negative cache did not suppress the cover load"
        );
        assert!(
            h.service.poll().is_empty(),
            "a suppressed request must not produce a second result"
        );
    }

    #[test]
    fn test_cover_worker_skips_embedded_art_while_read_embedded_is_off() {
        // The "Read embedded artwork" setting is off: the worker must not
        // even read the tags for art, and the loader must see the
        // filesystem fallback instead of the embedded payload.
        let reader_calls = Arc::new(AtomicUsize::new(0));
        let loader_calls = Arc::new(AtomicUsize::new(0));
        let seen = std::sync::Arc::new(Mutex::new(Vec::new()));
        let scratch = CoverScratch::new();
        let (service, worker) = CoverService::new(
            Box::new(SharedReader {
                source: CoverSource::Embedded(vec![1, 2, 3].into()),
                calls: Arc::clone(&reader_calls),
            }),
            Box::new(MockCoverLoader {
                seen: std::sync::Arc::clone(&seen),
                result: Ok(Some(test_image())),
                calls: Arc::clone(&loader_calls),
            }),
            Arc::new(scratch.cache()),
            Box::new(|| false),
            inert_stop_flag(),
        );
        std::thread::spawn(move || worker.run());

        let path = PathBuf::from("/music/t1.mp3");
        service.request(TrackId::from_path(&path), path, SMALL);
        let results = poll_until(&service, 1);

        assert_eq!(results.len(), 1, "the resolve still delivers");
        assert!(
            results[0].2.is_some(),
            "a filesystem fallback image still resolves"
        );
        assert_eq!(
            reader_calls.load(Ordering::SeqCst),
            0,
            "embedded art is off: the tags are never opened for art"
        );
        let seen = seen.lock().unwrap().clone();
        assert!(
            seen.iter()
                .all(|source| !matches!(source, CoverSource::Embedded(_))),
            "no embedded payload may reach the loader: {seen:?}"
        );
    }

    #[test]
    fn test_cover_duplicate_requests_while_unresolved_yield_one_resolve() {
        // Gate the loader so the first resolve is observably in-flight while
        // the duplicates arrive: this makes the dedup window deterministic
        // instead of racing thread scheduling.
        let (gate_tx, gate_rx) = crossbeam_channel::unbounded();
        let image = test_image();
        let h = spawn_with_gate(
            CoverSource::Embedded(vec![1, 2, 3].into()),
            Ok(Some(image)),
            Some(gate_rx),
        );

        let path = PathBuf::from("/music/t1.mp3");
        h.service
            .request(TrackId::from_path(&path), path.clone(), SMALL);

        // Wait until the resolve is definitively mid-flight...
        let start = Instant::now();
        while h.loader_calls.load(Ordering::SeqCst) < 1 && start.elapsed() < TIMEOUT {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(
            h.loader_calls.load(Ordering::SeqCst),
            1,
            "the first resolve never started"
        );

        // ...then fire rapid duplicates of the same (track, size).
        for _ in 0..3 {
            h.service
                .request(TrackId::from_path(&path), path.clone(), SMALL);
        }

        // Release the gate and let the worker settle completely.
        let _ = gate_tx.send(());
        std::thread::sleep(Duration::from_millis(100));

        let mut results = poll_until(&h.service, 1);
        results.extend(h.service.poll());
        assert_eq!(results.len(), 1, "one in-flight resolve, one polled result");
        assert!(results[0].2.is_some());
        assert_eq!(
            h.reader_calls.load(Ordering::SeqCst),
            1,
            "duplicates of an in-flight resolve must not re-read tags"
        );
        assert_eq!(
            h.loader_calls.load(Ordering::SeqCst),
            1,
            "duplicates of an in-flight resolve must not re-load"
        );
    }

    #[test]
    fn test_cover_negative_cache_evicts_oldest_and_allows_retry() {
        // Fill the bounded negative cache past capacity with distinct
        // artless tracks: the oldest entry must fall out, making THAT track
        // resolvable again while newer entries stay cached.
        let h = spawn_service(CoverSource::None, Ok(None));

        let track_path = |i: usize| PathBuf::from(format!("/music/t{i:02}.mp3"));
        for i in 0..=COVER_CACHE_CAP {
            let path = track_path(i);
            h.service.request(TrackId::from_path(&path), path, SMALL);
        }
        let first_round = poll_until(&h.service, COVER_CACHE_CAP + 1);
        assert_eq!(
            first_round.len(),
            COVER_CACHE_CAP + 1,
            "every artless resolve is delivered"
        );
        assert_eq!(
            h.reader_calls.load(Ordering::SeqCst),
            COVER_CACHE_CAP + 1,
            "each distinct track resolved exactly once"
        );

        // The oldest entry (t00) was evicted by the cap+1 insert: requesting
        // it again must re-resolve.
        let evicted_path = track_path(0);
        h.service
            .request(TrackId::from_path(&evicted_path), evicted_path, SMALL);
        let retry = poll_until(&h.service, 1);
        assert_eq!(retry.len(), 1, "the evicted track re-resolves");
        assert!(retry[0].2.is_none());
        assert_eq!(
            h.reader_calls.load(Ordering::SeqCst),
            COVER_CACHE_CAP + 2,
            "exactly one retry after eviction"
        );

        // A still-cached track remains suppressed. (The retry above pushed
        // t00 back in at the MRU end, which evicted the NEXT-oldest entry,
        // t01 — so t02 is the neighbor asserted here.)
        let cached_path = track_path(2);
        h.service
            .request(TrackId::from_path(&cached_path), cached_path, SMALL);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(
            h.reader_calls.load(Ordering::SeqCst),
            COVER_CACHE_CAP + 2,
            "non-evicted entries keep suppressing disk I/O"
        );
        assert!(h.service.poll().is_empty());
    }

    #[test]
    fn test_cover_poll_drains_all_completed_results_then_stays_empty() {
        let h = spawn_service(
            CoverSource::Embedded(vec![9, 9, 9].into()),
            Ok(Some(test_image())),
        );

        // Three distinct tracks, all resolvable.
        for i in 0..3 {
            let path = PathBuf::from(format!("/music/t{i}.mp3"));
            h.service.request(TrackId::from_path(&path), path, SMALL);
        }

        // Accumulate across polls until all three have drained.
        let results = poll_until(&h.service, 3);
        assert_eq!(results.len(), 3, "all three resolutions delivered");
        let mut ids: Vec<String> = results.iter().map(|(id, _, _)| id.0.clone()).collect();
        ids.sort();
        assert_eq!(
            ids,
            vec!["/music/t0.mp3", "/music/t1.mp3", "/music/t2.mp3"],
            "one result per track, keyed by TrackId"
        );
        assert!(results.iter().all(|(_, _, cover)| cover.is_some()));

        // Everything was delivered exactly once; nothing remains to poll.
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            h.service.poll().is_empty(),
            "poll must be empty once everything drained"
        );
    }

    #[test]
    fn test_same_track_at_a_different_size_is_a_separate_job() {
        // The dedup key is (track, size). Gate the loader so the first resolve
        // is observably in flight while the other requests arrive: a duplicate
        // of the same box must be suppressed, but a different box is a
        // separate job — the worker retains nothing decoded between them.
        let (gate_tx, gate_rx) = crossbeam_channel::unbounded();
        let h = spawn_with_gate(
            CoverSource::Embedded(vec![1, 2, 3].into()),
            Ok(Some(test_image())),
            Some(gate_rx),
        );

        let path = PathBuf::from("/music/t1.mp3");
        let id = TrackId::from_path(&path);
        h.service.request(id.clone(), path.clone(), SMALL);
        let start = Instant::now();
        while h.loader_calls.load(Ordering::SeqCst) < 1 && start.elapsed() < TIMEOUT {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(h.loader_calls.load(Ordering::SeqCst), 1);

        h.service.request(id.clone(), path.clone(), SMALL);
        h.service.request(id.clone(), path.clone(), LARGE);

        // One token each for the two jobs the gate is holding.
        let _ = gate_tx.send(());
        let _ = gate_tx.send(());

        let results = poll_until(&h.service, 2);
        let mut sizes: Vec<RequestedSize> = results.iter().map(|(_, size, _)| *size).collect();
        sizes.sort_by_key(|s| s.width);
        assert_eq!(
            sizes,
            vec![SMALL, LARGE],
            "each distinct (track, size) pair comes back exactly once"
        );
        assert_eq!(
            h.loader_calls.load(Ordering::SeqCst),
            2,
            "the duplicate box resolved once; the different box resolved again"
        );
        assert_eq!(
            h.reader_calls.load(Ordering::SeqCst),
            2,
            "a second size means a second re-read, not a re-serve from memory"
        );
        assert_eq!(
            h.loader_sizes.lock().unwrap().clone(),
            vec![SMALL, LARGE],
            "the requested box reaches the loader port, in request order"
        );
    }

    #[test]
    fn test_artless_track_is_skipped_at_every_requested_size() {
        // "No art" is a property of the track, not of the box: one negative
        // entry must suppress the track at a size never asked for before.
        let h = spawn_service(CoverSource::None, Ok(None));

        let path = PathBuf::from("/music/t1.mp3");
        let id = TrackId::from_path(&path);
        h.service.request(id.clone(), path.clone(), SMALL);
        assert_eq!(poll_until(&h.service, 1).len(), 1);

        h.service.request(id, path, LARGE);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(
            h.reader_calls.load(Ordering::SeqCst),
            1,
            "the track-wide negative cache must suppress a fresh size"
        );
        assert_eq!(h.loader_calls.load(Ordering::SeqCst), 1);
        assert!(
            h.service.poll().is_empty(),
            "a suppressed request must not produce a result"
        );
    }

    // --- Folder cover requests (folder-covers issue 02) ---------------------

    #[test]
    fn test_folder_cover_request_never_reads_audio_tags() {
        // The "Read embedded artwork" setting is ON and the reader would hand
        // back an embedded payload: a folder request must still open no tags,
        // because the toggle governs tag reads and a directory's cover is a
        // plain image file.
        let dir = tempfile::tempdir().unwrap();
        let h = spawn_service(
            CoverSource::Embedded(vec![1, 2, 3].into()),
            Ok(Some(test_image())),
        );

        h.service.request_folder(dir.path(), SMALL);

        let results = poll_until(&h.service, 1);
        assert_eq!(results.len(), 1, "the folder cover is delivered");
        assert_eq!(
            results[0].0,
            TrackId::from_path(dir.path()),
            "a folder reports back under its own directory path"
        );
        assert_eq!(results[0].1, SMALL);
        assert!(results[0].2.is_some(), "the folder's art arrives");
        assert_eq!(
            h.reader_calls.load(Ordering::SeqCst),
            0,
            "a folder request must not open a track's tags"
        );
        assert_eq!(h.loader_calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn test_artless_folder_is_negative_cached_by_its_own_directory() {
        let h = spawn_service(CoverSource::None, Ok(None));
        let covered = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();

        h.service.request_folder(covered.path(), SMALL);
        let results = poll_until(&h.service, 1);
        assert_eq!(results.len(), 1, "the artless answer is still delivered");
        assert!(results[0].2.is_none());
        assert_eq!(h.loader_calls.load(Ordering::SeqCst), 1);

        // The repeat is suppressed at intake: no second probe of the directory.
        h.service.request_folder(covered.path(), SMALL);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(
            h.loader_calls.load(Ordering::SeqCst),
            1,
            "the negative cache did not suppress the repeat folder probe"
        );
        assert!(
            h.service.poll().is_empty(),
            "a suppressed folder request must not produce a second result"
        );

        // The entry belongs to THAT directory: a different folder is a
        // different identity and resolves on its own.
        h.service.request_folder(other.path(), SMALL);
        assert_eq!(
            poll_until(&h.service, 1).len(),
            1,
            "an unrelated folder is not suppressed by another folder's miss"
        );
        assert_eq!(h.loader_calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn test_same_folder_at_a_different_size_is_a_separate_job() {
        // Folders share the `(identity, size)` dedup key with tracks: the
        // duplicate box is suppressed while the first is in flight, but another
        // box of the same folder is its own job.
        let (gate_tx, gate_rx) = crossbeam_channel::unbounded();
        let h = spawn_with_gate(CoverSource::None, Ok(Some(test_image())), Some(gate_rx));
        let dir = tempfile::tempdir().unwrap();

        h.service.request_folder(dir.path(), SMALL);
        let start = Instant::now();
        while h.loader_calls.load(Ordering::SeqCst) < 1 && start.elapsed() < TIMEOUT {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(h.loader_calls.load(Ordering::SeqCst), 1);

        h.service.request_folder(dir.path(), SMALL);
        h.service.request_folder(dir.path(), LARGE);

        let _ = gate_tx.send(());
        let _ = gate_tx.send(());

        let results = poll_until(&h.service, 2);
        let mut sizes: Vec<RequestedSize> = results.iter().map(|(_, size, _)| *size).collect();
        sizes.sort_by_key(|s| s.width);
        assert_eq!(sizes, vec![SMALL, LARGE], "one result per distinct box");
        assert_eq!(
            h.loader_calls.load(Ordering::SeqCst),
            2,
            "the duplicate box was suppressed; the other box was its own job"
        );
    }
}

// The Cover Resolver's own resolution rules, exercised at its public seam
// (`resolve`) over real tempdir fixtures. The filesystem fallback is one probe
// over one ordered candidate list, and every part of that contract is pinned
// here: the order, the case-insensitive match, the on-disk spelling a hit
// carries, and both ways a directory yields no art. Together they are what
// makes the shared-probe extraction (folder-covers issue 01) a refactor with a
// safety net rather than a hope — the Cover Service tests resolve paths that
// mostly do not exist on disk, so they never reach the walk.
mod cover_resolver_tests {
    use super::*;
    use crate::mocks::MockCoverLoader;
    use riff_backend::app::CoverResolver;
    use riff_backend::domain::CoverSource;
    use riff_infra::media::FileThumbnailCache;
    use riff_library::app::errors::LibraryError;
    use riff_library::app::traits::{AudioFormatInfo, MetadataReader, RequestedSize};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    /// Any box will do: the resolver only ever *names* the source, and the
    /// size travels through to the loader untouched.
    const BOX: RequestedSize = RequestedSize {
        width: 56,
        height: 56,
    };

    /// [`MetadataReader`] fake answering "no embedded art" for every track, so
    /// each resolve under test continues on to the filesystem fallback.
    struct NoEmbeddedArt {
        reads: Arc<AtomicUsize>,
    }

    impl MetadataReader for NoEmbeddedArt {
        fn read_cover_source(&self, _path: &Path) -> Result<CoverSource, LibraryError> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            Ok(CoverSource::None)
        }

        fn read_all(
            &self,
            _path: &Path,
        ) -> Result<(TrackMetadata, Duration, CoverSource, AudioFormatInfo), LibraryError> {
            Err(LibraryError::Io(
                "not exercised by CoverResolver".to_string(),
            ))
        }
    }

    /// Resolve a track parked at `track_in` with embedded art allowed but
    /// absent, returning the one source the loader was asked for.
    fn fallback_source(track_in: &Path) -> CoverSource {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let scratch = tempfile::tempdir().expect("a scratch directory");
        let resolver = CoverResolver::new(
            Box::new(NoEmbeddedArt {
                reads: Arc::new(AtomicUsize::new(0)),
            }),
            Box::new(MockCoverLoader {
                result: Ok(None),
                seen: Arc::clone(&seen),
                calls: Arc::new(AtomicUsize::new(0)),
            }),
            Arc::new(FileThumbnailCache::with_root(scratch.path().join("covers"))),
        );
        let resolved = resolver
            .resolve(track_in, true, BOX)
            .expect("a fallback probe must not fail the resolve");
        assert!(resolved.is_none(), "no source here has pixels to decode");
        let seen = seen.lock().unwrap().clone();
        assert_eq!(
            seen.len(),
            1,
            "one resolve hands the loader exactly one source"
        );
        seen[0].clone()
    }

    /// Create `<dir>/<name>` as an ordinary file and return its path.
    fn touch(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, b"placeholder bytes").unwrap();
        path
    }

    /// Assert the resolve landed on `name` in `dir`, and — just as load-bearing
    /// — that the path it reports is the one actually on disk.
    fn assert_picked(source: &CoverSource, dir: &Path, name: &str, why: &str) {
        let expected = dir.join(name);
        let actual = match source {
            CoverSource::Filesystem(path) => path.clone(),
            other => panic!("{why}, but the probe reported {other:?}"),
        };
        assert_eq!(
            actual, expected,
            "{why}, and a hit carries the on-disk entry's own path"
        );
    }

    fn assert_no_art(source: &CoverSource, why: &str) {
        assert!(
            matches!(source, CoverSource::None),
            "{why}, but got {source:?}"
        );
    }

    #[test]
    fn test_filesystem_fallback_reports_no_art_for_a_directory_without_candidates() {
        let dir = tempfile::tempdir().unwrap();
        let track = touch(dir.path(), "01 - track.mp3");
        touch(dir.path(), "notes.txt");
        touch(dir.path(), "Cover.AVI");
        assert_no_art(
            &fallback_source(&track),
            "a directory holding no candidate name ends in the no-art source",
        );
    }

    #[test]
    fn test_filesystem_fallback_reads_a_candidate_in_whatever_case_the_file_uses() {
        let dir = tempfile::tempdir().unwrap();
        let track = touch(dir.path(), "01 - track.mp3");
        touch(dir.path(), "COVER.JPG");
        // One assertion for the case-insensitive match and a second, from the
        // same call, for the spelling reported back: returning the lowercased
        // candidate instead would name a file that does not exist on a
        // case-sensitive filesystem.
        assert_picked(
            &fallback_source(&track),
            dir.path(),
            "COVER.JPG",
            "the probe matches case-insensitively",
        );
    }

    #[test]
    fn test_filesystem_fallback_picks_the_earliest_candidate_however_files_arrive() {
        let dir = tempfile::tempdir().unwrap();
        let track = touch(dir.path(), "01 - track.mp3");
        // Created alphabetically-first `album.jpg` so an implementation that
        // took the first file it *saw* would pick that; the candidate list puts
        // `cover` first, and an album carrying both must still show its cover.
        touch(dir.path(), "album.jpg");
        touch(dir.path(), "front.jpg");
        touch(dir.path(), "folder.jpg");
        touch(dir.path(), "cover.jpg");
        assert_picked(
            &fallback_source(&track),
            dir.path(),
            "cover.jpg",
            "candidate order beats directory order",
        );
    }

    #[test]
    fn test_filesystem_fallback_orders_the_rest_of_the_candidate_list() {
        let dir = tempfile::tempdir().unwrap();
        let track = touch(dir.path(), "01 - track.mp3");
        // The tail of the list, with the head absent: `folder` before `album`
        // before `front`, none of which is the alphabetical winner.
        touch(dir.path(), "front.jpg");
        touch(dir.path(), "album.png");
        touch(dir.path(), "folder.jpeg");
        assert_picked(
            &fallback_source(&track),
            dir.path(),
            "folder.jpeg",
            "the second candidate wins once the first is missing",
        );
    }

    #[test]
    fn test_filesystem_fallback_ignores_a_directory_named_like_a_candidate() {
        let dir = tempfile::tempdir().unwrap();
        let track = touch(dir.path(), "01 - track.mp3");
        std::fs::create_dir(dir.path().join("cover.jpg")).unwrap();
        assert_no_art(
            &fallback_source(&track),
            "only plain files are candidates; a subdirectory named cover.jpg is not art",
        );
    }

    #[test]
    fn test_filesystem_fallback_reports_no_art_when_the_directory_cannot_be_read() {
        // The track sits under a directory that does not exist: `read_dir`
        // fails, and the walk must go quiet rather than error — a track whose
        // folder has vanished is an artless track, not a failed resolve.
        let missing = std::env::temp_dir().join("riff-cover-resolver-absent-dir");
        let track = missing.join("01 - track.mp3");
        assert_no_art(
            &fallback_source(&track),
            "an unreadable directory is an artless track, not a failed resolve",
        );
    }

    // --- Folder resolution (folder-covers issue 02) -------------------------

    /// Resolve `dir` *as a folder*, returning the source the loader was handed
    /// and how many times the tags were opened on the way.
    fn folder_probe(dir: &Path) -> (CoverSource, usize) {
        let reads = Arc::new(AtomicUsize::new(0));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let scratch = tempfile::tempdir().expect("a scratch directory");
        let resolver = CoverResolver::new(
            Box::new(NoEmbeddedArt {
                reads: Arc::clone(&reads),
            }),
            Box::new(MockCoverLoader {
                result: Ok(None),
                seen: Arc::clone(&seen),
                calls: Arc::new(AtomicUsize::new(0)),
            }),
            Arc::new(FileThumbnailCache::with_root(scratch.path().join("covers"))),
        );
        let resolved = resolver
            .resolve_folder(dir, BOX)
            .expect("a folder with no cover is an artless answer, not an error");
        assert!(resolved.is_none(), "the fake loader has no pixels");
        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 1, "one folder probe, one load attempt");
        (seen[0].clone(), reads.load(Ordering::SeqCst))
    }

    #[test]
    fn test_folder_cover_is_the_directorys_own_cover_file() {
        let dir = tempfile::tempdir().unwrap();
        // A track in the directory would fall back to `cover.jpg`; the folder
        // row must read the directory it IS, not any track inside it.
        touch(dir.path(), "01 - track.mp3");
        let (source, _) = folder_probe(dir.path());
        assert_no_art(&source, "a bare directory has no folder cover");

        touch(dir.path(), "Cover.PNG");
        let (source, reads) = folder_probe(dir.path());
        assert_picked(
            &source,
            dir.path(),
            "Cover.PNG",
            "the folder probe matches its candidate case-insensitively",
        );
        assert_eq!(
            reads, 0,
            "a folder cover is a plain image file: no audio tags are ever opened"
        );
    }

    #[test]
    fn test_folder_cover_list_is_narrower_than_the_tracks() {
        let dir = tempfile::tempdir().unwrap();
        // Every name a track would accept, none a folder shows. The folder tile
        // is the directory's own `cover.*`, so a `folder.jpg` sidecar — which
        // IS that album's cover for every track inside — stays invisible here.
        for name in ["folder.jpg", "album.jpg", "front.png", "cover.gif"] {
            touch(dir.path(), name);
        }
        let (source, _) = folder_probe(dir.path());
        assert_no_art(
            &source,
            "only cover.jpg / cover.jpeg / cover.png are folder covers",
        );
    }
}

/// The sixth Session Projection: user playlists read through the seam
/// (ADR 0002). These tests drive `SessionViews` against a real `SQLite`
/// scratch store at the infra seam — the same house pattern as the store
/// tests — because the property under test is that committed store
/// mutations show up on the next view call with zero caller action.
mod playlist_projection_tests {
    use super::*;
    use riff_backend::app::errors::StoreError;
    use riff_backend::app::store::{LibraryMutationStore, PlaylistEntry, PlaylistStore};
    use riff_infra::store::SqliteStore;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Counting [`PlaylistStore`] decorator: delegates everything to the
    /// real store handle while counting playlist-list and entry-list reads, so
    /// tests can tell "served from cache" apart from "hit the store" — and, for
    /// an empty list, "answered once" apart from "requeried every call".
    struct CountingPlaylistStore {
        inner: SqliteStore,
        entry_loads: Arc<AtomicUsize>,
        list_loads: Arc<AtomicUsize>,
    }

    impl CountingPlaylistStore {
        fn new(inner: SqliteStore) -> (Self, Arc<AtomicUsize>, Arc<AtomicUsize>) {
            let entry_loads = Arc::new(AtomicUsize::new(0));
            let list_loads = Arc::new(AtomicUsize::new(0));
            (
                Self {
                    inner,
                    entry_loads: Arc::clone(&entry_loads),
                    list_loads: Arc::clone(&list_loads),
                },
                entry_loads,
                list_loads,
            )
        }
    }

    impl PlaylistStore for CountingPlaylistStore {
        /// The wrapped store's own session playlist generation — the same
        /// counter the store bumps when a mutation commits through the
        /// counting wrapper or any of its clones.
        fn playlist_generation(&self) -> riff_backend::app::store::StoreGeneration {
            self.inner.playlist_generation()
        }

        fn load_playlists(&self) -> Result<Vec<Playlist>, StoreError> {
            self.list_loads.fetch_add(1, Ordering::SeqCst);
            self.inner.load_playlists()
        }

        fn load_playlist_entries(&self, id: &PlaylistId) -> Result<Vec<PlaylistEntry>, StoreError> {
            self.entry_loads.fetch_add(1, Ordering::SeqCst);
            self.inner.load_playlist_entries(id)
        }

        fn create_playlist(
            &mut self,
            name: &str,
            initial_tracks: &[TrackId],
        ) -> Result<PlaylistId, StoreError> {
            self.inner.create_playlist(name, initial_tracks)
        }

        fn rename_playlist(&mut self, id: &PlaylistId, new_name: &str) -> Result<bool, StoreError> {
            self.inner.rename_playlist(id, new_name)
        }

        fn delete_playlist(&mut self, id: &PlaylistId) -> Result<bool, StoreError> {
            self.inner.delete_playlist(id)
        }

        fn add_playlist_entry(
            &mut self,
            id: &PlaylistId,
            track: &TrackId,
        ) -> Result<bool, StoreError> {
            self.inner.add_playlist_entry(id, track)
        }

        fn remove_playlist_entries(
            &mut self,
            id: &PlaylistId,
            track: &TrackId,
        ) -> Result<bool, StoreError> {
            self.inner.remove_playlist_entries(id, track)
        }

        fn reorder_playlist_entries(
            &mut self,
            id: &PlaylistId,
            ordered: &[TrackId],
        ) -> Result<bool, StoreError> {
            self.inner.reorder_playlist_entries(id, ordered)
        }
    }

    /// One scratch Application Store plus a `SessionViews` wired to it
    /// through clones of the real store handle, with one clone kept out for
    /// seeding and direct store mutations.
    struct Scratch {
        /// Keeps the scratch database (and the seeded audio files) alive for
        /// the whole test; read by `seed_track` for file placement.
        dir: tempfile::TempDir,
        shared: SqliteStore,
        mutations: SqliteStore,
        views: riff_backend::app::views::SessionViews,
        entry_loads: Arc<AtomicUsize>,
        list_loads: Arc<AtomicUsize>,
    }

    impl Scratch {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let db_path = dir.path().join("riff.sqlite3");
            let (changes_tx, _changes_rx) =
                crossbeam_channel::unbounded::<riff_backend::app::store::StoreChanged>();
            let store = SqliteStore::open_and_migrate(&db_path, changes_tx)
                .expect("fresh store must open and migrate");
            let mutations = store.clone();
            let (playlist_queries, entry_loads, list_loads) =
                CountingPlaylistStore::new(mutations.clone());
            let views = riff_backend::app::views::SessionViews::new(
                Box::new(store.clone()),
                Box::new(playlist_queries),
                Box::new(store.clone()),
                Box::new(store.clone()),
            );
            Self {
                dir,
                shared: store,
                mutations,
                views,
                entry_loads,
                list_loads,
            }
        }

        /// How often the seam read playlist entries through the store.
        fn entry_loads(&self) -> usize {
            self.entry_loads.load(Ordering::SeqCst)
        }

        /// How often the seam read the playlist LIST through the store.
        fn list_loads(&self) -> usize {
            self.list_loads.load(Ordering::SeqCst)
        }

        /// Create a real audio file on disk and index it into the Library,
        /// so the entry resolution's filesystem check passes.
        fn seed_track(&mut self, name: &str) -> Track {
            let path = self.dir.path().join(name);
            std::fs::write(&path, b"fake audio bytes").expect("scratch file writes");
            let track = crate::test_utils::create_test_track_with_metadata(
                &path.to_string_lossy(),
                &path.to_string_lossy(),
                "Artist",
                name,
                "Album",
            );
            self.shared
                .apply_scan_batch(std::slice::from_ref(&track))
                .expect("seed scan commits");
            track
        }
    }

    #[test]
    fn test_initial_fetch_serves_seeded_playlists_and_resolved_rows() {
        let mut scratch = Scratch::new();
        let t1 = scratch.seed_track("one.mp3");
        let dangling = TrackId("f:\\nowhere\\gone.mp3".to_string());
        let pid = scratch
            .mutations
            .create_playlist("Focus Mix", &[t1.id.clone(), dangling.clone()])
            .expect("create works");

        // First call fetches through the store: the seeded playlist list...
        let playlists = scratch.views.playlists();
        assert_eq!(playlists.len(), 1, "the seeded playlist is listed");
        assert_eq!(playlists[0].id, pid);
        assert_eq!(playlists[0].name, "Focus Mix");

        // ...and its ready-to-render rows: the known track resolves with
        // metadata and a valid verdict; the dangling reference stays listed
        // as (id, None, false) per ADR 0001.
        let view = scratch
            .views
            .playlist_view(&pid)
            .expect("known id yields a view");
        assert_eq!(view.rows.len(), 2, "dangling entries stay listed");
        assert_eq!(view.rows[0].0, t1.id);
        assert_eq!(
            view.rows[0].1.as_ref().map(|track| track.id.clone()),
            Some(t1.id.clone()),
            "the Library-known track resolves"
        );
        assert!(view.rows[0].2, "the seeded file exists so the row is valid");
        assert_eq!(view.rows[1].0, dangling);
        assert!(view.rows[1].1.is_none(), "unknown tracks resolve to None");
        assert!(!view.rows[1].2, "a dangling reference is flagged invalid");
        assert_eq!(
            view.valid_ids.as_ref(),
            std::slice::from_ref(&t1.id),
            "only playable ids make valid_ids"
        );
    }

    #[test]
    fn test_valid_ids_are_the_playable_entries_ids_in_playlist_order() {
        let mut scratch = Scratch::new();
        let first = scratch.seed_track("first.mp3");
        let vanished = scratch.seed_track("vanished.mp3");
        let second = scratch.seed_track("second.mp3");
        let never_scanned = TrackId("f:\\nowhere\\gone.mp3".to_string());

        // Two ways an entry cannot play: the Library lost it, or its file
        // vanished after it was indexed. Both stay listed (ADR 0001); only
        // the survivors reach `valid_ids`, and they keep the playlist's order
        // rather than compacting to the front of the list.
        std::fs::remove_file(scratch.dir.path().join("vanished.mp3")).expect("the file vanishes");
        let pid = scratch
            .mutations
            .create_playlist(
                "Focus Mix",
                &[
                    first.id.clone(),
                    vanished.id.clone(),
                    never_scanned.clone(),
                    second.id.clone(),
                ],
            )
            .expect("create works");

        let view = scratch
            .views
            .playlist_view(&pid)
            .expect("known id yields a view");

        assert_eq!(
            view.valid_ids.as_ref(),
            &[first.id.clone(), second.id.clone()],
            "valid_ids keeps only the playable entries, in playlist order"
        );
        let row_ids: Vec<TrackId> = view.rows.iter().map(|(id, _, _)| id.clone()).collect();
        assert_eq!(
            row_ids,
            vec![
                first.id.clone(),
                vanished.id.clone(),
                never_scanned.clone(),
                second.id.clone(),
            ],
            "entries stay listed whether or not they can play"
        );
        let verdicts: Vec<bool> = view.rows.iter().map(|(_, _, valid)| *valid).collect();
        assert_eq!(
            verdicts,
            vec![true, false, false, true],
            "each row carries its own playability verdict"
        );
        assert!(
            view.rows[2].1.is_none(),
            "an entry the Library lost resolves to None"
        );
        assert!(
            view.rows[1].1.is_some(),
            "a vanished file is still Library-known"
        );
    }

    #[test]
    fn an_empty_playlist_list_is_answered_once_and_not_requeried() {
        // "Loaded, and there are none" is an answer, not a miss. If the cache
        // reported the empty list as unloaded, the sidebar would requery the
        // store on every call at the same generation.
        let mut scratch = Scratch::new();

        assert!(
            scratch.views.playlists().is_empty(),
            "a cold store has no playlists"
        );
        assert_eq!(scratch.list_loads(), 1, "the first call read once");

        assert!(scratch.views.playlists().is_empty());
        assert!(scratch.views.playlists().is_empty());
        assert_eq!(
            scratch.list_loads(),
            1,
            "an empty list is served from cache, not requeried per call"
        );

        // The cache still answers a real change on the next call.
        scratch
            .mutations
            .create_playlist("Focus Mix", &[])
            .expect("create commits");
        assert_eq!(
            scratch.views.playlists().len(),
            1,
            "a committed create shows up the next call, with zero caller action"
        );
    }

    #[test]
    fn test_store_mutations_appear_on_the_next_call_with_zero_caller_action() {
        let mut scratch = Scratch::new();
        let t1 = scratch.seed_track("one.mp3");
        let t2 = scratch.seed_track("two.mp3");
        let pid = scratch
            .mutations
            .create_playlist("Gym", std::slice::from_ref(&t1.id))
            .expect("create works");

        // Warm both projections at the current generation.
        let first = scratch
            .views
            .playlist_view(&pid)
            .expect("known id yields a view");
        assert_eq!(first.rows.len(), 1);
        let _ = scratch.views.playlists();

        // Mutate through the store directly — no invalidation call, no cache
        // clearing, nothing but the committed mutations.
        assert!(
            scratch.mutations.add_playlist_entry(&pid, &t2.id).unwrap(),
            "the add commits"
        );
        assert!(
            scratch
                .mutations
                .reorder_playlist_entries(&pid, &[t2.id.clone(), t1.id.clone()])
                .unwrap(),
            "the reorder commits"
        );
        assert!(
            scratch.mutations.rename_playlist(&pid, "Workout").unwrap(),
            "the rename commits"
        );

        // The very next reads reflect the committed state.
        let playlists = scratch.views.playlists();
        assert_eq!(playlists[0].name, "Workout", "the rename is visible");
        assert_eq!(
            playlists[0].tracks,
            vec![t2.id.clone(), t1.id.clone()],
            "the reorder is visible"
        );

        let view = scratch
            .views
            .playlist_view(&pid)
            .expect("known id yields a view");
        assert_eq!(view.rows.len(), 2, "the added entry is visible");
        assert_eq!(view.rows[0].0, t2.id, "rows follow the new order");
        assert_eq!(view.rows[1].0, t1.id);
        assert_eq!(
            view.valid_ids.as_ref(),
            &[t2.id.clone(), t1.id.clone()],
            "valid_ids follow the new order too"
        );
    }

    #[test]
    fn test_unknown_playlist_id_yields_none_without_a_third_method() {
        let mut scratch = Scratch::new();
        let t1 = scratch.seed_track("one.mp3");
        let pid = scratch
            .mutations
            .create_playlist("Known", std::slice::from_ref(&t1.id))
            .expect("create works");

        assert!(
            scratch.views.playlist_view(&pid).is_some(),
            "a known id yields a view"
        );

        // An unknown id answers None — and never touches the entry loader,
        // the playlists list alone decides membership.
        let loads_before = scratch.entry_loads();
        let unknown = PlaylistId("playlist-does-not-exist".to_string());
        assert!(scratch.views.playlist_view(&unknown).is_none());
        assert_eq!(
            scratch.entry_loads(),
            loads_before,
            "unknown ids resolve without querying entries"
        );
    }
}

// Playback Coordinator (CONTEXT.md): applies Playback Updates to session
// state and owns playback continuation. These tests drive the synchronous
// core (`PlaybackCoordinator::apply_update`) directly — no threads, no real
// store — over the shared recording mocks.
mod playback_coordinator_tests {
    use super::*;
    use crate::mocks::MockLibraryMutationStore;
    use crossbeam_channel::{Receiver, unbounded};
    use riff_backend::app::playback_coordinator::PlaybackCoordinator;
    use riff_backend::domain::messages::{CommonKey, DetailMessage};

    /// One wired coordinator plus every handle a test inspects: the shared
    /// playback session, the command receiver (what the engine would receive),
    /// the playback-error notice receiver (what the seam would receive), and
    /// the mutation recordings.
    struct Harness {
        state: Arc<Mutex<PlaybackSession>>,
        cmd_rx: Receiver<PlaybackCommand>,
        notice_rx: Receiver<DetailMessage>,
        mutations: MockLibraryMutationStore,
        coordinator: PlaybackCoordinator,
    }

    /// Wire a harness whose queue holds `ids` with `current_index` and
    /// `repeat` preset. No threads: tests call `apply_update` directly. The
    /// update channel stays empty (its sender drops immediately) because the
    /// core is driven by hand.
    fn harness(ids: &[&str], current_index: Option<usize>, repeat: RepeatMode) -> Harness {
        let state = Arc::new(Mutex::new(PlaybackSession::default()));
        {
            let mut locked = state.lock_or_recover();
            locked.queue =
                PlaybackQueue::new(ids.iter().map(|id| TrackId((*id).to_string())).collect());
            locked.queue.current_index = current_index;
            locked.queue.repeat = repeat;
        }
        let (cmd_tx, cmd_rx) = unbounded();
        let (notice_tx, notice_rx) = unbounded();
        let mutations = MockLibraryMutationStore::new();
        let coordinator = PlaybackCoordinator::new(
            state.clone(),
            unbounded().1,
            cmd_tx,
            Box::new(mutations.clone()),
            notice_tx,
        );
        Harness {
            state,
            cmd_rx,
            notice_rx,
            mutations,
            coordinator,
        }
    }

    #[test]
    fn test_playback_coordinator_commits_history_before_advancing() {
        let mut h = harness(&["a.mp3", "b.mp3"], Some(0), RepeatMode::None);

        h.coordinator.apply_update(PlaybackUpdate::TrackEnded);

        // The recorded play is the track that WAS current at commit time —
        // proof the store commit happened BEFORE the advance moved the index.
        let played = h.mutations.played();
        assert_eq!(played.len(), 1, "exactly one play commits");
        assert_eq!(
            played[0].0,
            TrackId("a.mp3".to_string()),
            "the finished track is committed, not the advanced-to one"
        );

        // ...and only then did the queue advance onto the next track.
        assert_eq!(
            h.state.lock_or_recover().queue.current_index,
            Some(1),
            "the queue advances after the commit"
        );

        // The engine was told to play the advanced-to track.
        assert_eq!(
            h.cmd_rx.recv().expect("a Play command follows"),
            PlaybackCommand::Play(TrackId("b.mp3".to_string()))
        );
    }

    #[test]
    fn test_playback_coordinator_repeat_one_replays_current_without_advancing() {
        let mut h = harness(&["a.mp3", "b.mp3"], Some(0), RepeatMode::One);

        h.coordinator.apply_update(PlaybackUpdate::TrackEnded);

        // History still commits for the finished track...
        let played = h.mutations.played();
        assert_eq!(played.len(), 1, "repeat-one still records the play");
        assert_eq!(played[0].0, TrackId("a.mp3".to_string()));

        // ...the queue index deliberately does NOT move...
        assert_eq!(
            h.state.lock_or_recover().queue.current_index,
            Some(0),
            "repeat-one never advances the queue index"
        );

        // ...and the SAME track is re-sent for playback; the engine's dedup
        // guard swallows this no-op if gapless handoff already happened.
        assert_eq!(
            h.cmd_rx
                .recv()
                .expect("repeat-one re-plays the current track"),
            PlaybackCommand::Play(TrackId("a.mp3".to_string()))
        );
    }

    #[test]
    fn test_playback_coordinator_advance_past_last_stops_without_play() {
        let mut h = harness(&["a.mp3"], Some(0), RepeatMode::None);

        h.coordinator.apply_update(PlaybackUpdate::TrackEnded);

        // Nothing follows the last track: no Play command reaches the engine...
        assert!(
            h.cmd_rx.try_recv().is_err(),
            "no Play command when nothing follows"
        );

        // ...and playback stops.
        assert_eq!(
            h.state.lock_or_recover().playback_state,
            PlaybackState::Stopped
        );
    }

    #[test]
    fn test_playback_coordinator_error_sets_stopped_and_emits_typed_notice() {
        let mut h = harness(&["a.mp3"], Some(0), RepeatMode::None);

        h.coordinator
            .apply_update(PlaybackUpdate::Error(DetailMessage::new(
                CommonKey::DecodeError,
                "boom",
            )));

        {
            let locked = h.state.lock_or_recover();
            assert_eq!(locked.playback_state, PlaybackState::Stopped);
        }
        // Instead the error surfaces as a notice over the event inbox's channel
        // as a key plus the bare detail.
        assert_eq!(
            h.notice_rx.try_recv(),
            Ok(DetailMessage::new(CommonKey::DecodeError, "boom")),
            "the keyed detail reaches the notice channel unchanged"
        );
    }

    #[test]
    fn test_playback_coordinator_track_changed_updates_current_index_by_id() {
        let mut h = harness(&["a.mp3", "b.mp3", "c.mp3"], Some(0), RepeatMode::None);

        h.coordinator
            .apply_update(PlaybackUpdate::TrackChanged(TrackId("c.mp3".to_string())));

        // The index relocates by identity lookup, not by stepping.
        assert_eq!(h.state.lock_or_recover().queue.current_index, Some(2));
    }
}

/// The one generic generation-keyed cache behind every Session Projection
/// (ADR 0002). These property tests pin the primitive ONCE so the
/// per-projection suites stay thin descriptor/mapping smokes: a fresh load
/// stamps the observed epoch, an epoch move (or key change) drops the entry,
/// and a failed load — which by contract never reaches `store`/`slot` —
/// leaves the stale-but-present value readable for the retry.
mod generation_cache_tests {
    use riff_backend::app::store::StoreGeneration;
    use riff_persistence::store::GenerationCache;

    #[test]
    fn test_fresh_load_stamps_the_observed_epoch() {
        let counter = StoreGeneration::new();
        let mut cache = GenerationCache::<String, i32>::new(counter.clone());

        // A fresh cache holds nothing at any epoch.
        let epoch = counter.current();
        assert!(!cache.loaded_at(epoch), "a new cache starts empty");
        assert!(cache.peek().is_none());

        // Committing a load stamps exactly the observed epoch and key.
        cache.store(epoch, "k".to_string(), 7);
        assert!(cache.loaded_at(epoch));
        assert!(cache.holds(epoch, &"k".to_string()));
        assert_eq!(cache.peek(), Some(&7));
    }

    #[test]
    fn test_epoch_move_drops_the_entry_and_slot_reinitializes() {
        let counter = StoreGeneration::new();
        let mut cache = GenerationCache::<(), i32>::new(counter.clone());
        let epoch = counter.current();
        cache.store(epoch, (), 7);

        // A committed mutation bumps the counter: nothing holds at the NEW
        // observed epoch, while the entry keeps its old stamp readable for
        // the stale-but-present fallback.
        counter.bump();
        let moved = counter.current();
        assert_ne!(moved, epoch);
        assert!(
            !cache.loaded_at(moved),
            "nothing counts as loaded at the new epoch yet"
        );
        assert!(
            cache.loaded_at(epoch),
            "the entry still remembers the epoch it was loaded at"
        );

        // The commit step for the new epoch hands out a FRESH default slot:
        // the previous generation's value must not leak through.
        let slot = cache.slot(moved, &());
        assert_eq!(*slot, 0, "the stale value is dropped, not served");
        *slot = 42;
        assert_eq!(cache.peek(), Some(&42));
        assert!(cache.loaded_at(moved));
    }

    #[test]
    fn test_key_change_at_the_same_epoch_resets_the_slot() {
        let counter = StoreGeneration::new();
        let mut cache = GenerationCache::<String, Vec<i32>>::new(counter.clone());
        let epoch = counter.current();
        cache.store(epoch, "a".to_string(), vec![1]);

        // Same epoch, different key: not a hit, and the slot reinitializes.
        assert!(!cache.holds(epoch, &"b".to_string()));
        let slot = cache.slot(epoch, &"b".to_string());
        assert!(
            slot.is_empty(),
            "entries are keyed: another key never sees the first key's rows"
        );
    }

    #[test]
    fn test_failed_load_keeps_the_stale_value_readable_for_the_retry() {
        let counter = StoreGeneration::new();
        let mut cache = GenerationCache::<(), String>::new(counter.clone());
        let epoch = counter.current();
        cache.store(epoch, (), "good".to_string());

        // A failed load touches nothing (the loader's `?` returns before any
        // store/slot call), so after the bump the stale-but-present value…
        counter.bump();
        let moved = counter.current();
        assert_eq!(
            cache.peek(),
            Some(&"good".to_string()),
            "stale-but-present beats blank while the caller retries"
        );

        // …survives until the successful retry commits over it.
        cache.store(moved, (), "reloaded".to_string());
        assert_eq!(cache.peek(), Some(&"reloaded".to_string()));
    }

    #[test]
    fn test_invalidate_drops_whatever_is_cached() {
        let counter = StoreGeneration::new();
        let mut cache = GenerationCache::<(), i32>::new(counter.clone());
        let epoch = counter.current();
        cache.store(epoch, (), 6);

        // invalidate clears unconditionally.
        cache.invalidate();
        assert_eq!(cache.peek(), None);
        assert!(!cache.loaded_at(epoch));
    }
}

// --- Preferences: the Settings round-trip (hydrate + diff commit) -----------
//
// A preference change is durable by construction: `Preferences::hydrate`
// loads the stored Settings into both sessions once at startup and seeds
// the last-committed snapshot, and `commit_if_changed` at frame end saves
// exactly when the sessions drifted from that snapshot. These tests pin the
// diff semantics over the recording mock store.

// --- Library Paths: one module owns the five facts -------------------------
//
// A Library Path is not a string: it is the path, its Readiness, its Watch
// State, its running filesystem watcher, and its rows in the Application
// Store. These tests drive the module's own interface over the recording
// store mocks; the real-SQLite coherence test below is what proves a retired
// root leaves no Watch State row behind.
mod library_path_tests {
    use super::*;
    use crate::mocks::{
        MockFilesystemWatch, MockLibraryMutationStore, MockLibraryQueryStore, MockMetadataReader,
        MockSettingsStore, SettingsCall,
    };
    use riff_backend::app::library_paths::LibraryPaths;
    use riff_backend::app::scan_service::ScanService;
    use riff_backend::app::state::{LibraryStatus, WatchState};
    use riff_backend::app::store::{LibraryMutationStore, Settings, SettingsStore};
    use std::collections::HashMap;
    use std::path::Path;

    /// A root that exists on disk, canonicalized and peeled the way a real
    /// registration stores it (the plain spelling, never Windows' verbatim
    /// `\\?\` form).
    fn root(dir: &Path, name: &str) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::create_dir_all(&path).unwrap();
        let canonical = std::fs::canonicalize(path).unwrap();
        std::path::PathBuf::from(riff_backend::app::peel_verbatim_prefix(
            &canonical.to_string_lossy(),
        ))
    }

    /// A [`LibraryPaths`] with the recording watch adapter and a scan front
    /// end installed. Its scan service is never started: watching a root does
    /// not scan it, which is one of the properties pinned here. A test that
    /// needs the "no watcher" shape simply installs no pair.
    fn watching_through(watch: MockFilesystemWatch) -> LibraryPaths {
        let (scans, _worker) = ScanService::new(
            Box::new(MockMetadataReader::default()),
            Box::new(MockLibraryQueryStore::default()),
            Box::new(MockLibraryMutationStore::new()),
            Arc::new(riff_library::test_support::AlwaysAvailable),
            riff_load_balancer::app::cancel_token::CancelToken::new(),
            riff_load_balancer::app::work_budget::WorkBudget::default(),
            crate::inert_stop_flag(),
            move |_path, _cancel, _budget| Vec::new(),
        );
        let mut paths = LibraryPaths::default();
        paths.install_watcher(Some(Box::new(watch)), scans);
        paths
    }

    #[test]
    fn registering_a_root_records_its_path_and_readiness_and_persists_once() {
        let dir = tempfile::tempdir().unwrap();
        let first = root(dir.path(), "music");
        let mut paths = LibraryPaths::default();
        let mut store = MockSettingsStore::default();

        paths.register(first.clone(), &mut store);

        assert_eq!(paths.paths(), vec![first.clone()]);
        assert_eq!(
            paths.readiness(&first),
            LibraryStatus::Idle,
            "a new root has a readiness slot, empty until a scan reports into it"
        );
        assert_eq!(
            store.state.library_paths,
            vec![first.clone()],
            "the path row is committed"
        );
        assert_eq!(
            store.calls,
            vec![SettingsCall::LibraryPaths],
            "registering persists the path list and writes nothing else"
        );
    }

    #[test]
    fn registering_a_known_root_changes_nothing_and_saves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let first = root(dir.path(), "music");
        let mut paths = LibraryPaths::default();
        let mut store = MockSettingsStore::default();
        paths.register(first.clone(), &mut store);
        store.calls.clear();

        // The same folder picked twice (the duplicate the UI guards today).
        paths.register(first.clone(), &mut store);

        assert_eq!(paths.paths(), vec![first]);
        assert!(
            store.calls.is_empty(),
            "a no-op registration must not rewrite the store"
        );
    }

    #[test]
    fn registering_does_not_start_a_scan_or_a_watcher() {
        let dir = tempfile::tempdir().unwrap();
        let first = root(dir.path(), "music");
        let watch = MockFilesystemWatch::default();
        let mut paths = watching_through(watch.clone());
        let mut store = MockSettingsStore::default();

        paths.register(first.clone(), &mut store);

        assert!(
            watch.watched().is_empty(),
            "registering a root does not start following it"
        );
    }

    #[test]
    fn retiring_a_root_removes_every_fact_and_stops_following_it() {
        let dir = tempfile::tempdir().unwrap();
        let kept = root(dir.path(), "soundtrack");
        let gone = root(dir.path(), "music");
        let watch = MockFilesystemWatch::default();
        let mut paths = watching_through(watch.clone());
        let mut store = MockSettingsStore::default();
        let mut mutations = MockLibraryMutationStore::new();
        paths.register(kept.clone(), &mut store);
        paths.register(gone.clone(), &mut store);
        paths.set_watch(&gone, true, &mut store);

        paths.retire(&gone, &mut store, &mut mutations);

        assert_eq!(
            paths.paths(),
            vec![kept],
            "the retired root is off the list"
        );
        assert_eq!(
            paths.readiness(&gone),
            LibraryStatus::Idle,
            "and its readiness slot is gone with it"
        );
        assert_eq!(
            paths.watch_state(&gone),
            WatchState::Disabled,
            "and its Watch State is retired too — the fact-set moves as one"
        );
        assert_eq!(
            watch.unwatched(),
            vec![gone.clone()],
            "the live watcher stops following the deleted root"
        );
        assert_eq!(
            mutations.removals(),
            vec![gone],
            "the root's tracks and path row go through the mutation store"
        );
    }

    #[test]
    fn retiring_writes_the_paths_row_before_the_watch_states_row() {
        let dir = tempfile::tempdir().unwrap();
        let gone = root(dir.path(), "music");
        let watch = MockFilesystemWatch::default();
        let mut paths = watching_through(watch.clone());
        let mut store = MockSettingsStore::default();
        let mut mutations = MockLibraryMutationStore::new();
        paths.register(gone.clone(), &mut store);
        paths.set_watch(&gone, true, &mut store);
        assert_eq!(paths.watch_state(&gone), WatchState::Enabled);
        store.calls.clear();

        paths.retire(&gone, &mut store, &mut mutations);

        assert_eq!(
            store.calls,
            vec![SettingsCall::LibraryPaths, SettingsCall::WatchStates],
            "two writes in the named order: the surviving dangling case is a Watch State \
             with no path, which the next save rewrites away"
        );
        assert!(
            store.state.watch_states.is_empty(),
            "the retired root's Watch State row is not re-persisted"
        );
    }

    #[test]
    fn retiring_a_root_without_a_watcher_still_drops_its_persisted_watch_state() {
        // The live defect: the old removal site left the in-memory Watch
        // State behind, and the store's delete-all-then-reinsert resurrected
        // the orphan on the next toggle.
        let dir = tempfile::tempdir().unwrap();
        let gone = root(dir.path(), "music");
        let mut paths = LibraryPaths::default();
        let mut store = MockSettingsStore::default();
        let mut mutations = MockLibraryMutationStore::new();
        paths.register(gone.clone(), &mut store);
        paths.set_watch(&gone, true, &mut store);
        assert!(
            store.state.watch_states.contains_key(&gone),
            "the state was persisted before the removal"
        );

        paths.retire(&gone, &mut store, &mut mutations);

        assert!(
            !store.state.watch_states.contains_key(&gone),
            "and is gone from the store afterwards"
        );
    }

    #[test]
    fn watching_one_root_persists_the_whole_map_in_one_save() {
        let dir = tempfile::tempdir().unwrap();
        let first = root(dir.path(), "one");
        let second = root(dir.path(), "two");
        let watch = MockFilesystemWatch::default();
        let mut paths = watching_through(watch.clone());
        let mut store = MockSettingsStore::default();
        paths.register(first.clone(), &mut store);
        paths.register(second.clone(), &mut store);
        store.calls.clear();

        paths.set_watch(&first, true, &mut store);

        assert_eq!(paths.watch_state(&first), WatchState::Enabled);
        assert_eq!(
            paths.watch_state(&second),
            WatchState::Disabled,
            "the other root is untouched"
        );
        assert_eq!(
            store.calls,
            vec![SettingsCall::WatchStates],
            "one mutation, one durable write"
        );
    }

    #[test]
    fn a_watch_start_that_fails_degrades_to_a_warning_and_still_persists() {
        let dir = tempfile::tempdir().unwrap();
        let gone = root(dir.path(), "music");
        let mut paths = LibraryPaths::default();
        let mut store = MockSettingsStore::default();
        paths.register(gone.clone(), &mut store);

        paths.set_watch(&gone, true, &mut store);

        assert!(
            matches!(paths.watch_state(&gone), WatchState::Warning(_)),
            "no watcher in this process is a warning, not a crash"
        );
        assert!(
            store.state.watch_states.contains_key(&gone),
            "the warning is persisted like any other state"
        );
    }

    #[test]
    fn watching_every_root_is_one_batch_and_one_save() {
        let dir = tempfile::tempdir().unwrap();
        let roots: Vec<_> = ["a", "b", "c"]
            .iter()
            .map(|name| root(dir.path(), name))
            .collect();
        let watch = MockFilesystemWatch::default();
        let mut paths = watching_through(watch.clone());
        let mut store = MockSettingsStore::default();
        for path in &roots {
            paths.register(path.clone(), &mut store);
        }
        store.calls.clear();

        paths.set_watching_for_all(true, &mut store);

        assert_eq!(watch.watched().len(), 3, "every root is followed");
        assert_eq!(
            store.calls,
            vec![SettingsCall::WatchStates],
            "the batch is ONE durable write, not one per root"
        );
        assert!(
            roots
                .iter()
                .all(|p| paths.watch_state(p) == WatchState::Enabled),
            "and every state moved"
        );

        paths.set_watching_for_all(false, &mut store);
        assert_eq!(
            store.calls.len(),
            2,
            "stopping every root is again one write"
        );
        assert!(
            roots
                .iter()
                .all(|p| paths.watch_state(p) == WatchState::Disabled),
            "and every state is Disabled"
        );
    }

    #[test]
    fn readiness_is_reported_through_the_slot_and_persists_nothing() {
        // The scan worker writes Readiness through the module instead of
        // reaching into the session; the status itself is session state.
        let dir = tempfile::tempdir().unwrap();
        let first = root(dir.path(), "music");
        let mut paths = LibraryPaths::default();
        let mut store = MockSettingsStore::default();
        paths.register(first.clone(), &mut store);
        store.calls.clear();

        paths.report_readiness(&first, LibraryStatus::Scanning { files_found: 12 });
        assert_eq!(
            paths.readiness(&first),
            LibraryStatus::Scanning { files_found: 12 }
        );

        paths.report_readiness(&first, LibraryStatus::Scanned(12));
        assert_eq!(paths.readiness(&first), LibraryStatus::Scanned(12));
        assert!(
            store.calls.is_empty(),
            "a readiness report is volatile session state"
        );
    }

    #[test]
    fn clearing_collection_data_resets_readiness_and_keeps_the_settings() {
        let dir = tempfile::tempdir().unwrap();
        let first = root(dir.path(), "music");
        let watch = MockFilesystemWatch::default();
        let mut paths = watching_through(watch.clone());
        let mut store = MockSettingsStore::default();
        paths.register(first.clone(), &mut store);
        paths.report_readiness(&first, LibraryStatus::Scanned(120));
        paths.set_watch(&first, true, &mut store);
        store.calls.clear();

        paths.clear_collection_data();

        assert_eq!(
            paths.readiness(&first),
            LibraryStatus::Idle,
            "no root may claim to be indexed after the collection is wiped"
        );
        assert_eq!(paths.paths(), vec![first.clone()]);
        assert_eq!(
            paths.watch_state(&first),
            WatchState::Enabled,
            "Clear Library preserves Settings, so the registered roots and \
             their watch choices stand"
        );
        assert!(
            store.calls.is_empty(),
            "the collection wipe itself is the mutation store's write"
        );
    }

    /// The restore edge, driven at the seam: a Watch State the Application
    /// Store recorded is a choice to be ACTED ON, not a verdict to be
    /// replayed. Watch a folder, quit, relaunch, and the watcher must be
    /// running again before any frame is drawn — otherwise the Settings View
    /// reports "watching" over nothing.
    #[test]
    fn restoring_an_enabled_library_path_starts_its_watcher() {
        let dir = tempfile::tempdir().unwrap();
        let root = root(dir.path(), "music");
        let watch = MockFilesystemWatch::default();
        let loaded = Settings {
            library_paths: vec![root.clone()],
            watch_states: HashMap::from([(root.clone(), WatchState::Enabled)]),
            ..Default::default()
        };

        let mut paths = watching_through(watch.clone());
        paths.hydrate(&loaded);

        assert_eq!(
            watch.watched(),
            vec![root.clone()],
            "the restored Watch State is started, not just remembered"
        );
        assert_eq!(
            paths.watch_state(&root),
            WatchState::Enabled,
            "and the session's Watch State is the live verdict, not the recorded one"
        );
    }

    #[test]
    fn restoring_a_disabled_library_path_starts_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let disabled = root(dir.path(), "soundtrack");
        // A root with no recorded Watch State at all and one recorded
        // Disabled are the same instruction to this module.
        let unrecorded = root(dir.path(), "podcasts");
        let watch = MockFilesystemWatch::default();
        let loaded = Settings {
            library_paths: vec![disabled.clone(), unrecorded.clone()],
            watch_states: HashMap::from([(disabled.clone(), WatchState::Disabled)]),
            ..Default::default()
        };

        let mut paths = watching_through(watch.clone());
        paths.hydrate(&loaded);

        assert!(
            watch.watched().is_empty(),
            "a root the user never asked to follow is not followed at launch"
        );
        assert!(
            watch.unwatched().is_empty(),
            "and nothing is asked to be dropped either: no watcher is running yet"
        );
        assert_eq!(paths.watch_state(&disabled), WatchState::Disabled);
        assert_eq!(paths.watch_state(&unrecorded), WatchState::Disabled);
    }

    /// A Warning is a verdict about a condition that may have been fixed while
    /// the app was closed, so a restored Warning is RETRIED: the launch attempt
    /// produces a fresh verdict rather than the recorded diagnostic.
    #[test]
    fn restoring_a_warning_retries_the_watch_instead_of_restoring_the_diagnostic() {
        let dir = tempfile::tempdir().unwrap();
        let root = root(dir.path(), "music");
        let stale = "Watch failed: the volume was not mounted";
        let watch = MockFilesystemWatch::default();
        let loaded = Settings {
            library_paths: vec![root.clone()],
            watch_states: HashMap::from([(root.clone(), WatchState::Warning(stale.to_string()))]),
            ..Default::default()
        };

        let mut paths = watching_through(watch.clone());
        paths.hydrate(&loaded);

        assert_eq!(
            watch.watched(),
            vec![root.clone()],
            "the recorded Warning is a standing request to watch, so it is retried"
        );
        assert_eq!(
            paths.watch_state(&root),
            WatchState::Enabled,
            "and the retry that succeeds yields a fresh Enabled, not the stale diagnostic"
        );
    }

    #[test]
    fn a_retried_warning_that_fails_again_carries_the_fresh_diagnostic() {
        let dir = tempfile::tempdir().unwrap();
        let root = root(dir.path(), "music");
        let stale = "Watch failed: the volume was not mounted";
        let loaded = Settings {
            library_paths: vec![root.clone()],
            watch_states: HashMap::from([(root.clone(), WatchState::Warning(stale.to_string()))]),
            ..Default::default()
        };

        let mut paths = LibraryPaths::default();
        paths.hydrate(&loaded);

        match paths.watch_state(&root) {
            WatchState::Warning(reason) => assert_ne!(
                reason, stale,
                "the diagnostic the session reports is the one this launch produced"
            ),
            other => panic!("a retry that cannot watch is a Warning, got {other:?}"),
        }
    }

    #[test]
    fn hydration_seeds_the_fact_set_from_loaded_settings() {
        let dir = tempfile::tempdir().unwrap();
        let present = root(dir.path(), "music");
        let missing = dir.path().join("gone");
        let loaded = Settings {
            library_paths: vec![present.clone(), missing.clone()],
            watch_states: HashMap::from([(present.clone(), WatchState::Enabled)]),
            ..Default::default()
        };
        // A watcher that can be started, so the restored `Enabled` is a live
        // verdict rather than a fact about the store.
        let watch = MockFilesystemWatch::default();

        let mut paths = watching_through(watch.clone());
        paths.hydrate(&loaded);

        assert_eq!(paths.paths(), vec![present.clone(), missing.clone()]);
        assert_eq!(
            paths.readiness(&present),
            LibraryStatus::Idle,
            "a root present on disk starts idle, ready to scan"
        );
        assert_eq!(
            paths.readiness(&missing),
            LibraryStatus::Offline,
            "a root that left disk while the app was closed is reported offline, not dropped"
        );
        assert_eq!(paths.watch_state(&present), WatchState::Enabled);
        assert_eq!(
            paths.watch_state(&missing),
            WatchState::Disabled,
            "an unstored root defaults to not watched"
        );
    }

    /// The coherence check the spec asks for against the real Application
    /// Store: retire a root, reopen the database, and no Watch State row
    /// survives for it.
    #[test]
    fn a_retired_root_leaves_no_watch_state_row_in_the_reopened_store() {
        use riff_infra::store::SqliteStore;

        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("riff.sqlite3");
        let music = root(dir.path(), "music");
        let kept = root(dir.path(), "soundtrack");

        let (changes_tx, _changes_rx) = crossbeam_channel::unbounded();
        let store = SqliteStore::open_and_migrate(&db_path, changes_tx).unwrap();
        let mut settings: Box<dyn SettingsStore> = Box::new(store.clone());
        let mut mutations: Box<dyn LibraryMutationStore> = Box::new(store.clone());

        let mut paths = watching_through(MockFilesystemWatch::default());
        paths.register(music.clone(), settings.as_mut());
        paths.register(kept.clone(), settings.as_mut());
        paths.set_watch(&music, true, settings.as_mut());
        paths.set_watch(&kept, true, settings.as_mut());

        paths.retire(&music, settings.as_mut(), mutations.as_mut());
        drop(settings);
        drop(mutations);

        // Reopen: the retired root's row must be gone, the kept root's intact.
        let (reopen_tx, _reopen_rx) = crossbeam_channel::unbounded();
        let reopened = SqliteStore::open_and_migrate(&db_path, reopen_tx).unwrap();
        let loaded = reopened.load_settings().expect("settings must load");
        assert!(
            !loaded.watch_states.contains_key(&music),
            "a retired Library Path leaves no Watch State row behind: {:?}",
            loaded.watch_states
        );
        assert_eq!(
            loaded.watch_states.get(&kept),
            Some(&WatchState::Enabled),
            "the untouched root keeps its row"
        );
        assert_eq!(loaded.library_paths, vec![kept], "and the path list agrees");
    }
}

#[cfg(test)]
mod preferences_tests {
    use std::sync::{Arc, Mutex};

    use riff_backend::app::MutexExt;
    use riff_backend::app::preferences::{Preferences, WindowGeometry};
    use riff_backend::app::state::{
        AppearanceMode, LibrarySession, PlaybackSession, ReplayGainMode,
    };

    use crate::mocks::{MockSettingsStore, MockTransport, SettingsCall};

    /// Hydrate from `store`, returning the hydrated playback snapshot, the
    /// live library session, and the preferences handle. The library session
    /// has no watch pair installed, since these tests are about the scalar
    /// round-trip.
    fn hydrate_from(
        store: &MockSettingsStore,
        playback: &Arc<Mutex<PlaybackSession>>,
        library: &Arc<Mutex<LibrarySession>>,
    ) -> Preferences {
        Preferences::hydrate(playback, library, store, &MockTransport::new())
    }

    #[test]
    fn hydrate_lands_the_stored_scalars_in_both_sessions() {
        let mut store = MockSettingsStore::default();
        store.state.scalars.volume = Some(0.4);
        store.state.scalars.advanced_mode = true;
        store.state.scalars.appearance = 4;
        store.state.scalars.close_quits_app = true;
        store.state.scalars.reduce_motion = true;

        let playback = Arc::new(Mutex::new(PlaybackSession::default()));
        let library = Arc::new(Mutex::new(LibrarySession::default()));
        let _prefs = hydrate_from(&store, &playback, &library);

        assert_eq!(playback.lock_or_recover().current_volume, 0.4);
        assert!(library.lock_or_recover().ui_flags.advanced_mode);
        assert_eq!(
            library.lock_or_recover().ui_flags.appearance,
            AppearanceMode::LightHighContrast
        );
        assert!(library.lock_or_recover().ui_flags.close_quits_app);
        assert!(library.lock_or_recover().ui_flags.reduce_motion);
    }

    /// The tool-tab layout hydrates from the scalar row into the library
    /// session: the order and active id verbatim, the two pane flags, and
    /// the documented defaults for a fresh store.
    #[test]
    fn hydrate_lands_the_stored_tool_layout_in_the_library_session() {
        let mut fresh_store = MockSettingsStore::default();
        let playback = Arc::new(Mutex::new(PlaybackSession::default()));
        let library = Arc::new(Mutex::new(LibrarySession::default()));
        let _prefs = hydrate_from(&fresh_store, &playback, &library);
        {
            let session = library.lock_or_recover();
            assert_eq!(
                session.ui_flags.left_tool_order,
                "library,smart_lists,playlists,duplicates,flagged,settings"
            );
            assert_eq!(session.ui_flags.left_tool_active, "library");
            assert!(session.ui_flags.left_tool_open);
            assert!(!session.ui_flags.properties_open);
            assert_eq!(session.ui_flags.right_tool_active, "properties");
        }

        fresh_store.state.scalars.left_tool_order = "playlists,library,smart_lists".to_owned();
        fresh_store.state.scalars.left_tool_active = "smart_lists".to_owned();
        fresh_store.state.scalars.left_tool_open = false;
        fresh_store.state.scalars.properties_open = true;
        fresh_store.state.scalars.right_tool_active = "fidelity".to_owned();
        let library = Arc::new(Mutex::new(LibrarySession::default()));
        let _prefs = hydrate_from(&fresh_store, &playback, &library);
        let flags = library.lock_or_recover().ui_flags.clone();
        assert_eq!(flags.left_tool_order, "playlists,library,smart_lists");
        assert_eq!(flags.left_tool_active, "smart_lists");
        assert!(!flags.left_tool_open);
        assert!(flags.properties_open);
        assert_eq!(flags.right_tool_active, "fidelity");
    }

    /// A tool-layout mutation rides the one frame-end diff commit: the
    /// session flags commit all four scalars exactly once, an unchanged
    /// frame is a no-op, and re-hydrating over the saved store restores
    /// them — Properties-open included, even before its UI exists.
    #[test]
    fn a_tool_layout_change_commits_the_scalar_row_and_round_trips() {
        let playback = Arc::new(Mutex::new(PlaybackSession::default()));
        let library = Arc::new(Mutex::new(LibrarySession::default()));
        let mut prefs = hydrate_from(&MockSettingsStore::default(), &playback, &library);

        {
            let mut session = library.lock_or_recover();
            session.ui_flags.left_tool_order = "smart_lists,library,playlists".to_owned();
            session.ui_flags.left_tool_active = "smart_lists".to_owned();
            session.ui_flags.left_tool_open = false;
            session.ui_flags.properties_open = true;
            session.ui_flags.right_tool_active = "fidelity".to_owned();
        }
        let snapshot = playback.lock_or_recover().clone();
        let mut store = MockSettingsStore::default();
        prefs.commit_if_changed(&snapshot, &library.lock_or_recover(), &mut store);
        assert_eq!(store.calls, vec![SettingsCall::Scalars]);
        assert_eq!(
            store.state.scalars.left_tool_order,
            "smart_lists,library,playlists"
        );
        assert_eq!(store.state.scalars.left_tool_active, "smart_lists");
        assert!(!store.state.scalars.left_tool_open);
        assert!(
            store.state.scalars.properties_open,
            "Properties-open reaches the store through the same scalar row"
        );
        assert_eq!(
            store.state.scalars.right_tool_active, "fidelity",
            "the active right tab reaches the same scalar row"
        );

        // The same state again: no second commit.
        prefs.commit_if_changed(&snapshot, &library.lock_or_recover(), &mut store);
        assert_eq!(store.calls, vec![SettingsCall::Scalars]);

        // Rehydrating from the saved store restores every value.
        let replayed_playback = Arc::new(Mutex::new(PlaybackSession::default()));
        let replayed_library = Arc::new(Mutex::new(LibrarySession::default()));
        let _replayed = hydrate_from(&store, &replayed_playback, &replayed_library);
        let flags = replayed_library.lock_or_recover().ui_flags.clone();
        assert_eq!(flags.left_tool_order, "smart_lists,library,playlists");
        assert_eq!(flags.left_tool_active, "smart_lists");
        assert!(!flags.left_tool_open);
        assert!(flags.properties_open);
        assert_eq!(flags.right_tool_active, "fidelity");
    }

    /// A hand-edited or future store code is read as Dark rather than
    /// reaching the frontend as a mode it has no palette for.
    #[test]
    fn an_unknown_appearance_code_hydrates_as_dark() {
        let mut store = MockSettingsStore::default();
        store.state.scalars.appearance = 99;

        let playback = Arc::new(Mutex::new(PlaybackSession::default()));
        let library = Arc::new(Mutex::new(LibrarySession::default()));
        let _prefs = hydrate_from(&store, &playback, &library);

        assert_eq!(
            library.lock_or_recover().ui_flags.appearance,
            AppearanceMode::Dark
        );
    }

    #[test]
    fn hydrate_lands_the_stored_replaygain_mode_in_the_playback_session() {
        let mut store = MockSettingsStore::default();
        store.state.scalars.replaygain_enabled = true;
        store.state.scalars.replaygain_mode = 1;

        let playback = Arc::new(Mutex::new(PlaybackSession::default()));
        let library = Arc::new(Mutex::new(LibrarySession::default()));
        let _prefs = hydrate_from(&store, &playback, &library);

        let session = playback.lock_or_recover();
        assert!(session.replaygain_enabled);
        assert_eq!(session.replaygain_mode, ReplayGainMode::Album);
    }

    #[test]
    fn an_album_mode_change_commits_the_store_code() {
        let playback = Arc::new(Mutex::new(PlaybackSession::default()));
        let library = Arc::new(Mutex::new(LibrarySession::default()));
        let mut prefs = hydrate_from(&MockSettingsStore::default(), &playback, &library);

        let mut snapshot = playback.lock_or_recover().clone();
        snapshot.replaygain_mode = ReplayGainMode::Album;
        let mut store = MockSettingsStore::default();
        prefs.commit_if_changed(&snapshot, &library.lock_or_recover(), &mut store);

        assert_eq!(store.calls, vec![SettingsCall::Scalars]);
        assert_eq!(
            store.state.scalars.replaygain_mode, 1,
            "Album commits as store code 1"
        );
    }

    #[test]
    fn the_first_commit_after_hydrate_is_a_no_op() {
        let mut store = MockSettingsStore::default();
        store.state.scalars.volume = Some(0.4);

        let playback = Arc::new(Mutex::new(PlaybackSession::default()));
        let library = Arc::new(Mutex::new(LibrarySession::default()));
        let mut prefs = hydrate_from(&store, &playback, &library);

        // Frame end with zero user changes: what the sessions hold is exactly
        // what the store already holds, so nothing is saved.
        let playback = playback.lock_or_recover().clone();
        prefs.commit_if_changed(&playback, &library.lock_or_recover(), &mut store);
        assert!(
            store.calls.is_empty(),
            "no change since hydrate must not commit, got {:?}",
            store.calls
        );
    }

    #[test]
    fn one_changed_preference_commits_exactly_once() {
        let store = MockSettingsStore::default();
        let playback = Arc::new(Mutex::new(PlaybackSession::default()));
        let library = Arc::new(Mutex::new(LibrarySession::default()));
        let mut prefs = hydrate_from(&store, &playback, &library);

        let mut snapshot = playback.lock_or_recover().clone();
        snapshot.current_volume = 0.7;
        let mut store = MockSettingsStore::default();
        prefs.commit_if_changed(&snapshot, &library.lock_or_recover(), &mut store);

        assert_eq!(store.calls, vec![SettingsCall::Scalars]);
        assert_eq!(store.state.scalars.volume, Some(0.7));

        // The same state again: the commit landed, so nothing more to save.
        prefs.commit_if_changed(&snapshot, &library.lock_or_recover(), &mut store);
        assert_eq!(store.calls, vec![SettingsCall::Scalars]);
    }

    #[test]
    fn two_changes_in_one_frame_commit_once_with_the_final_values() {
        let store = MockSettingsStore::default();
        let playback = Arc::new(Mutex::new(PlaybackSession::default()));
        let library = Arc::new(Mutex::new(LibrarySession::default()));
        let mut prefs = hydrate_from(&store, &playback, &library);

        // One "frame": the volume drags to 0.3 and the appearance moves to
        // Light High Contrast before the frame-end commit runs.
        let mut snapshot = playback.lock_or_recover().clone();
        snapshot.current_volume = 0.3;
        let mut library = library.lock_or_recover();
        library.ui_flags.appearance = AppearanceMode::LightHighContrast;

        let mut store = MockSettingsStore::default();
        prefs.commit_if_changed(&snapshot, &library, &mut store);

        assert_eq!(store.calls, vec![SettingsCall::Scalars]);
        assert_eq!(store.state.scalars.volume, Some(0.3));
        assert_eq!(
            store.state.scalars.appearance, 4,
            "Light High Contrast commits as store code 4"
        );
    }

    #[test]
    fn a_failed_commit_keeps_the_change_pending_for_the_next_frame() {
        let store = MockSettingsStore::default();
        let playback = Arc::new(Mutex::new(PlaybackSession::default()));
        let library = Arc::new(Mutex::new(LibrarySession::default()));
        let mut prefs = hydrate_from(&store, &playback, &library);

        let snapshot = playback.lock_or_recover().clone();
        let mut snapshot = snapshot;
        snapshot.current_volume = 0.9;

        let mut store = MockSettingsStore {
            fail: true,
            ..MockSettingsStore::default()
        };
        prefs.commit_if_changed(&snapshot, &library.lock_or_recover(), &mut store);
        assert!(
            store.calls.is_empty(),
            "a failed save records no successful commit"
        );

        // The store recovers: the still-pending change commits on a later
        // frame without any new user action.
        store.fail = false;
        prefs.commit_if_changed(&snapshot, &library.lock_or_recover(), &mut store);
        assert_eq!(store.calls, vec![SettingsCall::Scalars]);
        assert_eq!(store.state.scalars.volume, Some(0.9));

        // And the frame after that is a no-op again.
        store.calls.clear();
        prefs.commit_if_changed(&snapshot, &library.lock_or_recover(), &mut store);
        assert!(store.calls.is_empty());
    }

    /// Reduce Motion rides the same diff-commit as every other persisted
    /// display flag (`close_quits_app`, the appearance mode): hydrate starts
    /// it off, the frame after the listener turns it on commits exactly
    /// once, and the store holds the value — no per-handler persist call.
    #[test]
    fn a_reduce_motion_change_commits_the_persisted_flag() {
        let playback = Arc::new(Mutex::new(PlaybackSession::default()));
        let library = Arc::new(Mutex::new(LibrarySession::default()));
        let mut prefs = hydrate_from(&MockSettingsStore::default(), &playback, &library);

        // Hydrated off: motion stays as it is until the listener opts in.
        assert!(!library.lock_or_recover().ui_flags.reduce_motion);

        // The listener turns Reduce Motion on before the frame-end commit.
        let snapshot = playback.lock_or_recover().clone();
        library.lock_or_recover().ui_flags.reduce_motion = true;

        let mut store = MockSettingsStore::default();
        prefs.commit_if_changed(&snapshot, &library.lock_or_recover(), &mut store);

        assert_eq!(store.calls, vec![SettingsCall::Scalars]);
        assert!(
            store.state.scalars.reduce_motion,
            "the reduce-motion toggle must persist through the one diff-commit"
        );

        // The same state again: the commit landed, so nothing more to save.
        store.calls.clear();
        prefs.commit_if_changed(&snapshot, &library.lock_or_recover(), &mut store);
        assert!(store.calls.is_empty());
    }

    /// The window geometry rides the scalar row the same way a session
    /// mutation does: hydrate reads the store's columns into the handle,
    /// the frontend reports its frame through `set_window_geometry`, the
    /// frame-end diff-commit lands it exactly once, and a hydrate over the
    /// saved store reads it back. The nsh frontend's restore depends on
    /// both directions.
    #[test]
    fn the_window_geometry_round_trips_through_the_scalar_row() {
        // A store carrying a saved frame hydrates it into the handle.
        let mut saved = MockSettingsStore::default();
        saved.state.scalars.window_x = Some(64.0);
        saved.state.scalars.window_y = Some(32.0);
        saved.state.scalars.window_width = Some(1200.0);
        saved.state.scalars.window_height = Some(800.0);
        saved.state.scalars.window_maximized = true;

        let playback = Arc::new(Mutex::new(PlaybackSession::default()));
        let library = Arc::new(Mutex::new(LibrarySession::default()));
        let prefs = hydrate_from(&saved, &playback, &library);
        assert_eq!(
            prefs.window_geometry(),
            WindowGeometry {
                x: Some(64.0),
                y: Some(32.0),
                width: Some(1200.0),
                height: Some(800.0),
                maximized: true,
            }
        );

        // A fresh store hydrates to "unknown", the launch-default case.
        let fresh_prefs = hydrate_from(&MockSettingsStore::default(), &playback, &library);
        assert_eq!(fresh_prefs.window_geometry(), WindowGeometry::default());

        // The frontend's report lands through the next frame-end commit,
        // once, and a re-hydrate over the saved store restores it.
        let mut prefs = fresh_prefs;
        prefs.set_window_geometry(WindowGeometry {
            x: Some(10.0),
            y: Some(20.0),
            width: Some(1024.0),
            height: Some(768.0),
            maximized: false,
        });
        let snapshot = playback.lock_or_recover().clone();
        let mut store = MockSettingsStore::default();
        prefs.commit_if_changed(&snapshot, &library.lock_or_recover(), &mut store);
        assert_eq!(store.calls, vec![SettingsCall::Scalars]);
        assert_eq!(store.state.scalars.window_x, Some(10.0));
        assert_eq!(store.state.scalars.window_height, Some(768.0));

        store.calls.clear();
        prefs.commit_if_changed(&snapshot, &library.lock_or_recover(), &mut store);
        assert!(store.calls.is_empty(), "the geometry commit is a diff");

        let restored = hydrate_from(&store, &playback, &library);
        assert_eq!(
            restored.window_geometry(),
            WindowGeometry {
                x: Some(10.0),
                y: Some(20.0),
                width: Some(1024.0),
                height: Some(768.0),
                maximized: false,
            }
        );
    }

    /// The Fidelity Pass's after-scan preference follows the ReplayGain pass
    /// pattern: off by default, hydrated from the scalar row, committed back
    /// when it drifts, and restored on the next hydrate.
    #[test]
    fn fidelity_after_scan_preference_defaults_off_hydrates_and_commits_back() {
        let playback = Arc::new(Mutex::new(PlaybackSession::default()));
        let library = Arc::new(Mutex::new(LibrarySession::default()));
        let mut prefs = hydrate_from(&MockSettingsStore::default(), &playback, &library);

        assert!(
            !library.lock_or_recover().fidelity_prefs.analyze_after_scan,
            "the preference defaults off until the listener opts in"
        );

        library.lock_or_recover().fidelity_prefs.analyze_after_scan = true;
        let snapshot = playback.lock_or_recover().clone();
        let mut store = MockSettingsStore::default();
        prefs.commit_if_changed(&snapshot, &library.lock_or_recover(), &mut store);

        assert_eq!(store.calls, vec![SettingsCall::Scalars]);
        assert!(
            store.state.scalars.fidelity_pass_after_scan,
            "the after-scan toggle persists through the one diff commit"
        );

        store.calls.clear();
        prefs.commit_if_changed(&snapshot, &library.lock_or_recover(), &mut store);
        assert!(store.calls.is_empty(), "an unchanged frame saves nothing");

        let replayed_playback = Arc::new(Mutex::new(PlaybackSession::default()));
        let replayed_library = Arc::new(Mutex::new(LibrarySession::default()));
        let mut replayed = hydrate_from(&store, &replayed_playback, &replayed_library);
        assert!(
            replayed_library
                .lock_or_recover()
                .fidelity_prefs
                .analyze_after_scan,
            "a stored true hydrates back into the session"
        );

        replayed_library
            .lock_or_recover()
            .fidelity_prefs
            .analyze_after_scan = false;
        let snapshot = replayed_playback.lock_or_recover().clone();
        store.calls.clear();
        replayed.commit_if_changed(&snapshot, &replayed_library.lock_or_recover(), &mut store);
        assert_eq!(store.calls, vec![SettingsCall::Scalars]);
        assert!(
            !store.state.scalars.fidelity_pass_after_scan,
            "turning the preference back off commits false"
        );
    }

    /// Force is a Settings-surface option, never persisted: the scalar row
    /// carries only the after-scan preference, and an exhaustive destructure
    /// pins that adding a persisted force field is a deliberate change.
    #[test]
    fn fidelity_force_is_not_part_of_the_persisted_scalar_row() {
        use riff_backend::app::state::ScalarSettings;

        let playback = Arc::new(Mutex::new(PlaybackSession::default()));
        let library = Arc::new(Mutex::new(LibrarySession::default()));
        let mut prefs = hydrate_from(&MockSettingsStore::default(), &playback, &library);
        library.lock_or_recover().fidelity_prefs.analyze_after_scan = true;
        let snapshot = playback.lock_or_recover().clone();
        let mut store = MockSettingsStore::default();
        prefs.commit_if_changed(&snapshot, &library.lock_or_recover(), &mut store);

        assert_eq!(
            store.state.scalars,
            ScalarSettings {
                volume: Some(snapshot.current_volume),
                fidelity_pass_after_scan: true,
                ..Default::default()
            },
            "only the after-scan preference moved; there is no persisted force field"
        );
        let ScalarSettings {
            volume: _,
            load_profile: _,
            advanced_mode: _,
            appearance: _,
            smart_lists_collapsed: _,
            replaygain_enabled: _,
            replaygain_mode: _,
            shuffle: _,
            repeat_mode: _,
            skip_hidden_files: _,
            scan_formats: _,
            read_embedded_artwork: _,
            close_quits_app: _,
            replaygain_pass_track: _,
            replaygain_pass_album: _,
            fidelity_pass_after_scan: _,
            fidelity_deep_verify: _,
            reduce_motion: _,
            system_notifications: _,
            window_x: _,
            window_y: _,
            window_width: _,
            window_height: _,
            window_maximized: _,
            left_tool_order: _,
            left_tool_active: _,
            left_tool_open: _,
            properties_open: _,
            right_tool_active: _,
            language: _,
        } = &store.state.scalars;
    }

    /// The Background load profile follows the Fidelity after-scan pattern:
    /// Balanced by default, hydrated from the scalar row (an unknown code
    /// reading as Balanced), committed back as its store code when it drifts,
    /// and restored on the next hydrate.
    #[test]
    fn load_profile_defaults_to_balanced_hydrates_and_commits_back() {
        use riff_backend::app::state::{LoadPrefs, LoadProfile};

        let playback = Arc::new(Mutex::new(PlaybackSession::default()));
        let library = Arc::new(Mutex::new(LibrarySession::default()));
        let mut prefs = hydrate_from(&MockSettingsStore::default(), &playback, &library);

        assert_eq!(
            library.lock_or_recover().load_prefs.profile,
            LoadProfile::Balanced,
            "the preference defaults to Balanced until the listener chooses"
        );

        library.lock_or_recover().load_prefs = LoadPrefs {
            profile: LoadProfile::Full,
        };
        let snapshot = playback.lock_or_recover().clone();
        let mut store = MockSettingsStore::default();
        prefs.commit_if_changed(&snapshot, &library.lock_or_recover(), &mut store);

        assert_eq!(store.calls, vec![SettingsCall::Scalars]);
        assert_eq!(
            store.state.scalars.load_profile, 3,
            "Full commits as store code 3"
        );

        store.calls.clear();
        prefs.commit_if_changed(&snapshot, &library.lock_or_recover(), &mut store);
        assert!(store.calls.is_empty(), "an unchanged frame saves nothing");

        let replayed_playback = Arc::new(Mutex::new(PlaybackSession::default()));
        let replayed_library = Arc::new(Mutex::new(LibrarySession::default()));
        let _replayed = hydrate_from(&store, &replayed_playback, &replayed_library);
        assert_eq!(
            replayed_library.lock_or_recover().load_prefs.profile,
            LoadProfile::Full,
            "a stored Full hydrates back into the session"
        );
    }

    /// Every stored code maps to its profile, so the Settings card renders
    /// exactly what the store holds.
    #[test]
    fn every_profile_code_hydrates_as_its_profile() {
        use riff_backend::app::state::LoadProfile;

        for (code, expected) in [
            (0, LoadProfile::Light),
            (1, LoadProfile::Balanced),
            (2, LoadProfile::High),
            (3, LoadProfile::Full),
        ] {
            let mut store = MockSettingsStore::default();
            store.state.scalars.load_profile = code;
            let playback = Arc::new(Mutex::new(PlaybackSession::default()));
            let library = Arc::new(Mutex::new(LibrarySession::default()));
            let _prefs = hydrate_from(&store, &playback, &library);
            assert_eq!(
                library.lock_or_recover().load_prefs.profile,
                expected,
                "stored code {code} hydrates as {expected:?}"
            );
        }
    }

    /// A hand-edited or future store code reads as Balanced rather than
    /// reaching background work as a profile the policy has no ceiling for.
    #[test]
    fn an_unknown_load_profile_code_hydrates_as_balanced() {
        use riff_backend::app::state::LoadProfile;

        let mut store = MockSettingsStore::default();
        store.state.scalars.load_profile = 99;

        let playback = Arc::new(Mutex::new(PlaybackSession::default()));
        let library = Arc::new(Mutex::new(LibrarySession::default()));
        let _prefs = hydrate_from(&store, &playback, &library);

        assert_eq!(
            library.lock_or_recover().load_prefs.profile,
            LoadProfile::Balanced
        );
    }

    /// A load monitor that reports zero pressure: these tests exercise the
    /// profile publish edge, not pressure sampling.
    struct ZeroLoadMonitor;

    impl riff_load_balancer::infra::ports::LoadMonitor for ZeroLoadMonitor {
        fn sample(&self) -> riff_load_balancer::domain::load::LoadSample {
            riff_load_balancer::domain::load::LoadSample::ZERO
        }
    }

    /// A coordinator over `budget` seeded at `profile` with a zero-pressure
    /// monitor, matching the Composition Root's construction.
    fn coordinator_over(
        budget: &riff_load_balancer::app::work_budget::WorkBudget,
        profile: riff_backend::app::state::LoadProfile,
    ) -> riff_load_balancer::app::load_coordinator::LoadCoordinator {
        riff_load_balancer::app::load_coordinator::LoadCoordinator::new(
            budget.clone(),
            Arc::new(ZeroLoadMonitor),
            profile,
        )
    }

    /// A successful frame-end save publishes a changed Background load
    /// profile to the attached coordinator, so the shared budget follows the
    /// persisted row immediately.
    #[test]
    fn a_successful_profile_commit_publishes_to_the_live_budget() {
        use riff_backend::app::state::{LoadPrefs, LoadProfile};
        use riff_load_balancer::app::work_budget::WorkBudget;

        let playback = Arc::new(Mutex::new(PlaybackSession::default()));
        let library = Arc::new(Mutex::new(LibrarySession::default()));
        let mut store = MockSettingsStore::default();
        let mut prefs = hydrate_from(&store, &playback, &library);
        let budget = WorkBudget::new(LoadProfile::Balanced);
        prefs.attach_load_coordinator(coordinator_over(&budget, LoadProfile::Balanced));

        library.lock_or_recover().load_prefs = LoadPrefs {
            profile: LoadProfile::Light,
        };
        let snapshot = playback.lock_or_recover().clone();
        prefs.commit_if_changed(&snapshot, &library.lock_or_recover(), &mut store);

        assert_eq!(store.calls, vec![SettingsCall::Scalars]);
        assert_eq!(
            store.state.scalars.load_profile, 0,
            "Light persists as store code 0"
        );
        assert_eq!(
            budget.profile(),
            LoadProfile::Light,
            "the successful save published the new profile to the shared budget"
        );
    }

    /// A failed scalar save keeps the previous live profile: the coordinator
    /// is not told about a change that never landed. The change stays
    /// pending (the last-committed snapshot is untouched) and publishes once
    /// a later save succeeds.
    #[test]
    fn a_failed_save_keeps_the_previous_live_profile_and_retries() {
        use riff_backend::app::state::{LoadPrefs, LoadProfile};
        use riff_load_balancer::app::work_budget::WorkBudget;

        let playback = Arc::new(Mutex::new(PlaybackSession::default()));
        let library = Arc::new(Mutex::new(LibrarySession::default()));
        let mut store = MockSettingsStore::default();
        let mut prefs = hydrate_from(&store, &playback, &library);
        let budget = WorkBudget::new(LoadProfile::Balanced);
        prefs.attach_load_coordinator(coordinator_over(&budget, LoadProfile::Balanced));

        store.fail = true;
        library.lock_or_recover().load_prefs = LoadPrefs {
            profile: LoadProfile::Full,
        };
        let snapshot = playback.lock_or_recover().clone();
        prefs.commit_if_changed(&snapshot, &library.lock_or_recover(), &mut store);

        assert_eq!(
            store.state.scalars.load_profile, 1,
            "the failed save landed nothing"
        );
        assert_eq!(
            budget.profile(),
            LoadProfile::Balanced,
            "a failed save must not publish the unpersisted profile"
        );

        store.fail = false;
        prefs.commit_if_changed(&snapshot, &library.lock_or_recover(), &mut store);
        assert_eq!(store.state.scalars.load_profile, 3, "the retry saved Full");
        assert_eq!(
            budget.profile(),
            LoadProfile::Full,
            "the retry's successful save publishes the profile"
        );
    }

    /// Hydration lands the stored profile (an unknown code reading as
    /// Balanced) in the session, and attaching the coordinator seeded from
    /// that persisted code leaves the shared budget at the stored profile.
    #[test]
    fn hydration_and_attach_seed_the_budget_at_the_stored_profile() {
        use riff_backend::app::state::LoadProfile;
        use riff_load_balancer::app::work_budget::WorkBudget;

        for (stored_code, expected) in [
            (0, LoadProfile::Light),
            (3, LoadProfile::Full),
            (99, LoadProfile::Balanced),
        ] {
            let mut store = MockSettingsStore::default();
            store.state.scalars.load_profile = stored_code;
            let playback = Arc::new(Mutex::new(PlaybackSession::default()));
            let library = Arc::new(Mutex::new(LibrarySession::default()));
            let mut prefs = hydrate_from(&store, &playback, &library);

            assert_eq!(library.lock_or_recover().load_prefs.profile, expected);
            let budget = WorkBudget::new(LoadProfile::from_store_code(stored_code));
            prefs.attach_load_coordinator(coordinator_over(&budget, expected));
            assert_eq!(budget.profile(), expected);
        }
    }

    /// A frame whose stored profile is unchanged publishes nothing: the
    /// attached coordinator keeps the profile it was seeded with while the
    /// commit carries other scalar changes.
    #[test]
    fn an_unchanged_profile_publishes_nothing() {
        use riff_backend::app::state::LoadProfile;
        use riff_load_balancer::app::work_budget::WorkBudget;

        let playback = Arc::new(Mutex::new(PlaybackSession::default()));
        let library = Arc::new(Mutex::new(LibrarySession::default()));
        let mut store = MockSettingsStore::default();
        let mut prefs = hydrate_from(&store, &playback, &library);
        let budget = WorkBudget::new(LoadProfile::Balanced);
        // Seed the coordinator at Light: if a commit republished an unchanged
        // Balanced profile, the budget would flip to Balanced.
        prefs.attach_load_coordinator(coordinator_over(&budget, LoadProfile::Light));

        playback.lock_or_recover().replaygain_enabled = true;
        let snapshot = playback.lock_or_recover().clone();
        prefs.commit_if_changed(&snapshot, &library.lock_or_recover(), &mut store);

        assert_eq!(
            store.calls,
            vec![SettingsCall::Scalars],
            "the other scalar change saved"
        );
        assert_eq!(
            budget.profile(),
            LoadProfile::Light,
            "an unchanged load_profile publishes nothing to the attached coordinator"
        );
    }
}

/// The Composition Root's Background load wiring: the persisted profile seeds
/// the shared WorkBudget before any worker thread starts, and shutdown joins
/// every worker including the load monitor.
mod load_budget_composition_tests {
    use riff_backend::app::state::LoadProfile;
    use riff_backend::composition::AppRuntime;
    use riff_infra::store::SqliteStore;
    use riff_persistence::store::{ScalarSettings, SettingsStore};

    #[test]
    fn the_persisted_profile_seeds_the_shared_budget_before_workers_start() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let store_path = dir.path().join("riff.sqlite3");
        {
            let (changes_tx, _changes_rx) = crossbeam_channel::unbounded();
            let mut store =
                SqliteStore::open_and_migrate(&store_path, changes_tx).expect("the store opens");
            store
                .save_scalars(&ScalarSettings {
                    load_profile: 0,
                    ..ScalarSettings::default()
                })
                .expect("the Light profile saves");
        }

        let (runtime, mut lifecycle) = AppRuntime::spawn(&store_path).expect("the runtime spawns");
        assert_eq!(
            runtime.work_budget.profile(),
            LoadProfile::Light,
            "the persisted profile seeded the shared budget before any worker started"
        );

        lifecycle.shutdown();
    }
}

// --- Paged browse seam reads (paginate-browse-columns 02-05) ---------------
//
// The `SessionViews` paged browse methods driven through the shared mock
// port: row *i* resolves to that row across window boundaries, the count is
// its own read, a generation bump or a direction change refetches instead
// of serving stale rows, and a store error degrades to a last-good or a
// default.

#[cfg(test)]
mod browse_row_seam_tests {
    use super::*;
    use crate::domain::GenreCount;
    use crate::mocks::{FailingQuery, MockLibraryQueryStore};
    use app::store::SortDirection;
    use app::views::SessionViews;

    /// An artist fixture with a deterministic name and album key count.
    fn artist(name: &str, album_keys: usize) -> Artist {
        Artist {
            name: name.to_string(),
            albums: (0..album_keys).map(|i| format!("{name} - {i}")).collect(),
        }
    }

    /// A fixture library of `rows` artists, name-ascending by construction.
    fn artist_library(rows: usize) -> Vec<Artist> {
        (0..rows)
            .map(|i| artist(&format!("Artist {i:03}"), i % 3))
            .collect()
    }

    /// The mock's recorded paged-browse row reads as their
    /// `(offset, limit)` window — one entry per store read, with a listing's
    /// count read (which asks for zero rows) reported separately.
    fn browse_window_calls(mock: &Mutex<MockLibraryQueryStore>) -> Vec<(usize, usize)> {
        mock.lock()
            .unwrap()
            .calls()
            .into_iter()
            .filter_map(|call| match call {
                crate::mocks::LibraryQueryCall::ArtistsPage(_, o, l)
                | crate::mocks::LibraryQueryCall::AlbumsPage(_, o, l)
                | crate::mocks::LibraryQueryCall::GenresPage(_, o, l)
                | crate::mocks::LibraryQueryCall::ArtistsInGenrePage(_, _, o, l)
                | crate::mocks::LibraryQueryCall::ArtistAlbumsInGenrePage(_, _, _, o, l)
                    if l > 0 =>
                {
                    Some((o, l))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn test_artists_answers_row_at_i_and_the_count() {
        let library = artist_library(120);
        let (mut views, mock, _gen) = wire(MockLibraryQueryStore {
            artists: library.clone(),
            ..Default::default()
        });

        assert_eq!(views.artist_count(SortDirection::Ascending), 120);
        assert_eq!(
            mock.lock().unwrap().count_calls(),
            vec![(0, 0)],
            "the count is its own read, and it asks for no rows"
        );

        assert_eq!(
            views.artist_row(SortDirection::Ascending, 0).unwrap().name,
            "Artist 000"
        );
        assert_eq!(
            views
                .artist_row(SortDirection::Ascending, 0)
                .unwrap()
                .albums
                .len(),
            0,
            "the row is the listing's own, not a window's decoration"
        );
        assert_eq!(
            views
                .artist_row(SortDirection::Ascending, 119)
                .unwrap()
                .name,
            "Artist 119"
        );
        assert!(
            views.artist_row(SortDirection::Ascending, 120).is_none(),
            "past the end of the listing is no row at all"
        );

        assert_eq!(
            browse_window_calls(&mock),
            vec![(0, 50), (100, 50)],
            "one read per window the rows asked for, at the projection's own window size"
        );
        // The rows the seam hands out reconstruct the canonical full list.
        let tiled: Vec<String> = (0..120)
            .map(|i| {
                views
                    .artist_row(SortDirection::Ascending, i)
                    .unwrap()
                    .name
                    .clone()
            })
            .collect();
        assert_eq!(
            tiled,
            library.iter().map(|a| a.name.clone()).collect::<Vec<_>>(),
            "row-at-i over every index is the canonical list, in order"
        );
    }

    /// The boundary cases, on a browse root: a row at a window's first
    /// position, at its last, and at the position one past a window's end.
    /// An off-by-one in the alignment or the start subtraction fails here.
    #[test]
    fn test_a_browse_boundary_resolves_to_the_right_row_at_every_edge() {
        let (mut views, _mock, _gen) = wire(MockLibraryQueryStore {
            artists: artist_library(120),
            ..Default::default()
        });
        let at = |views: &mut SessionViews, i: usize| {
            views
                .artist_row(SortDirection::Ascending, i)
                .map(|a| a.name.clone())
        };
        assert_eq!(at(&mut views, 0).as_deref(), Some("Artist 000"));
        assert_eq!(at(&mut views, 49).as_deref(), Some("Artist 049"));
        assert_eq!(at(&mut views, 50).as_deref(), Some("Artist 050"));
        assert_eq!(at(&mut views, 99).as_deref(), Some("Artist 099"));
        assert_eq!(at(&mut views, 100).as_deref(), Some("Artist 100"));
        assert_eq!(at(&mut views, 119).as_deref(), Some("Artist 119"));
        assert_eq!(at(&mut views, 120), None);
        assert_eq!(at(&mut views, 400), None);
    }

    #[test]
    fn test_artists_generation_bump_refetches_with_a_fresh_total() {
        let (mut views, mock, generation) = wire(MockLibraryQueryStore {
            artists: artist_library(60),
            ..Default::default()
        });

        assert_eq!(views.artist_count(SortDirection::Ascending), 60);
        assert_eq!(
            views.artist_row(SortDirection::Ascending, 0).unwrap().name,
            "Artist 000"
        );

        // A committed mutation moves the generation and grows the library.
        generation.bump();
        mock.lock().unwrap().artists = artist_library(75);

        assert_eq!(
            views.artist_count(SortDirection::Ascending),
            75,
            "the count read refreshes with the new generation"
        );
        assert_eq!(
            views.artist_row(SortDirection::Ascending, 0).unwrap().name,
            "Artist 000",
            "and the first window refetches the store's current rows"
        );
        assert_eq!(
            browse_window_calls(&mock),
            vec![(0, 50), (0, 50)],
            "the invalidated frame ran one row read, and so did the fresh one"
        );
    }

    #[test]
    fn test_artists_direction_change_retargets_and_orders_in_sql() {
        let library = artist_library(12);
        let (mut views, mock, _gen) = wire(MockLibraryQueryStore {
            artists: library.clone(),
            ..Default::default()
        });

        assert_eq!(
            views.artist_row(SortDirection::Ascending, 0).unwrap().name,
            "Artist 000"
        );
        assert_eq!(
            views.artist_row(SortDirection::Ascending, 11).unwrap().name,
            "Artist 011"
        );

        // Reversing the sort retargets the projection: the rows come back in
        // exact descending order with no in-memory reversal artifacts.
        let desc: Vec<String> = (0..12)
            .map(|i| {
                views
                    .artist_row(SortDirection::Descending, i)
                    .unwrap()
                    .name
                    .clone()
            })
            .collect();
        assert_eq!(
            desc,
            library
                .iter()
                .rev()
                .map(|a| a.name.clone())
                .collect::<Vec<_>>(),
            "descending serves the exact reversed canonical list"
        );

        // Scrolling within the same window stays alignment-safe: an index
        // inside the window in hand realigns to it and serves the same row
        // from cache — no duplicated, dropped, or reordered rows.
        let desc_calls_before = mock.lock().unwrap().calls().len();
        assert_eq!(
            views
                .artist_row(SortDirection::Descending, 11)
                .unwrap()
                .name,
            "Artist 000",
            "the last index of the descending listing is the first row ascending"
        );
        assert_eq!(
            views.artist_row(SortDirection::Descending, 7).unwrap().name,
            "Artist 004",
            "an index inside the window in hand serves its own row"
        );
        let desc_calls_after = mock.lock().unwrap().calls().len();
        assert_eq!(
            desc_calls_after, desc_calls_before,
            "rows inside the window in hand are served from cache, not refetched"
        );
    }

    #[test]
    fn test_artists_degrades_on_store_error() {
        let (mut views, _mock, _gen) = wire(MockLibraryQueryStore {
            artists: artist_library(10),
            failing: vec![FailingQuery::ArtistsWindow, FailingQuery::ArtistsCount],
            ..Default::default()
        });

        assert_eq!(
            views.artist_count(SortDirection::Ascending),
            0,
            "a failed count read degrades to a zero total"
        );
        assert!(
            views.artist_row(SortDirection::Ascending, 0).is_none(),
            "a failed row read degrades to no row"
        );
    }

    #[test]
    fn test_artists_keeps_stale_rows_after_a_failed_refetch() {
        let (mut views, mock, _gen) = wire(MockLibraryQueryStore {
            artists: artist_library(10),
            ..Default::default()
        });

        assert_eq!(views.artist_count(SortDirection::Ascending), 10);
        assert_eq!(
            views.artist_row(SortDirection::Ascending, 0).unwrap().name,
            "Artist 000"
        );

        // The store starts failing mid-session: the next read cannot refresh,
        // but the previously served rows and total stay readable
        // (stale-but-present) rather than blanking the column under a header.
        mock.lock().unwrap().failing =
            vec![FailingQuery::ArtistsWindow, FailingQuery::ArtistsCount];
        assert_eq!(views.artist_count(SortDirection::Ascending), 10);
        assert_eq!(
            views.artist_row(SortDirection::Ascending, 0).unwrap().name,
            "Artist 000",
            "stale-but-present beats blank"
        );
    }

    #[test]
    fn test_genres_answers_row_at_i_and_retargets_on_direction() {
        let genres: Vec<GenreCount> = (0..12)
            .map(|i| GenreCount {
                genre: format!("Genre {i:02}"),
                tracks: i,
            })
            .collect();
        let (mut views, _mock, _gen) = wire(MockLibraryQueryStore {
            paged_genres: genres.clone(),
            ..Default::default()
        });

        assert_eq!(views.genre_count(SortDirection::Ascending), 12);
        assert_eq!(
            views.genre_row(SortDirection::Ascending, 0).unwrap().genre,
            "Genre 00"
        );
        assert_eq!(
            views.genre_row(SortDirection::Ascending, 11).unwrap().genre,
            "Genre 11"
        );
        assert!(views.genre_row(SortDirection::Ascending, 12).is_none());

        let desc: Vec<String> = (0..12)
            .map(|i| {
                views
                    .genre_row(SortDirection::Descending, i)
                    .unwrap()
                    .genre
                    .clone()
            })
            .collect();
        assert_eq!(
            desc,
            genres
                .iter()
                .rev()
                .map(|g| g.genre.clone())
                .collect::<Vec<_>>(),
            "descending serves the exact reversed genre order"
        );
    }

    #[test]
    fn test_albums_answers_row_at_i_and_retargets_on_direction() {
        let albums: Vec<Album> = (0..12)
            .map(|i| Album {
                title: format!("Album {i:02}"),
                artist: "A".to_string(),
                tracks: vec![TrackId(format!("t{i}"))],
                year: Some(2000 + i as u32),
                genre: None,
            })
            .collect();
        let (mut views, _mock, _gen) = wire(MockLibraryQueryStore {
            paged_albums: albums.clone(),
            ..Default::default()
        });

        assert_eq!(views.album_count(SortDirection::Ascending), 12);
        assert_eq!(
            views.album_row(SortDirection::Ascending, 0).unwrap().title,
            "Album 00"
        );
        assert_eq!(
            views.album_row(SortDirection::Ascending, 0).unwrap().tracks,
            vec![TrackId("t0".to_string())],
            "each album row carries its full track ids"
        );
        assert!(views.album_row(SortDirection::Ascending, 12).is_none());

        let desc: Vec<String> = (0..12)
            .map(|i| {
                views
                    .album_row(SortDirection::Descending, i)
                    .unwrap()
                    .title
                    .clone()
            })
            .collect();
        assert_eq!(
            desc,
            albums
                .iter()
                .rev()
                .map(|a| a.title.clone())
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_genre_drill_rows_retarget_on_genre_change() {
        let genre_artists = artist_library(12);
        let (mut views, mock, _gen) = wire(MockLibraryQueryStore {
            genre_artists: genre_artists.clone(),
            ..Default::default()
        });

        assert_eq!(
            views.genre_artist_count("Rock", SortDirection::Ascending),
            12
        );
        assert_eq!(
            views
                .genre_artist_row("Rock", SortDirection::Ascending, 0)
                .unwrap()
                .name,
            "Artist 000"
        );
        assert!(
            views
                .genre_artist_row("Rock", SortDirection::Ascending, 12)
                .is_none()
        );

        // Switching genre retargets the projection — the row set drops even
        // at an unchanged generation — and refetches for the new genre.
        assert_eq!(
            views.genre_artist_count("Jazz", SortDirection::Ascending),
            12
        );
        assert_eq!(
            views
                .genre_artist_row("Jazz", SortDirection::Ascending, 0)
                .unwrap()
                .name,
            "Artist 000"
        );
        let fetches: Vec<String> = mock
            .lock()
            .unwrap()
            .calls()
            .into_iter()
            .filter_map(|call| match call {
                crate::mocks::LibraryQueryCall::ArtistsInGenrePage(
                    genre,
                    SortDirection::Ascending,
                    0,
                    50,
                ) => Some(genre),
                _ => None,
            })
            .collect();
        assert_eq!(
            fetches,
            ["Rock".to_string(), "Jazz".to_string()],
            "each genre change refetches the window the row read needs — one read \
             per listing, in the order the genres were asked for"
        );

        // The album drill serves rows with matching track ids.
        let albums: Vec<Album> = (0..12)
            .map(|i| Album {
                title: format!("GA {i:02}"),
                artist: "A".to_string(),
                tracks: vec![TrackId(format!("g{i}"))],
                year: None,
                genre: None,
            })
            .collect();
        mock.lock().unwrap().genre_albums = albums;
        assert_eq!(
            views.genre_album_count("A", "Rock", SortDirection::Ascending),
            12
        );
        assert_eq!(
            views
                .genre_album_row("A", "Rock", SortDirection::Ascending, 0)
                .unwrap()
                .tracks,
            vec![TrackId("g0".to_string())]
        );
    }

    /// A listing whose count read fails must not blank the header over rows
    /// that are still on screen: the total a header shows is the last one
    /// this projection knows, and the rows beside it are the last good ones.
    #[test]
    fn a_failed_count_read_never_leaves_a_total_disagreeing_with_its_rows() {
        let (mut views, mock, generation) = wire(MockLibraryQueryStore {
            artists: artist_library(60),
            ..Default::default()
        });

        assert_eq!(views.artist_count(SortDirection::Ascending), 60);
        assert!(views.artist_row(SortDirection::Ascending, 59).is_some());

        // A mutation invalidates the listing, and this time the count read
        // fails. The row read, which is a separate read, still refreshes.
        mock.lock().unwrap().failing = vec![FailingQuery::ArtistsCount];
        generation.bump();

        assert_eq!(
            views.artist_count(SortDirection::Ascending),
            60,
            "the failed reload keeps the last good total"
        );
        assert!(
            views.artist_row(SortDirection::Ascending, 0).is_some(),
            "and the rows the header is drawn above are still served"
        );
    }
}

// --- Shared bounded-window list projection (paginate-browse-columns 01) ----
//
// The generic windowed-list projection every paged read is built on, driven
// through its own interface: the window alignment, the two reads (row and
// count), and the FIFO cap on cached windows. What is left at the seam is
// the behaviour a projection cannot show by itself — the query-signature
// retarget and the store-error fallback — asserted in
// `browse_row_seam_tests` and the real-store listing tests.

#[cfg(test)]
mod windowed_list_projection_tests {
    use super::*;
    use app::errors::StoreError;
    use app::projection::{BrowseList, BrowseProjectionKey, WindowedListProjection};
    use app::store::{SortDirection, StoreGeneration};

    /// The Artists root key with the given direction — the shape every
    /// paged browse read's query signature takes.
    fn artists_key(direction: SortDirection) -> BrowseProjectionKey {
        BrowseProjectionKey {
            list: BrowseList::Artists,
            direction,
        }
    }

    /// A row reader that slices `rows` in window-size steps and counts every
    /// read, so tests can tell "served from cache" from "hit the store".
    fn slice_reader<'a>(
        rows: &'a [usize],
        calls: &'a mut usize,
    ) -> impl FnMut(usize, usize) -> Result<Vec<usize>, StoreError> + 'a {
        move |offset, limit| {
            *calls += 1;
            Ok(rows.iter().skip(offset).take(limit).copied().collect())
        }
    }

    /// The name at `index` of the Artists root, through the projection.
    fn at(
        projection: &mut WindowedListProjection<BrowseProjectionKey, usize>,
        rows: &[usize],
        calls: &mut usize,
        index: usize,
    ) -> Option<usize> {
        let mut read = slice_reader(rows, calls);
        projection
            .row(artists_key(SortDirection::Ascending), index, &mut read)
            .expect("a row read over a healthy reader succeeds")
            .map(|row| *row)
    }

    #[test]
    fn test_the_projection_aligns_a_row_index_to_its_own_window() {
        let generation = StoreGeneration::new();
        let mut projection =
            WindowedListProjection::new(generation, artists_key(SortDirection::Ascending));
        let rows: Vec<usize> = (0..120).collect();
        let mut calls = 0;

        // First position of the first window, last position of it, and the
        // row just past it: two windows, two reads, no gap and no repeat.
        assert_eq!(at(&mut projection, &rows, &mut calls, 0), Some(0));
        assert_eq!(calls, 1);
        assert_eq!(at(&mut projection, &rows, &mut calls, 49), Some(49));
        assert_eq!(calls, 1, "a repeat index inside the window costs nothing");
        assert_eq!(at(&mut projection, &rows, &mut calls, 50), Some(50));
        assert_eq!(
            calls, 2,
            "the row just past the window fetches the next one"
        );
        // The first and last positions of the second window, and the row
        // just past the end of the listing.
        assert_eq!(at(&mut projection, &rows, &mut calls, 99), Some(99));
        assert_eq!(at(&mut projection, &rows, &mut calls, 100), Some(100));
        assert_eq!(calls, 3);
        assert_eq!(at(&mut projection, &rows, &mut calls, 119), Some(119));
        assert_eq!(
            at(&mut projection, &rows, &mut calls, 120),
            None,
            "an index past the end of the listing is no row, not a wrong row"
        );
        assert_eq!(
            calls, 3,
            "and it is the window already in hand that says so"
        );
    }

    #[test]
    fn test_the_count_is_a_read_of_its_own() {
        let generation = StoreGeneration::new();
        let mut projection =
            WindowedListProjection::new(generation, artists_key(SortDirection::Ascending));

        let mut counts = 0;
        let mut read_count = || {
            counts += 1;
            Ok::<usize, StoreError>(120)
        };
        assert_eq!(
            projection
                .count(artists_key(SortDirection::Ascending), &mut read_count)
                .expect("the count read succeeds"),
            120
        );
        assert_eq!(
            projection
                .count(artists_key(SortDirection::Ascending), &mut read_count)
                .expect("the second count read is served from cache"),
            120
        );
        assert_eq!(counts, 1, "one count read per generation");

        // A row read never fills the total, because no row read asked for
        // one: a caller that only draws rows pays for no count.
        let rows: Vec<usize> = (0..120).collect();
        let mut calls = 0;
        let _ = at(&mut projection, &rows, &mut calls, 0);
        assert_eq!(calls, 1);
    }

    #[test]
    fn test_eviction_caps_the_window_count_fifo() {
        let generation = StoreGeneration::new();
        let mut projection =
            WindowedListProjection::new(generation, artists_key(SortDirection::Ascending));
        // One more distinct window than the cache's FIFO cap (8).
        let rows: Vec<usize> = (0..450).collect();
        let mut calls = 0;
        for index in (0..450).step_by(50) {
            let _ = at(&mut projection, &rows, &mut calls, index);
        }
        assert_eq!(calls, 9, "every distinct window was read once");

        {
            let mut read = slice_reader(&rows, &mut calls);
            projection
                .row(artists_key(SortDirection::Ascending), 100, &mut read)
                .expect("a still-cached row is served");
        }
        assert_eq!(calls, 9, "a cached window costs no store read");

        // FIFO eviction has no consequence the read seam can show: an evicted
        // window is simply refetched, byte for byte, when asked for again.
        assert!(
            projection.cached_row(0).is_none(),
            "the oldest window is evicted first when capacity is exceeded"
        );
        assert!(
            projection.cached_row(400).is_some(),
            "the newest window stays cached"
        );
        let cached = (0..450)
            .step_by(50)
            .filter(|o| projection.cached_row(*o).is_some())
            .count();
        assert_eq!(cached, 8, "the FIFO cap keeps at most 8 windows");
    }

    #[test]
    fn test_a_failed_row_read_leaves_the_last_good_row_readable() {
        let generation = StoreGeneration::new();
        let mut projection =
            WindowedListProjection::new(generation.clone(), artists_key(SortDirection::Ascending));
        let rows: Vec<usize> = (0..120).collect();
        let mut calls = 0;
        assert_eq!(at(&mut projection, &rows, &mut calls, 0), Some(0));

        // A committed write bumps the generation, so the next read is no
        // longer served from cache and reaches the reader — which fails. The
        // cache is left untouched, so the last good row is still answerable
        // through the fallback a caller takes.
        generation.bump();
        let mut failing = |_: usize, _: usize| {
            Err::<Vec<usize>, StoreError>(StoreError::InvalidOperation("boom".to_string()))
        };
        assert!(
            projection
                .row(artists_key(SortDirection::Ascending), 0, &mut failing)
                .is_err(),
            "the failure propagates so the seam can log it"
        );
        assert_eq!(
            projection.cached_row(0),
            Some(Arc::new(0)),
            "and the previous window is untouched, so the last good row survives"
        );
    }
}

// --- Paged listings through the read seam over a real store ----------------
//
// The row-at-*i* and count reads the UI renders, driven by the Application
// Store it will actually read. A paged listing is two reads now, so what
// these prove is what the split does and does not buy:
//
// * Row *i* resolves to the store's own row at *i* across window
//   boundaries — the boundaries included, which is the off-by-one the
//   rendered frame would otherwise reveal six weeks later.
// * A generation bump moves the count and the rows together, so a header
//   never reports the new total over the old rows on the frame after a
//   committed write.
// * A failed count read keeps the last good total, so a header never
//   blanks over rows that are still on screen.

#[cfg(test)]
mod paged_listing_real_store_tests {
    use super::*;
    use app::state::TrackSort;
    use app::store::SortDirection;
    use app::views::SessionViews;
    use riff_infra::store::SqliteStore;
    use riff_persistence::store::{LibraryMutationStore, StoreChanged};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// One scratch Application Store plus a `SessionViews` wired to it over
    /// clones of the real handle, with one clone kept outside the seam so a
    /// test can commit mutations while the seam reads.
    struct Real {
        _dir: tempfile::TempDir,
        mutations: SqliteStore,
        views: SessionViews,
    }

    impl Real {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let db_path = dir.path().join("riff.sqlite3");
            let (changes_tx, _changes_rx) = crossbeam_channel::unbounded::<StoreChanged>();
            let store = SqliteStore::open_and_migrate(&db_path, changes_tx)
                .expect("scratch store opens and migrates");
            let mutations = store.clone();
            let views = SessionViews::new(
                Box::new(store.clone()),
                Box::new(store.clone()),
                Box::new(store.clone()),
                Box::new(store.clone()),
            );
            Self {
                _dir: dir,
                mutations,
                views,
            }
        }

        /// Index one track into the Library, path-ordered by `name`.
        fn seed(&mut self, name: &str, title: &str, album: &str, artist: &str) {
            let path = format!("m:/music/{name}.mp3");
            let track = crate::test_utils::create_test_track_with_metadata(
                &path, &path, artist, title, album,
            );
            self.mutations
                .apply_scan_batch(std::slice::from_ref(&track))
                .expect("seeded track commits");
        }

        /// Index `count` tracks in one committed batch, named `NNNN`.
        fn seed_batch(&mut self, first: usize, count: usize) {
            let tracks: Vec<Track> = (0..count)
                .map(|i| {
                    let n = first + i;
                    let path = format!("m:/music/{n:04}.mp3");
                    crate::test_utils::create_test_track_with_metadata(
                        &path,
                        &path,
                        "Ada",
                        &format!("Track {n:04}"),
                        "One",
                    )
                })
                .collect();
            self.mutations
                .apply_scan_batch(&tracks)
                .expect("scan batch commits");
        }

        /// The Track the seam serves for row `index` of the flat list.
        fn title_at(&mut self, index: usize) -> Option<String> {
            self.views
                .track_row("", TrackSort::default(), index)
                .map(|track| track.metadata.title.clone().unwrap_or_default())
        }
    }

    /// The boundary cases over a real store, which is the only place the
    /// store's own `LIMIT`/`OFFSET` answers for a row index. Every position
    /// a window ends or begins at is asserted, so an alignment that is off by
    /// one — or a page-start subtraction that is — fails here rather than in
    /// the rendered UI.
    #[test]
    fn row_at_i_resolves_to_the_stores_own_row_at_every_window_boundary() {
        let mut real = Real::new();
        real.seed_batch(0, 120);

        assert_eq!(real.views.track_count("", TrackSort::default()), 120);

        // The flat listing is path-ordered, and `seed_batch` names tracks
        // `0000..0119` under increasing paths — so row *i* is `Track i`.
        // First position of the first window.
        assert_eq!(real.title_at(0).as_deref(), Some("Track 0000"));
        // Last position of the first window, and the row just past it.
        assert_eq!(real.title_at(49).as_deref(), Some("Track 0049"));
        assert_eq!(real.title_at(50).as_deref(), Some("Track 0050"));
        // First and last of the second window, and the row just past it.
        assert_eq!(real.title_at(99).as_deref(), Some("Track 0099"));
        assert_eq!(real.title_at(100).as_deref(), Some("Track 0100"));
        // A partially filled final window: its last row is the listing's
        // last row, and the row past the end of the listing is `None`.
        assert_eq!(real.title_at(119).as_deref(), Some("Track 0119"));
        assert_eq!(real.title_at(120), None, "past the end is no row at all");
        assert_eq!(real.title_at(400), None);
    }

    /// The same boundaries on a browse root, where the store applies the
    /// sort direction in SQL and the rows are entities rather than Tracks.
    #[test]
    fn a_browse_row_resolves_to_its_own_entity_at_every_window_boundary() {
        let mut real = Real::new();
        for name in ["Ada", "Bee", "Cid"] {
            real.seed(&format!("x_{name}"), "One", "One", name);
        }

        assert_eq!(real.views.artist_count(SortDirection::Ascending), 3);
        assert_eq!(real.views.artist_count(SortDirection::Descending), 3);

        let ascending: Vec<String> = (0..3)
            .map(|i| {
                real.views
                    .artist_row(SortDirection::Ascending, i)
                    .expect("row at i")
                    .name
                    .clone()
            })
            .collect();
        assert_eq!(ascending, ["Ada", "Bee", "Cid"]);

        let descending: Vec<String> = (0..3)
            .map(|i| {
                real.views
                    .artist_row(SortDirection::Descending, i)
                    .expect("row at i")
                    .name
                    .clone()
            })
            .collect();
        assert_eq!(
            descending,
            ["Cid", "Bee", "Ada"],
            "the direction is applied in SQL, so row i of the reversed listing is \
             row i of the reversed order — never a re-read of the ascending one"
        );
        assert!(real.views.artist_row(SortDirection::Ascending, 3).is_none());
    }

    /// A scan committing batch after batch must never leave a listing whose
    /// rows contradict its total in the way a header would show: the count
    /// read and the row read both refresh at the next frame, so a frame
    /// either reports the pre-write count with the pre-write rows or the
    /// post-write count with the post-write rows.
    #[test]
    fn a_scan_committing_concurrently_never_leaves_a_count_and_rows_from_two_moments() {
        const BASE: usize = 30;
        const TOGGLES: usize = 400;
        const TOGGLED: &str = "m:/toggle";

        let mut real = Real::new();
        for n in 0..BASE {
            real.seed(&format!("base{n:02}"), "Base", "One", "Ada");
        }

        let seeding = Arc::new(AtomicBool::new(true));
        let seeding_in_seeder = Arc::clone(&seeding);
        // How many frames the reader has taken. The seeder waits for the
        // reader to reach the floor below before it clears the flag, so the
        // concurrency the test proves is not a race with the scheduler: a
        // seeder that finishes before the reader has read enough frames would
        // fail the `frames > 20` guard without proving anything about the seam.
        let frames_seen = Arc::new(AtomicUsize::new(0));
        let frames_in_seeder = Arc::clone(&frames_seen);
        let mut seeder = real.mutations.clone();
        let seeder = std::thread::spawn(move || {
            let path = format!("{TOGGLED}/one.mp3");
            let track = crate::test_utils::create_test_track_with_metadata(
                &path, &path, "Ada", "Toggle", "One",
            );
            for _ in 0..TOGGLES {
                seeder
                    .apply_scan_batch(std::slice::from_ref(&track))
                    .expect("concurrent scan batch commits");
                seeder
                    .remove_library_path(std::path::Path::new(TOGGLED))
                    .expect("concurrent removal commits");
            }
            while frames_in_seeder.load(Ordering::Acquire) <= 20 {
                std::thread::yield_now();
            }
            seeding_in_seeder.store(false, Ordering::Release);
        });

        let mut frames = 0usize;
        while seeding.load(Ordering::Acquire) {
            // The count read and the row read are two reads, so what the seam
            // guarantees is the one thing that matters to a header: a count
            // is never smaller than the rows a surface can draw under it, and
            // a total is never an arbitrary number between two moments —
            // it is a value from a generation the rows are also from.
            let total = real.views.track_count("", TrackSort::default());
            let row = real.title_at(0);
            assert!(
                row.is_some() == (total > 0),
                "frame {frames}: a total of {total} and a first row of {row:?} cannot \
                 describe two different moments"
            );
            if row.is_some() {
                assert!(
                    total >= 1,
                    "frame {frames}: a listing with a row cannot have a total of {total}"
                );
            }
            frames += 1;
            frames_seen.store(frames, Ordering::Release);
        }
        seeder.join().unwrap();
        assert!(
            frames > 20,
            "the seam must actually be read while the scan commits, saw {frames} frames"
        );

        assert_eq!(
            real.views.track_count("", TrackSort::default()),
            BASE,
            "the toggled track is not left behind"
        );
        assert!(real.title_at(BASE - 1).is_some());
        assert!(
            real.title_at(BASE).is_none(),
            "and the window lists that same total"
        );
    }

    /// A mutation that commits between two frames invalidates the listing
    /// outright: the next frame reports the new count with the new rows,
    /// never the old count over the new rows or the reverse.
    #[test]
    fn a_mutation_between_frames_moves_the_count_and_the_rows_together() {
        let mut real = Real::new();
        for n in 0..3 {
            real.seed(&format!("keep{n}"), &format!("keep{n}"), "One", "Ada");
        }

        assert_eq!(real.views.track_count("", TrackSort::default()), 3);

        real.seed_batch(100, 2);

        assert_eq!(real.views.track_count("", TrackSort::default()), 5);
        let titles: Vec<String> = (0..5)
            .map(|i| real.title_at(i).unwrap_or_default())
            .collect();
        assert_eq!(
            titles,
            ["Track 0100", "Track 0101", "keep0", "keep1", "keep2"],
            "the refetched rows are the new collection, not a mix of the two"
        );
    }

    /// Retargeting the query signature drops the cached rows even when no
    /// mutation committed: the listing a keystroke switches to is the new
    /// listing's own rows and its own count.
    #[test]
    fn retargeting_a_query_signature_drops_rows_at_an_unchanged_generation() {
        let mut real = Real::new();
        real.seed("a_one", "Alpha Call", "One", "Ada");
        real.seed("b_one", "Beta Call", "Two", "Ada");
        real.seed("b_two", "Beta Again", "Two", "Ada");

        let first = real
            .views
            .track_row("alpha", TrackSort::default(), 0)
            .map(|t| t.metadata.title.clone().unwrap_or_default());
        assert_eq!(first.as_deref(), Some("Alpha Call"));
        assert_eq!(real.views.track_count("alpha", TrackSort::default()), 1);

        assert_eq!(
            real.views.track_count("beta", TrackSort::default()),
            2,
            "the retargeted listing serves its own count"
        );
        let beta: Vec<String> = (0..2)
            .map(|i| {
                real.views
                    .track_row("beta", TrackSort::default(), i)
                    .map(|t| t.metadata.title.clone().unwrap_or_default())
                    .unwrap_or_default()
            })
            .collect();
        assert_eq!(
            beta,
            ["Beta Call", "Beta Again"],
            "the retargeted listing serves its own rows, not the previous query's"
        );

        // Switching back re-reads rather than serving the abandoned query's
        // rows, and the flat listing is its own signature again.
        assert_eq!(real.views.track_count("", TrackSort::default()), 3);
    }

    /// The sort direction is part of a browse column's query signature, so
    /// reversing it at an unchanged generation serves the reversed listing
    /// with the count that belongs to it.
    #[test]
    fn retargeting_a_browse_direction_drops_rows_at_an_unchanged_generation() {
        let mut real = Real::new();
        for name in ["Ada", "Bee", "Cid"] {
            real.seed(&format!("x_{name}"), "One", "One", name);
        }

        let ascending: Vec<String> = (0..3)
            .map(|i| {
                real.views
                    .artist_row(SortDirection::Ascending, i)
                    .expect("row at i")
                    .name
                    .clone()
            })
            .collect();
        assert_eq!(ascending, ["Ada", "Bee", "Cid"]);

        let descending: Vec<String> = (0..3)
            .map(|i| {
                real.views
                    .artist_row(SortDirection::Descending, i)
                    .expect("row at i")
                    .name
                    .clone()
            })
            .collect();
        assert_eq!(
            descending,
            ["Cid", "Bee", "Ada"],
            "the same count still describes the reversed listing, and the rows are its own"
        );
        assert_eq!(real.views.artist_count(SortDirection::Descending), 3);
    }
}

// --- End-to-end proofs over real image bytes (thumbnail-cache issue 05) ------
//
// Nothing else in the tree runs a real image through `CoverSource → resolve →
// decode → poll → cache`, and this feature's entire claim is about that chain. The
// `cover_service_tests` above resolve paths that do not exist on disk, which keeps
// the Thumbnail cache inert there — necessary for their dedup assertions, useless
// for proving persistence. So this module is the chain with real encoded JPEGs, a
// real `FileThumbnailCache` over a scratch directory, and a real `CoverWorker` on a
// real thread. Only the tag read is faked, and it is not what the feature is about.
mod cover_thumbnail_cache_tests {
    use super::*;
    use riff_backend::app::cover_service::{ClearCacheOutcome, CoverService, Covers};
    use riff_backend::domain::CoverSource;
    use riff_gui_model::{COVER_CARD, COVER_HERO, COVER_THUMB};
    use riff_infra::media::FileThumbnailCache;
    use riff_library::app::errors::LibraryError;
    use riff_library::app::traits::{
        AudioFormatInfo, CoverLoader, DecodedCover, MetadataReader, RequestedSize,
    };
    use riff_persistence::thumbnail::{EncodedThumbnail, ThumbnailCache};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    const TIMEOUT: Duration = Duration::from_secs(10);

    /// A 600×600 Cover: big enough that every canonical box actually shrinks it, so
    /// the no-upscale rule is the only thing that could make two rungs agree.
    const SOURCE_PX: u32 = 600;

    /// A horizontal gradient, encoded by `03`'s real encoder — so the bytes the
    /// source file holds, the bytes the cache holds, and the pixels the UI would
    /// upload are all produced by the same code the app runs. Flat art would hide a
    /// resample bug; a gradient does not.
    fn gradient_jpeg() -> Vec<u8> {
        let mut rgba = Vec::with_capacity((SOURCE_PX * SOURCE_PX * 4) as usize);
        for _row in 0..SOURCE_PX {
            for x in 0..SOURCE_PX {
                let shade = (x * 255 / SOURCE_PX) as u8;
                rgba.extend_from_slice(&[shade, 40, 255 - shade, 255]);
            }
        }
        fake_encode_thumbnail(&DecodedCover {
            rgba,
            width: SOURCE_PX,
            height: SOURCE_PX,
        })
        .expect("an opaque gradient encodes as JPEG")
        .bytes
    }

    /// An album directory as it exists on disk: a real `cover.jpg`, twelve real
    /// track files beside it, and the cache root their rungs share.
    struct Album {
        dir: Arc<tempfile::TempDir>,
        cover: PathBuf,
        cache_root: PathBuf,
    }

    impl Album {
        fn new() -> Self {
            let dir = tempfile::tempdir().expect("a scratch album directory");
            let cover = dir.path().join("cover.jpg");
            let cache_root = dir.path().join("covers");
            std::fs::write(&cover, gradient_jpeg()).expect("the cover is writable");
            for index in 1..=12 {
                std::fs::write(
                    dir.path().join(format!("0{index:02} - track.mp3")),
                    b"a track file",
                )
                .expect("a track is writable");
            }
            Self {
                dir: Arc::new(dir),
                cover,
                cache_root,
            }
        }

        fn track(&self, index: usize) -> PathBuf {
            self.dir
                .path()
                .join(format!("0{:02} - track.mp3", index + 1))
        }

        fn cache(&self) -> Arc<dyn ThumbnailCache> {
            Arc::new(FileThumbnailCache::with_root(self.cache_root.clone()))
        }

        /// Every stored entry, by name. The cache has no index, so the directory
        /// listing *is* the accounting.
        fn entries(&self) -> Vec<String> {
            let mut found = Vec::new();
            let Ok(buckets) = std::fs::read_dir(&self.cache_root) else {
                return found;
            };
            for bucket in buckets.flatten() {
                let Ok(rungs) = std::fs::read_dir(bucket.path()) else {
                    continue;
                };
                for rung in rungs.flatten() {
                    if rung.path().extension().is_some_and(|ext| ext == "img") {
                        found.push(rung.path().to_string_lossy().to_string());
                    }
                }
            }
            found.sort();
            found
        }
    }

    /// A [`CoverLoader`] over real bytes that counts the loads the cache is supposed
    /// to make unnecessary. Decode and encode are `riff-infra`'s real ones, so the
    /// cached route cannot quietly disagree with the source route here and agree in
    /// production.
    struct RealBytesLoader {
        bytes: Arc<[u8]>,
        calls: Arc<AtomicUsize>,
    }

    impl CoverLoader for RealBytesLoader {
        fn load_cover(
            &self,
            source: &CoverSource,
            size: RequestedSize,
        ) -> Result<Option<DecodedCover>, LibraryError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            // `Ok(None)` for no cover is the port's own contract, and the real
            // adapter keeps it: a fake that answered with pixels regardless would
            // make an artless resolve look served.
            match source {
                CoverSource::None => Ok(None),
                _ => fake_decode_thumbnail(&self.bytes, size).map(Some),
            }
        }

        fn decode_thumbnail(
            &self,
            bytes: &[u8],
            size: RequestedSize,
        ) -> Result<DecodedCover, LibraryError> {
            fake_decode_thumbnail(bytes, size)
        }

        fn encode_thumbnail(&self, cover: &DecodedCover) -> Result<EncodedThumbnail, LibraryError> {
            fake_encode_thumbnail(cover)
        }
    }

    /// The tag read, canned. Which `CoverSource` a track yields is settled by lofty
    /// and is not what these proofs are about; that the *file* the resolve keys on
    /// is real is what matters.
    struct FixedReader {
        source: CoverSource,
    }

    impl MetadataReader for FixedReader {
        fn read_all(
            &self,
            _path: &Path,
        ) -> Result<(TrackMetadata, Duration, CoverSource, AudioFormatInfo), LibraryError> {
            Err(LibraryError::Io(
                "not exercised by the Thumbnail cache tests".to_string(),
            ))
        }

        fn read_cover_source(&self, _path: &Path) -> Result<CoverSource, LibraryError> {
            Ok(self.source.clone())
        }
    }

    /// One service/worker pair, with the loader counter that proves a hit.
    struct Served {
        service: CoverService,
        loader_calls: Arc<AtomicUsize>,
    }

    fn serve(album: &Album, source: CoverSource) -> Served {
        let calls = Arc::new(AtomicUsize::new(0));
        let (service, worker) = CoverService::new(
            Box::new(FixedReader { source }),
            Box::new(RealBytesLoader {
                bytes: Arc::from(gradient_jpeg().into_boxed_slice()),
                calls: Arc::clone(&calls),
            }),
            album.cache(),
            Box::new(|| true),
            inert_stop_flag(),
        );
        std::thread::spawn(move || worker.run());
        Served {
            service,
            loader_calls: calls,
        }
    }

    fn ask(service: &CoverService, path: &Path, size: RequestedSize) {
        service.request(TrackId::from_path(path), path.to_path_buf(), size);
    }

    fn drain(
        service: &CoverService,
        expected: usize,
    ) -> Vec<(TrackId, RequestedSize, Option<DecodedCover>)> {
        let mut collected = Vec::new();
        let start = Instant::now();
        while collected.len() < expected && start.elapsed() < TIMEOUT {
            collected.extend(service.poll());
            if collected.len() < expected {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        collected
    }

    /// Mean per-channel difference between two decodes of the same Cover.
    fn mean_channel_error(a: &DecodedCover, b: &DecodedCover) -> u64 {
        let total: u64 = a
            .rgba
            .iter()
            .zip(b.rgba.iter())
            .map(|(x, y)| u64::from(x.abs_diff(*y)))
            .sum();
        total / u64::try_from(a.rgba.len()).unwrap_or(1).max(1)
    }

    /// Proof 1, and the user's requirement in one sentence: a Cover already
    /// resolved in a previous run does not read or decode its source again. The
    /// second service is a new process for all the cache can tell — nothing is
    /// shared but the directory.
    #[test]
    fn test_a_resolved_cover_is_not_decoded_again_after_a_restart() {
        let album = Album::new();
        let track = album.track(0);

        let first = serve(&album, CoverSource::None);
        ask(&first.service, &track, COVER_CARD);
        let cold = drain(&first.service, 1).remove(0).2.expect("art");
        assert_eq!(first.loader_calls.load(Ordering::SeqCst), 1);
        assert_eq!((cold.width, cold.height), (200, 200));
        drop(first);

        let second = serve(&album, CoverSource::None);
        ask(&second.service, &track, COVER_CARD);
        let warm = drain(&second.service, 1).remove(0).2.expect("art");

        assert_eq!(
            second.loader_calls.load(Ordering::SeqCst),
            0,
            "the loader is the only thing that can read and decode a Cover, and it was never called"
        );
        assert_eq!(
            (warm.width, warm.height),
            (cold.width, cold.height),
            "the cached rung arrives at the box it was asked for"
        );
        assert_eq!(warm.rgba.len(), cold.rgba.len());
        // The rung is a JPEG of the pixels the first run decoded, so a warm start is
        // one generation of lossy compression away from a cold one. That is the
        // accepted trade for a terminal rung — and it is asserted rather than
        // assumed, because a gradient would show a real resample bug immediately.
        assert!(
            mean_channel_error(&cold, &warm) <= 2,
            "a second JPEG generation on a smooth gradient must stay visually identical, got a mean \
             channel error of {}",
            mean_channel_error(&cold, &warm)
        );
    }

    /// Proof 2: the fingerprint is the whole invalidation policy. A replaced cover
    /// file is a different entry, so the new art is decoded rather than the old
    /// rung served.
    #[test]
    fn test_replacing_the_cover_file_rebuilds_the_rung() {
        let album = Album::new();
        let track = album.track(0);

        let before = serve(&album, CoverSource::None);
        ask(&before.service, &track, COVER_CARD);
        drain(&before.service, 1);
        assert_eq!(album.entries().len(), 1);
        drop(before);

        std::fs::write(&album.cover, vec![0u8; 4_096]).expect("the cover is writable");

        let after = serve(&album, CoverSource::None);
        ask(&after.service, &track, COVER_CARD);
        let rebuilt = drain(&after.service, 1).remove(0).2.expect("art");
        assert_eq!(
            after.loader_calls.load(Ordering::SeqCst),
            1,
            "a cover whose (mtime, len) moved is not the cover the cache holds a rung for"
        );
        // The replaced file is not a decodable image at all, so the rung the rebuild
        // stored is the *old* art: the resolve that missed fell back to the loader,
        // which serves the gradient. What proves invalidation is the counter.
        assert_eq!((rebuilt.width, rebuilt.height), (200, 200));
        assert_eq!(
            album.entries().len(),
            2,
            "old and new coexist; nothing is edited in place"
        );
    }

    /// Proof 3: the three canonical boxes are three rungs on disk, and no rung
    /// answers for another.
    #[test]
    fn test_each_canonical_box_is_its_own_rung_on_disk() {
        let album = Album::new();
        let track = album.track(0);
        let served = serve(&album, CoverSource::None);

        for size in [COVER_THUMB, COVER_CARD, COVER_HERO] {
            ask(&served.service, &track, size);
        }
        let results = drain(&served.service, 3);
        let sizes: Vec<(u32, u32)> = results
            .iter()
            .map(|(_, _, cover)| {
                let cover = cover.as_ref().expect("art at every box");
                (cover.width, cover.height)
            })
            .collect();
        assert_eq!(
            sizes,
            vec![(56, 56), (200, 200), (512, 512)],
            "a 600x600 source is larger than every box, so each rung is its own reduction"
        );
        assert_eq!(album.entries().len(), 3, "three rungs, not one shared file");

        // And they stay distinct after a restart: each box asks for its own.
        drop(served);
        let warm = serve(&album, CoverSource::None);
        ask(&warm.service, &track, COVER_HERO);
        let hero = drain(&warm.service, 1).remove(0).2.expect("art");
        assert_eq!((hero.width, hero.height), (512, 512));
        assert_eq!(
            warm.loader_calls.load(Ordering::SeqCst),
            0,
            "the hero rung is found by its own name, not served by the thumbnail's"
        );
    }

    /// Proof 4 — the entire justification for keying on the Source. Twelve tracks
    /// of one album resolve to the same `cover.jpg`, so they share one stored
    /// ladder rather than storing twelve identical ones.
    #[test]
    fn test_twelve_tracks_of_one_album_share_one_stored_ladder() {
        let album = Album::new();
        let served = serve(&album, CoverSource::None);

        for index in 0..12 {
            for size in [COVER_THUMB, COVER_CARD, COVER_HERO] {
                ask(&served.service, &album.track(index), size);
            }
        }
        let results = drain(&served.service, 36);
        assert_eq!(results.len(), 36, "every track at every box is answered");
        assert!(
            results.iter().all(|(_, _, cover)| cover.is_some()),
            "no track of the album is artless"
        );

        assert_eq!(
            album.entries().len(),
            3,
            "one ladder for the album, not twelve: the key is the cover file, not the track"
        );
        assert_eq!(
            served.loader_calls.load(Ordering::SeqCst),
            3,
            "one decode per box, ever — the other 33 requests were answered by the shared rungs"
        );
    }

    /// Proof 5: nothing at all is persisted for an artless subject, which is what
    /// makes "a cover.jpg appeared in this folder later" correct with no directory
    /// component in the key and no rescan signal.
    #[test]
    fn test_an_artless_track_persists_nothing() {
        let empty = Arc::new(tempfile::tempdir().expect("a scratch directory"));
        let track = empty.path().join("01 - track.mp3");
        std::fs::write(&track, b"a track with no artwork anywhere").unwrap();
        let album = Album {
            dir: Arc::clone(&empty),
            cover: empty.path().join("cover.jpg"),
            cache_root: empty.path().join("covers"),
        };

        let served = serve(&album, CoverSource::None);
        ask(&served.service, &track, COVER_CARD);
        let results = drain(&served.service, 1);
        assert_eq!(results[0].2, None, "artless, and reported as such");
        assert!(
            album.entries().is_empty(),
            "a negative result is never written to disk"
        );
        assert!(!album.cache_root.exists(), "not even the root is created");
    }

    /// Proof 6: a directory's own Cover goes through the same cache — and shares
    /// it with the tracks inside it, because a folder row and a track in that
    /// folder resolve to the *same* `cover.jpg`.
    #[test]
    fn test_a_folder_cover_shares_the_ladder_with_the_tracks_inside_it() {
        let album = Album::new();
        let folder = album.dir.path().to_path_buf();

        let served = serve(&album, CoverSource::None);
        served.service.request_folder(&folder, COVER_CARD);
        let results = drain(&served.service, 1);
        assert_eq!(
            results[0]
                .2
                .as_ref()
                .map(|cover| (cover.width, cover.height)),
            Some((200, 200)),
            "the directory's own cover file is what the row shows"
        );
        assert_eq!(served.loader_calls.load(Ordering::SeqCst), 1);
        assert_eq!(album.entries().len(), 1);

        ask(&served.service, &album.track(0), COVER_CARD);
        let track_result = drain(&served.service, 1).remove(0).2.expect("art");
        assert_eq!((track_result.width, track_result.height), (200, 200));
        assert_eq!(
            served.loader_calls.load(Ordering::SeqCst),
            1,
            "the track found the folder row's rung already stored — one Source, one entry"
        );
        assert_eq!(album.entries().len(), 1);
    }

    /// Drain the settled outcome of a clear request, off the UI thread.
    fn poll_clear(service: &CoverService) -> Option<ClearCacheOutcome> {
        let start = Instant::now();
        loop {
            if let Some(outcome) = service.poll_cache_clear() {
                return Some(outcome);
            }
            if start.elapsed() >= TIMEOUT {
                return None;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// The only reclaim the design has, proven through the seam the UI uses: the
    /// deletion happens on the worker, its outcome is polled, and after it the
    /// next request genuinely re-reads and re-decodes — the end-to-end counterpart
    /// to proof 3 above.
    #[test]
    fn test_clearing_the_cache_forces_a_re_resolve_and_repopulates() {
        let album = Album::new();
        let track = album.track(0);
        let served = serve(&album, CoverSource::None);

        ask(&served.service, &track, COVER_CARD);
        drain(&served.service, 1);
        assert_eq!(served.loader_calls.load(Ordering::SeqCst), 1);
        assert_eq!(album.entries().len(), 1);

        served.service.clear_cache();
        assert_eq!(
            poll_clear(&served.service),
            Some(ClearCacheOutcome::Cleared),
            "the settled outcome arrives through the poll, not by blocking the caller"
        );
        assert!(album.entries().is_empty(), "the whole tree is gone");

        ask(&served.service, &track, COVER_CARD);
        let again = drain(&served.service, 1);
        assert!(
            again[0].2.is_some(),
            "the cover still resolves after a clear"
        );
        assert_eq!(
            served.loader_calls.load(Ordering::SeqCst),
            2,
            "and it had to read and decode the source again — nothing was left to serve it"
        );
        assert_eq!(album.entries().len(), 1, "the rung is stored anew");
    }

    /// Pressing clear on a cache that was never written is a success, not a fault:
    /// `remove_dir_all` of an absent root is exactly the state the user asked for.
    #[test]
    fn test_clearing_a_cache_that_was_never_written_reports_success() {
        let album = Album::new();
        assert!(!album.cache_root.exists());
        let served = serve(&album, CoverSource::None);

        served.service.clear_cache();
        assert_eq!(
            poll_clear(&served.service),
            Some(ClearCacheOutcome::Cleared)
        );
    }
}

// --- ReplayGain commit: the two paths agree on which fields move ------------
//
// The `ReplayGain` facts reach the Store through two paths — the Pass's
// per-Track commit (`queue_commit`, which applies the measured tags to the
// Track it queues for the batch) and the Tag Edit's save (`process`, which
// applies them to the Track it resolves from the Store). Both apply the same
// four `TrackMetadata` fields under the same rule: a `Some` field moves, a
// `None` field never clears — so this pins that the measurements and the
// editor's manual values land the same way.
mod replaygain_mirror_tests {
    use super::*;
    use crate::mocks::{MockLibraryMutationStore, MockLibraryQueryStore};
    use riff_backend::app::replaygain_pass::{PassCommand, ReplayGainPass};
    use riff_backend::app::tag_edit_service::{
        TagEditOutcome, TagEditRequest, TagEditService, TagEdits,
    };
    use riff_backend::app::traits::TagEdit;
    use riff_library::app::errors::LibraryError;
    use riff_library::app::traits::{LoudnessAnalyzer, ReplayGainTags, TrackLoudness};
    use riff_load_balancer::app::cancel_token::CancelToken;
    use riff_load_balancer::app::work_budget::{LoadProfile, WorkBudget};
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};

    /// The measurement the analyzer always returns: −6.54 dB / 0.98 linear.
    const MEASURED_GAIN_DB: f32 = -6.54;
    const MEASURED_PEAK: f32 = 0.98;

    /// What the manual edit held before either path ran.
    const MANUAL_TRACK_GAIN: f32 = -99.0;
    const MANUAL_TRACK_PEAK: f32 = 0.11;
    const MANUAL_ALBUM_GAIN: f32 = -77.0;
    const MANUAL_ALBUM_PEAK: f32 = 0.22;

    /// The one write both paths carry: the Track pair, with the Album pair
    /// absent — so two fields are `Some` and two are `None`.
    fn mirror_tags() -> ReplayGainTags {
        ReplayGainTags::track_pair(MEASURED_GAIN_DB, MEASURED_PEAK)
    }

    /// A Track whose four `ReplayGain` fields all hold a manual edit, so a
    /// `None` field that wrongly cleared would be visible.
    fn manually_edited_track() -> Track {
        let mut track = crate::test_utils::create_test_track_with_metadata(
            "/music/t1.mp3",
            "/music/t1.mp3",
            "Artist",
            "Old Title",
            "Album",
        );
        track.metadata.replaygain_track_gain = Some(MANUAL_TRACK_GAIN);
        track.metadata.replaygain_track_peak = Some(MANUAL_TRACK_PEAK);
        track.metadata.replaygain_album_gain = Some(MANUAL_ALBUM_GAIN);
        track.metadata.replaygain_album_peak = Some(MANUAL_ALBUM_PEAK);
        track
    }

    /// The four mirrored fields as one comparable tuple.
    fn mirrored(metadata: &TrackMetadata) -> (Option<f32>, Option<f32>, Option<f32>, Option<f32>) {
        (
            metadata.replaygain_track_gain,
            metadata.replaygain_track_peak,
            metadata.replaygain_album_gain,
            metadata.replaygain_album_peak,
        )
    }

    /// The analyzer: one canned measurement for any file.
    struct CannedAnalyzer;

    impl LoudnessAnalyzer for CannedAnalyzer {
        fn measure_track(&self, _path: &Path) -> Result<TrackLoudness, LibraryError> {
            Ok(TrackLoudness {
                track_gain_db: MEASURED_GAIN_DB,
                track_peak: MEASURED_PEAK,
            })
        }
    }

    /// The Pass path: measure one Track and let the pass commit its batch.
    fn pass_path_metadata() -> TrackMetadata {
        let track = manually_edited_track();
        let queries = MockLibraryQueryStore {
            library: std::collections::HashMap::from([(track.id.clone(), track.clone())]),
            ..Default::default()
        };
        let mutations = MockLibraryMutationStore::new();
        let mut pass = ReplayGainPass::new(
            Arc::new(CannedAnalyzer),
            Box::new(queries),
            Box::new(mutations.clone()),
            Arc::new(riff_library::test_support::AlwaysAvailable),
        );

        let report = pass.run(
            &PassCommand::Track(track.id.clone()),
            &CancelToken::new(),
            &WorkBudget::with_cores(LoadProfile::Light, 1),
            &mut |_, _| {},
        );
        assert_eq!(report.measured, 1, "the pass measured and committed once");

        mutations
            .measured()
            .into_iter()
            .next()
            .expect("the pass committed the measured Track")
            .metadata
    }

    /// The Tag Edit path: save an edit carrying the same `ReplayGain` facts.
    fn tag_edit_path_metadata() -> TrackMetadata {
        let track_id = manually_edited_track().id;
        let mutations = MockLibraryMutationStore::new();
        let (service, worker) = TagEditService::new(
            Box::new(mutations.clone()),
            Arc::new(AtomicBool::new(false)),
        );
        std::thread::spawn(move || worker.run());

        service.submit(TagEditRequest {
            track_id,
            edit: TagEdit::default(),
            replaygain: mirror_tags(),
        });

        let deadline = Instant::now() + Duration::from_secs(10);
        let outcome = loop {
            if let Some(outcome) = service.poll() {
                break outcome;
            }
            assert!(Instant::now() < deadline, "the worker never reported");
            std::thread::sleep(Duration::from_millis(2));
        };
        assert_eq!(outcome, TagEditOutcome::Saved);

        let (_, edit, replaygain) = mutations
            .tag_edits()
            .into_iter()
            .next()
            .expect("the tag edit committed the measured Track");
        let mut metadata = manually_edited_track().metadata;
        edit.apply_to(&mut metadata);
        replaygain.apply_to(&mut metadata);
        metadata
    }

    #[test]
    fn both_paths_commit_the_same_four_fields() {
        let from_pass = pass_path_metadata();
        let from_tag_edit = tag_edit_path_metadata();

        assert_eq!(
            mirrored(&from_pass),
            mirrored(&from_tag_edit),
            "the pass and the tag edit commit the same four fields"
        );

        // `Some` fields moved, in both paths...
        assert_eq!(from_pass.replaygain_track_gain, Some(MEASURED_GAIN_DB));
        assert_eq!(from_pass.replaygain_track_peak, Some(MEASURED_PEAK));
        // ...and `None` fields never cleared the manual edits.
        assert_eq!(from_pass.replaygain_album_gain, Some(MANUAL_ALBUM_GAIN));
        assert_eq!(from_pass.replaygain_album_peak, Some(MANUAL_ALBUM_PEAK));
        assert_eq!(
            tag_edit_path_metadata().replaygain_track_gain,
            from_pass.replaygain_track_gain
        );
    }
}

/// The Session Projection that serves a Custom Smart Playlist's rows and
/// total (ticket 11), pinned at the app seam.
///
/// These tests pin the **port contract only**: the shape of the reads the
/// seam issues — the bounded paged read with the shared sort and the current
/// needle, a count read as zero rows, one window read per missing window,
/// refetch after either generation moves, and the reason carried out of the
/// seam when a read cannot answer fresh. They deliberately do **not** pin
/// matching behaviour: the mock's canned `Vec` slicing cannot prove which
/// Tracks a Rule tree matches, and asserting a stub's canned answer as
/// though it did is exactly the coverage the spec warns against. Matching
/// is proven against a real SQLite store in `crates/riff-infra`'s suite.
#[cfg(test)]
mod custom_list_projection_tests {
    use super::*;
    use crate::mocks::{FailingQuery, LibraryQueryCall, MockLibraryQueryStore, MockPlaylistStore};
    use app::projection::{CustomListDegraded, CustomListKey};
    use app::state::TrackSort;
    use app::store::{LibraryQueryStore, PlaylistStore, StoreGeneration, TrackListOrder};
    use app::views::SessionViews;
    use domain::{
        Combine, Comparison, MatchableField, RootBox, Rule, RuleBox, RuleChild, RuleValue,
    };

    /// Wire a seam to `mock`; returns the seam, the shared mock handle, and
    /// BOTH generation handles read through the widened ports from the
    /// doubles the seam was wired to — the Custom projection watches the
    /// library counter for rows and the playlist counter for the tree, and a
    /// test's bump lands on the very counter the projections observe.
    fn wire_custom(
        mock: MockLibraryQueryStore,
    ) -> (
        SessionViews,
        Arc<Mutex<MockLibraryQueryStore>>,
        StoreGeneration,
        StoreGeneration,
    ) {
        let mock = Arc::new(Mutex::new(mock));
        let playlist_queries = Box::new(MockPlaylistStore::default());
        let playlist_generation = playlist_queries.playlist_generation();
        let views = SessionViews::new(
            Box::new(Arc::clone(&mock)),
            playlist_queries,
            Box::new(riff_persistence::test_support::StubFingerprintQueryStore::empty()),
            Box::new(riff_persistence::test_support::StubFidelityStore::empty()),
        );
        let library_generation = mock.library_generation();
        (views, mock, library_generation, playlist_generation)
    }

    /// A deterministic custom-list id. Rule and Rule Box ids never reach the
    /// seam, so a test only ever names the list's own id.
    fn list_id(name: &str) -> PlaylistId {
        PlaylistId(format!("spl-{name}-0"))
    }

    /// A one-Rule tree: `<field> is <value>` in the Root Box.
    fn one_rule_tree(field: MatchableField, value: &str) -> SmartPlaylistTree {
        SmartPlaylistTree::new(RootBox::new(RuleBox::new(Combine::All).with_children(
            vec![RuleChild::Rule(Rule::new(
                field,
                Comparison::Is,
                Some(RuleValue::Text(value.to_string())),
            ))],
        )))
    }

    /// The same tree with one stored row this build cannot read beside it.
    /// A real store only ever produces such a row from data a `CHECK` list
    /// would reject today (the suite seeds it behind
    /// `PRAGMA ignore_check_constraints`); the double holds what the read
    /// would hand back.
    fn unreadable_tree() -> SmartPlaylistTree {
        one_rule_tree(MatchableField::Title, "kept").with_unreadable(vec![UnreadableRule::new(
            vec![],
            1,
            "mystery_field".to_string(),
            "is".to_string(),
            false,
            Some("x".to_string()),
        )])
    }

    /// `n` deterministic fixture rows, the mock's canned custom listing.
    fn custom_rows(n: usize) -> Vec<Track> {
        (0..n)
            .map(|i| crate::test_utils::create_test_track(&i.to_string(), &format!("f:\\{i}.mp3")))
            .collect()
    }

    #[test]
    fn test_opening_a_custom_list_issues_the_paged_read_with_the_shared_sort_and_needle() {
        let id = list_id("shape");
        let (mut views, mock, _lib_gen, _playlist_gen) = wire_custom(MockLibraryQueryStore {
            smart_playlist_trees: std::collections::HashMap::from([(
                id.clone(),
                one_rule_tree(MatchableField::Title, "shape"),
            )]),
            custom_page: custom_rows(120),
            ..Default::default()
        });

        // The count is its own read: zero rows, the shared sort, the current
        // needle, and the tree in its compiled stored-id spelling.
        assert_eq!(
            views
                .custom_list_count(&id, TrackSort::TitleAsc, Some("needle"))
                .expect("a healthy seam counts fresh"),
            120
        );
        let compiled =
            RuleTree::from_smart_playlist_tree(&one_rule_tree(MatchableField::Title, "shape"))
                .expect("a readable tree bridges");
        assert_eq!(
            mock.lock().unwrap().calls(),
            vec![
                LibraryQueryCall::SmartPlaylistTree(id.clone()),
                LibraryQueryCall::CustomSmartPlaylistPage(
                    compiled.clone(),
                    TrackListOrder::TitleAsc,
                    Some("needle".to_string()),
                    0,
                    0,
                ),
            ],
            "open reads the tree once, then asks the Listing Page for the total ALONE — limit 0, the count sentinel"
        );

        // The row read pages the same query: one window, same sort and needle.
        assert_eq!(
            views
                .custom_list_row(&id, TrackSort::TitleAsc, Some("needle"), 0)
                .expect("a healthy seam rows fresh")
                .expect("row 0 of 120 exists")
                .id
                .0,
            "0"
        );
        assert_eq!(
            mock.lock().unwrap().custom_page_calls(),
            vec![
                (TrackListOrder::TitleAsc, Some("needle".to_string()), 0, 0),
                (TrackListOrder::TitleAsc, Some("needle".to_string()), 0, 50)
            ],
            "a row read fetches one window at the projection's own window size"
        );
        assert_eq!(
            mock.lock().unwrap().smart_playlist_tree_calls(),
            vec![id.clone()],
            "the tree read is cached per playlist epoch, not re-issued per frame"
        );
    }

    #[test]
    fn test_a_new_window_costs_exactly_one_read_and_a_reopen_costs_none() {
        let id = list_id("windows");
        let (mut views, mock, _lib_gen, _playlist_gen) = wire_custom(MockLibraryQueryStore {
            smart_playlist_trees: std::collections::HashMap::from([(
                id.clone(),
                one_rule_tree(MatchableField::Title, "windows"),
            )]),
            custom_page: custom_rows(120),
            ..Default::default()
        });

        assert!(
            views
                .custom_list_row(&id, TrackSort::default(), None, 0)
                .expect("fresh")
                .is_some()
        );
        assert!(
            views
                .custom_list_row(&id, TrackSort::default(), None, 49)
                .expect("fresh")
                .is_some(),
            "row 49 is the last position of the window already in hand"
        );
        assert_eq!(
            mock.lock().unwrap().window_calls(),
            vec![(0, 50)],
            "the second row cost no store read"
        );

        assert!(
            views
                .custom_list_row(&id, TrackSort::default(), None, 50)
                .expect("fresh")
                .is_some()
        );
        assert_eq!(
            mock.lock().unwrap().window_calls(),
            vec![(0, 50), (50, 50)],
            "scrolling to a new window issues exactly one read for it"
        );

        // Re-opened at the same offset — a repaint, or coming back to the
        // list — does not re-query.
        let before = mock.lock().unwrap().calls().len();
        assert_eq!(
            views
                .custom_list_row(&id, TrackSort::default(), None, 12)
                .expect("fresh")
                .expect("row 12 exists")
                .id
                .0,
            "12"
        );
        assert_eq!(
            mock.lock().unwrap().calls().len(),
            before,
            "re-opening the same list at an offset in hand costs no read at all"
        );
    }

    #[test]
    fn test_a_library_bump_refetches_rows_without_re_reading_the_tree() {
        let id = list_id("libbump");
        let (mut views, mock, library_generation, _playlist_gen) =
            wire_custom(MockLibraryQueryStore {
                smart_playlist_trees: std::collections::HashMap::from([(
                    id.clone(),
                    one_rule_tree(MatchableField::Title, "libbump"),
                )]),
                custom_page: custom_rows(3),
                ..Default::default()
            });
        assert!(
            views
                .custom_list_row(&id, TrackSort::default(), None, 0)
                .expect("fresh")
                .is_some()
        );
        assert_eq!(
            views
                .custom_list_count(&id, TrackSort::default(), None)
                .expect("fresh"),
            3
        );

        // A committed Track mutation moves the Library counter: the rows and
        // the total are its membership facts, both refetch; the tree is not,
        // and is not read again.
        library_generation.bump();
        assert!(
            views
                .custom_list_row(&id, TrackSort::default(), None, 0)
                .expect("refetched")
                .is_some()
        );
        assert_eq!(
            views
                .custom_list_count(&id, TrackSort::default(), None)
                .expect("refetched"),
            3
        );
        assert_eq!(
            mock.lock().unwrap().window_calls(),
            vec![(0, 50), (0, 50)],
            "the window refetched once for the new generation"
        );
        assert_eq!(
            mock.lock().unwrap().count_calls(),
            vec![(0, 0), (0, 0)],
            "and the count refetched once too"
        );
        assert_eq!(
            mock.lock().unwrap().smart_playlist_tree_calls(),
            vec![id.clone()],
            "a Track write moved no playlist epoch, so the tree stayed cached"
        );
    }

    #[test]
    fn test_a_playlist_bump_refetches_the_window_and_rereads_the_tree() {
        let id = list_id("plbump");
        let (mut views, mock, _lib_gen, playlist_generation) = wire_custom(MockLibraryQueryStore {
            smart_playlist_trees: std::collections::HashMap::from([(
                id.clone(),
                one_rule_tree(MatchableField::Title, "plbump"),
            )]),
            custom_page: custom_rows(3),
            ..Default::default()
        });
        assert!(
            views
                .custom_list_row(&id, TrackSort::default(), None, 0)
                .expect("fresh")
                .is_some()
        );

        // A name or tree write moves the PLAYLIST generation. The epoch is
        // baked into the window key, so either counter moving drops rows
        // while the cache itself stays single-stamped.
        playlist_generation.bump();
        assert!(
            views
                .custom_list_row(&id, TrackSort::default(), None, 0)
                .expect("refetched")
                .is_some()
        );
        assert_eq!(
            mock.lock().unwrap().window_calls(),
            vec![(0, 50), (0, 50)],
            "the playlist epoch inside the key dropped the window"
        );
        assert_eq!(
            mock.lock().unwrap().smart_playlist_tree_calls(),
            vec![id.clone(), id.clone()],
            "and the tree itself refetched — a save may have replaced it"
        );
    }

    #[test]
    fn test_a_playlist_bump_invalidates_the_custom_listing_but_never_the_flat_library_listing() {
        let id = list_id("cross");
        let compiled =
            RuleTree::from_smart_playlist_tree(&one_rule_tree(MatchableField::Title, "cross"))
                .expect("readable");
        let (mut views, mock, library_generation, playlist_generation) =
            wire_custom(MockLibraryQueryStore {
                flat: custom_rows(60),
                smart_playlist_trees: std::collections::HashMap::from([(
                    id.clone(),
                    one_rule_tree(MatchableField::Title, "cross"),
                )]),
                custom_page: custom_rows(3),
                ..Default::default()
            });
        assert!(views.track_row("", TrackSort::default(), 0).is_some());
        assert!(
            views
                .custom_list_row(&id, TrackSort::default(), None, 0)
                .expect("fresh")
                .is_some()
        );
        let tracks_page = LibraryQueryCall::TracksPage(TrackListOrder::PathAsc, 0, 50);
        let custom_page = LibraryQueryCall::CustomSmartPlaylistPage(
            compiled,
            TrackListOrder::PathAsc,
            None,
            0,
            50,
        );
        assert_eq!(mock.lock().unwrap().count_of(&tracks_page), 1);
        assert_eq!(mock.lock().unwrap().count_of(&custom_page), 1);

        // The two counters are independent on purpose (ticket 08's pairing
        // is intended): a Custom-list save moves the playlist epoch that
        // rides in the window key — the custom listing refetches and the
        // flat Library listing does not…
        playlist_generation.bump();
        assert!(views.track_row("", TrackSort::default(), 0).is_some());
        assert_eq!(
            mock.lock().unwrap().count_of(&tracks_page),
            1,
            "a Playlists-only change never refetches the flat Library listing"
        );
        assert!(
            views
                .custom_list_row(&id, TrackSort::default(), None, 0)
                .expect("refetched")
                .is_some()
        );
        assert_eq!(
            mock.lock().unwrap().count_of(&custom_page),
            2,
            "the same bump does drop the custom window — the playlist epoch is inside the key"
        );
        let tree_reads = mock.lock().unwrap().smart_playlist_tree_calls().len();
        assert_eq!(tree_reads, 2, "the playlist bump re-read the tree once");

        // …and the reverse half, pinned beside the tree cache: a Library
        // bump refetches both listings' rows and re-reads no tree.
        library_generation.bump();
        assert!(views.track_row("", TrackSort::default(), 0).is_some());
        assert!(
            views
                .custom_list_row(&id, TrackSort::default(), None, 0)
                .expect("refetched")
                .is_some()
        );
        assert_eq!(mock.lock().unwrap().count_of(&tracks_page), 2);
        assert_eq!(mock.lock().unwrap().count_of(&custom_page), 3);
        assert_eq!(
            mock.lock().unwrap().smart_playlist_tree_calls().len(),
            tree_reads,
            "a Track write moved no playlist epoch: the tree stayed cached through all of it"
        );
    }

    #[test]
    fn test_two_different_trees_with_the_same_rule_count_are_different_keys() {
        let key_a = CustomListKey {
            tree: RuleTree::from_smart_playlist_tree(&one_rule_tree(MatchableField::Title, "same"))
                .expect("readable"),
            order: TrackListOrder::default(),
            needle: None,
            playlist_epoch: 0,
        };
        let key_b = CustomListKey {
            tree: RuleTree::from_smart_playlist_tree(&one_rule_tree(
                MatchableField::Artist,
                "same",
            ))
            .expect("readable"),
            ..key_a.clone()
        };
        assert!(
            matches!(key_a.tree, RuleTree::Box { ref children, .. } if children.len() == 1),
            "each compiled tree holds exactly one Rule — the rule COUNTs are the same"
        );
        assert!(
            matches!(key_b.tree, RuleTree::Box { ref children, .. } if children.len() == 1),
            "…by construction, one Rule each"
        );
        assert_ne!(
            key_a, key_b,
            "two different trees with one Rule each are different query signatures — the key holds the shape, not a count or a row id"
        );

        // And that is behaviour at the seam, not just struct equality:
        // switching between two such lists refetches.
        let id_a = list_id("tree-a");
        let id_b = list_id("tree-b");
        let (mut views, mock, _lib_gen, _playlist_gen) = wire_custom(MockLibraryQueryStore {
            smart_playlist_trees: std::collections::HashMap::from([
                (id_a.clone(), one_rule_tree(MatchableField::Title, "same")),
                (id_b.clone(), one_rule_tree(MatchableField::Artist, "same")),
            ]),
            custom_page: custom_rows(3),
            ..Default::default()
        });
        assert!(
            views
                .custom_list_row(&id_a, TrackSort::default(), None, 0)
                .expect("fresh")
                .is_some()
        );
        assert!(
            views
                .custom_list_row(&id_b, TrackSort::default(), None, 0)
                .expect("fresh")
                .is_some()
        );
        assert_eq!(
            mock.lock().unwrap().window_calls(),
            vec![(0, 50), (0, 50)],
            "the second list's same index is a different query, not a cache hit"
        );
    }

    #[test]
    fn test_a_failed_window_read_serves_the_last_good_row_beside_the_reason() {
        let id = list_id("degr");
        let (mut views, mock, _lib_gen, _playlist_gen) = wire_custom(MockLibraryQueryStore {
            smart_playlist_trees: std::collections::HashMap::from([(
                id.clone(),
                one_rule_tree(MatchableField::Title, "degr"),
            )]),
            custom_page: custom_rows(120),
            ..Default::default()
        });
        let good = views
            .custom_list_row(&id, TrackSort::default(), None, 7)
            .expect("fresh")
            .expect("row 7 exists");

        // A committed Track mutation invalidates the windows and the refresh
        // fails: the listing keeps its last good rows and the reason comes
        // out of the seam — the same degradation the other caches give,
        // now visible.
        mock.lock()
            .unwrap()
            .failing
            .push(FailingQuery::CustomSmartPlaylistWindow);
        _lib_gen.bump();
        let in_hand = views
            .custom_list_row(&id, TrackSort::default(), None, 7)
            .expect_err("the failing refresh answers degraded");
        assert_eq!(
            in_hand.value.as_ref().map(|track| track.id.0.as_str()),
            Some("7"),
            "the row inside the last good window is still the row to draw"
        );
        assert!(
            in_hand.reason.contains("custom smart playlist boom"),
            "the store's reason reaches the seam: {:?}",
            in_hand.reason
        );
        let never_fetched = views
            .custom_list_row(&id, TrackSort::default(), None, 57)
            .expect_err("also degraded");
        assert!(
            never_fetched.value.is_none(),
            "a row never fetched has no last good — empty, beside the reason, never a silent empty"
        );

        mock.lock().unwrap().failing.clear();
        assert_eq!(
            views
                .custom_list_row(&id, TrackSort::default(), None, 7)
                .expect("healed")
                .expect("row 7 again")
                .id,
            good.id,
            "clearing the failure recovers the fresh route on the next call"
        );
    }

    #[test]
    fn test_a_failed_count_read_keeps_the_total_beside_the_rows_still_rendering() {
        let id = list_id("cnt");
        let (mut views, mock, library_generation, _playlist_gen) =
            wire_custom(MockLibraryQueryStore {
                smart_playlist_trees: std::collections::HashMap::from([(
                    id.clone(),
                    one_rule_tree(MatchableField::Title, "cnt"),
                )]),
                custom_page: custom_rows(120),
                ..Default::default()
            });
        assert_eq!(
            views
                .custom_list_count(&id, TrackSort::default(), None)
                .expect("fresh"),
            120
        );

        // A mutation invalidates the listing and only the count read fails:
        // the header keeps its last good total while the rows move on to
        // the new collection — two reads, two fallbacks.
        mock.lock()
            .unwrap()
            .failing
            .push(FailingQuery::CustomSmartPlaylistCount);
        library_generation.bump();
        let degraded = views
            .custom_list_count(&id, TrackSort::default(), None)
            .expect_err("the failing count answers degraded");
        assert_eq!(
            degraded.value, 120,
            "the total a header keeps beside rows it is still drawing"
        );
        assert!(
            views
                .custom_list_row(&id, TrackSort::default(), None, 0)
                .expect("rows still serve fresh")
                .is_some(),
            "a failed count is its own read — the window path is untouched"
        );
    }

    #[test]
    fn test_an_unreadable_rule_matches_nothing_with_a_reason_and_no_query_at_all() {
        let id = list_id("unread");
        let unreadable = unreadable_tree();
        let (mut views, mock, _lib_gen, _playlist_gen) = wire_custom(MockLibraryQueryStore {
            smart_playlist_trees: std::collections::HashMap::from([(
                id.clone(),
                unreadable.clone(),
            )]),
            custom_page: custom_rows(120),
            ..Default::default()
        });

        // The bridge's rule, directly: unreadable converts to nothing.
        assert!(
            RuleTree::from_smart_playlist_tree(&unreadable).is_none(),
            "a tree holding an Unreadable Rule has no compiled spelling at all"
        );
        assert_eq!(
            RuleTree::from_smart_playlist_tree(&one_rule_tree(MatchableField::Title, "kept"))
                .expect("a readable tree bridges"),
            RuleTree::from_root_box(one_rule_tree(MatchableField::Title, "kept").root()),
            "and the bridge is the documented conversion, not a re-derivation"
        );

        // User story 59 at the seam: no query is issued, the list matches
        // nothing, and the reason comes out rather than collapsing to a
        // silent zero. This is ticket 09's deferred read-side half.
        let degraded = views
            .custom_list_count(&id, TrackSort::default(), None)
            .expect_err("an unreadable list is degraded by definition");
        assert_eq!(degraded.value, 0, "matches nothing");
        assert!(
            degraded.reason.contains("riff cannot read"),
            "carries why: {:?}",
            degraded.reason
        );
        assert!(
            views
                .custom_list_row(&id, TrackSort::default(), None, 0)
                .expect_err("no row either")
                .value
                .is_none(),
            "an unreadable list draws no row"
        );
        assert!(
            mock.lock().unwrap().custom_page_calls().is_empty(),
            "and the proof it is a short-circuit, not a canned empty answer: the page read was never asked"
        );
    }

    #[test]
    fn test_a_gone_list_answers_a_cached_absence_with_a_reason() {
        let id = list_id("gone");
        let (mut views, mock, _lib_gen, _playlist_gen) =
            wire_custom(MockLibraryQueryStore::default());

        let degraded = views
            .custom_list_count(&id, TrackSort::default(), None)
            .expect_err("a list no row carries is not a fresh zero");
        assert_eq!(degraded.value, 0);
        assert!(
            degraded.reason.contains("gone"),
            "says which case it is: {:?}",
            degraded.reason
        );
        assert_eq!(
            mock.lock().unwrap().smart_playlist_tree_calls(),
            vec![id.clone()],
            "the absence is cached: the second read answered without a re-query…"
        );
        assert!(
            views
                .custom_list_row(&id, TrackSort::default(), None, 0)
                .expect_err("and so is the row answer")
                .reason
                .contains("gone"),
            "…including the row read"
        );
        assert_eq!(
            mock.lock().unwrap().smart_playlist_tree_calls(),
            vec![id.clone()],
            "still one tree read for the cold absence across both reads"
        );
    }

    #[test]
    fn test_a_failed_tree_load_serves_the_last_good_rows_with_the_reason() {
        let id = list_id("treeload");
        let (mut views, mock, _lib_gen, playlist_generation) = wire_custom(MockLibraryQueryStore {
            smart_playlist_trees: std::collections::HashMap::from([(
                id.clone(),
                one_rule_tree(MatchableField::Title, "treeload"),
            )]),
            custom_page: custom_rows(120),
            ..Default::default()
        });
        assert!(
            views
                .custom_list_row(&id, TrackSort::default(), None, 3)
                .expect("fresh")
                .is_some()
        );

        // A playlist bump forces the tree reload, and the reload fails: the
        // listing keeps drawing the rows its window in hand already holds —
        // for THIS list's query — beside the reason, and the last good tree
        // rides out on the tree read itself.
        mock.lock()
            .unwrap()
            .failing
            .push(FailingQuery::SmartPlaylistTree);
        playlist_generation.bump();
        let CustomListDegraded { value, reason } = views
            .custom_list_tree(&id)
            .expect_err("the failed tree load answers degraded");
        assert_eq!(
            value.expect("the last good tree is served"),
            one_rule_tree(MatchableField::Title, "treeload"),
            "the editor's re-open sees the tree it last had, not a silent empty one"
        );
        assert!(reason.contains("rule tree read boom"));
        let degraded = views
            .custom_list_row(&id, TrackSort::default(), None, 3)
            .expect_err("and the rows are last-good too");
        assert_eq!(
            degraded.value.as_ref().map(|track| track.id.0.as_str()),
            Some("3"),
            "stale but present, exactly the degradation policy the other caches use"
        );
        assert!(degraded.reason.contains("rule tree read boom"));
    }

    // --- Ticket 17: the live count of a draft tree ---------------------------
    //
    // The editor's "Matches N songs" line counts a tree that is not saved:
    // no list id, no playlist generation, and a shape that changes several
    // times inside one library generation. So it reads through a tree-keyed
    // sibling of the trio above, over the SAME bounded Listing Page read
    // (the total alone, `limit 0`), with its answer held against the
    // compiled tree's shape and stamped on the library generation. These
    // tests pin that port contract — the read counts and the reason
    // channel — never matching behaviour, which is the store seam's proof.

    #[test]
    fn test_a_draft_trees_count_is_a_zero_row_page_read_for_that_exact_tree() {
        let tree = one_rule_tree(MatchableField::Title, "rock");
        let compiled = RuleTree::from_smart_playlist_tree(&tree).expect("a readable tree bridges");
        let (mut views, mock, _lib_gen, _playlist_gen) = wire_custom(MockLibraryQueryStore {
            custom_page: custom_rows(42),
            ..Default::default()
        });

        assert_eq!(
            views
                .custom_list_match_count(&tree)
                .expect("a healthy seam counts fresh"),
            42
        );
        assert_eq!(
            mock.lock().unwrap().calls(),
            vec![LibraryQueryCall::CustomSmartPlaylistPage(
                compiled,
                TrackListOrder::default(),
                None,
                0,
                0,
            )],
            "one read for the total ALONE — limit 0, the count sentinel — \
             for the compiled tree, with no needle and no sort of its own"
        );
        assert!(
            mock.lock().unwrap().window_calls().is_empty(),
            "and a count read is never a window read"
        );
    }

    #[test]
    fn test_the_held_count_is_keyed_on_the_trees_shape() {
        let rock = one_rule_tree(MatchableField::Title, "rock");
        let jazz = one_rule_tree(MatchableField::Title, "jazz");
        let (mut views, mock, _lib_gen, _playlist_gen) = wire_custom(MockLibraryQueryStore {
            custom_page: custom_rows(120),
            ..Default::default()
        });

        assert_eq!(views.custom_list_match_count(&rock).expect("fresh"), 120);
        // Repaints of the unchanged tree: the same shape, so the answer is
        // held against it and no store read comes of them.
        assert_eq!(views.custom_list_match_count(&rock).expect("held"), 120);
        assert_eq!(
            views.custom_list_match_count(&rock).expect("held again"),
            120
        );
        assert_eq!(
            mock.lock().unwrap().custom_page_calls().len(),
            1,
            "a repaint of an unchanged tree does not re-query"
        );

        // The listener commits another value: a different shape, one read.
        assert_eq!(
            views.custom_list_match_count(&jazz).expect("a new shape"),
            120
        );
        assert_eq!(mock.lock().unwrap().custom_page_calls().len(), 2);

        // The canned answer moves under the seam — a fresh read for `rock`
        // would now answer 3 — and the listener commits the earlier value
        // back onto the Rule.
        mock.lock().unwrap().custom_page = custom_rows(3);
        assert_eq!(
            views
                .custom_list_match_count(&rock)
                .expect("the earlier shape is still held"),
            120,
            "editing a Rule back to its previous value reuses the held count"
        );
        assert_eq!(
            mock.lock().unwrap().custom_page_calls().len(),
            2,
            "two shapes, two reads — never a third"
        );
    }

    #[test]
    fn test_the_hold_is_stamped_on_the_library_generation_and_only_that_generation() {
        let tree = one_rule_tree(MatchableField::Title, "stamp");
        let (mut views, mock, library_generation, playlist_generation) =
            wire_custom(MockLibraryQueryStore {
                custom_page: custom_rows(120),
                ..Default::default()
            });
        assert_eq!(views.custom_list_match_count(&tree).expect("fresh"), 120);
        assert_eq!(views.custom_list_match_count(&tree).expect("held"), 120);

        // A name or tree write somewhere else cannot move which tracks this
        // draft matches: the playlists counter is not this hold's stamp.
        playlist_generation.bump();
        assert_eq!(views.custom_list_match_count(&tree).expect("held"), 120);
        assert_eq!(
            mock.lock().unwrap().custom_page_calls().len(),
            1,
            "a playlist bump is not a reason to recount a draft"
        );

        // A scan can: which tracks match moves with the library generation.
        mock.lock().unwrap().custom_page = custom_rows(7);
        library_generation.bump();
        assert_eq!(
            views.custom_list_match_count(&tree).expect("refetched"),
            7,
            "the hold is stamped on the library generation, so a scan refetches"
        );
        assert_eq!(mock.lock().unwrap().custom_page_calls().len(), 2);
    }

    #[test]
    fn test_a_failed_draft_count_carries_the_reason_and_the_last_good_count() {
        let tree = one_rule_tree(MatchableField::Title, "failed");
        let (mut views, mock, library_generation, _playlist_gen) =
            wire_custom(MockLibraryQueryStore {
                custom_page: custom_rows(120),
                ..Default::default()
            });

        // Cold: nothing good is in hand for this shape, so the value to draw
        // is the default beside the reason — and the line draws the reason,
        // never the zero.
        mock.lock()
            .unwrap()
            .failing
            .push(FailingQuery::CustomSmartPlaylistCount);
        let degraded = views
            .custom_list_match_count(&tree)
            .expect_err("a failing count answers degraded");
        assert_eq!(degraded.value, 0, "no last good count exists yet");
        assert!(
            degraded.reason.contains("custom smart playlist boom"),
            "the store's reason reaches the seam: {:?}",
            degraded.reason
        );

        // Healed, then the library moves and the refetch fails: the last good
        // count for this exact shape rides out beside the reason, the same
        // "stale but present" policy every other last-good read uses.
        mock.lock().unwrap().failing.clear();
        assert_eq!(views.custom_list_match_count(&tree).expect("healed"), 120);
        mock.lock()
            .unwrap()
            .failing
            .push(FailingQuery::CustomSmartPlaylistCount);
        library_generation.bump();
        let degraded = views
            .custom_list_match_count(&tree)
            .expect_err("the refetch fails too");
        assert_eq!(
            degraded.value, 120,
            "the last good count for this tree, kept beside the reason"
        );
        assert!(degraded.reason.contains("custom smart playlist boom"));
    }

    #[test]
    fn test_an_unreadable_draft_tree_answers_the_listings_same_reason_with_no_query() {
        let id = list_id("draft-unreadable");
        let unreadable = unreadable_tree();
        let (mut views, mock, _lib_gen, _playlist_gen) = wire_custom(MockLibraryQueryStore {
            smart_playlist_trees: std::collections::HashMap::from([(
                id.clone(),
                unreadable.clone(),
            )]),
            custom_page: custom_rows(120),
            ..Default::default()
        });

        let listing = views
            .custom_list_count(&id, TrackSort::default(), None)
            .expect_err("an unreadable list is degraded by definition");
        let draft = views
            .custom_list_match_count(&unreadable)
            .expect_err("and so is a draft tree holding one");
        assert_eq!(
            draft.reason, listing.reason,
            "the line and the listing carry the SAME reason for the same tree"
        );
        assert_eq!(draft.value, 0, "matches nothing");
        assert!(
            mock.lock().unwrap().custom_page_calls().is_empty(),
            "no query at all: the short-circuit is the tree's own, not a canned answer"
        );
    }
}

/// Ticket 05: the Fidelity Passport read seam and its change notice, driven
/// by direct `SQLite` store writes. The seam returns the stored row only at
/// the current analysis version, caches each answer on the fidelity and
/// Library generations, refetches when either moves, and retries after a
/// store error.
mod fidelity_reads_tests {
    use riff_backend::app::errors::StoreError;
    use riff_backend::app::events::{BackendEvent, BackendEvents};
    use riff_backend::app::store::{
        FidelityCoverage, FidelityStamp, FidelityStore, LibraryMutationStore, StoreChanged,
        StoreGeneration,
    };
    use riff_backend::app::views::{SessionViews, TrackFidelityRead};
    use riff_backend::domain::TrackId;
    use riff_infra::store::SqliteStore;
    use riff_library::app::fidelity::{FIDELITY_ANALYSIS_VERSION, Finding};
    use riff_persistence::fidelity::{
        AudioCodec, FidelityFacts, FidelityStatus, FlaggedTrack, IntegrityOutcome, TrackFidelity,
    };
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// Counting [`FidelityStore`] decorator: delegates to the real store
    /// while counting `track_fidelity` reads and failing them on demand, so
    /// the suite can tell a cached answer from a store hit and prove a failed
    /// read is retried on the next call.
    struct CountingFidelityStore {
        inner: SqliteStore,
        reads: Arc<AtomicUsize>,
        fail_reads: Arc<AtomicBool>,
        coverage_reads: Arc<AtomicUsize>,
        fail_coverage: Arc<AtomicBool>,
    }

    impl CountingFidelityStore {
        fn new(inner: SqliteStore) -> (Self, Arc<AtomicUsize>, Arc<AtomicBool>) {
            let reads = Arc::new(AtomicUsize::new(0));
            let fail_reads = Arc::new(AtomicBool::new(false));
            (
                Self {
                    inner,
                    reads: Arc::clone(&reads),
                    fail_reads: Arc::clone(&fail_reads),
                    coverage_reads: Arc::new(AtomicUsize::new(0)),
                    fail_coverage: Arc::new(AtomicBool::new(false)),
                },
                reads,
                fail_reads,
            )
        }

        fn coverage(inner: SqliteStore) -> (Self, Arc<AtomicUsize>, Arc<AtomicBool>) {
            let coverage_reads = Arc::new(AtomicUsize::new(0));
            let fail_coverage = Arc::new(AtomicBool::new(false));
            (
                Self {
                    inner,
                    reads: Arc::new(AtomicUsize::new(0)),
                    fail_reads: Arc::new(AtomicBool::new(false)),
                    coverage_reads: Arc::clone(&coverage_reads),
                    fail_coverage: Arc::clone(&fail_coverage),
                },
                coverage_reads,
                fail_coverage,
            )
        }
    }

    impl FidelityStore for CountingFidelityStore {
        fn upsert_fidelity_batch(&self, rows: &[TrackFidelity]) -> Result<(), StoreError> {
            self.inner.upsert_fidelity_batch(rows)
        }

        fn track_fidelity(&self, id: &TrackId) -> Result<Option<TrackFidelity>, StoreError> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            if self.fail_reads.load(Ordering::SeqCst) {
                return Err(StoreError::InvalidOperation("fidelity boom".to_string()));
            }
            self.inner.track_fidelity(id)
        }

        fn fidelity_coverage(&self, analysis_version: u32) -> Result<FidelityCoverage, StoreError> {
            self.coverage_reads.fetch_add(1, Ordering::SeqCst);
            if self.fail_coverage.load(Ordering::SeqCst) {
                return Err(StoreError::InvalidOperation(
                    "fidelity coverage boom".to_string(),
                ));
            }
            self.inner.fidelity_coverage(analysis_version)
        }

        fn fidelity_stamps(
            &self,
            analysis_version: u32,
        ) -> Result<HashMap<TrackId, FidelityStamp>, StoreError> {
            self.inner.fidelity_stamps(analysis_version)
        }

        fn flagged_rows(&self, analysis_version: u32) -> Result<Vec<FlaggedTrack>, StoreError> {
            self.inner.flagged_rows(analysis_version)
        }

        fn fidelity_generation(&self) -> StoreGeneration {
            self.inner.fidelity_generation()
        }
    }

    fn probe_track(path: &str, title: &str) -> riff_backend::domain::Track {
        crate::test_utils::create_test_track_with_metadata(
            path,
            path,
            "Fidelity Artist",
            title,
            "Fidelity Album",
        )
    }

    fn ready_row(path: &str, analysis_version: u32) -> TrackFidelity {
        TrackFidelity {
            path: TrackId(path.to_string()),
            analysis_version,
            source_len: 10_000_000,
            source_mtime_nanos: 1_700_000_000_000_000_000,
            status: FidelityStatus::Ready,
            error: None,
            finding_mask: 1,
            deep_outcome: None,
            deep_version: None,
            deep_scanned_at_nanos: None, // Clipped (bit 0): the fixture's facts carry clipping evidence.
            facts: Some(FidelityFacts {
                codec: AudioCodec::Flac,
                sample_rate: 96_000,
                channels: 2,
                bit_depth: Some(24),
                bitrate_bps: None,
                loudness_lufs: Some(-14.2),
                true_peak_dbtp: Some(-0.4),
                sample_peak_dbfs: Some(-0.9),
                loudness_range_lu: Some(6.1),
                plr_lu: Some(13.8),
                clipped_samples: 12,
                clipped_runs: 2,
                bandwidth_hz: Some(21_400.0),
                edge_db_per_octave: Some(17.5),
                dead_zone_share: Some(0.0),
                cutoff_hz: None,
                cutoff_stability_share: None,
                cutoff_spread_khz: None,
                spectral_hole_density: None,
                resample_fingerprint: None,
                effective_bit_depth: Some(24),
                expected_frames: Some(288_000_000),
                decoded_frames: 288_000_000,
                integrity: IntegrityOutcome::Verified,
            }),
            computed_at_nanos: 1,
        }
    }

    fn silent_row(path: &str, analysis_version: u32) -> TrackFidelity {
        TrackFidelity {
            path: TrackId(path.to_string()),
            analysis_version,
            source_len: 10_000_000,
            source_mtime_nanos: 1_700_000_000_000_000_000,
            status: FidelityStatus::Silent,
            error: None,
            finding_mask: 0,
            deep_outcome: None,
            deep_version: None,
            deep_scanned_at_nanos: None,
            facts: Some(FidelityFacts {
                codec: AudioCodec::Pcm,
                sample_rate: 44_100,
                channels: 1,
                bit_depth: Some(16),
                bitrate_bps: None,
                loudness_lufs: None,
                true_peak_dbtp: None,
                sample_peak_dbfs: None,
                loudness_range_lu: None,
                plr_lu: None,
                clipped_samples: 0,
                clipped_runs: 0,
                bandwidth_hz: None,
                edge_db_per_octave: None,
                dead_zone_share: None,
                cutoff_hz: None,
                cutoff_stability_share: None,
                cutoff_spread_khz: None,
                spectral_hole_density: None,
                resample_fingerprint: None,
                effective_bit_depth: None,
                expected_frames: None,
                decoded_frames: 0,
                integrity: IntegrityOutcome::NoChecksum,
            }),
            computed_at_nanos: 1,
        }
    }

    fn failed_row(path: &str, analysis_version: u32, error: &str) -> TrackFidelity {
        TrackFidelity {
            path: TrackId(path.to_string()),
            analysis_version,
            source_len: 0,
            source_mtime_nanos: 0,
            status: FidelityStatus::Failed,
            error: Some(error.to_string()),
            facts: None,
            computed_at_nanos: 2,
            finding_mask: 1 << 6,
            deep_outcome: None,
            deep_version: None,
            deep_scanned_at_nanos: None, // Unreadable (bit 6).
        }
    }

    /// The read the views derive for `row`: findings come from the pure
    /// rules over the row's status, facts, and error.
    fn read_of(row: &TrackFidelity) -> TrackFidelityRead {
        TrackFidelityRead {
            findings: riff_library::app::fidelity::findings(
                &riff_library::app::fidelity::FindingInput {
                    status: row.status,
                    facts: row.facts.as_ref(),
                    error: row.error.as_deref(),

                    deep_outcome: None,
                },
            ),
            row: row.clone(),
        }
    }

    fn open_scratch() -> (tempfile::TempDir, SqliteStore) {
        let dir = tempfile::tempdir().expect("temp dir");
        let (changes_tx, _changes_rx) = crossbeam_channel::unbounded::<StoreChanged>();
        let store = SqliteStore::open_and_migrate(&dir.path().join("riff.sqlite3"), changes_tx)
            .expect("scratch store opens");
        (dir, store)
    }

    fn views_over(store: &SqliteStore, fidelity: CountingFidelityStore) -> SessionViews {
        SessionViews::new(
            Box::new(store.clone()),
            Box::new(crate::mocks::MockPlaylistStore::default()),
            Box::new(riff_persistence::test_support::StubFingerprintQueryStore::empty()),
            Box::new(fidelity),
        )
    }

    #[test]
    fn track_fidelity_returns_the_current_row_and_none_for_missing_or_stale() {
        let (_dir, mut store) = open_scratch();
        let current = probe_track("/music/fidelity/current.flac", "Current");
        let stale = probe_track("/music/fidelity/stale.flac", "Stale");
        store
            .apply_scan_batch(&[current.clone(), stale.clone()])
            .expect("seed tracks");
        let (fidelity, reads, _fail_reads) = CountingFidelityStore::new(store.clone());
        let views = views_over(&store, fidelity);
        let missing = TrackId("/music/fidelity/missing.flac".to_string());

        assert!(views.track_fidelity(&missing).is_none());
        assert!(views.track_fidelity(&missing).is_none());
        assert_eq!(
            reads.load(Ordering::SeqCst),
            1,
            "the missing answer is cached at the revision"
        );

        let row = ready_row(&current.id.0, FIDELITY_ANALYSIS_VERSION);
        store
            .upsert_fidelity_batch(std::slice::from_ref(&row))
            .expect("current-version row commits");
        let read = views
            .track_fidelity(&current.id)
            .expect("the current-version row is served");
        assert_eq!(read, read_of(&row));
        assert_eq!(reads.load(Ordering::SeqCst), 2);
        assert_eq!(views.track_fidelity(&current.id), Some(read_of(&row)));
        assert_eq!(
            reads.load(Ordering::SeqCst),
            2,
            "repeated reads at one revision never query again"
        );

        let stale_row = ready_row(&stale.id.0, FIDELITY_ANALYSIS_VERSION + 1);
        store
            .upsert_fidelity_batch(std::slice::from_ref(&stale_row))
            .expect("older-version row commits");
        assert!(
            views.track_fidelity(&stale.id).is_none(),
            "an older-version row is treated as unanalyzed"
        );
        assert_eq!(reads.load(Ordering::SeqCst), 3);
        assert!(views.track_fidelity(&stale.id).is_none());
        assert_eq!(
            reads.load(Ordering::SeqCst),
            3,
            "the stale-version answer is cached at the revision"
        );
    }

    #[test]
    fn track_fidelity_refetches_on_either_generation_and_retries_after_error() {
        let (_dir, mut store) = open_scratch();
        let target = probe_track("/music/fidelity/target.flac", "Target");
        store
            .apply_scan_batch(std::slice::from_ref(&target))
            .expect("seed track");
        let row = ready_row(&target.id.0, FIDELITY_ANALYSIS_VERSION);
        store
            .upsert_fidelity_batch(std::slice::from_ref(&row))
            .expect("initial row commits");
        let (fidelity, reads, fail_reads) = CountingFidelityStore::new(store.clone());
        let views = views_over(&store, fidelity);

        assert_eq!(views.track_fidelity(&target.id), Some(read_of(&row)));
        assert_eq!(reads.load(Ordering::SeqCst), 1);
        assert_eq!(views.track_fidelity(&target.id), Some(read_of(&row)));
        assert_eq!(reads.load(Ordering::SeqCst), 1, "same revision cached");

        assert!(
            store
                .set_track_favorite(&target.id, true)
                .expect("favorite commits"),
            "a committed Library mutation moved the Library generation"
        );
        assert_eq!(
            views.track_fidelity(&target.id),
            Some(read_of(&row)),
            "the same Passport row is still current after a Library move"
        );
        assert_eq!(
            reads.load(Ordering::SeqCst),
            2,
            "a Library generation change refetches the read"
        );
        assert_eq!(views.track_fidelity(&target.id), Some(read_of(&row)));
        assert_eq!(reads.load(Ordering::SeqCst), 2);

        let replacement = failed_row(&target.id.0, FIDELITY_ANALYSIS_VERSION, "decode failed");
        store
            .upsert_fidelity_batch(std::slice::from_ref(&replacement))
            .expect("replacement row commits");
        assert_eq!(
            views.track_fidelity(&target.id),
            Some(read_of(&replacement))
        );
        assert_eq!(
            reads.load(Ordering::SeqCst),
            3,
            "a fidelity generation change refetches the read"
        );
        assert_eq!(
            views.track_fidelity(&target.id),
            Some(read_of(&replacement))
        );
        assert_eq!(reads.load(Ordering::SeqCst), 3);

        fail_reads.store(true, Ordering::SeqCst);
        let after_error = failed_row(&target.id.0, FIDELITY_ANALYSIS_VERSION, "transient failure");
        store
            .upsert_fidelity_batch(std::slice::from_ref(&after_error))
            .expect("the moved row commits before the read fails");
        assert!(
            views.track_fidelity(&target.id).is_none(),
            "a store error degrades to None"
        );
        assert_eq!(reads.load(Ordering::SeqCst), 4);

        fail_reads.store(false, Ordering::SeqCst);
        assert_eq!(
            views.track_fidelity(&target.id),
            Some(read_of(&after_error)),
            "the next call retries after the failed read"
        );
        assert_eq!(reads.load(Ordering::SeqCst), 5);
        assert_eq!(
            views.track_fidelity(&target.id),
            Some(read_of(&after_error))
        );
        assert_eq!(
            reads.load(Ordering::SeqCst),
            5,
            "the healed answer is cached at its revision"
        );
    }

    #[test]
    fn fidelity_coverage_caches_and_refetches_on_either_generation() {
        let (_dir, mut store) = open_scratch();
        let paths = [
            "/music/fidelity/coverage-ready.flac",
            "/music/fidelity/coverage-silent.flac",
            "/music/fidelity/coverage-failed.flac",
            "/music/fidelity/coverage-stale.flac",
        ];
        let tracks: Vec<_> = paths
            .iter()
            .map(|path| probe_track(path, "Coverage"))
            .collect();
        store.apply_scan_batch(&tracks).expect("seed tracks");
        let rows = [
            ready_row(&tracks[0].id.0, FIDELITY_ANALYSIS_VERSION),
            silent_row(&tracks[1].id.0, FIDELITY_ANALYSIS_VERSION),
            failed_row(&tracks[2].id.0, FIDELITY_ANALYSIS_VERSION, "decode failed"),
            ready_row(&tracks[3].id.0, FIDELITY_ANALYSIS_VERSION + 1),
        ];
        store
            .upsert_fidelity_batch(&rows)
            .expect("initial passports commit");
        let (fidelity, reads, _fail) = CountingFidelityStore::coverage(store.clone());
        let views = views_over(&store, fidelity);

        let expected = FidelityCoverage {
            total: 4,
            ready: 1,
            silent: 1,
            failed: 1,
            flagged: 2,
            unanalyzed: 1,
        };
        assert_eq!(views.fidelity_coverage(), expected);
        assert_eq!(reads.load(Ordering::SeqCst), 1);
        assert_eq!(views.fidelity_coverage(), expected);
        assert_eq!(
            reads.load(Ordering::SeqCst),
            1,
            "repeated reads at one revision never query the aggregate again"
        );

        assert!(
            store
                .set_track_favorite(&tracks[0].id, true)
                .expect("favorite commits"),
            "a committed Library mutation moved the Library generation"
        );
        assert_eq!(
            views.fidelity_coverage(),
            expected,
            "a Library move refetches the coverage"
        );
        assert_eq!(reads.load(Ordering::SeqCst), 2);
        assert_eq!(views.fidelity_coverage(), expected);
        assert_eq!(reads.load(Ordering::SeqCst), 2);

        let replacements = [
            ready_row(&tracks[2].id.0, FIDELITY_ANALYSIS_VERSION),
            silent_row(&tracks[3].id.0, FIDELITY_ANALYSIS_VERSION),
        ];
        store
            .upsert_fidelity_batch(&replacements)
            .expect("replacement passports commit");
        let updated = FidelityCoverage {
            total: 4,
            ready: 2,
            silent: 2,
            failed: 0,
            flagged: 2,
            unanalyzed: 0,
        };
        assert_eq!(
            views.fidelity_coverage(),
            updated,
            "a fidelity batch refetches the coverage"
        );
        assert_eq!(reads.load(Ordering::SeqCst), 3);
        assert_eq!(views.fidelity_coverage(), updated);
        assert_eq!(reads.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn fidelity_coverage_degrades_on_store_error_and_retries() {
        let (_dir, mut store) = open_scratch();
        let ready = probe_track("/music/fidelity/cov-error-ready.flac", "Ready");
        let silent = probe_track("/music/fidelity/cov-error-silent.flac", "Silent");
        store
            .apply_scan_batch(&[ready.clone(), silent.clone()])
            .expect("seed tracks");
        store
            .upsert_fidelity_batch(std::slice::from_ref(&ready_row(
                &ready.id.0,
                FIDELITY_ANALYSIS_VERSION,
            )))
            .expect("ready passport commits");
        let (fidelity, reads, fail) = CountingFidelityStore::coverage(store.clone());
        let views = views_over(&store, fidelity);

        fail.store(true, Ordering::SeqCst);
        assert_eq!(
            views.fidelity_coverage(),
            FidelityCoverage::default(),
            "a first-read failure degrades to an empty coverage"
        );
        assert_eq!(reads.load(Ordering::SeqCst), 1);

        fail.store(false, Ordering::SeqCst);
        let initial = FidelityCoverage {
            total: 2,
            ready: 1,
            silent: 0,
            failed: 0,
            flagged: 1,
            unanalyzed: 1,
        };
        assert_eq!(
            views.fidelity_coverage(),
            initial,
            "the next call retries after the failed read"
        );
        assert_eq!(reads.load(Ordering::SeqCst), 2);
        assert_eq!(views.fidelity_coverage(), initial);
        assert_eq!(
            reads.load(Ordering::SeqCst),
            2,
            "the healed answer is cached"
        );

        fail.store(true, Ordering::SeqCst);
        store
            .upsert_fidelity_batch(std::slice::from_ref(&silent_row(
                &silent.id.0,
                FIDELITY_ANALYSIS_VERSION,
            )))
            .expect("silent passport commits");
        assert_eq!(
            views.fidelity_coverage(),
            initial,
            "a refetch failure keeps the last good coverage"
        );
        assert_eq!(reads.load(Ordering::SeqCst), 3);

        fail.store(false, Ordering::SeqCst);
        assert_eq!(
            views.fidelity_coverage(),
            FidelityCoverage {
                total: 2,
                ready: 1,
                silent: 1,
                failed: 0,
                flagged: 1,
                unanalyzed: 0,
            },
            "the next call after the healed store retries the refetch"
        );
        assert_eq!(reads.load(Ordering::SeqCst), 4);
    }

    /// The read seam derives findings with the pure rules: Ready rows carry
    /// the findings their facts support, Silent rows stay empty, Failed rows
    /// carry exactly `Unreadable` with the stored reason, and a stale-version
    /// row is still not served at all.
    #[test]
    fn track_fidelity_read_derives_findings_from_the_stored_row() {
        let (_dir, mut store) = open_scratch();
        let ready = probe_track("/music/fidelity/findings-ready.flac", "Ready");
        let silent = probe_track("/music/fidelity/findings-silent.flac", "Silent");
        let failed = probe_track("/music/fidelity/findings-failed.flac", "Failed");
        let stale = probe_track("/music/fidelity/findings-stale.flac", "Stale");
        store
            .apply_scan_batch(&[ready.clone(), silent.clone(), failed.clone(), stale.clone()])
            .expect("seed tracks");
        let ready_stored = ready_row(&ready.id.0, FIDELITY_ANALYSIS_VERSION);
        let silent_stored = silent_row(&silent.id.0, FIDELITY_ANALYSIS_VERSION);
        let failed_stored = failed_row(
            &failed.id.0,
            FIDELITY_ANALYSIS_VERSION,
            "decode failed: gone",
        );
        let stale_row = ready_row(&stale.id.0, FIDELITY_ANALYSIS_VERSION + 1);
        store
            .upsert_fidelity_batch(&[
                ready_stored.clone(),
                silent_stored.clone(),
                failed_stored.clone(),
                stale_row,
            ])
            .expect("passports commit");
        let views = views_over(&store, CountingFidelityStore::new(store.clone()).0);

        let read = views.track_fidelity(&ready.id).expect("ready row served");
        assert_eq!(read.row, ready_stored);
        assert_eq!(
            read.findings,
            vec![Finding::Clipped {
                samples: 12,
                runs: 2,
            }],
            "the Ready fixture's facts support exactly the Clipped finding"
        );

        let read = views.track_fidelity(&silent.id).expect("silent row served");
        assert_eq!(read.row, silent_stored);
        assert_eq!(read.findings, vec![], "a silent row carries no findings");

        let read = views.track_fidelity(&failed.id).expect("failed row served");
        assert_eq!(read.row, failed_stored);
        assert_eq!(
            read.findings,
            vec![Finding::Unreadable {
                reason: "decode failed: gone".to_owned(),
            }],
            "a failed row carries exactly Unreadable with the stored reason"
        );

        assert!(
            views.track_fidelity(&stale.id).is_none(),
            "a stale-version row is still not served, findings or otherwise"
        );
    }

    #[test]
    fn a_direct_fidelity_write_reaches_the_inbox_as_a_fidelity_change() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (changes_tx, changes_rx) = crossbeam_channel::unbounded::<StoreChanged>();
        let mut store = SqliteStore::open_and_migrate(&dir.path().join("riff.sqlite3"), changes_tx)
            .expect("scratch store opens");
        let target = probe_track("/music/fidelity/event.flac", "Event");
        store
            .apply_scan_batch(std::slice::from_ref(&target))
            .expect("seed track");

        let mut inbox = BackendEvents::default();
        inbox.subscribe_to_backend_changes(changes_rx);
        let _seeding_events = inbox.events();

        let row = ready_row(&target.id.0, FIDELITY_ANALYSIS_VERSION);
        store
            .upsert_fidelity_batch(std::slice::from_ref(&row))
            .expect("passport row commits");
        assert_eq!(
            inbox.events(),
            vec![BackendEvent::FidelityChanged { generation: 1 }],
            "the committed Passport batch sends only its Fidelity generation"
        );
    }
}

/// Ticket 02: the flagged review list read through the real [`SessionViews`]
/// seam — rows from the Fidelity port's `flagged_rows`, the count from the
/// coverage's `flagged` total (the same answer the header and the
/// Library-pane row draw), both at the current analysis version, both
/// refetched when a committed Passport batch moves the fidelity generation.
mod flagged_reads_tests {
    use super::*;
    use crate::mocks::{MockLibraryQueryStore, MockPlaylistStore};
    use riff_backend::app::errors::StoreError;
    use riff_backend::app::store::{
        FidelityCoverage, FidelityStamp, FidelityStore, StoreGeneration,
    };
    use riff_backend::app::views::SessionViews;
    use riff_library::app::fidelity::FIDELITY_ANALYSIS_VERSION;
    use riff_persistence::fidelity::{
        AudioCodec, FidelityFacts, FidelityStatus, FlaggedTrack, IntegrityOutcome, TrackFidelity,
    };
    use riff_persistence::test_support::{StubFidelityStore, StubFingerprintQueryStore};

    /// Wire a seam whose Fidelity port is `store` itself, returning the
    /// retained stub so a test can commit rows — bumping the fidelity
    /// generation exactly as a committed batch does — between reads — and
    /// the Library generation handle, so a test can move a Library mutation
    /// through the same counter the port serves.
    fn wire_flagged(
        store: StubFidelityStore,
    ) -> (SessionViews, StubFidelityStore, StoreGeneration) {
        let library_generation = StoreGeneration::new();
        let views = SessionViews::new(
            Box::new(MockLibraryQueryStore {
                generation: library_generation.clone(),
                ..MockLibraryQueryStore::default()
            }),
            Box::new(MockPlaylistStore::default()),
            Box::new(StubFingerprintQueryStore::empty()),
            Box::new(store.clone()),
        );
        (views, store, library_generation)
    }

    /// The minimal current-version facts block: measured, nothing fired.
    fn measured_facts() -> FidelityFacts {
        FidelityFacts {
            codec: AudioCodec::Flac,
            sample_rate: 44_100,
            channels: 2,
            bit_depth: Some(16),
            bitrate_bps: None,
            loudness_lufs: None,
            true_peak_dbtp: None,
            sample_peak_dbfs: None,
            loudness_range_lu: None,
            plr_lu: None,
            clipped_samples: 0,
            clipped_runs: 0,
            bandwidth_hz: None,
            edge_db_per_octave: None,
            dead_zone_share: None,
            cutoff_hz: None,
            cutoff_stability_share: None,
            cutoff_spread_khz: None,
            spectral_hole_density: None,
            resample_fingerprint: None,
            effective_bit_depth: None,
            expected_frames: None,
            decoded_frames: 441_000,
            integrity: IntegrityOutcome::NoChecksum,
        }
    }

    /// A ready row carrying one finding (Clipped, bit 0): flagged.
    fn flagged_ready(path: &str, analysis_version: u32) -> TrackFidelity {
        TrackFidelity {
            path: TrackId(path.to_string()),
            analysis_version,
            source_len: 10_000_000,
            source_mtime_nanos: 1,
            status: FidelityStatus::Ready,
            error: None,
            finding_mask: 1,
            deep_outcome: None,
            deep_version: None,
            deep_scanned_at_nanos: None,
            facts: Some(measured_facts()),
            computed_at_nanos: 1,
        }
    }

    /// A ready row with no findings: analyzed, never flagged.
    fn plain_ready(path: &str, analysis_version: u32) -> TrackFidelity {
        TrackFidelity {
            path: TrackId(path.to_string()),
            analysis_version,
            source_len: 10_000_000,
            source_mtime_nanos: 1,
            status: FidelityStatus::Ready,
            error: None,
            finding_mask: 0,
            deep_outcome: None,
            deep_version: None,
            deep_scanned_at_nanos: None,
            facts: Some(measured_facts()),
            computed_at_nanos: 1,
        }
    }

    /// A silent row with no findings: analyzed, never flagged.
    fn silent_row(path: &str, analysis_version: u32) -> TrackFidelity {
        TrackFidelity {
            path: TrackId(path.to_string()),
            analysis_version,
            source_len: 10_000_000,
            source_mtime_nanos: 1,
            status: FidelityStatus::Silent,
            error: None,
            finding_mask: 0,
            deep_outcome: None,
            deep_version: None,
            deep_scanned_at_nanos: None,
            facts: Some(measured_facts()),
            computed_at_nanos: 1,
        }
    }

    /// A failed analysis: counts in both `failed` and `flagged`.
    fn failed_row(path: &str, analysis_version: u32) -> TrackFidelity {
        TrackFidelity {
            path: TrackId(path.to_string()),
            analysis_version,
            source_len: 0,
            source_mtime_nanos: 0,
            status: FidelityStatus::Failed,
            error: Some("decode boom".to_string()),
            finding_mask: 1 << 6,
            deep_outcome: None,
            deep_version: None,
            deep_scanned_at_nanos: None, // Unreadable (bit 6).
            facts: None,
            computed_at_nanos: 2,
        }
    }

    #[test]
    fn flagged_rows_and_the_count_agree_on_the_flagged_predicate() {
        let (mut views, _store, _generation) = wire_flagged(
            StubFidelityStore::empty()
                .with_row(flagged_ready("f:\\b", FIDELITY_ANALYSIS_VERSION))
                .with_row(flagged_ready("f:\\a", FIDELITY_ANALYSIS_VERSION))
                .with_row(plain_ready("f:\\c", FIDELITY_ANALYSIS_VERSION))
                .with_row(silent_row("f:\\s", FIDELITY_ANALYSIS_VERSION))
                .with_row(failed_row("f:\\d", FIDELITY_ANALYSIS_VERSION))
                .with_row(flagged_ready("f:\\e", FIDELITY_ANALYSIS_VERSION + 1)),
        );

        let coverage = views.flagged_coverage();
        assert_eq!(
            coverage.flagged, 3,
            "a and b carry findings, d failed (counts in both); c plain, s silent, and e stale never count"
        );

        let served: Vec<String> = (0..coverage.flagged)
            .map(|index| {
                views
                    .flagged_window(index)
                    .expect("a row inside the coverage total")
                    .track
                    .id
                    .0
                    .clone()
            })
            .collect();
        assert_eq!(
            served,
            vec![
                "f:\\a".to_string(),
                "f:\\b".to_string(),
                "f:\\d".to_string()
            ],
            "the rows are the stub's flagged set, in path order"
        );
        assert!(
            views.flagged_window(coverage.flagged).is_none(),
            "the listing ends exactly at the coverage's flagged total — rows and count read the same predicate and version"
        );
    }

    #[test]
    fn a_fidelity_bump_refetches_the_flagged_rows_and_the_count() {
        let (mut views, store, _generation) = wire_flagged(StubFidelityStore::empty());
        store.store(flagged_ready("f:\\old", FIDELITY_ANALYSIS_VERSION));

        assert_eq!(views.flagged_coverage().flagged, 1);
        assert_eq!(
            views.flagged_window(0).expect("the flagged row").track.id.0,
            "f:\\old"
        );

        // Re-analysis without findings: the row drops out of the coverage
        // and the listing on the fidelity generation.
        store.store(plain_ready("f:\\old", FIDELITY_ANALYSIS_VERSION));
        assert_eq!(
            views.flagged_coverage().flagged,
            0,
            "the re-analyzed row left the coverage"
        );
        assert!(
            views.flagged_window(0).is_none(),
            "the re-analyzed row left the listing"
        );

        // A newly flagged row lands on the same generation move.
        store.store(flagged_ready("f:\\new", FIDELITY_ANALYSIS_VERSION));
        assert_eq!(views.flagged_coverage().flagged, 1);
        assert_eq!(
            views
                .flagged_window(0)
                .expect("the new flagged row")
                .track
                .id
                .0,
            "f:\\new"
        );
    }

    /// A Library mutation: the cascade removed every Track under the root,
    /// so the flagged page the Fidelity port would otherwise still serve is
    /// gone with the rows. The stub stands in for the post-cascade store:
    /// the flagged answer must move on the Library generation alone.
    #[test]
    fn a_library_bump_refetches_the_flagged_rows_and_the_count() {
        let (mut views, store, library_generation) = wire_flagged(StubFidelityStore::empty());
        store.store(flagged_ready("f:\\kept", FIDELITY_ANALYSIS_VERSION));
        store.store(flagged_ready("f:\\removed", FIDELITY_ANALYSIS_VERSION));
        assert_eq!(views.flagged_coverage().flagged, 2);
        let served: Vec<String> = (0..2)
            .map(|index| {
                views
                    .flagged_window(index)
                    .expect("the flagged row")
                    .track
                    .id
                    .0
                    .clone()
            })
            .collect();
        assert_eq!(
            served,
            vec!["f:\\kept".to_string(), "f:\\removed".to_string()]
        );

        // The removal cascades the removed Track's Passport row and moves
        // the Library generation — the one counter the flagged projection
        // retargets its key on. No fidelity bump: the fidelity answer is
        // unchanged, the Library question moved.
        store.remove_row(&TrackId("f:\\removed".to_string()));
        library_generation.bump();

        assert_eq!(
            views.flagged_coverage().flagged,
            1,
            "the removed Track's flagged count left on the Library generation"
        );
        assert_eq!(
            views
                .flagged_window(0)
                .expect("the surviving flagged row")
                .track
                .id
                .0,
            "f:\\kept"
        );
        assert!(
            views.flagged_window(1).is_none(),
            "the listing ends at the new total"
        );
    }

    /// A Fidelity port that serves the flagged list verbatim from a fixed
    /// vector of rows (with real Track metadata), the flagged coverage count
    /// independent of the rows, and a failure knob — so the ranking can be
    /// exercised through the real `SessionViews` seam without a store.
    struct RankedFidelityStore {
        generation: StoreGeneration,
        rows: std::sync::Arc<std::sync::Mutex<Vec<FlaggedTrack>>>,
        flagged_total: usize,
        fail_rows: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }

    impl FidelityStore for RankedFidelityStore {
        fn upsert_fidelity_batch(&self, _rows: &[TrackFidelity]) -> Result<(), StoreError> {
            Ok(())
        }

        fn track_fidelity(&self, _id: &TrackId) -> Result<Option<TrackFidelity>, StoreError> {
            Ok(None)
        }

        fn fidelity_coverage(
            &self,
            _analysis_version: u32,
        ) -> Result<FidelityCoverage, StoreError> {
            Ok(FidelityCoverage {
                total: self.flagged_total,
                flagged: self.flagged_total,
                ..FidelityCoverage::default()
            })
        }

        fn fidelity_stamps(
            &self,
            _analysis_version: u32,
        ) -> Result<std::collections::HashMap<TrackId, FidelityStamp>, StoreError> {
            Ok(std::collections::HashMap::new())
        }

        fn flagged_rows(&self, _analysis_version: u32) -> Result<Vec<FlaggedTrack>, StoreError> {
            if self.fail_rows.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(StoreError::InvalidOperation(
                    "flagged rows boom".to_string(),
                ));
            }
            Ok(self.rows.lock().unwrap().clone())
        }

        fn fidelity_generation(&self) -> StoreGeneration {
            self.generation.clone()
        }
    }

    /// One flagged row with explicit Album metadata and cutoff evidence.
    fn ranked_row(
        path: &str,
        album_artist: &str,
        album: &str,
        finding_mask: u64,
        cutoff_hz: Option<f64>,
    ) -> FlaggedTrack {
        let track = crate::domain::Track::fresh_scan(
            TrackId(path.to_string()),
            std::path::PathBuf::from(path),
            riff_backend::domain::track::TrackMetadata {
                title: Some(path.to_string()),
                album_artist: Some(album_artist.to_string()),
                album: Some(album.to_string()),
                ..riff_backend::domain::track::TrackMetadata::default()
            },
            None,
            None,
            None,
            None,
        );
        FlaggedTrack {
            track,
            status: FidelityStatus::Ready,
            error: None,
            finding_mask,
            cutoff_hz,
        }
    }

    #[test]
    fn album_consistent_tracks_precede_isolated_flags_across_the_whole_listing() {
        // Path order puts the isolated flag `f:\aaa.flac` first and the album
        // pair (`f:\zzz1`, `f:\zzz2`) last; the ranking moves the pair ahead
        // of it globally, before slicing, so an index past the old 50-row
        // window still lands on an album-consistent Track.
        let rows = vec![
            ranked_row("f:\\aaa.flac", "Solo Artist", "Solo Album", 1, None),
            ranked_row("f:\\zzz1.flac", "Artist", "Album", 1 << 3, Some(16_000.0)),
            ranked_row("f:\\zzz2.flac", "Artist", "Album", 1 << 3, Some(16_100.0)),
        ];
        let generation = StoreGeneration::new();
        let store = RankedFidelityStore {
            generation: generation.clone(),
            rows: std::sync::Arc::new(std::sync::Mutex::new(rows)),
            flagged_total: 3,
            fail_rows: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        let library_generation = StoreGeneration::new();
        let mut views = SessionViews::new(
            Box::new(MockLibraryQueryStore {
                generation: library_generation,
                ..MockLibraryQueryStore::default()
            }),
            Box::new(MockPlaylistStore::default()),
            Box::new(StubFingerprintQueryStore::empty()),
            Box::new(store),
        );

        assert_eq!(views.flagged_coverage().flagged, 3);
        let served: Vec<String> = (0..3)
            .map(|index| {
                views
                    .flagged_window(index)
                    .expect("a row inside the coverage total")
                    .track
                    .id
                    .0
                    .clone()
            })
            .collect();
        assert_eq!(
            served,
            vec![
                "f:\\zzz1.flac".to_string(),
                "f:\\zzz2.flac".to_string(),
                "f:\\aaa.flac".to_string(),
            ],
            "the album-consistent pair precedes the isolated flag, which sorts earlier by path"
        );
        assert!(
            views.flagged_window(3).is_none(),
            "the listing ends exactly at the coverage's flagged total"
        );
    }

    #[test]
    fn a_failed_flagged_rows_read_keeps_the_last_good_ranked_snapshot() {
        let rows = vec![
            ranked_row("f:\\aaa.flac", "Solo Artist", "Solo Album", 1, None),
            ranked_row("f:\\zzz1.flac", "Artist", "Album", 1 << 3, Some(16_000.0)),
            ranked_row("f:\\zzz2.flac", "Artist", "Album", 1 << 3, Some(16_100.0)),
        ];
        let generation = StoreGeneration::new();
        let fail_rows = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let store = RankedFidelityStore {
            generation: generation.clone(),
            rows: std::sync::Arc::new(std::sync::Mutex::new(rows)),
            flagged_total: 3,
            fail_rows: std::sync::Arc::clone(&fail_rows),
        };
        let library_generation = StoreGeneration::new();
        let mut views = SessionViews::new(
            Box::new(MockLibraryQueryStore {
                generation: library_generation,
                ..MockLibraryQueryStore::default()
            }),
            Box::new(MockPlaylistStore::default()),
            Box::new(StubFingerprintQueryStore::empty()),
            Box::new(store),
        );

        let first = views.flagged_window(0).expect("the first ranked row");
        assert_eq!(first.track.id.0, "f:\\zzz1.flac");

        // A committed batch moves the fidelity generation; the next read fails.
        generation.bump();
        fail_rows.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(
            views
                .flagged_window(0)
                .expect("the previous snapshot survives the failed fetch")
                .track
                .id
                .0,
            "f:\\zzz1.flac",
            "a failed fetch keeps the last good ranked snapshot"
        );

        // Recovery reloads the ranked snapshot.
        fail_rows.store(false, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(
            views
                .flagged_window(0)
                .expect("the reloaded snapshot")
                .track
                .id
                .0,
            "f:\\zzz1.flac"
        );
    }

    /// The deep lossless verification preference follows the after-scan
    /// pattern: off by default, hydrated from the scalar row, committed back
    /// when it drifts, and restored on the next hydrate.
    #[test]
    fn fidelity_deep_verify_preference_defaults_off_hydrates_and_commits_back() {
        use std::sync::{Arc, Mutex};

        use riff_backend::app::MutexExt;
        use riff_backend::app::preferences::Preferences;
        use riff_backend::app::state::{LibrarySession, PlaybackSession};

        use crate::mocks::{MockSettingsStore, MockTransport, SettingsCall};

        let playback = Arc::new(Mutex::new(PlaybackSession::default()));
        let library = Arc::new(Mutex::new(LibrarySession::default()));
        let mut store = MockSettingsStore::default();
        let mut prefs = Preferences::hydrate(&playback, &library, &store, &MockTransport::new());

        assert!(
            !library.lock_or_recover().fidelity_prefs.deep_verify,
            "the preference defaults off until the listener opts in"
        );

        library.lock_or_recover().fidelity_prefs.deep_verify = true;
        let snapshot = playback.lock_or_recover().clone();
        prefs.commit_if_changed(&snapshot, &library.lock_or_recover(), &mut store);

        assert_eq!(store.calls, vec![SettingsCall::Scalars]);
        assert!(
            store.state.scalars.fidelity_deep_verify,
            "the deep verify toggle persists through the one diff commit"
        );

        store.calls.clear();
        prefs.commit_if_changed(&snapshot, &library.lock_or_recover(), &mut store);
        assert!(store.calls.is_empty(), "an unchanged frame saves nothing");

        let replayed_playback = Arc::new(Mutex::new(PlaybackSession::default()));
        let replayed_library = Arc::new(Mutex::new(LibrarySession::default()));
        let mut replayed = Preferences::hydrate(
            &replayed_playback,
            &replayed_library,
            &store,
            &MockTransport::new(),
        );
        assert!(
            replayed_library
                .lock_or_recover()
                .fidelity_prefs
                .deep_verify,
            "a stored true hydrates back into the session"
        );

        replayed_library
            .lock_or_recover()
            .fidelity_prefs
            .deep_verify = false;
        let snapshot = replayed_playback.lock_or_recover().clone();
        store.calls.clear();
        replayed.commit_if_changed(&snapshot, &replayed_library.lock_or_recover(), &mut store);
        assert_eq!(store.calls, vec![SettingsCall::Scalars]);
        assert!(
            !store.state.scalars.fidelity_deep_verify,
            "turning the preference back off commits false"
        );
    }
}
