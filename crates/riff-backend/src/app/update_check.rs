//! The manual update-check seam: one backend-owned port over the HTTPS client,
//! one front-end handle over the dedicated worker channel, and the pure
//! semver interpretation of `latest.json`.
//!
//! Nothing here starts network activity on its own: the bridge submits one
//! `()` request per explicit About-page press, and the worker publishes one
//! [`UpdateCheckOutcome`] that the pump lands on a `!Send` signal.

use semver::Version;

use crate::app::WORKER_POLL;
use crate::app::worker_channel::{WorkerChannel, WorkerEndpoint, Workflow};

/// The settled result of one manual update check.
///
/// Every transport, HTTP, body-size, JSON or semver failure collapses to
/// [`Self::Unavailable`]; the underlying reason is debug-logged only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheckOutcome {
    /// The fetched version is not newer than this build.
    UpToDate,
    /// A newer release version is available, normalized without a leading `v`.
    Available { version: String },
    /// The check could not be completed.
    Unavailable,
}

/// The port the Composition Root injects into the update-check worker.
///
/// Returning [`UpdateCheckOutcome`] directly lets a headless test fake each
/// outcome, including a timeout/error mapped to [`UpdateCheckOutcome::Unavailable`],
/// without any network.
pub trait UpdateCheck: Send + Sync {
    /// Perform one check and classify its result.
    fn check(&self) -> UpdateCheckOutcome;
}

/// The front-end half of the update-check worker: submit a request and drain
/// settled outcomes without blocking the UI thread.
pub trait UpdateChecks: Send + Sync {
    /// Enqueue one explicit check request.
    fn request(&self);
    /// Drain one settled outcome, or `None` when nothing has finished yet.
    fn poll(&self) -> Option<UpdateCheckOutcome>;
}

impl UpdateChecks for WorkerChannel<(), UpdateCheckOutcome> {
    fn request(&self) {
        self.submit(());
    }

    fn poll(&self) -> Option<UpdateCheckOutcome> {
        WorkerChannel::poll(self)
    }
}

/// Run the update-check worker loop until `stop` is raised or the front end
/// disconnects. Shared by the Composition Root and the headless bridge test so
/// both drive the same port → channel → outcome path.
pub fn run_update_check_worker(
    port: Box<dyn UpdateCheck>,
    endpoint: WorkerEndpoint<(), UpdateCheckOutcome>,
    stop: &std::sync::atomic::AtomicBool,
) {
    endpoint.serve(stop, WORKER_POLL, |()| Workflow::Emit(port.check()));
}

/// Interpret one `latest.json` `version` string against `current`.
///
/// Strips one optional leading `v`, rejects prereleases, and compares releases
/// ignoring build metadata (which `semver::Version`'s ordering already does).
/// A newer version is returned normalized as `major.minor.patch` without the
/// leading `v` or build metadata; any invalid or prerelease version returns
/// `None`, which the adapter maps to [`UpdateCheckOutcome::Unavailable`].
#[must_use]
pub fn classify_version(latest: &str, current: &str) -> Option<UpdateCheckOutcome> {
    let latest = Version::parse(latest.strip_prefix('v').unwrap_or(latest)).ok()?;
    let current = Version::parse(current.strip_prefix('v').unwrap_or(current)).ok()?;
    if !latest.pre.is_empty() || !current.pre.is_empty() {
        return None;
    }
    let normalized = format!("{}.{}.{}", latest.major, latest.minor, latest.patch);
    Some(if latest > current {
        UpdateCheckOutcome::Available {
            version: normalized,
        }
    } else {
        UpdateCheckOutcome::UpToDate
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_comparison_matrix() {
        assert_eq!(
            classify_version("0.10.0", "0.9.0"),
            Some(UpdateCheckOutcome::Available {
                version: "0.10.0".to_owned()
            })
        );
        assert_eq!(
            classify_version("0.3.0", "0.3.0"),
            Some(UpdateCheckOutcome::UpToDate)
        );
        assert_eq!(
            classify_version("0.2.9", "0.3.0"),
            Some(UpdateCheckOutcome::UpToDate)
        );
        assert_eq!(
            classify_version("v0.4.0", "0.3.0"),
            Some(UpdateCheckOutcome::Available {
                version: "0.4.0".to_owned()
            })
        );
        assert_eq!(
            classify_version("0.4.0+build.7", "0.3.0+meta"),
            Some(UpdateCheckOutcome::Available {
                version: "0.4.0".to_owned()
            })
        );
        assert_eq!(
            classify_version("0.3.0+build.7", "0.3.0+meta"),
            Some(UpdateCheckOutcome::UpToDate)
        );
        assert_eq!(
            classify_version("v0.4.0-rc.1", "0.3.0"),
            None,
            "prereleases are rejected"
        );
        assert_eq!(classify_version("0.4.0-rc.1+build", "0.3.0"), None);
        assert_eq!(classify_version("vv0.4.0", "0.3.0"), None);
        assert_eq!(classify_version("not-a-version", "0.3.0"), None);
        assert_eq!(classify_version("", "0.3.0"), None);
        assert_eq!(classify_version("0.4.0", "0.3.0-rc.1"), None);
    }
}
