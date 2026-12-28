//! The fixture's theme crate: the one place `Palette` may be constructed.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub dark: bool,
}

impl Palette {
    pub const fn dark() -> Self {
        Self { dark: true }
    }

    pub const fn light() -> Self {
        Self { dark: false }
    }

    pub fn high_contrast(self) -> Self {
        self
    }

    pub fn of(variant: Variant) -> Self {
        match variant {
            Variant::Dark => Self::dark(),
            Variant::Light => Self::light(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    Dark,
    Light,
}

pub const fn dark() -> Palette {
    Palette::dark()
}

pub const fn light() -> Palette {
    Palette::light()
}

pub fn high_contrast(palette: &Palette) -> Palette {
    (*palette).high_contrast()
}

pub fn of(variant: Variant) -> Palette {
    Palette::of(variant)
}
