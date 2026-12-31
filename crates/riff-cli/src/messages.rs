//! Rendering the backend's keyed messages as English sentences, without an
//! ambient UI locale.
//!
//! The backend hands a failure a typed key and an opaque third-party detail
//! ([`DetailMessage`]). The GUI renders those through nsh's ambient-locale
//! lookup, which needs a running engine. The CLI has no engine, so it reads
//! the compiled dictionaries directly through
//! [`riff_i18n::translations`], always in English.
//!
//! The lookup never touches nsh's locale signal, so a CLI run renders the
//! same sentence whether or not an engine exists — which is exactly the
//! property the console path needs.

use riff_backend::domain::messages::DetailMessage;

/// A backend message rendered as an English sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendMessage {
    /// The rendered sentence.
    pub text: String,
}

/// Render one keyed backend message as its English dictionary sentence.
///
/// The key's text supplies the wording; `detail` is the decoder's, the
/// filesystem's or the OS's own text and is inserted untranslated. A key
/// without a `%{detail}` placeholder renders its text alone, and an empty
/// detail passes no placeholder argument.
#[must_use]
pub fn render(message: &DetailMessage) -> BackendMessage {
    let key = message.key.as_str();
    let text = if message.detail.is_empty() {
        riff_i18n::translations().translate("en", key, &[])
    } else {
        riff_i18n::translations().translate("en", key, &[("detail", message.detail.clone())])
    };
    BackendMessage { text }
}

/// Render one keyed backend message as its English dictionary sentence.
#[must_use]
pub fn render_key(key: impl Into<riff_backend::domain::messages::Key>) -> BackendMessage {
    render(&DetailMessage::new(key, ""))
}
