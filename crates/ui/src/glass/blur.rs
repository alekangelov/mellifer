//! Pictures of light and shade, blurred by a true gaussian.

/// The pixels of one tile of the atlas: one channel, or four (BGRA).
pub(super) struct Source {
    pub w: usize,
    pub h: usize,
    pub channels: usize,
    /// Pixels of the tile for each one here; more than 1 for large pictures.
    pub step: f32,
    pub px: Vec<u8>,
}

/// A blurred [`Source`].
pub(super) struct Soft {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u8>,
    /// How far it reaches over the tile, and tile pixels for each one here.
    pub grow: f32,
    pub step: f32,
    /// How strong it is: a faint one is kept bright, or it would have only a
    /// few shades.
    pub gain: f32,
}

fn byte(v: f32) -> u8 {
    (v + 0.5).clamp(0., 255.) as u8
}

/// The largest side of a picture that is kept to be blurred.
const MOST: usize = 160;

impl Source {
    /// From what is put into the atlas. `lcd` are three coverages for each
    /// pixel, of which one is made.
    pub fn new(w: usize, h: usize, bytes: &[u8], lcd: bool) -> Option<Source> {
        let n = w * h;
        if n == 0 || !bytes.len().is_multiple_of(n) {
            return None;
        }
        let k = w.max(h).div_ceil(MOST);
        let (to_w, to_h) = (w.div_ceil(k), h.div_ceil(k));
        let of = bytes.len() / n;
        let channels = match of {
            1 => 1,
            4 if lcd => 1,
            4 => 4,
            _ => return None,
        };
        let mut px = vec![0.; to_w * to_h * channels];
        let part = 1. / (k * k) as f32;
        for (i, p) in bytes.chunks_exact(of).enumerate() {
            let at = (i / w / k * to_w + i % w / k) * channels;
            let f = |n: usize| f32::from(p[n]);
            match (of, lcd) {
                (1, _) => px[at] += f(0) * part,
                (_, true) => px[at] += (f(0) + f(1) + f(2)) / 3. * part,
                // What is see-through must not bleed its colour.
                _ => {
                    let a = f(3) / 255. * part;
                    for n in 0..3 {
                        px[at + n] += f(n) * a;
                    }
                    px[at + 3] += a * 255.;
                }
            }
        }
        Some(Source {
            w: to_w,
            h: to_h,
            channels,
            step: k as f32,
            px: px.into_iter().map(byte).collect(),
        })
    }

    /// Blurred by `sigma` pixels of the tile.
    pub fn soft(&self, sigma: f32) -> Soft {
        // A strong blur has nothing fine in it: fewer pixels do.
        let mut step = self.step;
        while step * 2. <= sigma / 1.6 {
            step *= 2.;
        }
        let grow = ((sigma * 3. / step).ceil() + 1.) * step;
        let wide = |n: usize| ((n as f32 * self.step + 2. * grow) / step).ceil() as usize;
        let (w, h, c) = (wide(self.w), wide(self.h), self.channels);
        // Stretching the pixels again blurs too.
        let sigma = (sigma * sigma - (step * step - 1.) / 6.).max(0.25).sqrt();
        let across = weights(self.w, w, self.step, step, grow, sigma);
        let down = weights(self.h, h, self.step, step, grow, sigma);
        let mut rows = vec![0.; w * self.h * c];
        for y in 0..self.h {
            for (x, (from, ks)) in across.iter().enumerate() {
                for (n, k) in ks.iter().enumerate() {
                    for i in 0..c {
                        rows[(y * w + x) * c + i] +=
                            k * f32::from(self.px[(y * self.w + from + n) * c + i]);
                    }
                }
            }
        }
        let mut px = vec![0.; w * h * c];
        for (y, (from, ks)) in down.iter().enumerate() {
            for (n, k) in ks.iter().enumerate() {
                let row = &rows[(from + n) * w * c..][..w * c];
                for (to, v) in px[y * w * c..][..w * c].iter_mut().zip(row) {
                    *to += k * v;
                }
            }
        }
        let mut gain = 1.;
        let px = match c {
            4 => px
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|p| {
                    let a = (p[3] / 255.).max(1e-4);
                    [byte(p[0] / a), byte(p[1] / a), byte(p[2] / a), byte(p[3])]
                })
                .collect(),
            _ => {
                gain = (px.iter().copied().fold(0., f32::max) / 255.).clamp(1e-3, 1.);
                px.into_iter().map(|p| byte(p / gain)).collect()
            }
        };
        Soft {
            w,
            h,
            px,
            grow,
            step,
            gain,
        }
    }
}

/// For each of `to` pixels of size `step`: the first of the `from` pixels of
/// size `size` it takes from, and how much of each.
fn weights(
    from: usize,
    to: usize,
    size: f32,
    step: f32,
    grow: f32,
    sigma: f32,
) -> Vec<(usize, Vec<f32>)> {
    // At least as wide as a pixel, or some would be missed.
    let sigma = sigma.max(size * 0.5);
    let scale = size / (sigma * std::f32::consts::TAU.sqrt());
    (0..to)
        .map(|i| {
            let mid = (i as f32 + 0.5) * step - grow;
            let first = ((mid - 3. * sigma) / size).floor().max(0.) as usize;
            let last = (((mid + 3. * sigma) / size).ceil().max(0.) as usize).min(from);
            let ks = (first..last).map(|n| {
                let d = ((n as f32 + 0.5) * size - mid) / sigma;
                scale * (-d * d / 2.).exp()
            });
            (first.min(from), ks.collect())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_is_spread_and_not_lost() {
        let s = Source::new(12, 20, &[200; 240], false).unwrap();
        for sigma in [1., 2.56, 6.5, 10.5] {
            let soft = s.soft(sigma);
            let all = soft.px.iter().map(|p| f32::from(*p)).sum::<f32>();
            let all = all * soft.step * soft.step * soft.gain;
            assert!((all / 48_000. - 1.).abs() < 0.06, "{sigma}: {all}");
            // Nothing is cut off at its edge.
            assert!(
                soft.px[..soft.w]
                    .iter()
                    .all(|p| f32::from(*p) * soft.gain <= 1.5),
                "{sigma}"
            );
        }
    }

    #[test]
    fn a_picture_keeps_its_colour() {
        // Half of it is clear, and black there: that must not show.
        let px: Vec<u8> = (0..400)
            .flat_map(|i| match i % 20 < 10 {
                true => [10, 20, 240, 255],
                false => [0, 0, 0, 0],
            })
            .collect();
        let soft = Source::new(20, 20, &px, false).unwrap().soft(4.);
        let mid = &soft.px[(soft.h / 2 * soft.w + soft.w / 2) * 4..][..4];
        assert!(mid[2] > 230 && mid[1] < 30, "{mid:?}");
        assert!((90..170).contains(&mid[3]), "{mid:?}");
    }

    #[test]
    fn large_pictures_are_kept_small() {
        let s = Source::new(1000, 500, &vec![90; 500_000], false).unwrap();
        assert!(s.w <= MOST && s.step > 6.);
        assert!(s.soft(20.).px.len() < 200 * 200);
        assert!(Source::new(3, 3, &[0; 10], false).is_none());
    }
}
