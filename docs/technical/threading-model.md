# Threading Model

riff is a multithreaded application. The nsh event loop must stay responsive, audio decoding must not stall the UI, and the operating system's audio callback must never block. To satisfy these constraints the work is split across several threads that communicate through `crossbeam_channel` messages and a small set of shared session structs. This document describes every thread, the channels that connect them, the shared state they touch, and the hard constraints that keep the system correct.

For the end-to-end sequences that these threads participate in, see [./data-flow.md](./data-flow.md). For the types that cross the channels, see [./data-model.md](./data-model.md).

## Threads

Every worker thread is spawned and joined by the Composition Root. `AppRuntime::spawn` in `riff-backend/src/composition.rs` returns the frontend's handles alongside a `RuntimeLifecycle` whose `shutdown` stops each worker and waits for it. The cpal callback thread is owned by the operating system audio stack.

| Thread | Responsibility | Spawned in |
|--------|----------------|------------|
| Main / nsh event loop | Runs the nsh event loop, renders the UI, handles user input, reads the session structs each frame, polls incoming channels. Must never block. | `crates/riff-gui-nsh/src/main.rs` (`platform::run_app`) |
| Audio engine | Owns the decoder factory and the audio output. Drives the decode loop, writes samples into the output's ring buffer, handles every `PlaybackCommand`, and emits `PlaybackUpdate` messages. | `composition.rs` (`run_engine_thread`; engine loop is `AudioEngine::run` in `riff-playback/src/infra/audio_engine.rs`) |
| Playback Coordinator | Receives `PlaybackUpdate` messages and applies them to `Arc<Mutex<PlaybackSession>>`. Commits play history before advancing, replays on repeat-one, auto-advances on `TrackEnded`, stops when nothing follows, and emits typed notices on playback errors. | `composition.rs` (`PlaybackCoordinator::spawn` in `riff-playback`) |
| cpal callback | OS real-time audio thread. Pops samples from the lock-free ring buffer and writes them to the audio device. Never blocks. | Owned by cpal / OS |
| Library scan worker | Runs the `ScanService` coordinator: receives scan requests FIFO and starts one root job per request, so multiple Library Path roots scan concurrently. Each root job has a child `CancelToken` (child of the scan service token, which is a child of the Composition Root's root token), walks the filesystem sequentially with `walkdir` (honoring that root's token), applies the per-window freshness filter, reads metadata through the ordered parallel runner with one background `WorkBudget` permit per read, and commits ordered ~10-track durable batches serially per root. Walk chunks and metadata reads take permits from the shared `WorkBudget`; the scanner and scan service keep no private worker pool. | `composition.rs` (coordinator from `ScanService::new` in `riff-library`; root jobs spawned by the coordinator) |
| Filesystem-event forwarder | Receives raw change paths from the `notify` watcher and delivers each already-debounced batch to the session's Library Path module under the one library-session lock; the module owns the installed live watcher and the deferred-rescan ledger, and requests rescans through the `ScanService`. | `composition.rs` (`spawn_fs_watcher`) |
| Volume-observer poll worker | Polls the host volume observer once per second for mount/unmount/replace events; when any arrive, takes a fresh snapshot and applies it to the Library Path module under the library-session lock, so availability, readiness, watcher start/stop, and any observed path-policy update follow without a manual rescan (persisting a changed policy through the Store off the UI thread). | `composition.rs` (`run_volume_poll_thread`) |
| Load monitor worker | Ticks the shared `LoadCoordinator` on a one-second interval: samples CPU, memory, and disk I/O pressure through the production `LoadMonitor` adapter, EWMA-smooths each metric, and publishes the sample to the shared `WorkBudget`, whose policy lowers the background permit ceiling under pressure; an unavailable or panicking metric reads as zero pressure. Holds no session lock and no channel, and its coordinator clone shares state with the Preferences handle that publishes a saved profile change. | `composition.rs` (`spawn_load_monitor_worker` + `LoadCoordinator::tick` in `riff-backend/src/app/load_coordinator.rs`) |
| Relocation worker | Runs Library Path relocation previews and confirmations off the UI thread: builds the preview request or validates a confirmation under the library-session lock, releases the lock before the Store preview/commit transaction, and re-locks only to apply the committed session state and persist Watch States. The UI submits requests and polls settled outcomes each pump tick, showing `Preparing preview…` / `Relocating…` while a job runs. | `composition.rs` (`spawn_relocation_worker` + `RelocationWorker::run` in `app/relocation_service.rs`) |
| Tag-edit worker | Processes `TagEdit` requests: writes the descriptive tags via lofty and commits the Store facts as one durable change, reporting a single combined outcome. `ReplayGain` edits ride the Store commit only and never write a file. | `composition.rs` (`TagEditService::new` + worker run) |
| Cover worker | Receives cover requests, resolves each one's cover Source, and answers pixels: a Thumbnail already stored on disk is read back and decoded from those bytes, otherwise the Source is read, decoded, and the rung written back for next time. Dedups in-flight work by `(identity, box)`, keeps an artless-verdict LRU, and returns results to the UI. Decoding is the only work it does that a cache cannot skip, and it never happens on the UI thread. | `composition.rs` (`CoverService::new` + worker run) |
| ReplayGain Pass worker | Runs the `ReplayGainPass` use case: receives pass commands (a targeted Track or Album command, or a library-wide run), measures each target through the loudness analyzer (one decode per Track), and commits the Store facts in ~10-Track durable batches; it writes no file. Progress and a settled outcome are reported, a pass honours its cancel flag at measurement boundaries, and every batch already committed stays committed. | `composition.rs` (`PassService::new` + worker run) |
| Fingerprint Pass worker | Runs the `FingerprintPass` use case and matching: receives serial commands (`RunPass`, `ClearAnalysis { root }`), fingerprints selected Tracks in ~10-Track batches, streams pending ready rows through the transient blocking index and full matcher, buffers verified edges until the scan finishes cleanly, then commits edges with `matched = 1` atomically in 10-Track batches; a cancelled or failed match commits nothing and leaves pending Tracks at `matched = 0`. Fingerprint batches already committed stay; cancel is honoured at Track and candidate-batch boundaries. A clear cancels an active pass at the next safe boundary, deletes that root's derived rows, runs bounded `incremental_vacuum(256)` batches, and checkpoints. Holds a clone of the shared `DecodeLane` so only one library-wide decode runs beside the ReplayGain Pass; progress, pass outcome, and clear outcome are polled through the service front end. | `composition.rs` (`FingerprintService::new` + worker run) |
| Fidelity Pass worker | Runs the `FidelityPass` use case: receives serial commands (a targeted Track or a library-wide run), analyzes each Track and commits its Fidelity Passport row in ~10-Track durable batches, and reports progress and a settled outcome. A second library-wide command while one is queued or running is dropped; a targeted command waits in the queue. Cancel is honoured between Tracks and before each flush, keeping every batch already committed. A library-wide run takes a clone of the shared `DecodeLane` for the whole run; targeted Track analysis and the Fidelity pane inspector never take it. | `composition.rs` (`FidelityPassService::new` + worker run) |

Tray events run on the main loop. nsh's platform backend delivers them there, and the handlers dispatch through the UI transport.

The audio engine thread is central to playback. It is a single long-lived loop that polls `cmd_rx` for a `PlaybackCommand` — on the 10 ms `COMMAND_POLL` interval, whether or not a track is loaded, so that an idle engine can still observe a stop request. When it receives `Play(TrackId)` it resolves the Track through the store query port, opens a decoder through the injected `DecoderFactory` (which mints a fresh symphonia `CodecRegistry` per decoder, so the Opus adapter decodes correctly), starts the cpal stream, and enters an inner decode loop that runs until the track ends or a command interrupts it.

## Wiring at Startup

`AppRuntime::spawn` opens the Application Store first — open/migration failures are returned to the caller, never silently tolerated — and then wires everything: the playback and library sessions, the command and update channels, the event inbox, and the store port views.

One shared `SqliteStore` connection serves every store port view; all three session generations (library, playlist, and fingerprint) bump inside the store's mutation impls, and the `StoreChanged` stream feeds the event inbox. The UI's `Box<dyn Transport>` and the tray's transport are both `ChannelTransport`s over the same command channel, so a dispatch is one send straight to the engine — dispatches are not events, and nothing reports them onto the event inbox. The scan service, filesystem watcher, volume observer, tag-edit service, cover service, ReplayGain Pass service, Fingerprint Pass service, and Fidelity Pass service are constructed over the real adapters here, and their worker threads are owned by the returned `RuntimeLifecycle`. After the Settings hydrate, the runtime applies the first volume snapshot to the Library Path module and starts the volume-observer poll worker; the observer also rides on `AppRuntime` for Settings and Locate queries. One `DecodeLane` is minted here and a clone is handed to the ReplayGain Pass, Fingerprint Pass, and Fidelity Pass services; the Fidelity worker takes it only for library-wide runs. `SessionViews` receives the `FingerprintQueryStore` as its third port and the adapter's `CURRENT_ALGORITHM_VERSION` so the duplicate projection reads the rows that adapter writes. The fingerprint service is wired over `ChromaprintFingerprinter`, the Library and fingerprint store ports, and `StoreMaintenance`, with its own stop, cancel, and progress cells. The Fidelity service is wired over `SymphoniaFidelityAnalyzer`, `FileSourceStamps`, the Library query port, and the Fidelity store port, with its own stop, cancel, and progress cells. The watcher is installed as one pair with the scan front end into the session's Library Path module before hydration. The frontend then receives everything it renders with as one `AppRuntime` value. The store's Settings are hydrated here too, after the watch pair is installed and the transports exist: a restored Library Path has its watcher started and the audio engine starts at the restored volume before `spawn` returns.

One shared `WorkBudget` is seeded from the persisted Background load profile before any worker thread starts, together with the `LoadCoordinator` that feeds it. The load monitor worker is spawned once the Settings hydrate, with a clone of the coordinator attached to the hydrated `Preferences`, so a saved profile change reaches the live budget at frame end only after the scalar row saves.

## Shutdown

`AppRuntime::spawn` returns `(AppRuntime, RuntimeLifecycle)`. The nsh frontend stores the lifecycle in `UiModel` (`crates/riff-gui-nsh/src/bridge/runtime.rs`), but no quit path calls `shutdown()` yet, so the process lifetime bounds the worker threads. Tray Quit sets `quit_flag` and calls nsh's `quit()`, which ends the platform event loop and exits the process. Nothing reads `quit_flag` in the current tree.

`shutdown` is idempotent (each handle is taken before it is joined, so a second call returns immediately) and runs in a fixed order:

1. Raise the stop flag of every worker that has one: the audio engine, the scan worker, the tag-edit worker, the cover worker, the ReplayGain Pass worker, the Fingerprint Pass worker, the Fidelity Pass worker, the volume-observer poll worker, the relocation worker, and the load monitor worker. The coordinator and the filesystem-event forwarder need none — they exit when their upstream channel disconnects.
2. Cancel the root `CancelToken`, which cascades into the scan service token and every scanning root's child token, so every in-flight root scan aborts at its next boundary (including a blocked permit wait) and queued roots never start; the pass cancel flag, so a ReplayGain pass in flight aborts at its next measurement boundary; the fingerprint cancel flag, so a Fingerprint pass in flight aborts at its next Track or candidate-batch boundary; and the fidelity cancel flag, so a Fidelity pass in flight aborts at its next Track or flush boundary. What each already committed stays: durability is per batch, and neither an interrupted scan nor an interrupted pass rolls work back. A clear whose vacuum loop is running stops between bounded batches when it observes the stop flag.
3. Join the volume-observer poll worker, so no later snapshot can
   restart a watcher while shutdown tears the watch pair down. The relocation
   worker is raised with the same stop flag batch and joined with the other
   request-channel workers.
4. Clear the installed watch pair through the Library Path module inside the one library-session lock. Releasing the lock drops the filesystem watcher and therefore the event sender the forwarder is parked on; the lock is never held across a join.
5. Join, in dependency order — audio engine first, because the engine's exit is what disconnects the coordinator's update channel, then the coordinator, scan, tag-edit, cover, ReplayGain pass, Fingerprint pass, Fidelity pass, and forwarder. The load monitor is joined last: it holds no channel and no session lock, and its stop lever ends it within one short sleep slice.

A stop is always honored *between* units of work, never inside one: the engine finishes the command it is holding (the gapless self-dispatch through `cmd_tx` is never truncated), the tag-edit worker reports the outcome of the edit it is holding, and a running scan root aborts through its cancel token (or the root cascade on shutdown), keeping every committed batch and publishing no `Complete`.

## The Playback Coordinator in Detail

The coordinator is a thin loop: `while let Ok(update) = update_rx.recv()`, then match on the update and mutate `PlaybackSession`. Most variants are simple field writes (`StateChanged`, `PositionChanged`, `TrackChanged`). The interesting case is `TrackEnded`, which must advance the queue without holding the session lock across a channel send:

1. Lock `PlaybackSession`, decide the continuation, and clone the resulting `TrackId`.
2. Drop the lock before doing anything else.
3. If there is a next track, send `PlaybackCommand::Play(next_id)`; on repeat-one, replay the current track; otherwise re-lock and set the state to `Stopped`.

Play history is committed through the `LibraryMutationStore` port before the advance, so a crash between the two steps records the track that played. Playback errors surface as typed notices: the coordinator sends a pre-formatted message over the notice channel, and BackendEvents stamps it with playback source and error severity — no cross-slice state write ever happens.

This drop-then-reacquire pattern is the canonical example of the "no nested locking / no long-held lock" rule: the lock is never held while sending on a channel, and each critical section is as short as possible.

## The Fingerprint Pass Worker in Detail

The worker loop (`FingerprintWorker::run`, `riff-backend/src/app/fingerprint_service.rs`) wakes on a 10 ms poll timeout, drains its serial `FingerprintCommand` channel, and serves one command to completion. A queued `ClearAnalysis` is promoted ahead of a `RunPass` that has not started; a clear that arrives during a pass has already raised the shared cancel flag (set in `Fingerprints::submit` after the command is sent), so the pass returns at its next Track or candidate-batch boundary, keeps every committed batch, and the clear runs serially afterwards — no fingerprint for the cleared root can commit after it. `RunPass` resets the cancel lever only after a final channel drain, so a previously queued clear cannot be lost and a later one is seen.

The worker publishes progress by writing `(done, total)` under a small mutex cell and `is_running` through an `AtomicBool`; the UI polls these plus the outcome channels (`poll` for `FingerprintPassReport`, `poll_clear` for `ClearReport`) each frame, never blocking. Stop and cancel are `Arc<AtomicBool>` levers owned by the Composition Root's lifecycle: stop ends the worker, cancel aborts a pass at a safe boundary, and the clear's vacuum loop checks stop between batches.

A clear's maintenance runs one `incremental_vacuum_pages(256)` call per store-lock acquisition and stops when `pages_reclaimed == 0` or `remaining_free_pages == 0` (bounded at 4096 batches), then calls `checkpoint_truncate`; projection reads interleave between these short store-lock acquisitions.

## Communication

All cross-thread messaging uses unbounded `crossbeam_channel` channels created in `composition.rs`. Senders are cloned before being moved into threads so that multiple producers can share a channel.

| Direction | Message type | Contents |
|-----------|--------------|----------|
| UI / tray -> audio engine | `PlaybackCommand` | `Play(TrackId)`, `Pause`, `Resume`, `Stop`, `Seek(Duration)`, `SetVolume(f32)`, `Next`, `Previous`, `PlayNext(TrackId)`, `AddToQueue(TrackId)`, `AddMany(Vec<TrackId>)`, `PlayPause` |
| Audio engine -> playback coordinator | `PlaybackUpdate` | `StateChanged(PlaybackState)`, `PositionChanged(PlaybackPosition)`, `TrackChanged(TrackId)`, `TrackEnded`, `Error(String)` |
| Coordinator -> engine | `PlaybackCommand` | The `Play(next_id)` issued on auto-advance |
| Playback Coordinator -> event inbox | `String` notice | A pre-formatted playback failure, stamped by BackendEvents with source and severity |
| Store mutations -> event inbox | `StoreChanged` | Committed-mutation notifications that drive the event surface |
| UI / watcher -> scan service | Scan request | A path to scan plus its trigger; the front-end reserves the per-path active slot (dropping duplicate requests for an already scanning root) and queues the request for the coordinator, which starts one root job with its own child `CancelToken` |
| Scan service -> UI | `ScanOutcome` stream | Per-root progress cadence (`Progress` with path and cumulative count) and a per-root terminal outcome (`Complete` with total, or `Failed` with reason); cancel-all and per-root cancel publish no terminal outcome and keep committed batches |
| `notify` watcher -> fs-event forwarder | `Vec<PathBuf>` | The paths that changed, forwarded to `LibraryPaths::on_fs_events` under the library-session lock |
| UI -> tag-edit service | `TagEditSubmission` | A tag edit; the service answers over an outcome poll |
| UI -> cover service | Cover request | Resolve and decode the art for a track; results come back over the response poll |
| UI / watcher -> pass service | `PassCommand` | A targeted Track or Album command, or a library-wide run; the worker is serial, progress and the settled outcome are polled |
| UI -> fingerprint service | `FingerprintCommand` | `RunPass` or `ClearAnalysis { root }` on the serial command channel; submitting a clear also raises the shared cancel flag |
| Fingerprint worker -> UI | `FingerprintPassReport`, `ClearReport`, progress cell | Polled settled pass outcome, polled settled clear outcome (`root`, `removed_tracks`, `bytes_reclaimed`, `vacuum_batches`, `error`), shared `(done, total)` progress, and the `is_running` flag |

Because the channels are unbounded, producers never block on a slow consumer. Backpressure for audio is enforced inside the output adapter (see below), not by the channel.

## Shared State

A small set of values is shared between threads behind `Arc<Mutex<_>>`:

- **`Arc<Mutex<PlaybackSession>>`** — the playback half of the session state: queue, playback state, current position, volume, mute. Read by the engine, mutated by the Playback Coordinator, read by the tray and UI.
- **`Arc<Mutex<LibrarySession>>`** — the library half: selection, views, search, library paths and statuses, availability decisions, scan status, watch states, and the Library Path module's installed watch pair with its deferred-rescan ledger. Owned by the frontend's rendering loop, the library services, and the volume-observer poll worker.
- **`Arc<Mutex<BackendEvents>>`** — the event inbox; both transports record onto it and the UI drains it.
- **`WorkBudget` and the `CancelToken` tree** — the shared background/interactive permit budget and the cancellation tree (`riff-library/src/app/work_budget.rs`, `cancel_token.rs`). Library Scan's coordinator and every root job take background permits from the `WorkBudget` for walk chunks and metadata reads (its walk closure receives the root's child token), and the scan service token is a child of the Composition Root's root token with one child token per queued or running root. Cancelling a root token aborts only that root's permit waits, walk, reads, and commits; cancelling the root token cascades to every scan root at shutdown. The scanner and scan service have no private worker pool: the scan coordinator starts one root job thread per in-flight root, and the ordered read runner uses scoped workers for the current 10-track batch, with every walk and read bounded by the shared budget.
- **`DecodeLane`** — one poison-recovering `Arc<Mutex<()>>`-backed handle (`riff-library/src/app/decode_lane.rs`) cloned into the ReplayGain Pass, Fingerprint Pass, and Fidelity Pass services. The ReplayGain worker takes the guard for library-wide and album-wide runs (not targeted Track commands), the Fingerprint Pass takes it for its pass run, and the Fidelity worker takes it for a library-wide run (targeted Track analysis and the Fidelity pane inspector never do); the guard is held for the whole run and released when it returns (completed, failed, or cancelled), so only one library-wide decode runs at a time. Waiting retries every 10 ms and observes stop and cancel, so a cancelled or stopping pass returns promptly. It is not a session mutex and does not guard application state.

The filesystem-event forwarder, both frontend watch handlers, and `Preferences` each take the one library lock for their watch work; no second cell guards watch state. The two session mutexes are independent: code must never hold one while acquiring the other. The audio ring buffer between the decode loop and the cpal callback is a lock-free SPSC ring (`ringbuf`) inside `CpalAudioOutput` (`riff-infra`) and is not part of the application surface.

### Root availability and relocation lock discipline

`LibraryRootAvailability` (`riff-backend/src/app/library_paths.rs`) is the `RootAvailability` adapter the scan and analysis workers call. It locks the Library Session only for the `LibraryPaths::is_path_available` lookup and releases it before the worker touches the filesystem, decodes, or commits; workers never carry that lock across their work. A caller that already holds the Library Session lock must not call it — the filesystem-event forwarder collects changed roots under the lock and requests scans only after dropping it.

`LibraryPaths::apply_volume_snapshot` runs under the Library Session lock from the volume-observer poll worker and the launch availability pass; it only updates availability, readiness, Watch State and watcher start/stop, and writes no Store rows. Confirming a relocated Library Path runs the Store's single `commit_relocation` transaction, then updates the in-memory record, Watch State and watcher binding; a watcher-start failure after the confirmed relocation becomes a `Warning` Watch State rather than an unavailable Library Path. The Settings confirmation path snapshots the Playback Session and drops its lock before taking the Library Session lock, so the two session mutexes are never held together.

## Constraints

These constraints are essential. Violating any of them causes audio glitches, deadlocks, or a frozen UI.

### The cpal callback never blocks

The cpal callback runs on a real-time OS audio thread and only pops samples from the lock-free ring buffer. It performs no locking, allocation, or channel traffic. Blocking on this thread would cause audible dropouts and can destabilize the audio device.

### Decode-loop backpressure

The engine pushes decoded samples into the output adapter with a blocking write: when the ring buffer is full, the write parks the engine thread until the callback drains space, so the decoder can never run ahead of playback unboundedly. Between batches the engine also polls the command channel (a 10 ms poll cadence) so `Pause`, `Stop`, `Seek`, and volume changes are honored promptly. Decoding proceeds in chunks of up to 4096 samples via `decoder.next_frames`, and position updates are computed sample-accurately from the decoded count.

### The UI never blocks

The main thread must return from each frame quickly. All heavy work — scanning, tag writing, metadata reading, image decoding — happens on worker threads. The UI only ever performs non-blocking polls on its incoming channels and short locked reads of the session structs. The nsh shell's own window tracking is reactive rather than a per-frame OS poll: `shell/layout.rs`'s geometry effect observes the window state and reports a settled move or resize to `Preferences`, whose frame-end diff-commit lands it in the Application Store. It spawns no worker, owns no channel, and is joined by nothing, which is why the thread inventory above has no entry for it.

### No nested locking

The session structs each have exactly one mutex. Code must never hold a session lock while acquiring another lock, and must never hold it across a long-running operation. Where a command needs both a state read and a follow-up action (for example, the coordinator advancing the queue on `TrackEnded`), the lock is dropped before the next acquisition. The `MutexExt::lock_or_recover` helper is used everywhere so that a poisoned lock is recovered rather than causing a panic.

### Pass decode serialization and store lock boundaries

The ReplayGain Pass, Fingerprint Pass, and Fidelity Pass workers are independent threads with their own stop and cancel flags; they share only the `DecodeLane`. The ReplayGain worker acquires the lane for library-wide and album-wide commands — a targeted Track command never takes it — the Fingerprint Pass acquires it for its run, and the Fidelity worker acquires it for a library-wide command (a targeted Track command and the Fidelity pane inspector never take it); the guard is held for the whole run and released on return, so the library-wide passes never decode concurrently and a panicking pass cannot wedge the others (the lock is poison-recovering). Waiting tries the lock every 10 ms and checks stop and cancel, so a cancelled or stopping pass does not wait behind another decode run. The lane is not a session mutex, and no session lock is acquired while waiting for it or holding it; the pass still takes the store connection briefly per batch as described below.

The Application Store's single connection mutex is taken only for one bounded call at a time. For a Fingerprint Pass that is a selection metadata read, a 10-Track fingerprint batch commit, a 256-row keyset page of ready fingerprints, a 10-Track match commit, the clear transaction, one `incremental_vacuum(256)` batch, or the final `wal_checkpoint(TRUNCATE)`. The clear worker releases the store lock between vacuum batches so the pump's Duplicate Tracks projection reads (and the user's UI) stay responsive; the total vacuum loop is also bounded at 4096 batches and yields when the worker's stop lever is raised.

## End-of-File Drain Behavior

When the decoder reaches the end of a track, the engine does not stop the stream immediately, because the output buffer still holds samples that have not yet reached the device. Instead it:

1. Sends `PlaybackUpdate::TrackEnded` so the coordinator can advance the queue.
2. Enters a drain loop that waits for the buffer to empty, polling the command channel as it waits.
3. If a `Stop` command arrives during the drain, discards the remaining samples and breaks out immediately.
4. Once the buffer is empty, breaks out of the decode loop and stops the stream.

The buffer is otherwise drained naturally through the callback. The buffer is cleared explicitly only at the start of a new track, on a `Stop` command, or on a `Seek`.

## Gapless Handoff

For gapless-eligible transitions (compatible formats, no shuffle, a successor to hand off to — pinned by `gapless::is_gapless_eligible`), the engine pre-decodes the successor track's first samples into a bounded pre-buffer while the current track finishes, then hands off without waiting on a fresh `init` on the hot path. The eligibility math and frame/duration conversions live in `riff-playback/src/app/gapless.rs`; the pre-buffer cap is 4 seconds of audio at the track's rate.

## See also

- [./data-flow.md](./data-flow.md) — the playback, scanning, cover-resolution, paged-listing, Fingerprint Pass, and analysis-clear sequences these threads execute.
- [./architecture.md](./architecture.md) — the crate boundaries and where each thread's code lives.
