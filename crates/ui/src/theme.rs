//! The colours the user can change: the background with its surfaces and text,
//! and the accent.
//!
//! The constants in [`crate::color`] name a colour's role with its value in
//! the default theme. [`resolve`] turns one into the colour on screen, and
//! `c`, `ca` and `hsla` call it, so no page knows about themes. A grey that
//! has no role keeps its place between background and text, and in a light
//! theme red, green and the like get dark enough to read. `raw` skips all
//! that.

use std::sync::{LazyLock, RwLock, RwLockReadGuard};

use crate::color;

/// Accents offered in Settings; any other colour works too. The first is the
/// default.
pub const ACCENTS: [(&str, u32); 8] = [
    ("Honey", 0xF5A524),
    ("Ember", 0xFF6B3D),
    ("Rose", 0xFF5C8A),
    ("Violet", 0x9B7BFF),
    ("Blue", 0x4C9AFF),
    ("Cyan", 0x22CDE6),
    ("Lime", 0xB5E633),
    ("White", 0xF1F1F1),
];

/// A background with its surfaces, lines and text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Base {
    pub bg: u32,
    hover: u32,
    pub rai: u32,
    hi: u32,
    line: u32,
    line2: u32,
    pub ink: u32,
}

/// True black, the default.
pub const BLACK: Base = Base {
    bg: color::BG,
    hover: color::HOVER,
    rai: color::RAI,
    hi: color::HI,
    line: color::LINE,
    line2: color::LINE2,
    ink: color::INK,
};

impl Base {
    /// The shades between, from a background, a raised surface and text.
    pub fn made(bg: u32, rai: u32, ink: u32) -> Base {
        if (bg, rai, ink) == (BLACK.bg, BLACK.rai, BLACK.ink) {
            return BLACK;
        }
        Base {
            bg,
            hover: mix(bg, rai, 0.6),
            rai,
            hi: mix(rai, ink, 0.07),
            line: mix(bg, ink, 0.12),
            line2: mix(bg, ink, 0.2),
            ink,
        }
    }

    pub fn is_light(&self) -> bool {
        luminance(self.bg) > luminance(self.ink)
    }

    /// Colours for a preview of this background.
    pub fn swatches(&self) -> [u32; 3] {
        [self.bg, self.rai, self.line2]
    }
}

/// Backgrounds offered in Settings: the dark ones, then the light ones. The
/// first is the default; Midnight and Hive are the prototype's.
pub fn presets() -> &'static [(&'static str, Base)] {
    static ALL: LazyLock<Vec<(&'static str, Base)>> = LazyLock::new(|| {
        let dark = |[bg, hover, rai, hi, line, line2]: [u32; 6]| Base {
            bg,
            hover,
            rai,
            hi,
            line,
            line2,
            ink: color::INK,
        };
        let graphite = [0x131316, 0x19191D, 0x1C1C20, 0x28282D, 0x29292E, 0x37373D];
        let midnight = [0x0A0D14, 0x10141D, 0x151A25, 0x1E2533, 0x1F2633, 0x2B3444];
        let hive = [0x0F0C08, 0x15110B, 0x1C170F, 0x272015, 0x2A2318, 0x3A3021];
        vec![
            ("Black", BLACK),
            ("Graphite", dark(graphite)),
            ("Midnight", dark(midnight)),
            ("Hive", dark(hive)),
            ("Forest", Base::made(0x0A100D, 0x131C17, 0xE9F2EC)),
            ("Plum", Base::made(0x120C16, 0x1D1523, 0xF1EAF4)),
            ("Slate", Base::made(0x1B2129, 0x242C36, 0xE8EDF2)),
            ("Nord", Base::made(0x2E3440, 0x373E4C, 0xECEFF4)),
            ("Daylight", Base::made(0xFFFFFF, 0xF5F5F6, 0x18181B)),
            ("Paper", Base::made(0xFAF7F1, 0xF1ECE2, 0x26211A)),
            ("Mist", Base::made(0xF3F6FA, 0xE8EDF4, 0x18202B)),
            ("Honeycomb", Base::made(0xFFF9EA, 0xFBF0D3, 0x2B2210)),
        ]
    });
    &ALL
}

/// What the user chose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Look {
    pub accent: u32,
    pub base: Base,
}

impl Default for Look {
    fn default() -> Self {
        Look {
            accent: ACCENTS[0].1,
            base: BLACK,
        }
    }
}

/// A [`Look`] with everything that is worked out from it. [`resolve`] uses the
/// one in use; a preview makes its own.
pub struct Palette {
    look: Look,
    light: bool,
    accent: u32,
    /// Where each grey of the default theme goes.
    greys: [u32; 256],
}

static NOW: LazyLock<RwLock<Palette>> =
    LazyLock::new(|| RwLock::new(Palette::new(Look::default())));

fn now() -> RwLockReadGuard<'static, Palette> {
    NOW.read().unwrap_or_else(|p| p.into_inner())
}

pub fn look() -> Look {
    now().look
}

/// Use `l` from the next frame on.
pub fn set_look(l: Look) {
    *NOW.write().unwrap_or_else(|p| p.into_inner()) = Palette::new(l);
}

/// Is the background light?
pub fn is_light() -> bool {
    now().light
}

/// `#RRGGBB`, `RRGGBB` or `#RGB`.
pub fn parse_hex(s: &str) -> Option<u32> {
    let s = s.trim();
    let s = s.strip_prefix('#').unwrap_or(s);
    if !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let v = u32::from_str_radix(s, 16).ok()?;
    match s.len() {
        6 => Some(v),
        3 => {
            let twice = |shift: u32| ((v >> shift) & 0xF) * 0x11;
            Some((twice(8) << 16) | (twice(4) << 8) | twice(0))
        }
        _ => None,
    }
}

fn channel(hex: u32, shift: u32) -> f32 {
    ((hex >> shift) & 0xFF) as f32
}

/// Each channel of `hex` through `f`, cut to what a channel holds.
fn each(hex: u32, f: impl Fn(f32) -> f32) -> u32 {
    [16, 8, 0].iter().fold(0, |out, s| {
        let v = f(channel(hex, *s)).round().clamp(0., 255.) as u32;
        out | (v << s)
    })
}

/// `a` with `k` (0..=1) of `b` mixed in.
pub fn mix(a: u32, b: u32, k: f32) -> u32 {
    let k = k.clamp(0., 1.);
    [16, 8, 0].iter().fold(0, |out, s| {
        let (x, y) = (channel(a, *s), channel(b, *s));
        out | (((x + (y - x) * k).round() as u32) << s)
    })
}

fn luminance(hex: u32) -> f32 {
    let lin = |shift: u32| {
        let v = channel(hex, shift) / 255.;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(16) + 0.7152 * lin(8) + 0.0722 * lin(0)
}

/// How far apart two colours are to the eye, 1 to 21. Text needs 4.5.
pub fn contrast(a: u32, b: u32) -> f32 {
    let (a, b) = (luminance(a) + 0.05, luminance(b) + 0.05);
    a.max(b) / a.min(b)
}

/// The least contrast text may have.
pub const READABLE: f32 = 4.5;

/// `col`, moved towards `to` until `fits`.
fn until(col: u32, to: u32, fits: impl Fn(u32) -> bool) -> u32 {
    (0..=20)
        .map(|i| mix(col, to, i as f32 / 20.))
        .find(|c| fits(*c))
        .unwrap_or(to)
}

/// `accent`, moved away from the background until text in it can be read.
fn readable(accent: u32, b: &Base) -> u32 {
    let fits = |a: u32| contrast(a, b.bg) >= READABLE && contrast(a, b.rai) >= READABLE;
    if b.is_light() {
        // Also on its own tint, which is darker than the background.
        until(accent, 0, |a| {
            fits(a) && contrast(a, mix(b.bg, a, 0.17)) >= READABLE
        })
    } else {
        until(accent, 0xFF_FFFF, fits)
    }
}

/// What is hard to read in `l`, in plain words.
pub fn trouble(l: &Look) -> Option<String> {
    let b = &l.base;
    let on = contrast(b.ink, b.bg).min(contrast(b.ink, b.rai));
    if on < READABLE {
        return Some(format!(
            "Text will be hard to read. Its contrast is {on:.1}; it needs {READABLE}."
        ));
    }
    // Greys between background and text need some room.
    if on < 7. {
        return Some(format!(
            "Small grey text will look like normal text. The contrast is {on:.1}; 7 is comfortable."
        ));
    }
    (contrast(l.accent, b.bg) < 2.).then(|| {
        format!(
            "This accent is close to the background, so it is drawn {}.",
            if b.is_light() { "darker" } else { "lighter" }
        )
    })
}

impl Palette {
    pub fn new(l: Look) -> Palette {
        let l = Look {
            accent: l.accent & 0xFF_FFFF,
            ..l
        };
        let b = l.base;
        let light = b.is_light();
        let mut greys = [0; 256];
        // Text also stands on the raised and the highlighted surfaces.
        let far = |c: u32| contrast(c, b.hi).min(contrast(c, b.bg));
        let mut last = b.bg;
        for (v, out) in greys.iter_mut().enumerate() {
            let own = v as u32 * 0x01_0101;
            if b == BLACK {
                *out = own;
                continue;
            }
            let k = (v as f32 / channel(color::INK, 0)).min(1.);
            // Dark on light needs more of the ink for the same contrast.
            let text = if light { k.powf(0.7) } else { k };
            let k = k + (text - k) * ((v as f32 - 51.) / 77.).clamp(0., 1.);
            *out = mix(b.bg, b.ink, k);
            // From here on it is text, not a surface or a line.
            if own >= color::DIM {
                *out = until(*out, b.ink, |c| far(c) >= READABLE);
            }
            // One that was moved may have overtaken the next.
            if contrast(*out, b.bg) < contrast(last, b.bg) {
                *out = last;
            }
            last = *out;
        }
        Palette {
            look: l,
            light,
            accent: readable(l.accent, &b),
            greys,
        }
    }

    pub fn resolve(&self, hex: u32) -> u32 {
        let b = &self.look.base;
        let a = self.accent;
        match hex {
            color::SAGE => a,
            color::SAGEB => mix(b.bg, a, 0.17),
            color::SAGE_DEEP => mix(b.bg, a, 0.11),
            color::SAGE_RING => mix(b.bg, a, 0.26),
            color::SAGE_LINE => mix(b.bg, a, 0.4),
            color::SAGE_HI if self.light => mix(a, b.ink, 0.5),
            color::SAGE_HI => mix(a, 0xFF_FFFF, 0.72),
            color::BG => b.bg,
            color::HOVER => b.hover,
            color::RAI => b.rai,
            color::HI => b.hi,
            color::LINE => b.line,
            color::LINE2 => b.line2,
            color::INK => b.ink,
            _ if *b == BLACK => hex,
            // Sheets, menus and toasts float above the cards.
            color::POP | color::TOAST => mix(b.bg, b.rai, 0.7),
            color::FLOAT if self.light => b.bg,
            color::FLOAT => mix(b.rai, b.hi, 0.6),
            color::FLOAT_LINE => mix(b.line2, b.ink, 0.06),
            // A mark, not text: it keeps its owner's colour.
            color::AGENT_CLAUDE => hex,
            _ => self.other(hex),
        }
    }

    /// A grey without a role, or a colour of its own like red.
    fn other(&self, hex: u32) -> u32 {
        let ch = [16, 8, 0].map(|s| channel(hex, s));
        let hi = ch.iter().copied().fold(0., f32::max);
        let lo = ch.iter().copied().fold(255., f32::min);
        if hi - lo < 3. {
            return self.greys[hi as usize];
        }
        let b = &self.look.base;
        let l = (hi + lo) / 510.;
        if l < 0.3 {
            // A tint behind something.
            if !self.light {
                return hex;
            }
            let full = each(hex, |v| (v - lo) / (hi - lo) * 255.);
            return mix(b.bg, full, 0.13);
        }
        let (from, to) = match self.light {
            // Pale colours for a dark theme look washed out on a light one.
            true if l > 0.55 => {
                let grey = (hi + lo) / 2.;
                (each(hex, |v| grey + (v - grey) * 1.5), 0)
            }
            true => (hex, 0),
            false => (hex, 0xFF_FFFF),
        };
        until(from, to, |c| {
            contrast(c, b.bg) >= READABLE && contrast(c, b.hi) >= READABLE
        })
    }
}

/// The accent as drawn.
pub fn accent() -> u32 {
    now().accent
}

/// The colour on screen for a role of [`crate::color`].
pub fn resolve(hex: u32) -> u32 {
    now().resolve(hex)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_input() {
        assert_eq!(parse_hex(" #f5A524 "), Some(0xF5A524));
        assert_eq!(parse_hex("4C9AFF"), Some(0x4C9AFF));
        assert_eq!(parse_hex("#0af"), Some(0x00AAFF));
        for bad in ["", "#", "#12345", "#1234567", "+12345", "honeyy", "é"] {
            assert_eq!(parse_hex(bad), None, "{bad}");
        }
    }

    #[test]
    fn accents_are_moved_until_readable() {
        assert_eq!(readable(0xF5A524, &BLACK), 0xF5A524);
        for (_, b) in presets() {
            // On every background, whatever was picked.
            for a in [0x000000, 0x0000FF, 0x400000, 0x131316, 0xFFFFFF, 0xB5E633] {
                let r = readable(a, b);
                assert!(contrast(r, b.bg) >= READABLE, "{a:x} on {:x}", b.bg);
            }
        }
    }

    #[test]
    fn surfaces_have_values_of_their_own() {
        use color::*;
        let mut v = vec![
            BG, HOVER, RAI, HI, LINE, LINE2, POP, TOAST, FLOAT, FLOAT_LINE,
        ];
        v.extend([SAGE, SAGEB, SAGE_DEEP, SAGE_RING, SAGE_LINE, SAGE_HI, INK]);
        let n = v.len();
        v.sort();
        v.dedup();
        assert_eq!(v.len(), n);
    }

    #[test]
    fn text_can_be_read_in_every_theme() {
        use color::*;
        let text = [
            INK, INK2, MUTE, DIM, SAGE, GOOD, GREEN, GREEN_INK, RED, 0xEBB3AA, 0xF2C4BC, 0xD4D4D4,
            0xC2C2C2, 0x888888,
        ];
        for (name, base) in presets().iter().filter(|p| p.1 != BLACK) {
            for (_, accent) in ACCENTS {
                let p = Palette::new(Look {
                    accent,
                    base: *base,
                });
                let see = |fg: u32, bg: u32, least: f32| {
                    let k = contrast(p.resolve(fg), p.resolve(bg));
                    assert!(k >= least, "{name}: {fg:06X} on {bg:06X} is {k:.1}");
                };
                for fg in text {
                    see(fg, BG, 4.4);
                    see(fg, RAI, 4.4);
                }
                for (fg, bg) in [
                    (RED, REDB),
                    (GOOD, GOODB),
                    (AMB, AMBB),
                    (BG, INK),
                    (BG, SAGE),
                ] {
                    see(fg, bg, 3.5);
                }
            }
        }
    }

    #[test]
    fn greys_keep_their_order() {
        for (name, base) in presets() {
            let p = Palette::new(Look {
                base: *base,
                ..Look::default()
            });
            let far = |v: usize| contrast(p.greys[v], base.bg);
            for v in 1..=0xF2 {
                assert!(far(v) >= far(v - 1) - 0.01, "{name} {v:x}");
            }
        }
    }

    #[test]
    fn poor_choices_are_told() {
        for (name, base) in presets() {
            let l = Look {
                base: *base,
                accent: 0x808080,
            };
            assert_eq!(trouble(&l), None, "{name}");
        }
        let grey = Look {
            base: Base::made(0x555555, 0x666666, 0x999999),
            accent: 0xFFFFFF,
        };
        assert!(trouble(&grey).unwrap().contains("hard to read"));
        let l = Look {
            accent: 0x050505,
            ..Look::default()
        };
        assert!(trouble(&l).unwrap().contains("lighter"));
    }

    // One test: the look is shared by the whole process.
    #[test]
    fn roles_follow_the_look_and_other_colours_do_not() {
        assert_eq!(resolve(color::SAGE), ACCENTS[0].1);
        for same in [color::HI, color::DIM, color::RED, 0x1F1F1F, 0x123456] {
            assert_eq!(resolve(same), same);
        }
        set_look(Look {
            accent: 0x4C9AFF,
            base: presets()[2].1,
        });
        assert_eq!(resolve(color::SAGE), 0x4C9AFF);
        assert_eq!(resolve(color::BG), 0x0A0D14);
        for same in [color::RED, color::GREEN, color::INK, 0x123456] {
            assert_eq!(resolve(same), same);
        }
        assert!(!is_light());
        set_look(Look {
            accent: 0x4C9AFF,
            base: Base::made(0xFFFFFF, 0xF5F5F5, 0x111111),
        });
        assert!(is_light());
        assert_eq!(resolve(color::INK), 0x111111);
        set_look(Look::default());
        assert_eq!(resolve(color::BG), color::BG);
    }
}
