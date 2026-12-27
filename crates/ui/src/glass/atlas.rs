//! GPUI's atlas, and beside it the pixels of what is in it: a tile can't be
//! read back from the graphics card, so they are kept as they go in.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::Result;
use gpui::{
    AtlasKey, AtlasTextureId, AtlasTextureKind, AtlasTile, Bounds, DevicePixels, ImageId,
    PlatformAtlas, RenderGlyphParams, RenderImageParams, RenderSvgParams, ScaledPixels, Size,
    point, size,
};

use super::blur::Source;
use crate::fx::light;

/// Each strength is this much more than the one before; between two of them
/// both are drawn.
const APART: f32 = 1.6;
/// The sprite that stands for glass.
pub(super) const MARK: &str = "glass";
/// Blurred tiles that are kept, and for how many frames after their last use
/// when there are more.
const KEEP: usize = 4000;
const REST: u32 = 600;
/// So much of a frame may go into new ones. The rest waits for the next.
const BUDGET: Duration = Duration::from_micros(400);
/// From this strength on nobody sees by which part of a pixel a letter is
/// shifted, so all of them share one twin.
const ALIKE: i8 = 2;

pub(super) type Place = (AtlasTextureId, u32);
pub(super) type Places = HashSet<Place, Quick>;
type Quick = BuildHasherDefault<Mixer>;

/// Each letter is looked up several times in a frame, by small numbers of our
/// own: the usual hash, which nobody can trick, takes longer than the rest.
#[derive(Default)]
pub(super) struct Mixer(u64);

impl Hasher for Mixer {
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 29)
    }

    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.write_u32(u32::from(*b));
        }
    }

    fn write_u32(&mut self, n: u32) {
        self.0 = (self.0.rotate_left(5) ^ u64::from(n)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }

    fn write_isize(&mut self, n: isize) {
        self.write_u32(n as u32);
    }
}

/// A blurred tile.
#[derive(Clone, Copy)]
pub(super) struct Twin {
    tile: AtlasTile,
    /// Where the tile lies that it is the twin of.
    of: Bounds<DevicePixels>,
    grow: f32,
    size: (f32, f32),
    /// Of a letter, not a picture.
    shape: bool,
    pub gain: f32,
}

impl Twin {
    /// What to draw, and where, for a tile or a part of it drawn at `at`.
    pub fn bounds(
        &self,
        tile: &AtlasTile,
        at: &Bounds<ScaledPixels>,
    ) -> (AtlasTile, Bounds<ScaledPixels>) {
        let kx = at.size.width.0 / tile.bounds.size.width.0 as f32;
        let ky = at.size.height.0 / tile.bounds.size.height.0 as f32;
        let from = tile.bounds.origin - self.of.origin;
        let mut origin = point(
            ScaledPixels(at.origin.x.0 - (from.x.0 as f32 + self.grow) * kx),
            ScaledPixels(at.origin.y.0 - (from.y.0 as f32 + self.grow) * ky),
        );
        if self.shape && self.cropped(tile) {
            // Made from another letter of the same shape.
            let of = &self.of.size;
            let (w, h) = (of.width.0 as f32, of.height.0 as f32);
            let mid = at.center();
            origin.x.0 = mid.x.0 - (w / 2. + self.grow) * kx;
            origin.y.0 = mid.y.0 - (h / 2. + self.grow) * ky;
        }
        let size = size(
            ScaledPixels(self.size.0 * kx),
            ScaledPixels(self.size.1 * ky),
        );
        (self.tile, Bounds { origin, size })
    }

    /// `tile` is only a part of the picture.
    pub fn cropped(&self, tile: &AtlasTile) -> bool {
        self.of != tile.bounds
    }
}

struct Kept {
    source: Source,
    at: Bounds<DevicePixels>,
    /// The first letter of this shape, wherever in a pixel it began.
    like: Option<Place>,
}

struct Made {
    key: AtlasKey,
    twin: Twin,
    used: u32,
}

#[derive(Default)]
struct Known {
    sources: HashMap<Place, Arc<Kept>, Quick>,
    places: HashMap<AtlasKey, Place>,
    twins: HashMap<(Place, i8), Made, Quick>,
    shapes: HashMap<RenderGlyphParams, Place>,
    /// Tiles whose twins are made before they are needed, and those that are
    /// still to do.
    warm: Places,
    todo: Vec<(Place, i8)>,
    frame: u32,
    spent: Duration,
    /// Something was drawn less well than it can be.
    late: bool,
    /// Shapes of light that go under a box.
    under: Arc<Places>,
    made: usize,
    /// Bytes of the shapes of light.
    light: usize,
}

impl Known {
    /// Whose twin stands for the tile at `place`.
    fn shape(&self, place: Place, level: i8) -> Place {
        if level < ALIKE {
            return place;
        }
        let like = self.sources.get(&place).and_then(|k| k.like);
        like.filter(|p| self.sources.contains_key(p))
            .unwrap_or(place)
    }

    fn have(&mut self, place: Place, level: i8) -> Option<Twin> {
        let place = self.shape(place, level);
        let made = self.twins.get_mut(&(place, level))?;
        made.used = self.frame;
        Some(made.twin)
    }

    /// Forget a tile; what is returned has no use any more.
    fn forget(&mut self, key: &AtlasKey) -> Vec<AtlasKey> {
        let Some(place) = self.places.remove(key) else {
            return Vec::new();
        };
        self.sources.remove(&place);
        self.lone(place)
    }

    /// Forget the twins of what was at `place`.
    fn lone(&mut self, place: Place) -> Vec<AtlasKey> {
        let mut out = Vec::new();
        self.warm.remove(&place);
        self.shapes.retain(|_, p| *p != place);
        self.twins.retain(|(p, _), m| {
            if *p == place {
                out.push(m.key.clone());
            }
            *p != place
        });
        out
    }
}

pub(super) struct Atlas {
    inner: Arc<dyn PlatformAtlas>,
    known: Mutex<Known>,
}

impl Atlas {
    pub fn new(inner: Arc<dyn PlatformAtlas>) -> Atlas {
        Atlas {
            inner,
            known: Mutex::default(),
        }
    }

    fn known(&self) -> MutexGuard<'_, Known> {
        self.known.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// A frame begins.
    pub fn begin(&self) {
        let known = &mut *self.known();
        known.frame += 1;
        known.spent = Duration::ZERO;
        known.late = false;
        if known.twins.len() > KEEP {
            let now = known.frame;
            known.warm.clear();
            known.twins.retain(|_, m| {
                let keep = now - m.used < REST;
                if !keep {
                    self.inner.remove(&m.key);
                }
                keep
            });
        }
    }

    /// Make what will be needed soon, if there is time left. Says whether the
    /// same frame would look better if it were drawn again.
    pub fn end(&self) -> bool {
        let known = &mut *self.known();
        while known.spent < BUDGET
            && let Some((place, level)) = known.todo.pop()
        {
            self.twin(known, place, level);
        }
        known.late || !known.todo.is_empty()
    }

    /// `tile` may get as soft as `sigma` later.
    pub fn warm(&self, tile: &AtlasTile, sigma: f32) {
        let place = (tile.texture_id, tile.tile_id.0);
        let mut known = self.known();
        if known.sources.contains_key(&place) && known.warm.insert(place) {
            let most = level(sigma).ceil() as i8;
            known.todo.extend((0..=most).map(|l| (place, l)));
        }
    }

    /// The tile blurred by about `sigma` of its own pixels: up to two twins
    /// and how much of each. `None` stands for the tile itself.
    pub fn soft(&self, tile: &AtlasTile, sigma: f32) -> [(Option<Twin>, f32); 2] {
        let sharp = [(None, 1.), (None, 0.)];
        if sigma < 0.02 {
            return sharp;
        }
        let known = &mut *self.known();
        let place = (tile.texture_id, tile.tile_id.0);
        if !known.sources.contains_key(&place) {
            return sharp;
        }
        if sigma < 1. {
            return match self.twin(known, place, 0) {
                Some(t) => [(None, 1. - sigma), (Some(t), sigma)],
                None => sharp,
            };
        }
        let l = level(sigma);
        let (k, f) = (l.floor() as i8, l.fract());
        let one = |t: Twin| [(Some(t), 1.), (None, 0.)];
        let two = (self.twin(known, place, k), self.twin(known, place, k + 1));
        match two {
            (Some(a), Some(b)) => [(Some(a), 1. - f), (Some(b), f)],
            (Some(t), None) | (None, Some(t)) => one(t),
            // Too much is new in this frame: what comes closest.
            _ => (1..8)
                .flat_map(|d| [k + 1 + d, k - d])
                .find_map(|l| known.have(place, l))
                .map_or([(None, if k < 2 { 1. } else { 0. }), (None, 0.)], one),
        }
    }

    /// A tile as large as asked for with nothing in it: it isn't drawn.
    fn mark(&self, svg: &RenderSvgParams) -> Result<Option<AtlasTile>> {
        let one = size(DevicePixels(1), DevicePixels(1));
        let key = AtlasKey::Svg(RenderSvgParams {
            path: MARK.into(),
            size: one,
        });
        let build = &mut || Ok(Some((one, Cow::Borrowed(&[0u8][..]))));
        let tile = self.inner.get_or_insert_with(key, build)?;
        Ok(tile.map(|mut t| {
            t.bounds.size = svg.size;
            t
        }))
    }

    /// A soft shape of light, made here and not from its drawing.
    fn light(&self, key: &AtlasKey, svg: &RenderSvgParams) -> Result<Option<AtlasTile>> {
        let (name, of) = (&*svg.path, svg.size);
        let mut new = false;
        let tile = self.inner.get_or_insert_with(key.clone(), &mut || {
            new = true;
            let px = light::make(name, of.width.0.max(1) as usize);
            Ok(px.map(|px| (size(of.width, of.width), Cow::Owned(px))))
        })?;
        if let Some(t) = &tile {
            let place = (t.texture_id, t.tile_id.0);
            let mut known = self.known();
            if name.starts_with(light::UNDER) {
                Arc::make_mut(&mut known.under).insert(place);
            }
            if new {
                known.light += (of.width.0 * of.width.0) as usize;
                // The place may have been another's.
                if known.sources.remove(&place).is_some() {
                    for key in known.lone(place) {
                        self.inner.remove(&key);
                    }
                }
            }
        }
        Ok(tile)
    }

    /// The tiles that go under a box.
    pub fn under(&self) -> Arc<Places> {
        self.known().under.clone()
    }

    /// The twin of this strength, made now if there is time for it.
    fn twin(&self, known: &mut Known, place: Place, level: i8) -> Option<Twin> {
        if let Some(t) = known.have(place, level) {
            return Some(t);
        }
        if known.spent >= BUDGET {
            known.late = true;
            return None;
        }
        let start = Instant::now();
        let place = known.shape(place, level);
        let kept = known.sources.get(&place)?.clone();
        let soft = kept.source.soft(APART.powi(i32::from(level)));
        known.made += 1;
        let of = size(DevicePixels(soft.w as i32), DevicePixels(soft.h as i32));
        let key = match kept.source.channels {
            1 => AtlasKey::Svg(RenderSvgParams {
                path: format!("soft {}", known.made).into(),
                size: of,
            }),
            _ => AtlasKey::Image(RenderImageParams {
                image_id: ImageId(usize::MAX - known.made),
                frame_index: 0,
            }),
        };
        let made = self.inner.get_or_insert_with(key.clone(), &mut || {
            Ok(Some((of, Cow::Borrowed(&soft.px[..]))))
        });
        known.spent += start.elapsed();
        let twin = Twin {
            tile: made.ok()??,
            of: kept.at,
            grow: soft.grow,
            size: (soft.w as f32 * soft.step, soft.h as f32 * soft.step),
            shape: kept.like.is_some(),
            gain: soft.gain,
        };
        let used = known.frame;
        known.twins.insert((place, level), Made { key, twin, used });
        Some(twin)
    }

    /// See [`super::held`].
    pub fn held(&self) -> [usize; 4] {
        let known = self.known();
        let of = |t: &AtlasTile| {
            let s = t.bounds.size;
            let each = match t.texture_id.kind {
                AtlasTextureKind::Monochrome => 1,
                _ => 4,
            };
            (s.width.0 * s.height.0 * each) as usize
        };
        let twins = known.twins.values().map(|m| of(&m.twin.tile)).sum();
        let kept = known.sources.values().map(|k| k.source.px.len()).sum();
        [known.twins.len(), twins, kept, known.light]
    }
}

/// The place of a blur among the twins.
fn level(sigma: f32) -> f32 {
    (sigma.ln() / APART.ln()).max(0.)
}

impl PlatformAtlas for Atlas {
    fn get_or_insert_with<'a>(
        &self,
        key: AtlasKey,
        build: &mut dyn FnMut() -> Result<Option<(Size<DevicePixels>, Cow<'a, [u8]>)>>,
    ) -> Result<Option<AtlasTile>> {
        if let AtlasKey::Svg(svg) = &key
            && svg.path == MARK
        {
            return self.mark(svg);
        }
        if let AtlasKey::Svg(svg) = &key
            && (&*svg.path == "fx/glow" || svg.path.starts_with(light::UNDER))
        {
            return self.light(&key, svg);
        }
        let mut source = None;
        let lcd = key.texture_kind() == AtlasTextureKind::Subpixel;
        let tile = self.inner.get_or_insert_with(key.clone(), &mut || {
            let built = build()?;
            source = built.as_ref().and_then(|(of, px)| {
                let side = |n: DevicePixels| n.0.max(0) as usize;
                Source::new(side(of.width), side(of.height), px, lcd)
            });
            Ok(built)
        })?;
        if let (Some(t), Some(source)) = (&tile, source) {
            let place = (t.texture_id, t.tile_id.0);
            let mut known = self.known();
            // The place may have been another's.
            if known.sources.contains_key(&place) {
                for key in known.lone(place) {
                    self.inner.remove(&key);
                }
            }
            let at = t.bounds;
            let like = match &key {
                AtlasKey::Glyph(p) if source.channels == 1 => {
                    let mut p = p.clone();
                    p.subpixel_variant = point(0, 0);
                    Some(*known.shapes.entry(p).or_insert(place))
                }
                _ => None,
            };
            if known.under.contains(&place) {
                Arc::make_mut(&mut known.under).remove(&place);
            }
            known
                .sources
                .insert(place, Arc::new(Kept { source, at, like }));
            known.places.insert(key, place);
        }
        Ok(tile)
    }

    fn remove(&self, key: &AtlasKey) {
        self.inner.remove(key);
        for key in self.known().forget(key) {
            self.inner.remove(&key);
        }
    }

    fn remove_where(&self, predicate: &mut dyn FnMut(&AtlasKey) -> bool) {
        let mut gone = Vec::new();
        self.inner.remove_where(&mut |key| {
            let go = predicate(key);
            if go {
                gone.push(key.clone());
            }
            go
        });
        for key in gone {
            for twin in self.known().forget(&key) {
                self.inner.remove(&twin);
            }
        }
    }

    fn texture_bytes(&self, texture_id: AtlasTextureId) -> usize {
        self.inner.texture_bytes(texture_id)
    }

    fn take_glyphs_invalidated(&self) -> bool {
        let lost = self.inner.take_glyphs_invalidated();
        if lost {
            // The graphics card may have started anew, with an empty atlas.
            let mut known = self.known();
            known.warm.clear();
            for (_, m) in known.twins.drain() {
                self.inner.remove(&m.key);
            }
        }
        lost
    }
}
