//! The colours of terminals: Mellifer's own, which follow the app's theme,
//! well-known ones, and those the user imports from a Windows Terminal or
//! iTerm file.

use std::sync::{LazyLock, RwLock};

use mellifer_ui::color;
use mellifer_ui::theme::{contrast, mix, parse_hex, resolve};
use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq)]
pub struct Scheme {
    pub name: String,
    pub bg: u32,
    pub fg: u32,
    pub cursor: u32,
    /// Behind selected text.
    pub sel: u32,
    /// Black, red, green, yellow, blue, magenta, cyan, white, and bright ones.
    pub ansi: [u32; 16],
}

/// Mellifer's own, the first in the list.
pub const OWN: &str = "Mellifer";
/// As the names of the Windows Terminal format, in ANSI order.
const NAMES: [&str; 16] = [
    "black",
    "red",
    "green",
    "yellow",
    "blue",
    "purple",
    "cyan",
    "white",
    "brightBlack",
    "brightRed",
    "brightGreen",
    "brightYellow",
    "brightBlue",
    "brightPurple",
    "brightCyan",
    "brightWhite",
];

/// Tuned to the prototype's palette (sage, red, ink).
#[rustfmt::skip]
const DARK: [u32; 16] = [
    0x0D0D0D, 0xE59C90, 0xA7C9AE, 0xE8C27A, 0x8FB3D9, 0xC8A2C8, 0x8CC7C1, 0xD2D2D2,
    0x686868, 0xEBB3AA, 0xC6DECB, 0xF0D49A, 0xA9C7E8, 0xDCBDDC, 0xA8DAD4, 0xF1F1F1,
];
#[rustfmt::skip]
const LIGHT: [u32; 16] = [
    0x1F1F1F, 0xB3392B, 0x2F7A45, 0x8A6100, 0x2A62A8, 0x8A4390, 0x1F7A78, 0x5F5F5F,
    0x707070, 0x9E2A1D, 0x22683A, 0x755200, 0x1F5596, 0x7A3580, 0x146866, 0x2B2B2B,
];

/// Name, background, text, cursor, then the sixteen.
type Known = (&'static str, u32, u32, u32, [u32; 16]);

#[rustfmt::skip]
const KNOWN: [Known; 16] = [
    ("Campbell", 0x0C0C0C, 0xCCCCCC, 0xFFFFFF, [
        0x0C0C0C, 0xC50F1F, 0x13A10E, 0xC19C00, 0x0037DA, 0x881798, 0x3A96DD, 0xCCCCCC,
        0x767676, 0xE74856, 0x16C60C, 0xF9F1A5, 0x3B78FF, 0xB4009E, 0x61D6D6, 0xF2F2F2]),
    ("One Half Dark", 0x282C34, 0xDCDFE4, 0xA3B3CC, [
        0x282C34, 0xE06C75, 0x98C379, 0xE5C07B, 0x61AFEF, 0xC678DD, 0x56B6C2, 0xDCDFE4,
        0x5D677A, 0xE06C75, 0x98C379, 0xE5C07B, 0x61AFEF, 0xC678DD, 0x56B6C2, 0xDCDFE4]),
    ("Dracula", 0x282A36, 0xF8F8F2, 0xF8F8F2, [
        0x21222C, 0xFF5555, 0x50FA7B, 0xF1FA8C, 0xBD93F9, 0xFF79C6, 0x8BE9FD, 0xF8F8F2,
        0x6272A4, 0xFF6E6E, 0x69FF94, 0xFFFFA5, 0xD6ACFF, 0xFF92DF, 0xA4FFFF, 0xFFFFFF]),
    ("Nord", 0x2E3440, 0xD8DEE9, 0xD8DEE9, [
        0x3B4252, 0xBF616A, 0xA3BE8C, 0xEBCB8B, 0x81A1C1, 0xB48EAD, 0x88C0D0, 0xE5E9F0,
        0x4C566A, 0xBF616A, 0xA3BE8C, 0xEBCB8B, 0x81A1C1, 0xB48EAD, 0x8FBCBB, 0xECEFF4]),
    ("Gruvbox Dark", 0x282828, 0xEBDBB2, 0xEBDBB2, [
        0x282828, 0xCC241D, 0x98971A, 0xD79921, 0x458588, 0xB16286, 0x689D6A, 0xA89984,
        0x928374, 0xFB4934, 0xB8BB26, 0xFABD2F, 0x83A598, 0xD3869B, 0x8EC07C, 0xEBDBB2]),
    ("Tokyo Night", 0x1A1B26, 0xC0CAF5, 0xC0CAF5, [
        0x15161E, 0xF7768E, 0x9ECE6A, 0xE0AF68, 0x7AA2F7, 0xBB9AF7, 0x7DCFFF, 0xA9B1D6,
        0x414868, 0xF7768E, 0x9ECE6A, 0xE0AF68, 0x7AA2F7, 0xBB9AF7, 0x7DCFFF, 0xC0CAF5]),
    ("Catppuccin Mocha", 0x1E1E2E, 0xCDD6F4, 0xF5E0DC, [
        0x45475A, 0xF38BA8, 0xA6E3A1, 0xF9E2AF, 0x89B4FA, 0xF5C2E7, 0x94E2D5, 0xBAC2DE,
        0x585B70, 0xF38BA8, 0xA6E3A1, 0xF9E2AF, 0x89B4FA, 0xF5C2E7, 0x94E2D5, 0xA6ADC8]),
    ("Monokai", 0x272822, 0xF8F8F2, 0xF8F8F0, [
        0x272822, 0xF92672, 0xA6E22E, 0xF4BF75, 0x66D9EF, 0xAE81FF, 0xA1EFE4, 0xF8F8F2,
        0x75715E, 0xF92672, 0xA6E22E, 0xF4BF75, 0x66D9EF, 0xAE81FF, 0xA1EFE4, 0xF9F8F5]),
    ("GitHub Dark", 0x0D1117, 0xE6EDF3, 0x2F81F7, [
        0x484F58, 0xFF7B72, 0x3FB950, 0xD29922, 0x58A6FF, 0xBC8CFF, 0x39C5CF, 0xB1BAC4,
        0x6E7681, 0xFFA198, 0x56D364, 0xE3B341, 0x79C0FF, 0xD2A8FF, 0x56D4DD, 0xFFFFFF]),
    ("Solarized Dark", 0x002B36, 0x839496, 0x93A1A1, [
        0x073642, 0xDC322F, 0x859900, 0xB58900, 0x268BD2, 0xD33682, 0x2AA198, 0xEEE8D5,
        0x586E75, 0xCB4B16, 0x586E75, 0x657B83, 0x839496, 0x6C71C4, 0x93A1A1, 0xFDF6E3]),
    ("Solarized Light", 0xFDF6E3, 0x657B83, 0x586E75, [
        0x073642, 0xDC322F, 0x859900, 0xB58900, 0x268BD2, 0xD33682, 0x2AA198, 0xEEE8D5,
        0x586E75, 0xCB4B16, 0x586E75, 0x657B83, 0x839496, 0x6C71C4, 0x93A1A1, 0xFDF6E3]),
    ("One Half Light", 0xFAFAFA, 0x383A42, 0x4F525D, [
        0x383A42, 0xE45649, 0x50A14F, 0xC18401, 0x0184BC, 0xA626A4, 0x0997B3, 0xFAFAFA,
        0x4F525D, 0xDF6C75, 0x98C379, 0xE4C07A, 0x61AFEF, 0xC577DD, 0x56B5C1, 0xFFFFFF]),
    ("GitHub Light", 0xFFFFFF, 0x1F2328, 0x0969DA, [
        0x24292F, 0xCF222E, 0x116329, 0x4D2D00, 0x0969DA, 0x8250DF, 0x1B7C83, 0x6E7781,
        0x57606A, 0xA40E26, 0x1A7F37, 0x633C01, 0x218BFF, 0xA475F9, 0x3192AA, 0x8C959F]),
    ("Gruvbox Light", 0xFBF1C7, 0x3C3836, 0x3C3836, [
        0xFBF1C7, 0xCC241D, 0x98971A, 0xD79921, 0x458588, 0xB16286, 0x689D6A, 0x7C6F64,
        0x928374, 0x9D0006, 0x79740E, 0xB57614, 0x076678, 0x8F3F71, 0x427B58, 0x3C3836]),
    ("Catppuccin Latte", 0xEFF1F5, 0x4C4F69, 0xDC8A78, [
        0x5C5F77, 0xD20F39, 0x40A02B, 0xDF8E1D, 0x1E66F5, 0xEA76CB, 0x179299, 0xACB0BE,
        0x6C6F85, 0xD20F39, 0x40A02B, 0xDF8E1D, 0x1E66F5, 0xEA76CB, 0x179299, 0xBCC0CC]),
    ("High Contrast", 0x000000, 0xFFFFFF, 0xFFFF00, [
        0x000000, 0xFF6B6B, 0x5CFF5C, 0xFFFF5C, 0x8AB4FF, 0xFF8AFF, 0x5CFFFF, 0xFFFFFF,
        0x9A9A9A, 0xFF9C9C, 0x9CFF9C, 0xFFFF9C, 0xB5D0FF, 0xFFB5FF, 0x9CFFFF, 0xFFFFFF]),
];

/// Mellifer's own on the app's background.
fn own() -> Scheme {
    let bg = resolve(color::BG);
    let light = mellifer_ui::theme::is_light();
    Scheme {
        name: OWN.into(),
        bg,
        fg: resolve(0xD4D4D4),
        cursor: resolve(color::INK),
        sel: resolve(color::LINE2),
        ansi: if light { LIGHT } else { DARK },
    }
}

/// Every scheme on offer; the user's own come last.
pub fn all() -> Vec<Scheme> {
    let known = KNOWN.iter().map(|(name, bg, fg, cursor, ansi)| Scheme {
        name: (*name).into(),
        bg: *bg,
        fg: *fg,
        cursor: *cursor,
        sel: mix(*bg, *fg, 0.22),
        ansi: *ansi,
    });
    std::iter::once(own())
        .chain(known)
        .chain(imported())
        .collect()
}

/// The user's own.
pub fn imported() -> Vec<Scheme> {
    let saved = crate::prefs::raw(crate::prefs::SCHEMES);
    let saved = saved.as_ref().and_then(Value::as_array);
    saved
        .into_iter()
        .flatten()
        .filter_map(from_windows_terminal)
        .collect()
}

static NOW: LazyLock<RwLock<Scheme>> = LazyLock::new(|| RwLock::new(own()));

/// The scheme in use.
pub fn now() -> Scheme {
    NOW.read().unwrap_or_else(|p| p.into_inner()).clone()
}

/// The background, for what is around the grid.
pub fn bg() -> u32 {
    NOW.read().unwrap_or_else(|p| p.into_inner()).bg
}

/// Use the scheme called `name`, or our own if it is gone. After a change of
/// the app's theme too.
pub fn wear(name: &str) {
    let s = all().into_iter().find(|s| s.name == name);
    *NOW.write().unwrap_or_else(|p| p.into_inner()) = s.unwrap_or_else(own);
}

impl Scheme {
    /// The Windows Terminal format, which is also how we save one.
    pub fn to_json(&self) -> Value {
        let hex = |c: u32| json!(format!("#{c:06X}"));
        let mut v = json!({
            "name": self.name,
            "background": hex(self.bg),
            "foreground": hex(self.fg),
            "cursorColor": hex(self.cursor),
            "selectionBackground": hex(self.sel),
        });
        for (name, col) in NAMES.iter().zip(self.ansi) {
            v[*name] = hex(col);
        }
        v
    }
}

/// A scheme as Windows Terminal writes it.
fn from_windows_terminal(v: &Value) -> Option<Scheme> {
    let col = |k: &str| v[k].as_str().and_then(parse_hex);
    let mut ansi = [0; 16];
    for (at, name) in ansi.iter_mut().zip(NAMES) {
        // Some files say magenta.
        *at = col(name).or_else(|| {
            let other = name
                .replace("purple", "magenta")
                .replace("Purple", "Magenta");
            col(&other)
        })?;
    }
    let (bg, fg) = (col("background")?, col("foreground")?);
    Some(Scheme {
        name: name_of(v["name"].as_str().unwrap_or_default())?,
        bg,
        fg,
        cursor: col("cursorColor").unwrap_or(fg),
        sel: col("selectionBackground")
            // Text keeps its colour when selected, so it must still show.
            .filter(|s| contrast(*s, fg) >= 2.)
            .unwrap_or_else(|| mix(bg, fg, 0.22)),
        ansi,
    })
}

/// A name fit for a list.
pub fn name_of(s: &str) -> Option<String> {
    let s: String = s.chars().filter(|c| !c.is_control()).take(60).collect();
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_string())
}

/// JSON with `//` and `/* */` comments and commas before a closing bracket,
/// as Windows Terminal allows, made plain.
pub fn plain_json(t: &str) -> String {
    let mut out = String::with_capacity(t.len());
    let mut it = t.trim_start_matches('\u{feff}').chars().peekable();
    let mut text = false;
    while let Some(ch) = it.next() {
        if text {
            out.push(ch);
            match ch {
                '\\' => out.extend(it.next()),
                '"' => text = false,
                _ => {}
            }
            continue;
        }
        match (ch, it.peek()) {
            ('/', Some('/')) => {
                while it.peek().is_some_and(|c| *c != '\n') {
                    it.next();
                }
            }
            ('/', Some('*')) => {
                it.next();
                let mut last = ' ';
                for c in it.by_ref() {
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
            }
            ('}' | ']', _) => {
                let end = out.trim_end().len();
                if out[..end].ends_with(',') {
                    out.truncate(end - 1);
                }
                out.push(ch);
            }
            _ => {
                text = ch == '"';
                out.push(ch);
            }
        }
    }
    out
}

/// The schemes in a file: an `.itermcolors`, one scheme of Windows Terminal,
/// a list of them, or its whole settings.
pub fn import(file: &str, text: &str) -> Result<Vec<Scheme>, String> {
    if text.contains("<plist") {
        return from_iterm(file, text)
            .map(|s| vec![s])
            .ok_or_else(|| "Some colours are missing in that iTerm file.".into());
    }
    let v: Value = serde_json::from_str(&plain_json(text))
        .map_err(|_| "That is neither a Windows Terminal nor an iTerm colour file.".to_string())?;
    let list = match (&v, &v["schemes"]) {
        (_, Value::Array(a)) | (Value::Array(a), _) => a.clone(),
        _ => vec![v],
    };
    let mut found: Vec<Scheme> = list.iter().filter_map(from_windows_terminal).collect();
    // The built-in ones have these names.
    found.retain(|s| s.name != OWN && KNOWN.iter().all(|k| k.0 != s.name));
    match found.is_empty() {
        true => Err("No new colour scheme in that file.".into()),
        false => Ok(found),
    }
}

/// An iTerm colour file is an XML property list. Only the few tags such a
/// file has are looked at.
fn from_iterm(file: &str, text: &str) -> Option<Scheme> {
    let col = |name: &str| -> Option<u32> {
        let at = text.find(&format!("<key>{name}</key>"))?;
        let rest = &text[at..];
        let dict = &rest[rest.find("<dict>")?..rest.find("</dict>")?];
        let part = |c: &str| -> Option<u32> {
            let v = dict.split_once(&format!("<key>{c} Component</key>"))?.1;
            let v = v[v.find('>')? + 1..].split('<').next()?;
            let v: f32 = v.trim().parse().ok()?;
            Some((v.clamp(0., 1.) * 255.).round() as u32)
        };
        Some(part("Red")? << 16 | part("Green")? << 8 | part("Blue")?)
    };
    let mut ansi = [0; 16];
    for (i, at) in ansi.iter_mut().enumerate() {
        *at = col(&format!("Ansi {i} Color"))?;
    }
    let (bg, fg) = (col("Background Color")?, col("Foreground Color")?);
    Some(Scheme {
        name: name_of(file)?,
        bg,
        fg,
        cursor: col("Cursor Color").unwrap_or(fg),
        sel: col("Selection Color")
            .filter(|s| contrast(*s, fg) >= 2.)
            .unwrap_or_else(|| mix(bg, fg, 0.22)),
        ansi,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schemes_are_readable_and_named_once() {
        let all = all();
        for (i, s) in all.iter().enumerate() {
            assert!(all[..i].iter().all(|o| o.name != s.name), "{}", s.name);
            assert!(contrast(s.fg, s.bg) > 4., "{}", s.name);
            assert!(contrast(s.fg, s.sel) > 2., "{}", s.name);
        }
        for c in &LIGHT {
            assert!(contrast(*c, 0xFFFFFF) >= 4.5, "{c:06X}");
        }
    }

    #[test]
    fn windows_terminal_files_come_in() {
        let mut mine = all()[1].clone();
        mine.name = "Mine".into();
        let one = mine.to_json().to_string();
        assert_eq!(import("x", &one).unwrap(), [mine.clone()]);
        let whole = format!(
            "\u{feff}{{ // my settings\n \"a\": \"//no\", /* two\n lines */ \"schemes\": [{one}, {},], }}",
            all()[3].to_json()
        );
        assert_eq!(import("x", &whole).unwrap(), [mine]);
        assert!(import("x", "{\"schemes\": []}").is_err());
        assert!(import("x", "hello").is_err());
        assert!(import("x", "{\"name\": \"half\", \"red\": \"#fff\"}").is_err());
    }

    #[test]
    fn iterm_files_come_in() {
        let col = |name: &str, r: f32| {
            format!(
                "<key>{name}</key>\n<dict><key>Color Space</key><string>sRGB</string>\
                 <key>Blue Component</key>\n<real>0</real><key>Green Component</key><real>0.5</real>\
                 <key>Red Component</key><real>{r}</real></dict>\n"
            )
        };
        let mut t = String::from("<?xml version=\"1.0\"?><plist version=\"1.0\"><dict>");
        for i in 0..16 {
            t += &col(&format!("Ansi {i} Color"), i as f32 / 15.);
        }
        t += &col("Background Color", 0.);
        assert!(import("Sunset", &t).is_err());
        t += &col("Foreground Color", 1.);
        let s = import("Sunset", &t).unwrap().remove(0);
        assert_eq!(
            (s.name.as_str(), s.bg, s.fg),
            ("Sunset", 0x008000, 0xFF8000)
        );
        assert_eq!(
            (s.ansi[0], s.ansi[1], s.ansi[15]),
            (0x008000, 0x118000, 0xFF8000)
        );
        assert_eq!(s.cursor, s.fg);
    }
}
