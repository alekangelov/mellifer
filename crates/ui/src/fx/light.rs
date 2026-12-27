//! Soft shapes of light, worked out once by a true gaussian and then drawn
//! as tinted sprites. Fine noise in them keeps wide, faint light from showing
//! bands on black. [`crate::glass`] puts them into GPUI's atlas.

use super::field::hash;

/// The name of a shape that lies under the box it is around, not over it.
pub(crate) const UNDER: &str = "under/";

/// The coverage of the shape `name`, `n` pixels wide and high.
pub(crate) fn make(name: &str, n: usize) -> Option<Vec<u8>> {
    let px: Vec<f32> = match name {
        "fx/glow" | "under/pool" => each(n, |x, y| {
            let far = x.hypot(y);
            // Nothing is left of it at the edge.
            gauss(far, 0.31) * (1. - far).clamp(0., 0.25) * 4.
        }),
        "under/hex" => hexagon(n, 0.9, 0.07),
        "under/cell" => hexagon(n, 0.5, 0.13),
        "under/far" => hexagon(n, 0.6, 0.15),
        // Not a drawing of one: a body, and a shimmer where its wings are.
        "under/bee" => each(n, |x, y| {
            let part = |x: f32, y: f32, wide: f32, high: f32| gauss((x / wide).hypot(y / high), 1.);
            let wing = 0.3 * part(x.abs() - 0.2, y + 0.04, 0.15, 0.15);
            (part(x, y, 0.13, 0.22) + wing).min(1.)
        }),
        _ => return None,
    };
    let noisy = |(i, v): (usize, f32)| {
        let (x, y) = ((i % n) as i32, (i / n) as i32);
        let noise = hash(x, y, 1) + hash(x, y, 2) - 1.;
        let v = v * 255. + noise * 6. * (v * 12.).min(1.);
        (v + 0.5).clamp(0., 255.) as u8
    };
    Some(px.into_iter().enumerate().map(noisy).collect())
}

fn gauss(d: f32, sigma: f32) -> f32 {
    (-d * d / (2. * sigma * sigma)).exp()
}

/// `f` at each pixel of a square from -1 to 1.
fn each(n: usize, f: impl Fn(f32, f32) -> f32) -> Vec<f32> {
    let at = |i: usize| (i as f32 + 0.5) / n as f32 * 2. - 1.;
    (0..n * n).map(|i| f(at(i % n), at(i / n))).collect()
}

/// A hexagon on its corner, `r` from middle to corner, blurred by `sigma`.
fn hexagon(n: usize, r: f32, sigma: f32) -> Vec<f32> {
    let half = n as f32 / 2.;
    let sharp = each(n, |x, y| {
        let (x, y) = (x.abs(), y.abs());
        let out = x.max(x * 0.5 + y * 0.866) - r * 0.866;
        (0.5 - out * half).clamp(0., 1.)
    });
    let s = sigma * half;
    let reach = (s * 3.).ceil() as usize;
    let ks: Vec<f32> = (0..=reach * 2)
        .map(|i| gauss(i as f32 - reach as f32, s))
        .collect();
    let all: f32 = ks.iter().sum();
    let blur = |from: &[f32], step: usize| -> Vec<f32> {
        let one = |i: usize| {
            let at = i / step % n;
            let start = i - at * step;
            let near = at.saturating_sub(reach)..(at + reach + 1).min(n);
            let sum: f32 = near
                .map(|j| from[start + j * step] * ks[j + reach - at])
                .sum();
            sum / all
        };
        (0..n * n).map(one).collect()
    };
    blur(&blur(&sharp, 1), n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_ends_before_its_edge() {
        for name in ["under/pool", "under/cell", "under/far", "under/bee"] {
            let n = 96;
            let px = make(name, n).unwrap();
            assert!(px[n / 2 * n + n / 2] > 200, "{name} is dark");
            for i in 0..n {
                let rim = [px[i], px[(n - 1) * n + i], px[i * n], px[i * n + n - 1]];
                assert!(rim.into_iter().all(|v| v < 6), "{name} is cut: {rim:?}");
            }
        }
    }
}
