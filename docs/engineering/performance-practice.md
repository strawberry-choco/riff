# Performance practice

This note records the practice behind riff's benchmark suite: how mature projects run performance work, what riff adopts now, and what changes when the manual cadence stops being enough. The harness itself is documented in [performance-benchmarking.md](performance-benchmarking.md).

## What mature projects converge on

The details differ, but the durable systems share a small set of decisions.

### Measure critical paths, not methods

The Rust Performance Book starts with workloads that represent realistic use. The .NET performance repository goes further: benchmark the hot paths and common use cases, not every public method or error path, and keep each case to one code path. rustc-perf calls its end-to-end crates the primary suite because they represent what developers actually compile, and keeps a smaller stable set for long-term trends.

A benchmark suite is a product with a scope. Too many cases make a run slow and make noise harder to interpret. Too few make the numbers easy to game or miss the path that matters.

### Make the workload an immutable identity

.NET's design guidelines require stable benchmark IDs. A rename or parameter change is a breaking change because historical reports key on the ID. rustc-perf versions its benchmark suite, and marks a stable set that is deliberately not edited so release-to-release trends stay meaningful.

The same rule applies to fixtures. A dataset is identified by a recipe: generator version, seed, counts, layout, tag profile, and art profile. If any of those changes, the historical series is a different measurement.

### Control and state the cache state

Criterion separates warmup from measurement. Its analysis also classifies outliers rather than silently deleting them. CodSpeed distinguishes CPU-simulation behavior from wall-clock behavior and excludes system-call time from its simulation metric because system calls add variance. Its documentation is explicit that process isolation and one-benchmark-per-binary reduce state-dependent variance.

The professional version of "cold" is not a guess. Either the harness controls the state, or the result names the state it could not control. riff cannot portably flush the OS file cache, so its scan cases say "fresh store, warm OS cache" rather than claiming cold storage.

### Record raw evidence and environment

MongoDB's DSI collects the test configuration, logs, and host diagnostics with every run because the servers are gone by the time a person investigates. rustc-perf stores per-artifact results and reports the baseline and variance history. .NET exports immutable IDs and full result distributions to a reporting system.

A single formatted number is not evidence. Store the samples, the environment, the fixture identity, the source revision, and whether the result passed its correctness checks.

### Compare carefully and let history set the noise floor

Criterion bootstraps a confidence interval and applies a configurable noise threshold before calling a difference real. rustc-perf derives a significance threshold from each benchmark's historical variance, then still asks a person to judge noise and acceptable regressions. Bencher's continuous-benchmarking guidance is blunt that general-purpose CI runners can vary by more than 30%, while a stable dedicated runner can stay under a few percent.

The practical rules that follow:

- Compare on the same machine, OS, toolchain, build profile, and fixture.
- Run the baseline and candidate close together, ideally alternating.
- Report medians, ranges, and sample counts.
- Treat overlapping ranges as inconclusive, not as a small win.
- Do not compare different machines and call the difference a code change.

### Separate measurement from profiling

Benchmarks answer "how much". Profilers answer "where". The Benchmark Checklist and the Rust Performance Book both treat profiling as a separate run. A profiler changes timing, and a benchmark with no limiter named is not actionable. rustc-perf runs Cachegrind, perf, and self-profile tools alongside the measurements, not as the measurement.

### Put performance in the development loop

The strongest projects make performance visible at the point a change lands.

- rustc-perf benchmarks merged changes automatically, supports manual try runs, posts a summary on the pull request, and runs a weekly triage. Regressions are discussed, not automatically blocked.
- MongoDB runs hundreds of end-to-end benchmarks daily in CI and uses change-point detection on the time series. Most major regressions in its 4.2 cycle were fixed before release.
- Chrome's perf waterfall runs on dedicated lab machines, bisects regressions to a commit, and expects the author to fix or justify the regression. A speed regression is a bug unless the tradeoff is explicit.

The common shape is a stable runner, a small suite, history, a comparison against a parent, and a human decision policy. The tooling is less important than the loop.

### Use CI only where the measurement is trustworthy

Bencher and CodSpeed both document the tension. Shared CI is noisy. Options are a dedicated bare-metal runner, relative comparisons on the same runner, or a metric that is less sensitive to system noise, such as instruction count or CPU simulation. CodSpeed's simulation mode is useful for pure code, but it excludes system calls, so it is not a substitute for a scan or SQLite path that is dominated by I/O and kernel work.

riff is offline-first and has no external performance service. Its first step is therefore a local manual suite with recorded evidence. A CI gate comes after the suite has enough history to know its variance.

## What riff adopts now

The harness follows the practices that survive a small project.

| Practice | riff today |
|---|---|
| Scope | Real scan and view critical paths; metadata and art as an opt-in suite. No one-benchmark-per-method catalogue. |
| Stable identity | `(id, dataset)` for every case. Changed work gets a new ID. Fixture schema is versioned. |
| Fixture discipline | Deterministic synthetic libraries, cached with a marker, identical layout across runs. |
| Build parity | Release profile only. Debug runs are refused. |
| Evidence | Raw nanosecond samples, median/min/max/mean, sample count, errors, verification, environment, Git revision, fixture schema. |
| State labels | Fresh store and fresh projections are explicit. OS cache limitations are stated. |
| Comparison | Same-profile, same-fixture, same-environment pairing. Range overlap and a noise floor prevent false wins. |
| Profiling | Separate. The suite does not claim to explain a number it cannot attribute. |
| CI | Compiles the example, never runs or gates timings. |

The suite is intentionally small. It covers the paths the old throwaway baseline showed dominating, and leaves UI, playback, covers, and tag editing as named gaps rather than pretending a few SQLite timings represent the whole app.

## Operating cadence

Use the suite when a change could move a library path or when a number needs a decision.

1. Run the current code with the profile that matches the question. Save the run JSON.
2. Make one change.
3. Run the same profile and the same fixtures. Read the auto-comparison.
4. If the result is close, run five or more samples, then repeat the baseline and candidate back to back on a quiet machine.
5. If a regression is real, profile it before choosing a fix. The benchmark names the path; it does not name the cause.
6. Keep the accepted result as a local baseline artifact. Do not commit machine-specific numbers as if they were portable.

Run `core` before a release or after a batch of scan, store, or view work. Run `full` when the 1M-track and tagged-art paths are part of the question. Run the smoke profile after changing the harness itself.

## When to promote to continuous benchmarking

The manual suite should earn its way into CI. The trigger is a stable comparison loop, not a desire for a dashboard.

1. **Freeze case IDs and collection.** If IDs and fixtures still move every few weeks, a historical series is not meaningful yet.
2. **Measure the variance.** Run the same commit five or more times. If the range is too wide for the changes you care about, fix the runner or the case before adding a gate.
3. **Pick the measurement venue.** Use a dedicated machine or a stable self-hosted runner for wall-clock scan and SQLite cases. For pure functions, add a separate `cargo bench` suite with Divan or Criterion and use a simulation or instruction-count service if wall-clock noise remains.
4. **Set a policy.** A threshold based on observed variance, a minimum sample count, and a triage owner. A red build should mean a measured change that a person can investigate, not a noisy blip.
5. **Record accepted tradeoffs.** Chrome's policy is the model. A regression can land when the change buys something worth more, but the author states the cost and the reason.

Until then, a suite that is run deliberately and read carefully is better than a CI job nobody trusts.

## Design alternatives

| Option | Why not now |
|---|---|
| Criterion or Divan for the whole suite | They assume a cheap, repeatable operation and manage warmup and sampling themselves. A cold scan or first-read listing is seconds-scale and stateful, so setup boundaries and calibration would fight the tool. They remain the right choice for focused pure-function benchmarks later. |
| A dedicated `riff-perf` workspace crate | Stronger isolation and easier unit testing, but it contradicts the documented seven-member workspace and the capability-crate membership rules. The existing `riff-backend/examples` precedent already exists for real-adapter benchmarks. Revisit if the harness grows multiple binaries or needs tests beyond an example target. |
| `AppRuntime::spawn` for every measured path | It starts every worker and opens the real user data directory for the Thumbnail cache. That is the right production composition, but the wrong benchmark fixture. The harness wires only the used adapters. |
| Bencher, CodSpeed, or a hosted dashboard now | These are useful once there is a stable runner and a suite worth tracking. They add an external service and a second result format before the local loop has proved useful. The JSON records are deliberately simple enough to import later. |
| A wall-clock CI gate on shared runners | The noise range is larger than the improvements we need to see. It would teach the team to ignore the gate. |

## Sources

- [The Rust Performance Book: Benchmarking](https://nnethercote.github.io/perf-book/benchmarking.html)
- [.NET performance: microbenchmark design guidelines](https://github.com/dotnet/performance/blob/main/docs/microbenchmark-design-guidelines.md)
- [Criterion.rs: analysis process](https://bheisler.github.io/criterion.rs/book/analysis.html)
- [Divan](https://github.com/nvzqz/divan)
- [rustc-perf](https://github.com/rust-lang/rustc-perf)
- [Rust Compiler Development Guide: performance testing](https://rustc-dev-guide.rust-lang.org/tests/perf.html)
- [Exploring the Rust compiler benchmark suite](https://kobzol.github.io/rust/rustc/2023/08/18/rustc-benchmark-suite.html)
- [Automated System Performance Testing at MongoDB](https://arxiv.org/pdf/2004.08425)
- [CodSpeed: writing benchmarks in Rust](https://codspeed.io/docs/benchmarks/rust)
- [CodSpeed: CPU simulation instrument](https://codspeed.io/docs/instruments/cpu)
- [CodSpeed: reducing variance](https://codspeed.io/docs/instruments/cpu/reducing-variance)
- [Bencher: what is continuous benchmarking](https://bencher.dev/docs/explanation/continuous-benchmarking/)
- [Bencher: thresholds and alerts](https://bencher.dev/docs/explanation/thresholds/)
- [Chrome: addressing performance regressions](https://chromium.googlesource.com/chromium/src/+/master/docs/speed/addressing_performance_regressions.md)
