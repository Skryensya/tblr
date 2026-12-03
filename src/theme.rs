//! The look, the same as gowa, rymus and gocal: a ribbon bar on top, rounded panes with the title in the border
//! (accent when focused, gray otherwise), the selected row marked with ▌, and a bottom line of the keys that work now.
//!
//! Dark, light and mono, each with a value for every color. The accent follows the connection's color, so a
//! connection marked red (production) is red all over the screen.

use std::sync::RwLock;

use ratatui::style::{Color, Modifier, Style};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Dark,
    Light,
    Mono,
}

#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub mode: Mode,
    pub accent: Color,
    pub on_accent: Color,
    pub gray: Color,  // frames not in focus
    pub bar: Color,   // the top bar
    pub rib: Color,   // the selected row
    pub text: Color,
    pub strong: Color,
    pub dim: Color,
    pub error: Color,
    pub ok: Color,
    pub warn: Color,
    pub keyword: Color,
    pub string: Color,
    pub number: Color,
    pub comment: Color,
}

fn rgb(hex: u32) -> Color {
    Color::Rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

pub fn dark() -> Theme {
    Theme {
        mode: Mode::Dark,
        accent: rgb(0x8caaee),
        on_accent: rgb(0x000000),
        gray: rgb(0x5a5a5a),
        bar: rgb(0x1c1c1c),
        rib: rgb(0x303034),
        text: rgb(0xd0d0d0),
        strong: rgb(0xffffff),
        dim: rgb(0x828282),
        error: rgb(0xe82424),
        ok: rgb(0xa6d189),
        warn: rgb(0xe5c890),
        keyword: rgb(0xca9ee6),
        string: rgb(0xa6d189),
        number: rgb(0xef9f76),
        comment: rgb(0x737994),
    }
}

pub fn light() -> Theme {
    Theme {
        mode: Mode::Light,
        accent: rgb(0x1e66f5),
        on_accent: rgb(0xffffff),
        gray: rgb(0xb2b2b2),
        bar: rgb(0xe8e8ea),
        rib: rgb(0xd8d8de),
        text: rgb(0x2d2d30),
        strong: rgb(0x000000),
        dim: rgb(0x8a8a8a),
        error: rgb(0xc01c1c),
        ok: rgb(0x40a02b),
        warn: rgb(0xb7791f),
        keyword: rgb(0x8839ef),
        string: rgb(0x40a02b),
        number: rgb(0xfe640b),
        comment: rgb(0x8c8fa1),
    }
}

/// No colors at all: what matters is told with bold, reverse and underline.
pub fn mono() -> Theme {
    Theme {
        mode: Mode::Mono,
        accent: Color::Reset,
        on_accent: Color::Reset,
        gray: Color::Reset,
        bar: Color::Reset,
        rib: Color::Reset,
        text: Color::Reset,
        strong: Color::Reset,
        dim: Color::Reset,
        error: Color::Reset,
        ok: Color::Reset,
        warn: Color::Reset,
        keyword: Color::Reset,
        string: Color::Reset,
        number: Color::Reset,
        comment: Color::Reset,
    }
}

static THEME: RwLock<Option<Theme>> = RwLock::new(None);

pub fn th() -> Theme {
    THEME.read().ok().and_then(|t| *t).unwrap_or_else(dark)
}

/// Sets the theme, with the connection's color (if any) as the accent.
pub fn set(mode: Mode, conn: ConnColor) {
    let mut t = match mode {
        Mode::Dark => dark(),
        Mode::Light => light(),
        Mode::Mono => mono(),
    };
    if mode != Mode::Mono {
        if let Some(c) = conn.color(mode == Mode::Dark) {
            t.accent = c;
        }
    }
    if let Ok(mut g) = THEME.write() {
        *g = Some(t);
    }
}

/// What the system uses, for the first start: macOS says Dark when it's dark.
pub fn system_mode() -> Mode {
    if cfg!(target_os = "macos") {
        let out = std::process::Command::new("defaults").args(["read", "-g", "AppleInterfaceStyle"]).output();
        return match out {
            Ok(o) if String::from_utf8_lossy(&o.stdout).contains("Dark") => Mode::Dark,
            Ok(_) => Mode::Light,
            Err(_) => Mode::Dark,
        };
    }
    Mode::Dark
}

/// A connection's color, to tell production from the rest at a glance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConnColor {
    #[default]
    Ninguno,
    Verde,
    Amarillo,
    Rojo,
}

impl ConnColor {
    pub const ALL: [ConnColor; 4] = [ConnColor::Ninguno, ConnColor::Verde, ConnColor::Amarillo, ConnColor::Rojo];

    pub fn color(self, dark: bool) -> Option<Color> {
        Some(match (self, dark) {
            (ConnColor::Ninguno, _) => return None,
            (ConnColor::Verde, true) => rgb(0xa6d189),
            (ConnColor::Verde, false) => rgb(0x40a02b),
            (ConnColor::Amarillo, true) => rgb(0xe5c890),
            (ConnColor::Amarillo, false) => rgb(0xb7791f),
            (ConnColor::Rojo, true) => rgb(0xe78284),
            (ConnColor::Rojo, false) => rgb(0xd20f39),
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            ConnColor::Ninguno => "sin color",
            ConnColor::Verde => "verde",
            ConnColor::Amarillo => "amarillo",
            ConnColor::Rojo => "rojo (producción)",
        }
    }
}

// ---- styles ------------------------------------------------------------- //

pub fn fg(c: Color) -> Style {
    Style::default().fg(c)
}
pub fn text() -> Style {
    fg(th().text)
}
pub fn dim() -> Style {
    fg(th().dim)
}
pub fn strong() -> Style {
    fg(th().strong).add_modifier(Modifier::BOLD)
}
pub fn accent() -> Style {
    fg(th().accent)
}
pub fn accent_bold() -> Style {
    accent().add_modifier(Modifier::BOLD)
}
pub fn error() -> Style {
    fg(th().error).add_modifier(Modifier::BOLD)
}
pub fn warn() -> Style {
    fg(th().warn)
}
pub fn ok() -> Style {
    fg(th().ok)
}
/// The accent as a filled pill (the brand, the chosen tab).
pub fn badge() -> Style {
    let t = th();
    if t.mode == Mode::Mono {
        return Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD);
    }
    Style::default().fg(t.on_accent).bg(t.accent).add_modifier(Modifier::BOLD)
}
/// The selected row's background.
pub fn selected() -> Style {
    let t = th();
    if t.mode == Mode::Mono {
        return Style::default().add_modifier(Modifier::REVERSED);
    }
    Style::default().bg(t.rib).fg(t.strong)
}
pub fn bar() -> Style {
    Style::default().bg(th().bar).fg(th().text)
}

// ---- glyphs ------------------------------------------------------------- //

/// The interface draws no emojis. The few decorative icons are Nerd Font glyphs, each two cells with its space,
/// that TBLR_PLAIN=1 swaps for plain symbols. Buttons and states use plain symbols every font draws the same.
pub struct Glyphs {
    pub db: &'static str,
    pub schema: &'static str,
    pub table: &'static str,
    pub view: &'static str,
    pub key: &'static str,
    pub fk: &'static str,
    pub search: &'static str,
    pub lock: &'static str,
}

pub fn glyph() -> &'static Glyphs {
    static PLAIN: Glyphs = Glyphs {
        db: "",
        schema: "",
        table: "",
        view: "",
        key: "* ",
        fk: "→ ",
        search: "/ ",
        lock: "· ",
    };
    static NERD: Glyphs = Glyphs {
        db: "\u{f1c0} ",
        schema: "\u{f07b} ",
        table: "\u{f0ce} ",
        view: "\u{f06e} ",
        key: "\u{f084} ",
        fk: "\u{f0c1} ",
        search: "\u{f002} ",
        lock: "\u{f023} ",
    };
    if std::env::var_os("TBLR_PLAIN").is_some() { &PLAIN } else { &NERD }
}
