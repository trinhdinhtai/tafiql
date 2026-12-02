//! Theme colors.
//!
//! Dark is the default (user story 34); the palette follows the system
//! appearance, and an unknown appearance resolves to dark.

use gpui::WindowAppearance;
use gpui::{rgb, rgba, Rgba};

/// The palette for one appearance.
#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub background: Rgba,
    pub panel: Rgba,
    pub foreground: Rgba,
    pub muted_foreground: Rgba,
    pub accent: Rgba,
    pub accent_foreground: Rgba,
    pub border: Rgba,
    pub input: Rgba,
    pub selection: Rgba,
    pub row_hover: Rgba,
    /// Hairline between table rows: quieter than `border`, which frames regions.
    pub grid_line: Rgba,
    /// The band behind table column headings.
    pub table_header: Rgba,
    pub danger: Rgba,
    pub success: Rgba,
    pub warning: Rgba,
    /// Tint behind short warning labels; text on it uses `warning`.
    pub warning_background: Rgba,
}

impl Theme {
    pub fn dark() -> Self {
        Self {
            background: rgb(0x18181b),
            panel: rgb(0x27272a),
            foreground: rgb(0xf4f4f5),
            muted_foreground: rgb(0xa1a1aa),
            accent: rgb(0x2f81f7),
            accent_foreground: rgb(0xffffff),
            border: rgb(0x3f3f46),
            input: rgb(0x1f1f23),
            selection: rgba(0x2f81f755),
            row_hover: rgb(0x26262b),
            grid_line: rgb(0x2c2c31),
            table_header: rgb(0x222225),
            danger: rgb(0xf87171),
            success: rgb(0x4ade80),
            warning: rgb(0xfbbf24),
            warning_background: rgba(0xfbbf2426),
        }
    }

    pub fn light() -> Self {
        Self {
            background: rgb(0xfafafa),
            panel: rgb(0xffffff),
            foreground: rgb(0x18181b),
            muted_foreground: rgb(0x52525b),
            accent: rgb(0x2f81f7),
            accent_foreground: rgb(0xffffff),
            border: rgb(0xd4d4d8),
            input: rgb(0xffffff),
            selection: rgba(0x2f81f740),
            row_hover: rgb(0xf1f1f3),
            grid_line: rgb(0xe4e4e7),
            table_header: rgb(0xf4f4f5),
            danger: rgb(0xb91c1c),
            success: rgb(0x15803d),
            warning: rgb(0xb45309),
            warning_background: rgb(0xfef3c7),
        }
    }

    /// Follows the system appearance; anything not explicitly light is dark.
    pub fn from_appearance(appearance: WindowAppearance) -> Self {
        match appearance {
            WindowAppearance::Light | WindowAppearance::VibrantLight => Self::light(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::dark(),
        }
    }
}
