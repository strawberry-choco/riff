//! The one manual HTTPS client for the update notifier.
//!
//! Fetches the version-less `latest.json` alias from the pinned release CDN URL
//! and returns its version string (or a typed error). No cookies, and no URL
//! from the payload is ever dereferenced. Redirects are followed manually up to
//! [`MAX_REDIRECTS`] hops, and every hop must stay HTTPS on an allowlisted
//! GitHub release host. Every transport rule is encoded in [`client_config`]
//! and the pure validation helpers below so the client's behavior is
//! unit-testable without a live server or network.

use std::error::Error;
use std::fmt;
use std::time::Duration;

use ureq::http::Uri;
use ureq::http::uri::Scheme;
use ureq::typestate::AgentScope;
use ureq::{Agent, ResponseExt};

/// The one URL this client ever requests. Never derived from a remote payload.
pub const LATEST_JSON_URL: &str =
    "https://github.com/strawberry-choco/riff/releases/latest/download/latest.json";

/// Hosts the pinned URL and its observed release-asset redirect chain may
/// resolve to. Observed live chain (2027-01-01): `github.com` (latest alias) →
/// `github.com` (versioned asset path) → `release-assets.githubusercontent.com`
/// (signed CDN URL) → 200.
pub const ALLOWED_HOSTS: [&str; 2] = ["github.com", "release-assets.githubusercontent.com"];

/// Maximum redirect hops followed from the pinned URL.
pub const MAX_REDIRECTS: usize = 5;

/// Hard cap on the response body: 64 KiB. `ureq`'s body limit rejects any
/// response larger than this without buffering it.
pub const MAX_BODY_BYTES: u64 = 64 * 1024;

/// Connect (including TLS) timeout.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

/// Read timeout for each transport read and for the whole body.
const READ_TIMEOUT: Duration = Duration::from_secs(5);

/// Why one manual update check failed. Callers reduce every variant to
/// `Unavailable`; the detail is logged at `debug!` level only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheckError {
    /// The pinned URL failed validation (never expected in production).
    InvalidUrl,
    /// The URL scheme is not HTTPS.
    NonHttpsUrl,
    /// The URL is not HTTPS on an allowlisted GitHub release host.
    CrossHostRedirect,
    /// A 3xx response carried a missing or unusable `Location` header.
    InvalidRedirect,
    /// A redirect revisited a URI already requested.
    RedirectLoop,
    /// The redirect chain exceeded [`MAX_REDIRECTS`] hops.
    TooManyRedirects,
    /// The server answered with a status other than 200.
    HttpStatus(u16),
    /// The body exceeded [`MAX_BODY_BYTES`].
    OversizedBody,
    /// The body is not valid JSON.
    MalformedJson,
    /// The JSON has no non-empty string `version` field.
    MissingVersion,
    /// A DNS, TLS, connect, timeout or body-read failure.
    Transport(String),
}

impl fmt::Display for UpdateCheckError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl => write!(f, "invalid update check URL"),
            Self::NonHttpsUrl => write!(f, "update check URL is not HTTPS"),
            Self::CrossHostRedirect => write!(f, "update check redirected across hosts"),
            Self::InvalidRedirect => write!(f, "update check redirect has no valid Location"),
            Self::RedirectLoop => write!(f, "update check redirect looped"),
            Self::TooManyRedirects => write!(f, "update check exceeded {MAX_REDIRECTS} redirects"),
            Self::HttpStatus(status) => write!(f, "update check HTTP status {status}"),
            Self::OversizedBody => write!(f, "update check body exceeded {MAX_BODY_BYTES} bytes"),
            Self::MalformedJson => write!(f, "update check JSON is malformed"),
            Self::MissingVersion => write!(f, "update check JSON has no version"),
            Self::Transport(detail) => write!(f, "update check transport error: {detail}"),
        }
    }
}

impl Error for UpdateCheckError {}

/// The production HTTPS client over the pinned `latest.json` URL.
///
/// Constructs one `ureq` agent with the client rules locked down. No cookies
/// feature is enabled in `riff-infra`'s manifest; the only identifying header
/// is `User-Agent: riff/<version>`.
#[derive(Debug, Clone)]
pub struct HttpsUpdateCheckClient {
    agent: Agent,
}

impl Default for HttpsUpdateCheckClient {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpsUpdateCheckClient {
    /// Build the agent with HTTPS-only, no automatic redirects (the bounded
    /// manual loop follows them), bounded timeouts and no cookie jar.
    #[must_use]
    pub fn new() -> Self {
        Self {
            agent: Agent::new_with_config(client_config().build()),
        }
    }

    /// Fetch `latest.json` and return its raw `version` string.
    ///
    /// Any transport, HTTP, redirect, body-size or JSON failure is an error;
    /// semver interpretation and the comparison against this build's version
    /// belong to the backend port adapter.
    ///
    /// # Errors
    ///
    /// Returns [`UpdateCheckError`] on any validation, transport, HTTP status,
    /// body-size or JSON failure.
    pub fn fetch_latest_version(&self) -> Result<String, UpdateCheckError> {
        let requested = validate_url(LATEST_JSON_URL)?;
        let body = self.fetch_bounded(&requested)?;
        parse_latest_json(&body)
    }

    /// Perform the bounded manual redirect loop from `initial` and return the
    /// final HTTP 200 body, capped at [`MAX_BODY_BYTES`].
    fn fetch_bounded(&self, initial: &Uri) -> Result<Vec<u8>, UpdateCheckError> {
        let mut current = initial.clone();
        let mut visited = vec![current.clone()];
        loop {
            let mut response = self
                .agent
                .get(current.to_string())
                .call()
                .map_err(transport_error)?;
            let status = response.status().as_u16();
            let location = response
                .headers()
                .get("location")
                .and_then(|value| value.to_str().ok());
            if let Some(next) = next_hop(&current, &visited, status, location)? {
                visited.push(next.clone());
                current = next;
                continue;
            }
            check_status(status)?;
            // Redirects are disabled on the agent, so the final response must
            // still come from the URI we requested.
            if response.get_uri() != &current {
                return Err(UpdateCheckError::CrossHostRedirect);
            }
            return response
                .body_mut()
                .with_config()
                .limit(MAX_BODY_BYTES)
                .read_to_vec()
                .map_err(transport_error);
        }
    }
}

/// The locked-down `ureq` agent configuration, exposed for unit assertions.
pub fn client_config() -> ureq::config::ConfigBuilder<AgentScope> {
    Agent::config_builder()
        .https_only(true)
        // Automatic redirects stay off; `next_hop` follows them manually only
        // when each hop stays HTTPS on an allowlisted GitHub release host.
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_per_read(Some(READ_TIMEOUT))
        .timeout_recv_body(Some(READ_TIMEOUT))
        .user_agent(format!("riff/{}", env!("CARGO_PKG_VERSION")))
        .accept(ureq::config::AutoHeaderValue::None)
        .accept_encoding(ureq::config::AutoHeaderValue::None)
}

/// Validate the one pinned URL: HTTPS, explicit host, no userinfo, default
/// port, and an allowlisted host.
pub fn validate_url(url: &str) -> Result<Uri, UpdateCheckError> {
    let uri: Uri = url.parse().map_err(|_| UpdateCheckError::InvalidUrl)?;
    validate_redirect_target(&uri)?;
    Ok(uri)
}

/// Validate one request target (the pinned URL or any redirect hop): HTTPS only
/// (no downgrade), explicit host with no userinfo, the default HTTPS port, and
/// a hostname in [`ALLOWED_HOSTS`].
pub fn validate_redirect_target(uri: &Uri) -> Result<(), UpdateCheckError> {
    if uri.scheme() != Some(&Scheme::HTTPS) {
        return Err(UpdateCheckError::NonHttpsUrl);
    }
    let Some(host) = uri.host() else {
        return Err(UpdateCheckError::InvalidUrl);
    };
    if uri.authority().is_none_or(|a| a.as_str().contains('@')) {
        return Err(UpdateCheckError::InvalidUrl);
    }
    if !matches!(uri.port_u16(), None | Some(443)) {
        return Err(UpdateCheckError::InvalidUrl);
    }
    if !ALLOWED_HOSTS
        .iter()
        .any(|allowed| host.eq_ignore_ascii_case(allowed))
    {
        return Err(UpdateCheckError::CrossHostRedirect);
    }
    Ok(())
}

/// Whether `status` is a redirect status this client follows.
#[must_use]
pub fn is_redirect_status(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

/// Resolve a `Location` header value against the URI that returned it.
///
/// Accepts absolute URIs and relative references (scheme-relative, absolute
/// path, or path relative to the current URI's directory). The caller validates
/// the resolved URI with [`validate_redirect_target`] before requesting it.
pub fn resolve_location(base: &Uri, location: &str) -> Result<Uri, UpdateCheckError> {
    let location = location.trim();
    if location.is_empty() || location.bytes().any(|b| b.is_ascii_control() || b == b' ') {
        return Err(UpdateCheckError::InvalidRedirect);
    }
    let scheme = base.scheme_str().ok_or(UpdateCheckError::InvalidRedirect)?;
    let authority = base.authority().ok_or(UpdateCheckError::InvalidRedirect)?;
    let resolved = if let Some(rest) = location.strip_prefix("//") {
        format!("{scheme}://{rest}")
    } else if location
        .find([':', '/', '?', '#'])
        .is_some_and(|index| location.as_bytes()[index] == b':')
    {
        location.to_owned()
    } else if location.starts_with('/') {
        format!("{scheme}://{authority}{location}")
    } else if let Some(query) = location.strip_prefix('?') {
        format!("{scheme}://{authority}{}?{query}", base.path())
    } else {
        let base_path = base.path();
        let dir = match base_path.rfind('/') {
            Some(end) => &base_path[..=end],
            None => "/",
        };
        format!("{scheme}://{authority}{dir}{location}")
    };
    resolved
        .parse()
        .map_err(|_| UpdateCheckError::InvalidRedirect)
}

/// Pure redirect transition for the bounded manual loop.
///
/// Returns `Ok(None)` when `status` is final (the caller then enforces HTTP
/// 200), or the validated next URI for a redirect status. Rejects a missing or
/// invalid `Location`, a target outside the HTTPS allowlist, a self or visited
/// loop, and any hop beyond [`MAX_REDIRECTS`].
pub fn next_hop(
    current: &Uri,
    visited: &[Uri],
    status: u16,
    location: Option<&str>,
) -> Result<Option<Uri>, UpdateCheckError> {
    if !is_redirect_status(status) {
        return Ok(None);
    }
    if visited.len() > MAX_REDIRECTS {
        return Err(UpdateCheckError::TooManyRedirects);
    }
    let location = location.ok_or(UpdateCheckError::InvalidRedirect)?;
    let next = resolve_location(current, location)?;
    validate_redirect_target(&next)?;
    if next == *current || visited.contains(&next) {
        return Err(UpdateCheckError::RedirectLoop);
    }
    Ok(Some(next))
}

/// Only HTTP 200 is accepted.
pub fn check_status(status: u16) -> Result<(), UpdateCheckError> {
    if status == 200 {
        Ok(())
    } else {
        Err(UpdateCheckError::HttpStatus(status))
    }
}

/// Parse one bounded `latest.json` body into its `version` string.
///
/// Only `version` is read: no URL or download link from the payload is ever
/// interpreted or dereferenced.
pub fn parse_latest_json(body: &[u8]) -> Result<String, UpdateCheckError> {
    if body.len() as u64 > MAX_BODY_BYTES {
        return Err(UpdateCheckError::OversizedBody);
    }
    let value: serde_json::Value =
        serde_json::from_slice(body).map_err(|_| UpdateCheckError::MalformedJson)?;
    let version = value
        .get("version")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or(UpdateCheckError::MissingVersion)?;
    Ok(version.to_owned())
}

fn transport_error(error: ureq::Error) -> UpdateCheckError {
    if matches!(error, ureq::Error::BodyExceedsLimit(_)) {
        UpdateCheckError::OversizedBody
    } else {
        UpdateCheckError::Transport(error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ureq::config::AutoHeaderValue;

    #[test]
    fn client_config_locks_down_https_redirects_and_timeouts() {
        let config = client_config().build();
        assert!(config.https_only());
        assert_eq!(config.max_redirects(), 0);
        assert_eq!(config.timeouts().connect, Some(CONNECT_TIMEOUT));
        assert_eq!(config.timeout_per_read(), Some(READ_TIMEOUT));
        assert_eq!(config.timeouts().recv_body, Some(READ_TIMEOUT));
        assert!(matches!(
            config.user_agent(),
            AutoHeaderValue::Provided(v) if v.as_str() == format!("riff/{}", env!("CARGO_PKG_VERSION"))
        ));
        assert!(matches!(config.accept(), AutoHeaderValue::None));
        assert!(matches!(config.accept_encoding(), AutoHeaderValue::None));
    }

    #[test]
    fn pinned_url_is_https_and_non_https_urls_are_rejected() {
        assert!(validate_url(LATEST_JSON_URL).is_ok());
        assert_eq!(
            validate_url(
                "http://github.com/strawberry-choco/riff/releases/latest/download/latest.json"
            ),
            Err(UpdateCheckError::NonHttpsUrl)
        );
        assert_eq!(validate_url("not a url"), Err(UpdateCheckError::InvalidUrl));
    }

    #[test]
    fn allowlisted_github_redirect_targets_are_accepted() {
        let versioned = validate_url(
            "https://github.com/strawberry-choco/riff/releases/download/v0.3.0/riff-linux-x86_64.tar.gz",
        )
        .unwrap();
        let cdn = validate_url(
            "https://release-assets.githubusercontent.com/github-production-release-asset/1342372823/411a5879?sp=r&sv=2018-11-09",
        )
        .unwrap();
        let explicit_port = validate_url("https://github.com:443/strawberry-choco/riff").unwrap();
        assert_eq!(validate_redirect_target(&versioned), Ok(()));
        assert_eq!(validate_redirect_target(&cdn), Ok(()));
        assert_eq!(validate_redirect_target(&explicit_port), Ok(()));
    }

    #[test]
    fn non_allowlisted_cross_host_and_non_https_targets_are_rejected() {
        let evil: Uri = "https://evil.example/latest.json".parse().unwrap();
        let unobserved_cdn: Uri = "https://objects.githubusercontent.com/latest.json"
            .parse()
            .unwrap();
        let downgrade: Uri =
            "http://github.com/strawberry-choco/riff/releases/latest/download/latest.json"
                .parse()
                .unwrap();
        let downgrade_cdn: Uri = "http://release-assets.githubusercontent.com/latest.json"
            .parse()
            .unwrap();
        let userinfo: Uri = "https://user@github.com/strawberry-choco/riff"
            .parse()
            .unwrap();
        let odd_port: Uri = "https://github.com:8443/strawberry-choco/riff"
            .parse()
            .unwrap();
        assert_eq!(
            validate_redirect_target(&evil),
            Err(UpdateCheckError::CrossHostRedirect)
        );
        assert_eq!(
            validate_redirect_target(&unobserved_cdn),
            Err(UpdateCheckError::CrossHostRedirect)
        );
        assert_eq!(
            validate_redirect_target(&downgrade),
            Err(UpdateCheckError::NonHttpsUrl)
        );
        assert_eq!(
            validate_redirect_target(&downgrade_cdn),
            Err(UpdateCheckError::NonHttpsUrl)
        );
        assert_eq!(
            validate_redirect_target(&userinfo),
            Err(UpdateCheckError::InvalidUrl)
        );
        assert_eq!(
            validate_redirect_target(&odd_port),
            Err(UpdateCheckError::InvalidUrl)
        );
        assert_eq!(
            validate_url("https://evil.example/latest.json"),
            Err(UpdateCheckError::CrossHostRedirect)
        );
        assert_eq!(
            validate_url("https://github.com:8443/strawberry-choco/riff"),
            Err(UpdateCheckError::InvalidUrl)
        );
    }

    #[test]
    fn redirect_location_resolution_stays_on_allowlisted_https_hosts() {
        let requested = validate_url(LATEST_JSON_URL).unwrap();
        let versioned = resolve_location(
            &requested,
            "https://github.com/strawberry-choco/riff/releases/download/v0.3.0/latest.json",
        )
        .unwrap();
        assert_eq!(
            versioned.to_string(),
            "https://github.com/strawberry-choco/riff/releases/download/v0.3.0/latest.json"
        );
        assert_eq!(validate_redirect_target(&versioned), Ok(()));

        let cdn = resolve_location(
            &requested,
            "https://release-assets.githubusercontent.com/github-production-release-asset/1?sp=r",
        )
        .unwrap();
        assert_eq!(validate_redirect_target(&cdn), Ok(()));

        let relative = resolve_location(&requested, "latest.json").unwrap();
        assert_eq!(
            relative.to_string(),
            "https://github.com/strawberry-choco/riff/releases/latest/download/latest.json"
        );
        let rooted = resolve_location(
            &requested,
            "/strawberry-choco/riff/releases/download/v0.3.0/latest.json",
        )
        .unwrap();
        assert_eq!(
            rooted.to_string(),
            "https://github.com/strawberry-choco/riff/releases/download/v0.3.0/latest.json"
        );

        let cross_host = resolve_location(&requested, "//evil.example/latest.json").unwrap();
        assert_eq!(
            validate_redirect_target(&cross_host),
            Err(UpdateCheckError::CrossHostRedirect)
        );
        let downgrade = resolve_location(&requested, "http://github.com/latest.json").unwrap();
        assert_eq!(
            validate_redirect_target(&downgrade),
            Err(UpdateCheckError::NonHttpsUrl)
        );
        assert_eq!(
            resolve_location(&requested, ""),
            Err(UpdateCheckError::InvalidRedirect)
        );
        assert_eq!(
            resolve_location(&requested, "http://github.com/has space"),
            Err(UpdateCheckError::InvalidRedirect)
        );
    }

    #[test]
    fn redirect_loop_and_hop_cap_are_rejected() {
        let initial = validate_url(LATEST_JSON_URL).unwrap();
        let asset = validate_url(
            "https://github.com/strawberry-choco/riff/releases/download/v0.3.0/riff-linux-x86_64.tar.gz",
        )
        .unwrap();
        let location = asset.to_string();
        let initial_only = [initial.clone()];

        // A non-redirect status is final (the caller then enforces HTTP 200).
        assert_eq!(next_hop(&initial, &initial_only, 200, None), Ok(None));
        assert_eq!(next_hop(&initial, &initial_only, 404, None), Ok(None));

        // Every followed redirect status resolves to the validated target.
        for status in [301, 302, 303, 307, 308] {
            assert_eq!(
                next_hop(&initial, &initial_only, status, Some(&location)),
                Ok(Some(asset.clone()))
            );
        }

        // A missing or invalid Location is rejected.
        assert_eq!(
            next_hop(&initial, &initial_only, 302, None),
            Err(UpdateCheckError::InvalidRedirect)
        );
        assert_eq!(
            next_hop(&initial, &initial_only, 302, Some("not a url")),
            Err(UpdateCheckError::InvalidRedirect)
        );

        // A redirect to the current URI or any already visited URI loops.
        let visited = vec![initial.clone(), asset.clone()];
        let back_to_initial = initial.to_string();
        assert_eq!(
            next_hop(&asset, &visited, 302, Some(&back_to_initial)),
            Err(UpdateCheckError::RedirectLoop)
        );
        assert_eq!(
            next_hop(&asset, &visited, 302, Some(&location)),
            Err(UpdateCheckError::RedirectLoop)
        );

        // Hops beyond MAX_REDIRECTS are refused; one fewer still advances.
        let chain: Vec<Uri> = (0..=MAX_REDIRECTS)
            .map(|hop| {
                validate_url(&format!(
                    "https://github.com/strawberry-choco/riff/releases/download/v0.{hop}.0/asset"
                ))
                .unwrap()
            })
            .collect();
        let last = chain.last().unwrap().clone();
        let fresh =
            validate_url("https://github.com/strawberry-choco/riff/releases/download/v9.9.9/asset")
                .unwrap();
        let fresh_location = fresh.to_string();
        assert_eq!(
            next_hop(&last, &chain, 302, Some(&fresh_location)),
            Err(UpdateCheckError::TooManyRedirects)
        );
        let shorter = &chain[..MAX_REDIRECTS];
        let current = shorter.last().unwrap();
        assert_eq!(
            next_hop(current, shorter, 302, Some(&fresh_location)),
            Ok(Some(fresh))
        );
    }

    #[test]
    fn redirect_statuses_are_exactly_the_followed_3xx_codes() {
        for status in [301, 302, 303, 307, 308] {
            assert!(is_redirect_status(status));
        }
        for status in [200, 204, 300, 304, 305, 306, 400, 404] {
            assert!(!is_redirect_status(status));
        }
    }

    #[test]
    fn http_status_other_than_200_is_an_error() {
        assert_eq!(check_status(200), Ok(()));
        assert_eq!(check_status(404), Err(UpdateCheckError::HttpStatus(404)));
        assert_eq!(check_status(301), Err(UpdateCheckError::HttpStatus(301)));
        assert_eq!(check_status(302), Err(UpdateCheckError::HttpStatus(302)));
        assert_eq!(check_status(500), Err(UpdateCheckError::HttpStatus(500)));
    }

    #[test]
    fn malformed_and_versionless_json_are_rejected() {
        assert_eq!(
            parse_latest_json(b"{not json"),
            Err(UpdateCheckError::MalformedJson)
        );
        assert_eq!(
            parse_latest_json(b"[]"),
            Err(UpdateCheckError::MissingVersion)
        );
        assert_eq!(
            parse_latest_json(b"{}"),
            Err(UpdateCheckError::MissingVersion)
        );
        assert_eq!(
            parse_latest_json(br#"{"version": 42}"#),
            Err(UpdateCheckError::MissingVersion)
        );
        assert_eq!(
            parse_latest_json(br#"{"version": "  "}"#),
            Err(UpdateCheckError::MissingVersion)
        );
        assert_eq!(
            parse_latest_json(br#"{"version": "v0.4.0", "url": "https://evil.example"}"#),
            Ok("v0.4.0".to_owned())
        );
    }

    #[test]
    fn oversized_body_is_rejected() {
        let cap = usize::try_from(MAX_BODY_BYTES).expect("the cap fits a usize");
        let mut oversized = br#"{"version": "0.4.0"}"#.to_vec();
        oversized.resize(cap + 1, b' ');
        assert_eq!(
            parse_latest_json(&oversized),
            Err(UpdateCheckError::OversizedBody)
        );
        // A body exactly at the cap is still parsed (trailing whitespace is
        // valid JSON); only a larger body is refused outright.
        let mut at_cap = br#"{"version": "0.4.0"}"#.to_vec();
        at_cap.resize(cap, b' ');
        assert_eq!(parse_latest_json(&at_cap), Ok("0.4.0".to_owned()));
    }

    #[test]
    fn valid_manifest_parses() {
        assert_eq!(
            parse_latest_json(br#"{"version": "0.4.0"}"#),
            Ok("0.4.0".to_owned())
        );
    }

    #[test]
    #[ignore = "hits the live GitHub release endpoint"]
    fn live_latest_json_fetch_returns_a_version() {
        let version = HttpsUpdateCheckClient::new()
            .fetch_latest_version()
            .expect("the live latest.json endpoint must return a version");
        assert_ne!(version, "");
    }
}
