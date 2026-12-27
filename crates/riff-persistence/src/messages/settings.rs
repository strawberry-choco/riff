//! Keys for the Settings screen pages, dotted `settings.<page>.<item>`.
//!
//! Ticket 05 adds the rest of the Settings pages' keys; the About page is the
//! first converted screen.

key_enum! {
    /// Settings screen keys.
    pub enum SettingsKey {
        /// The About page's "This build" card heading.
        AboutThisBuild => "settings.about.this_build",
        /// The About page's version row label.
        AboutVersion => "settings.about.version",
        /// The About page's license row label.
        AboutLicense => "settings.about.license",
        /// The license name shown and linked on the About page.
        AboutLicenseName => "settings.about.license_name",
        /// The accessible label for the license link.
        AboutOpenLicense => "settings.about.open_license",
        /// The About page's "Bundled" row label.
        AboutBundled => "settings.about.bundled",
        /// The bundled third-party names on the About page.
        AboutBundledValue => "settings.about.bundled_value",
        /// The About page's "Help" card heading.
        AboutHelp => "settings.about.help",
        /// The About page's keyboard-shortcuts action label.
        AboutKeyboardShortcuts => "settings.about.keyboard_shortcuts",
        /// The hint under the keyboard-shortcuts action.
        AboutShortcutsHint => "settings.about.shortcuts_hint",
        /// The About page's "Privacy" card heading.
        AboutPrivacy => "settings.about.privacy",
        /// The About page's offline statement.
        AboutOffline => "settings.about.offline",
        /// The About page's local-first statement.
        AboutLocalFirst => "settings.about.local_first",
    }
}
