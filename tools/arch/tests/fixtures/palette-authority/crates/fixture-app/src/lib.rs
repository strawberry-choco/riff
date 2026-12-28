//! The fixture's app crate: every `Palette` construction here is a violation
//! of the authority rule, and every read of a palette is not.

use fixture_theme::{Palette, Variant, palette};

/// Reading the palette is what a view does; it is never a violation.
pub fn read_signal(palette: &Palette) -> bool {
    palette.dark
}

/// The allowed path: the theme crate's module-level constructors.
pub fn via_theme_constructors() -> Palette {
    palette::dark()
}

/// A struct literal outside the theme crate is a violation.
pub fn hand_built() -> Palette {
    Palette { dark: true }
}

/// An associated-function call outside the theme crate is a violation.
pub fn associated() -> Palette {
    Palette::dark()
}

/// The module-level `of` is allowed; the associated `of` is not.
pub fn via_of(variant: Variant) -> Palette {
    let _ = Palette::of(variant);
    palette::of(variant)
}

/// A qualified path through the theme crate is a violation too.
pub fn qualified() -> Palette {
    fixture_theme::Palette::light().high_contrast()
}
