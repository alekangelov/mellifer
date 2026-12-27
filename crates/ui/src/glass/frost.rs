//! The finished frame, with what lies behind glass blurred.

use std::cell::Cell;
use std::time::{Duration, Instant};

use gpui::{
    Bounds, ContentMask, Corners, Hsla, MonochromeSprite, PolychromeSprite, Quad, ScaledPixels,
    Scene, Shadow, SpriteAnimationId, SubpixelSprite, TransformationMatrix, Underline, point, size,
};

use super::atlas::Atlas;
use crate::theme;

type Rect = Bounds<ScaledPixels>;

/// A sprite of this colour is not drawn: it is glass.
const HUE: f32 = 0.717_3;
/// Its saturation says which kind.
pub(super) const FADE: f32 = 0.131_7;
pub(super) const EVEN: f32 = 0.231_7;
/// No glass: the place in the order for light that is drawn later.
pub(super) const UNDER: f32 = 0.331_7;
/// Where what a fade blurs begins, if not with the frame.
pub(super) const OPEN: f32 = 0.431_7;
/// Its lightness is the blur, in parts of this many pixels.
const MOST: f32 = 64.;
/// Strengths a box has on its way down a fade.
const STEPS: usize = 28;
/// Letters at its lower end are this much stronger than the blur makes them.
const LIFT: f32 = 2.4;
/// How far around a fade letters are made ready for it.
const NEAR: f32 = 500.;

thread_local! {
    /// How many frames went through, how long they took in all and at most.
    pub(super) static TOOK: Cell<(u32, Duration, Duration)> = const { Cell::new((0, Duration::ZERO, Duration::ZERO)) };
    /// Someone counts: see [`super::held`].
    pub(super) static HELD: Cell<Option<[usize; 4]>> = const { Cell::new(None) };
}

/// `band` is the part of its height in which a fade gets softer.
pub(super) fn sign(sigma: f32, kind: f32, band: f32) -> Hsla {
    Hsla {
        h: HUE,
        s: kind,
        l: sigma / MOST,
        a: band,
    }
}

/// A sprite that stands for something else. Unlike a quad it shares its order
/// with nothing painted after it that it touches.
#[derive(Clone, Copy)]
struct Mark {
    kind: f32,
    order: u32,
    at: Rect,
}

impl Mark {
    fn of(s: &MonochromeSprite) -> Option<Mark> {
        (s.color.h == HUE).then_some(Mark {
            kind: s.color.s,
            order: s.order,
            at: s.bounds,
        })
    }

    /// A sheet of glass is the ground of the box it was left in, which was
    /// painted just before: what is behind it comes before that.
    fn sheet(&self, scene: &Scene) -> Option<u32> {
        let like = |a: &Rect| {
            let b = &self.at;
            let off = [
                a.left().0 - b.left().0,
                a.top().0 - b.top().0,
                a.right().0 - b.right().0,
                a.bottom().0 - b.bottom().0,
            ];
            off.into_iter().all(|d| d.abs() < 4.)
        };
        let grounds = scene.quads.iter().filter(|q| q.order <= self.order);
        let ground = grounds.filter(|q| like(&q.bounds)).map(|q| q.order).max()?;
        ground.checked_sub(1)
    }

    fn far(&self, x: f32, y: f32) -> f32 {
        let out = |v: f32, a: f32, b: f32| (a - v).max(v - b).max(0.);
        let b = &self.at;
        out(x, b.left().0, b.right().0) + out(y, b.top().0, b.bottom().0)
    }
}

#[derive(Clone, Copy)]
struct Glass {
    /// It covers what comes after `from`, up to `order`.
    from: u32,
    order: u32,
    at: Rect,
    clip: Rect,
    sigma: f32,
    even: bool,
    /// How high the part is in which it gets softer.
    band: f32,
}

impl Glass {
    fn covers(&self, order: u32) -> bool {
        order <= self.order && order >= self.from
    }

    /// The blur at the height `y`.
    fn sigma(&self, y: f32) -> f32 {
        if self.even {
            return self.sigma;
        }
        // Nobody should be able to say where it begins.
        self.sigma * self.deep(y).powf(2.4)
    }

    /// How far down the fade `y` is, from 0 to 1.
    fn deep(&self, y: f32) -> f32 {
        ((y - self.at.origin.y.0) / self.band.max(1.)).clamp(0., 1.)
    }

    /// Letters lose themselves in what is around them as they spread, and with
    /// them their colour. This gives some of it back.
    fn lift(&self, y: f32, color: Hsla) -> Hsla {
        if self.even {
            return color;
        }
        // Late, or a line would be brighter than the one above it.
        let t = self.deep(y).powi(4);
        Hsla {
            s: (color.s * (1. + 0.5 * t)).min(1.),
            // Dark smudges on a light page need less.
            a: color.a * (1. + if theme::is_light() { 0.4 } else { 1. } * LIFT * t),
            ..color
        }
    }

    /// Something here may be scrolled under this glass later.
    fn near(&self, order: u32, seen: &Rect) -> bool {
        !self.even
            && self.covers(order)
            && seen.left().0 >= self.clip.left().0
            && seen.right().0 <= self.clip.right().0
            && seen.top().0 > self.clip.top().0 - NEAR
    }

    /// The glass in pieces with a blur each, for what is tall.
    fn slices(&self) -> impl Iterator<Item = (Rect, f32)> + use<> {
        let me = *self;
        // Below the band it is the same everywhere.
        let n = if self.even { 0 } else { STEPS };
        let step = self.band / STEPS as f32;
        let rest = self.at.size.height.0 - step * n as f32;
        (0..=n).filter_map(move |i| {
            let top = me.at.origin.y.0 + step * i as f32;
            let h = if i < n { step } else { rest };
            let slice = Bounds {
                origin: point(me.at.origin.x, ScaledPixels(top)),
                size: size(me.at.size.width, ScaledPixels(h)),
            };
            let slice = slice.intersect(&me.clip);
            (!empty(&slice)).then(|| (slice, me.sigma(top + h / 2.)))
        })
    }
}

fn empty(b: &Rect) -> bool {
    b.size.width.0 <= 0. || b.size.height.0 <= 0.
}

fn corners(l: f32, t: f32, r: f32, b: f32) -> Rect {
    Bounds {
        origin: point(ScaledPixels(l), ScaledPixels(t)),
        size: size(ScaledPixels(r - l), ScaledPixels(b - t)),
    }
}

fn grown(b: &Rect, by: f32) -> Rect {
    corners(
        b.left().0 - by,
        b.top().0 - by,
        b.right().0 + by,
        b.bottom().0 + by,
    )
}

/// The parts of `b` that are not in `hole`, which touches it.
fn around(b: &Rect, hole: &Rect) -> impl Iterator<Item = Rect> + use<> {
    let (l, t, r, e) = (b.left().0, b.top().0, b.right().0, b.bottom().0);
    let (hl, hr) = (hole.left().0, hole.right().0);
    let (ht, hb) = (hole.top().0.max(t), hole.bottom().0.min(e));
    [
        corners(l, t, r, ht),
        corners(l, hb, r, e),
        corners(l, ht, hl.min(r), hb),
        corners(hr.max(l), ht, r, hb),
    ]
    .into_iter()
    .filter(|b| !empty(b))
}

/// The first glass over something of this `order` that would be seen at
/// `seen`, and the glass that is left to look at.
fn behind<'a>(glass: &'a [Glass], order: u32, seen: &Rect) -> Option<(&'a Glass, &'a [Glass])> {
    let n = glass
        .iter()
        .position(|g| g.covers(order) && !empty(&g.clip.intersect(seen)))?;
    Some((&glass[n], &glass[n + 1..]))
}

fn light(
    b: Rect,
    sigma: f32,
    clip: Rect,
    color: Hsla,
    round: Corners<ScaledPixels>,
    order: u32,
) -> Shadow {
    Shadow {
        order,
        blur_radius: ScaledPixels(sigma),
        bounds: grown(&b, sigma * 3.),
        corner_radii: Corners::default(),
        content_mask: ContentMask { bounds: clip },
        color,
        shape_bounds: b,
        shape_corner_radii: round,
        inset: false.into(),
        pad: 0,
    }
}

#[derive(Default)]
pub(super) struct Frost {
    out: Scene,
    glass: Vec<Glass>,
    held: Vec<Held>,
    /// Where light goes that is painted later.
    shelves: Vec<Mark>,
    /// The last frame would look better if it were drawn again.
    pub late: bool,
}

impl Frost {
    pub fn apply<'a>(&'a mut self, scene: &'a Scene, atlas: &Atlas) -> &'a Scene {
        let start = Instant::now();
        self.glass.clear();
        self.shelves.clear();
        self.late = false;
        let mut open: Vec<Mark> = Vec::new();
        for s in &scene.monochrome_sprites {
            match Mark::of(s) {
                Some(m) if m.kind == OPEN => open.push(m),
                Some(m) if m.kind == UNDER => self.shelves.push(m),
                Some(m) => self.glass.push(Glass {
                    from: 0,
                    order: m
                        .kind
                        .eq(&EVEN)
                        .then(|| m.sheet(scene))
                        .flatten()
                        .unwrap_or(m.order),
                    at: m.at,
                    clip: m.at.intersect(&s.content_mask.bounds),
                    sigma: s.color.l * MOST,
                    even: m.kind == EVEN,
                    band: s.color.a * m.at.size.height.0,
                }),
                None => (),
            }
        }
        if self.glass.is_empty() && self.shelves.is_empty() {
            return scene;
        }
        for g in self.glass.iter_mut().filter(|g| !g.even) {
            let mut all = open.iter().filter(|o| o.at == g.at && o.order < g.order);
            g.from = all.next().map_or(0, |o| o.order + 1);
        }
        // What lies under a fade and under a sheet is seen through the sheet.
        self.glass.sort_by_key(|g| !g.even);
        atlas.begin();
        self.draw(scene, atlas);
        self.late = atlas.end();
        if HELD.get().is_some() {
            HELD.set(Some(atlas.held()));
        }
        let took = start.elapsed();
        let (n, all, most) = TOOK.get();
        TOOK.set((n + 1, all + took, most.max(took)));
        &self.out
    }

    fn draw(&mut self, scene: &Scene, atlas: &Atlas) {
        let (out, glass) = (&mut self.out, &self.glass[..]);
        out.clear();
        out.shadows.extend_from_slice(&scene.shadows);
        out.paths.extend(scene.paths.iter().cloned());
        out.surfaces.extend(scene.surfaces.iter().cloned());
        out.native_views.extend(scene.native_views.iter().cloned());
        for q in &scene.quads {
            quad(q, glass, &mut self.held, out);
        }
        for h in self.held.drain(..) {
            melt(&h, out);
        }
        for u in &scene.underlines {
            underline(u, glass, out);
        }
        let under = atlas.under();
        for s in &scene.monochrome_sprites {
            if s.color.h == HUE {
                continue;
            }
            if under.contains(&(s.tile.texture_id, s.tile.tile_id.0)) {
                let (x, y) = (s.bounds.center().x.0, s.bounds.center().y.0);
                let near = |a: &&Mark, b: &&Mark| a.far(x, y).total_cmp(&b.far(x, y));
                let order = self
                    .shelves
                    .iter()
                    .min_by(near)
                    .map_or(s.order, |m| m.order);
                out.monochrome_sprites
                    .push(MonochromeSprite { order, ..*s });
                continue;
            }
            letter(&Letter::Plain(*s), glass, atlas, out);
        }
        for s in &scene.subpixel_sprites {
            letter(&Letter::Lcd(*s), glass, atlas, out);
        }
        for s in &scene.polychrome_sprites {
            picture(s, glass, atlas, out);
        }
        out.finish();
    }
}

/// A box behind glass. GPUI draws one with round corners in up to five
/// quads, each of which shows a part: they are put together again here.
struct Held {
    glass: Glass,
    of: Quad,
    /// What its parts show in all.
    seen: Rect,
    parts: Vec<Rect>,
}

fn area(b: &Rect) -> f32 {
    b.size.width.0.max(0.) * b.size.height.0.max(0.)
}

fn quad(q: &Quad, glass: &[Glass], held: &mut Vec<Held>, out: &mut Scene) {
    let (b, mask) = (q.bounds, q.content_mask.bounds);
    let seen = b.intersect(&mask);
    let Some((g, rest)) = behind(glass, q.order, &seen) else {
        out.quads.push(*q);
        return;
    };
    // The ground of a page looks the same blurred; a gradient has no twin. If
    // it ends where the glass ends, its edge must not get soft: what is behind
    // would shine through. Of one that glass elsewhere cut up this is a part.
    let ground = grown(&b, 2.).intersect(&g.clip) == g.clip;
    let Some(color) = q.background.as_solid() else {
        out.quads.push(*q);
        return;
    };
    for piece in around(&mask, &g.clip) {
        let mut q = *q;
        q.content_mask.bounds = piece;
        quad(&q, rest, held, out);
    }
    if ground {
        // As a shadow too: those come before quads of the same order, so it
        // would hide the boxes on it.
        let mut s = light(
            b,
            0.,
            mask.intersect(&g.clip),
            color,
            q.corner_radii,
            q.order,
        );
        s.bounds = b;
        out.shadows.push(s);
        let w = &q.border_widths;
        if w.top.0 + w.right.0 + w.bottom.0 + w.left.0 > 0. {
            let mut q = *q;
            q.background = q.background.opacity(0.);
            q.content_mask.bounds = mask.intersect(&g.clip);
            out.quads.push(q);
        }
        return;
    }
    let same = |h: &&mut Held| {
        h.of.bounds == b
            && h.glass.order == g.order
            && h.glass.at == g.at
            && h.of.background == q.background
            && h.of.border_color == q.border_color
    };
    // Parts of one box come one after the other.
    if let Some(h) = held.iter_mut().rev().take(3).find(same) {
        h.seen = h.seen.union(&seen);
        h.parts.push(seen);
        let (to, from) = (&mut h.of.corner_radii, &q.corner_radii);
        to.top_left = to.top_left.max(from.top_left);
        to.top_right = to.top_right.max(from.top_right);
        to.bottom_left = to.bottom_left.max(from.bottom_left);
        to.bottom_right = to.bottom_right.max(from.bottom_right);
        let (to, from) = (&mut h.of.border_widths, &q.border_widths);
        to.top = to.top.max(from.top);
        to.right = to.right.max(from.right);
        to.bottom = to.bottom.max(from.bottom);
        to.left = to.left.max(from.left);
        return;
    }
    held.push(Held {
        glass: *g,
        of: *q,
        seen,
        parts: vec![seen],
    });
}

/// How much of the sharp one is left of a box or a line this soft.
fn sharp(sigma: f32) -> f32 {
    (1. - sigma / 1.5).max(0.)
}

/// Draw a box behind glass as light with its colour.
fn melt(h: &Held, out: &mut Scene) {
    let (q, b, g) = (&h.of, &h.of.bounds, &h.glass);
    // Where it is hardly soft yet, its round corners can still be seen.
    for (slice, sigma) in g.slices() {
        let k = sharp(sigma);
        for part in h.parts.iter().filter(|_| k > 0.) {
            let mask = part.intersect(&slice);
            if !empty(&mask) {
                let mut q = *q;
                q.content_mask.bounds = mask;
                q.background = q.background.opacity(k);
                q.border_color.a *= k;
                out.quads.push(q);
            }
        }
    }
    let mut put = |b: Rect, color: Hsla, round: Corners<ScaledPixels>| {
        if color.a <= 0. || empty(&b) {
            return;
        }
        for (slice, sigma) in g.slices() {
            // What hides all behind it must do so in both.
            let color = match color.a < 0.99 {
                true => color.opacity(1. - sharp(sigma)),
                false => color,
            };
            if color.a > 0. && !empty(&grown(&b, sigma * 3.).intersect(&slice)) {
                out.shadows
                    .push(light(b, sigma, slice, color, round, q.order));
            }
        }
    };
    let none = Corners::default();
    let fill = q.background.as_solid().unwrap_or_default();
    let whole = h.parts.iter().map(area).sum::<f32>() > area(&h.seen) * 0.98;
    if whole {
        put(h.seen, fill, q.corner_radii);
    } else {
        // Lines, drawn as a box of which only the line shows.
        for part in &h.parts {
            put(*part, fill, none);
        }
    }
    // Lines that end where the corners begin to bend.
    let round = q.corner_radii;
    let round = round.top_left.0.max(round.bottom_right.0) * 0.4;
    let w = q.border_widths;
    let (l, t, r, e) = (b.left().0, b.top().0, b.right().0, b.bottom().0);
    for side in [
        corners(l + round, t, r - round, t + w.top.0),
        corners(l + round, e - w.bottom.0, r - round, e),
        corners(l, t + round, l + w.left.0, e - round),
        corners(r - w.right.0, t + round, r, e - round),
    ] {
        put(side.intersect(&h.seen), q.border_color, none);
    }
}

fn underline(u: &Underline, glass: &[Glass], out: &mut Scene) {
    let (b, mask) = (u.bounds, u.content_mask.bounds);
    let Some((g, rest)) = behind(glass, u.order, &b.intersect(&mask)) else {
        out.underlines.push(*u);
        return;
    };
    for piece in around(&mask, &g.clip) {
        let mut u = *u;
        u.content_mask.bounds = piece;
        underline(&u, rest, out);
    }
    let sigma = g.sigma(b.center().y.0);
    let clip = g.clip.intersect(&grown(&mask, sigma * 3.));
    let k = sharp(sigma);
    if k > 0. {
        let mut u = *u;
        u.content_mask.bounds = mask.intersect(&g.clip);
        u.color.a *= k;
        out.underlines.push(u);
    }
    let color = g.lift(b.center().y.0, u.color).opacity(1. - k);
    let round = Corners::default();
    out.shadows
        .push(light(b, sigma, clip, color, round, u.order));
}

/// Where a sprite is seen. Turned, it still counts as upright.
fn moved(b: &Rect, way: &TransformationMatrix) -> Rect {
    if *way == TransformationMatrix::unit() {
        return *b;
    }
    let ([[a, c], [e, d]], [tx, ty]) = (way.rotation_scale, way.translation);
    let (x, y) = (b.center().x.0, b.center().y.0);
    let (x, y) = (a * x + c * y + tx, e * x + d * y + ty);
    let w = b.size.width.0 * a.hypot(e) / 2.;
    let h = b.size.height.0 * c.hypot(d) / 2.;
    corners(x - w, y - h, x + w, y + h)
}

/// A glyph, or an icon.
#[derive(Clone, Copy)]
enum Letter {
    Plain(MonochromeSprite),
    Lcd(SubpixelSprite),
}

impl Letter {
    /// The same, of which `mask` is seen, `k` as strong.
    fn cut(mut self, mask: Rect, k: f32) -> Letter {
        let (m, c) = match &mut self {
            Letter::Plain(s) => (&mut s.content_mask, &mut s.color),
            Letter::Lcd(s) => (&mut s.content_mask, &mut s.color),
        };
        m.bounds = mask;
        c.a *= k;
        self
    }

    fn put(self, out: &mut Scene) {
        match self {
            Letter::Plain(s) => out.monochrome_sprites.push(s),
            Letter::Lcd(s) => out.subpixel_sprites.push(s),
        }
    }
}

fn letter(s: &Letter, glass: &[Glass], atlas: &Atlas, out: &mut Scene) {
    let (order, b, mask) = match s {
        Letter::Plain(s) => (s.order, s.bounds, s.content_mask.bounds),
        Letter::Lcd(s) => (s.order, s.bounds, s.content_mask.bounds),
    };
    let (tile, color, way) = match s {
        Letter::Plain(s) => (s.tile, s.color, s.transformation),
        Letter::Lcd(s) => (s.tile, s.color, s.transformation),
    };
    let (b, own) = (moved(&b, &way), b);
    let per = tile.bounds.size.width.0 as f32 / b.size.width.0;
    let Some((g, rest)) = behind(glass, order, &b.intersect(&mask)) else {
        if let Some(g) = glass.iter().find(|g| g.near(order, &b)) {
            atlas.warm(&tile, g.sigma * per);
        }
        s.put(out);
        return;
    };
    for piece in around(&mask, &g.clip) {
        if !empty(&b.intersect(&piece)) {
            letter(&s.cut(piece, 1.), rest, atlas, out);
        }
    }
    let sigma = g.sigma(b.center().y.0);
    let clip = g.clip.intersect(&grown(&mask, sigma * 3.));
    let color = g.lift(b.center().y.0, color);
    for (twin, k) in atlas.soft(&tile, sigma * per) {
        if k <= 0. {
            continue;
        }
        let Some(twin) = twin else {
            s.cut(mask.intersect(&g.clip), k).put(out);
            continue;
        };
        let (tile, bounds) = twin.bounds(&tile, &own);
        out.monochrome_sprites.push(MonochromeSprite {
            order,
            animation: SpriteAnimationId::NONE,
            tile,
            bounds,
            content_mask: ContentMask { bounds: clip },
            color: Hsla {
                a: (color.a * k * twin.gain).min(1.),
                ..color
            },
            transformation: way,
        });
    }
}

fn picture(s: &PolychromeSprite, glass: &[Glass], atlas: &Atlas, out: &mut Scene) {
    let (b, mask) = (s.bounds, s.content_mask.bounds);
    let Some((g, rest)) = behind(glass, s.order, &b.intersect(&mask)) else {
        if let Some(g) = glass.iter().find(|g| g.near(s.order, &b)) {
            let per = s.tile.bounds.size.width.0 as f32 / b.size.width.0;
            atlas.warm(&s.tile, g.sigma * per);
        }
        out.polychrome_sprites.push(*s);
        return;
    };
    for piece in around(&mask, &g.clip) {
        let mut s = *s;
        s.content_mask.bounds = piece;
        picture(&s, rest, atlas, out);
    }
    let per = s.tile.bounds.size.width.0 as f32 / b.size.width.0;
    for (slice, sigma) in g.slices() {
        let clip = slice.intersect(&grown(&mask, sigma * 3.));
        if empty(&grown(&b, sigma * 3.).intersect(&clip)) {
            continue;
        }
        for (twin, k) in atlas.soft(&s.tile, sigma * per) {
            if k <= 0. {
                continue;
            }
            let mut p = *s;
            p.opacity *= k;
            p.content_mask.bounds = clip;
            if let Some(twin) = twin {
                if twin.cropped(&s.tile) {
                    p.content_mask.bounds = clip.intersect(&b);
                }
                (p.tile, p.bounds) = twin.bounds(&s.tile, &b);
                p.corner_radii = Corners::default();
            }
            out.polychrome_sprites.push(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_cut_out_and_what_is_left_make_the_whole() {
        let b = corners(0., 0., 100., 50.);
        for hole in [
            corners(10., 10., 20., 20.),
            corners(-5., 30., 200., 90.),
            corners(0., 0., 100., 50.),
        ] {
            let area = |b: Rect| b.size.width.0 * b.size.height.0;
            let left: f32 = around(&b, &hole).map(area).sum();
            assert_eq!(left + area(b.intersect(&hole)), 5000.);
        }
    }

    #[test]
    fn a_page_behind_two_panes_stays_whole() {
        let pane = |x: f32, y: f32| {
            let at = corners(x, y, x + 100., y + 80.);
            Glass {
                from: 0,
                order: 9,
                at,
                clip: at,
                sigma: 10.,
                even: false,
                band: 50.,
            }
        };
        // One over another beside a third, at other heights.
        let glass = [pane(0., 20.), pane(0., 120.), pane(100., 60.)];
        let whole = corners(0., 0., 200., 200.);
        let page = Quad {
            order: 1,
            bounds: whole,
            content_mask: ContentMask { bounds: whole },
            background: gpui::black().into(),
            ..Quad::default()
        };
        let (mut held, mut out) = (Vec::new(), Scene::default());
        quad(&page, &glass, &mut held, &mut out);
        assert!(held.is_empty());
        assert!(out.shadows.iter().all(|s| s.blur_radius.0 == 0.));
        let seen = |b: &Rect, m: &Rect| area(&b.intersect(m));
        let sharp = out
            .quads
            .iter()
            .map(|q| seen(&q.bounds, &q.content_mask.bounds));
        let under = out
            .shadows
            .iter()
            .map(|s| seen(&s.shape_bounds, &s.content_mask.bounds));
        assert_eq!(sharp.chain(under).sum::<f32>(), area(&whole));
    }

    #[test]
    fn a_fade_starts_sharp_and_only_gets_softer() {
        let g = Glass {
            from: 0,
            order: 1,
            at: corners(0., 100., 10., 200.),
            clip: corners(0., 100., 10., 200.),
            sigma: 12.,
            even: false,
            band: 60.,
        };
        assert_eq!(g.sigma(90.), 0.);
        assert_eq!(g.sigma(160.), 12.);
        assert_eq!(g.sigma(200.), 12.);
        // The first line is as good as sharp.
        assert!(g.sigma(112.) < 0.3);
        let all: Vec<f32> = (100..=200).map(|y| g.sigma(y as f32)).collect();
        assert!(all.is_sorted());
        let h: f32 = g.slices().map(|(b, _)| b.size.height.0).sum();
        assert!((h - 100.).abs() < 0.01);
    }
}
