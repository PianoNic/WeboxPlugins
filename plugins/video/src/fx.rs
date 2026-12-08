//! The picture effects, on RGBA frames with a row stride (what `Host::camera_filter` hands over). Each one is a pass or two
//! over the frame with integer arithmetic; anything that blurs works on a smaller copy (`Small`) and samples it back
//! bilinearly, so the cost stays flat however strong the effect is.

/// A frame being edited: RGBA, rows `stride` bytes apart.
pub struct Img<'a> { pub w: usize, pub h: usize, pub stride: usize, pub px: &'a mut [u8] }

impl Img<'_> {
    fn row(&mut self, y: usize) -> &mut [u8] { let s = y * self.stride; &mut self.px[s..s + self.w * 4] }
}

/// Threads a per-pixel pass may use: a few, so a pass over a 720p frame takes a few ms on a laptop, without filling every core.
const THREADS: usize = 4;

/// Runs `f(band, first row)` on horizontal bands of `img`, on up to `THREADS` scoped threads (all joined before it returns).
pub fn par_rows(img: &mut Img, f: impl Fn(&mut Img, usize) + Sync) {
    let n = std::thread::available_parallelism().map_or(1, |n| n.get()).min(THREADS);
    let (w, h, stride) = (img.w, img.h, img.stride);
    if n < 2 || h < 64 { return f(img, 0); }
    let rows = h.div_ceil(n);
    std::thread::scope(|sc| {
        let mut parts = img.px.chunks_mut(stride * rows).enumerate();
        let first = parts.next();
        for (i, px) in parts {
            let f = &f;
            sc.spawn(move || f(&mut Img { w, h: rows.min(h - i * rows), stride, px }, i * rows));
        }
        // the first band on this thread
        if let Some((_, px)) = first { f(&mut Img { w, h: rows.min(h), stride, px }, 0); }
    });
}

/// Brightness and contrast (-100..100, 0 = unchanged) and a gain (1 = none) as one tone curve per channel.
pub fn tone_lut(brightness: f32, contrast: f32, gain: f32) -> [u8; 256] {
    let b = brightness.clamp(-100.0, 100.0) / 100.0 * 0.4;
    let c = 1.0 + contrast.clamp(-100.0, 100.0) / 100.0 * if contrast > 0.0 { 1.0 } else { 0.6 };
    let g = gain.max(0.1);
    let mut t = [0u8; 256];
    for (i, o) in t.iter_mut().enumerate() {
        let mut v = i as f32 / 255.0;
        // soft-knee gain: lifts the shadows and mid-tones, the highlights do not clip
        v = v * g / (1.0 + (g - 1.0) * v);
        v = (v - 0.5) * c + 0.5 + b;
        *o = (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    }
    t
}

/// Whether the curve changes anything.
pub fn is_identity(lut: &[u8; 256]) -> bool { lut.iter().enumerate().all(|(i, &v)| v as usize == i) }

pub fn apply_lut(img: &mut Img, lut: &[u8; 256]) {
    par_rows(img, |b, _| for y in 0..b.h {
        for p in b.row(y).as_chunks_mut::<4>().0.iter_mut() { p[0] = lut[p[0] as usize]; p[1] = lut[p[1] as usize]; p[2] = lut[p[2] as usize]; }
    });
}

/// Average luma 0..1 from a sparse grid.
pub fn mean_luma(img: &Img) -> f32 {
    let (mut acc, mut n) = (0u64, 0u64);
    for gy in 0..24 { for gx in 0..32 {
        let (x, y) = (gx * img.w / 32, gy * img.h / 24);
        let i = y * img.stride + x * 4;
        acc += luma(img.px[i], img.px[i + 1], img.px[i + 2]) as u64;
        n += 1;
    } }
    acc as f32 / n as f32 / 255.0
}

#[inline]
pub fn luma(r: u8, g: u8, b: u8) -> u32 { (r as u32 * 77 + g as u32 * 150 + b as u32 * 29) >> 8 }

/// The low-light gain for a picture of average luma `mean`: moves it toward 0.42, never darkens, at most 3x.
pub fn low_light_gain(mean: f32) -> f32 {
    let m = mean.clamp(0.02, 0.98);
    // the soft knee maps m to m*g/(1+(g-1)m); solved for 0.42
    (0.42 * (1.0 - m) / (m * 0.58)).clamp(1.0, 3.0)
}

/// Flips the picture left to right.
pub fn mirror(img: &mut Img) {
    par_rows(img, |b, _| {
        let mut tmp = vec![0u8; b.w * 4];
        for y in 0..b.h {
            let r = b.row(y);
            for (o, p) in tmp.as_chunks_mut::<4>().0.iter_mut().zip(r.as_chunks::<4>().0.iter().rev()) { o.copy_from_slice(p); }
            r.copy_from_slice(&tmp);
        }
    });
}

/// A smaller RGB copy (`k` x `k` pixel boxes averaged), for blurs.
pub struct Small { pub w: usize, pub h: usize, pub px: Vec<u8> }

impl Small {
    /// `img` shrunk by `k` (at least 1 x 1).
    pub fn of(img: &Img, k: usize) -> Small {
        let k = k.min(img.w).min(img.h).max(1);
        let (w, h) = (img.w / k, img.h / k);
        let mut px = vec![0u8; w * h * 3];
        let n = (k * k) as u32;
        let mut acc = vec![0u32; w * 3];
        for (sy, out) in px.chunks_exact_mut(w * 3).enumerate() {
            acc.iter_mut().for_each(|a| *a = 0);
            // whole k x k boxes only (a ragged right / bottom edge of fewer than k pixels is left out)
            for y in sy * k..sy * k + k {
                let row = &img.px[y * img.stride..y * img.stride + w * k * 4];
                for (a, blk) in acc.as_chunks_mut::<3>().0.iter_mut().zip(row.chunks_exact(k * 4)) {
                    for p in blk.as_chunks::<4>().0.iter() { a[0] += p[0] as u32; a[1] += p[1] as u32; a[2] += p[2] as u32; }
                }
            }
            for (o, a) in out.iter_mut().zip(&acc) { *o = (a / n) as u8; }
        }
        Small { w, h, px }
    }
    /// Box blur of radius `r`, `passes` times (three passes come close to a Gaussian).
    pub fn blur(&mut self, r: usize, passes: usize) {
        if r == 0 { return; }
        let (w, h) = (self.w, self.h);
        let mut tmp = vec![0u8; self.px.len()];
        for _ in 0..passes {
            box_rows(&self.px, &mut tmp, w, r);
            box_cols(&tmp, &mut self.px, w * 3, h, r);
        }
    }
    /// Bilinear sampling positions for a frame `fw` x `fh` scaled onto this one: (index, next index, weight 0..256) per column / row.
    pub fn grid(&self, fw: usize, fh: usize) -> (Axis, Axis) { (axis(fw, self.w), axis(fh, self.h)) }
}

/// Running-sum box blur of radius `r` along each row of an RGB image `w` wide (edges repeat the outermost pixel).
fn box_rows(src: &[u8], dst: &mut [u8], w: usize, r: usize) {
    let d = (2 * r + 1) as u32;
    for (s, o) in src.chunks_exact(w * 3).zip(dst.chunks_exact_mut(w * 3)) {
        let at = |i: usize, c: usize| s[i.min(w - 1) * 3 + c] as u32;
        let mut sum = [0u32; 3];
        for (c, s) in sum.iter_mut().enumerate() { *s = (0..=r).map(|i| at(i, c)).sum::<u32>() + at(0, c) * r as u32; }
        for i in 0..w {
            for c in 0..3 { o[i * 3 + c] = (sum[c] / d) as u8; sum[c] = sum[c] + at(i + r + 1, c) - at(i.saturating_sub(r), c); }
        }
    }
}
/// The same down the columns, one whole row (`n` values) at a time, so memory is read in order.
fn box_cols(src: &[u8], dst: &mut [u8], n: usize, h: usize, r: usize) {
    let d = (2 * r + 1) as u32;
    let row = |y: usize| &src[y.min(h - 1) * n..y.min(h - 1) * n + n];
    let mut sum = vec![0u32; n];
    for y in 0..=r { for (s, &v) in sum.iter_mut().zip(row(y)) { *s += v as u32; } }
    for (s, &v) in sum.iter_mut().zip(row(0)) { *s += v as u32 * r as u32; }
    for (y, o) in dst.chunks_exact_mut(n).enumerate() {
        for (o, s) in o.iter_mut().zip(&sum) { *o = (s / d) as u8; }
        let (add, sub) = (row(y + r + 1), row(y.saturating_sub(r)));
        for ((s, &a), &b) in sum.iter_mut().zip(add).zip(sub) { *s = *s + a as u32 - b as u32; }
    }
}

/// Per output position: (source index, next source index, weight 0..256).
pub type Axis = Vec<(usize, usize, u32)>;

/// Bilinear positions mapping `big` samples onto `small` ones.
pub fn axis(big: usize, small: usize) -> Axis {
    let s = small as f32 / big as f32;
    (0..big).map(|x| {
        let f = ((x as f32 + 0.5) * s - 0.5).clamp(0.0, (small - 1) as f32);
        let i = f as usize;
        (i, (i + 1).min(small - 1), ((f - i as f32) * 256.0) as u32)
    }).collect()
}


/// The soft-focus face filter: smooths skin and flat areas, keeps edges (eyes, hair, outlines). `amount` 0..1; `weight`
/// (person mask, 0..255 per pixel of a `mw` x `mh` mask) limits it to the person when there is one.
pub fn soften(img: &mut Img, amount: f32, mask: Option<(&[u8], usize, usize)>) {
    let a = (amount.clamp(0.0, 1.0) * 256.0) as u32;
    if a == 0 || img.w < 8 || img.h < 8 { return; }
    // quarter size, a radius of ~0.5 % of the height: the scale of skin texture, not of features
    let mut s = Small::of(img, 4);
    s.blur((img.h / 360).max(1), 2);
    let (xs, ys) = s.grid(img.w, img.h);
    let (mx, my) = mask.map_or((vec![], vec![]), |(_, mw, mh)| (axis(img.w, mw), axis(img.h, mh)));
    par_rows(img, |band, y0| {
        let (mut line, mut mline) = (vec![0u32; s.w * 3], vec![0u32; mask.map_or(0, |m| m.1)]);
        let (mut brow, mut mrow) = (vec![0u8; band.w * 3], vec![255u8; band.w]);
        for y in 0..band.h {
            vrow(&s.px, s.w * 3, ys[y0 + y], &mut line);
            hline::<3>(&line, &xs, &mut brow);
            if let Some((m, mw, _)) = mask { vrow(m, mw, my[y0 + y], &mut mline); hline::<1>(&mline, &mx, &mut mrow); }
            for ((p, b), &m) in band.row(y).as_chunks_mut::<4>().0.iter_mut().zip(brow.as_chunks::<3>().0.iter()).zip(&mrow) {
                let k = a * m as u32 / 255;
                // edge-preserving: the more the pixel differs from its surroundings, the less it is smoothed
                let diff = (luma(p[0], p[1], p[2]) as i32 - luma(b[0], b[1], b[2]) as i32).unsigned_abs();
                let k = (k * 32u32.saturating_sub(diff)) >> 5;
                for c in 0..3 { p[c] = ((p[c] as u32 * (256 - k) + b[c] as u32 * k) >> 8) as u8; }
            }
        }
    });
}

/// One output row's worth of a small image, already interpolated vertically (values x 256): `n` = samples per small row.
#[inline]
fn vrow(px: &[u8], n: usize, (y0, y1, fy): (usize, usize, u32), out: &mut [u32]) {
    let (a, b) = (&px[y0 * n..(y0 + 1) * n], &px[y1 * n..(y1 + 1) * n]);
    for ((o, &a), &b) in out.iter_mut().zip(a).zip(b) { *o = a as u32 * (256 - fy) + b as u32 * fy; }
}
/// The horizontal half of the bilinear scaling: a `vrow` line of `CH` channels to one full-width output row.
#[inline]
fn hline<const CH: usize>(line: &[u32], xs: &[(usize, usize, u32)], out: &mut [u8]) {
    for (o, &(x0, x1, fx)) in out.as_chunks_mut::<CH>().0.iter_mut().zip(xs) {
        let (a, b) = (&line[x0 * CH..x0 * CH + CH], &line[x1 * CH..x1 * CH + CH]);
        for c in 0..CH { o[c] = ((a[c] * (256 - fx) + b[c] * fx) >> 16) as u8; }
    }
}

/// What goes behind the person.
pub enum Behind<'a> {
    /// The frame itself without the person, blurred (`blurred_behind`).
    Blur(Small),
    /// A picture of the frame's size (RGBA, tightly packed).
    Picture(&'a [u8]),
}

/// Lays the person over `behind`: `alpha` is the person mask at the frame's size (0..255, 255 = person, row by row).
pub fn composite(img: &mut Img, alpha: &[u8], behind: &Behind) {
    let grid = if let Behind::Blur(s) = behind { Some(s.grid(img.w, img.h)) } else { None };
    let w = img.w;
    par_rows(img, |band, y0| {
        let mut line = vec![0u32; if let Behind::Blur(s) = behind { s.w * 3 } else { 0 }];
        let mut brow = vec![0u8; w * 4];
        for y in 0..band.h {
            let fy = y0 + y;
            let arow = &alpha[fy * w..(fy + 1) * w];
            if arow.iter().all(|&a| a == 255) { continue; }
            // the background row as RGBA, either scaled up from the blurred copy or straight from the picture
            let bg: &[u8] = match (behind, &grid) {
                (Behind::Blur(s), Some((xs, ys))) => {
                    vrow(&s.px, s.w * 3, ys[fy], &mut line);
                    for (o, &(x0, x1, fx)) in brow.as_chunks_mut::<4>().0.iter_mut().zip(xs.iter()) {
                        for c in 0..3 { o[c] = ((line[x0 * 3 + c] * (256 - fx) + line[x1 * 3 + c] * fx) >> 16) as u8; }
                    }
                    &brow
                }
                (Behind::Picture(b), _) => &b[fy * w * 4..(fy + 1) * w * 4],
                _ => return,
            };
            for ((p, b), &a) in band.row(y).as_chunks_mut::<4>().0.iter_mut().zip(bg.as_chunks::<4>().0.iter()).zip(arow) {
                if a == 255 { continue; }
                let (a, na) = (a as u32, 255 - a as u32);
                for c in 0..3 { p[c] = ((p[c] as u32 * a + b[c] as u32 * na + 127) / 255) as u8; }
            }
        }
    });
}

/// The blurred background of `img` for the person mask `alpha` (frame size): shrunk by 8, then blurred with a radius of
/// `strength` (1..=8) small pixels, three box passes (close to a Gaussian). Each pixel counts by how much it is background
/// (blur of colour x weight, divided by the blur of the weight), so the person's colours do not smear into the room as a
/// halo, and the room is carried in behind the person's edge. Where no background is near at all it falls back to the plain
/// blur.
pub fn blurred_behind(img: &Img, alpha: &[u8], strength: usize) -> Small {
    const K: usize = 8;
    let mut s = Small::of(img, K);
    let (w, h) = (s.w, s.h);
    let k = K.min(img.w).min(img.h).max(1);
    let mut wgt = vec![0u32; w * h];
    for (sy, out) in wgt.chunks_exact_mut(w).enumerate() {
        for y in sy * k..sy * k + k {
            let row = &alpha[y * img.w..y * img.w + w * k];
            for (o, blk) in out.iter_mut().zip(row.chunks_exact(k)) { *o += blk.iter().map(|&a| 255 - a as u32).sum::<u32>(); }
        }
    }
    let norm = 1.0 / (k * k * 255) as f32;
    let mut pm: Vec<f32> = Vec::with_capacity(w * h * 4);
    let mut plain: Vec<f32> = Vec::with_capacity(w * h * 3);
    for (p, &g) in s.px.as_chunks::<3>().0.iter().zip(&wgt) {
        let g = g as f32 * norm;
        pm.extend_from_slice(&[p[0] as f32 * g, p[1] as f32 * g, p[2] as f32 * g, g]);
        plain.extend_from_slice(&[p[0] as f32, p[1] as f32, p[2] as f32]);
    }
    let r = strength.clamp(1, 8);
    for _ in 0..3 { box_f32(&mut pm, w, h, 4, r); box_f32(&mut plain, w, h, 3, r); }
    for ((o, m), q) in s.px.as_chunks_mut::<3>().0.iter_mut().zip(pm.as_chunks::<4>().0.iter()).zip(plain.as_chunks::<3>().0.iter()) {
        // full trust in the weighted colour from 10 % background around the pixel; less, blended into the plain blur
        let t = (m[3] / 0.1).min(1.0);
        for c in 0..3 {
            let v = if m[3] > 1e-4 { m[c] / m[3] } else { q[c] };
            o[c] = (v * t + q[c] * (1.0 - t) + 0.5).clamp(0.0, 255.0) as u8;
        }
    }
    s
}

/// Box blur of radius `r` over a `w` x `h` image of `ch` interleaved float channels (edges repeat the outermost pixel).
pub fn box_f32(d: &mut [f32], w: usize, h: usize, ch: usize, r: usize) {
    if r == 0 || w == 0 || h == 0 { return; }
    let norm = 1.0 / (2 * r + 1) as f32;
    let mut line = vec![0f32; w.max(h) * ch];
    // one line of `n` pixels, `step` floats apart, starting at `first`
    let mut pass = |d: &mut [f32], n: usize, first: usize, step: usize| {
        for i in 0..n { line[i * ch..i * ch + ch].copy_from_slice(&d[first + i * step..first + i * step + ch]); }
        let at = |i: isize, c: usize| line[i.clamp(0, n as isize - 1) as usize * ch + c];
        for c in 0..ch {
            let mut s: f32 = (-(r as isize)..=r as isize).map(|i| at(i, c)).sum();
            for i in 0..n {
                d[first + i * step + c] = s * norm;
                s += at(i as isize + r as isize + 1, c) - at(i as isize - r as isize, c);
            }
        }
    };
    for y in 0..h { pass(d, w, y * w * ch, ch); }
    for x in 0..w { pass(d, h, x * ch, w * ch); }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(w: usize, h: usize, f: impl Fn(usize, usize) -> [u8; 3]) -> (Vec<u8>, usize) {
        let stride = w * 4 + 8; // padding, as a host may hand over
        let mut v = vec![0u8; stride * h];
        for y in 0..h { for x in 0..w { let c = f(x, y); v[y * stride + x * 4..y * stride + x * 4 + 4].copy_from_slice(&[c[0], c[1], c[2], 255]); } }
        (v, stride)
    }
    fn at(v: &[u8], stride: usize, x: usize, y: usize) -> [u8; 3] { let i = y * stride + x * 4; [v[i], v[i + 1], v[i + 2]] }

    #[test]
    fn tone_curve() {
        assert!(is_identity(&tone_lut(0.0, 0.0, 1.0)));
        let bright = tone_lut(50.0, 0.0, 1.0);
        assert!(bright[100] > 100 && bright[0] > 0);
        let contrast = tone_lut(0.0, 60.0, 1.0);
        assert!(contrast[60] < 60 && contrast[200] > 200 && contrast[128].abs_diff(128) <= 2);
        let flat = tone_lut(0.0, -100.0, 1.0);
        assert!(flat[0] > 50 && flat[255] < 205);
        // gain lifts the shadows a lot, the highlights barely, never past white
        let g = tone_lut(0.0, 0.0, 2.5);
        assert!(g[30] > 60 && g[250] >= 250 && g[255] == 255);
        // monotonic
        assert!(g.windows(2).all(|w| w[0] <= w[1]) && contrast.windows(2).all(|w| w[0] <= w[1]));
    }

    #[test]
    fn low_light_gain_only_brightens_dark_pictures() {
        assert!(low_light_gain(0.1) > 2.0);
        assert!((low_light_gain(0.42) - 1.0).abs() < 1e-4);
        assert_eq!(low_light_gain(0.8), 1.0);
        assert_eq!(low_light_gain(0.0), 3.0);
        let (mut v, stride) = frame(32, 18, |_, _| [20, 20, 20]);
        let mut img = Img { w: 32, h: 18, stride, px: &mut v };
        let m = mean_luma(&img);
        assert!((m - 20.0 / 255.0).abs() < 0.01);
        apply_lut(&mut img, &tone_lut(0.0, 0.0, low_light_gain(m)));
        // at most 3x: a very dark room gets clearly brighter without turning into noise
        assert!(mean_luma(&img) > 0.18, "{}", mean_luma(&img));
    }

    #[test]
    fn mirror_flips_and_keeps_padding() {
        let (mut v, stride) = frame(5, 2, |x, y| [x as u8, y as u8, 0]);
        v[5 * 4] = 99; // padding byte after the first row
        mirror(&mut Img { w: 5, h: 2, stride, px: &mut v });
        assert_eq!(at(&v, stride, 0, 0), [4, 0, 0]);
        assert_eq!(at(&v, stride, 4, 1), [0, 1, 0]);
        assert_eq!(at(&v, stride, 2, 0), [2, 0, 0]);
        assert_eq!(v[5 * 4], 99);
    }

    /// Frames high enough to be split into bands: every row is done, once, with its own row number.
    #[test]
    fn bands_cover_every_row_once() {
        let (mut v, stride) = frame(8, 131, |x, y| [x as u8, y as u8, 0]);
        par_rows(&mut Img { w: 8, h: 131, stride, px: &mut v }, |b, y0| for y in 0..b.h { for p in b.row(y).as_chunks_mut::<4>().0.iter_mut() { assert_eq!(p[1] as usize, y0 + y); p[2] += 1; } });
        assert!((0..131).all(|y| (0..8).all(|x| at(&v, stride, x, y)[2] == 1)));
        mirror(&mut Img { w: 8, h: 131, stride, px: &mut v });
        assert_eq!(at(&v, stride, 0, 130), [7, 130, 1]);
    }

    #[test]
    fn blur_and_shrink() {
        let (v, stride) = frame(16, 8, |x, _| if x < 8 { [0, 0, 0] } else { [240, 240, 240] });
        let mut px = v.clone();
        let img = Img { w: 16, h: 8, stride, px: &mut px };
        let mut s = Small::of(&img, 2);
        assert_eq!((s.w, s.h), (8, 4));
        assert_eq!(&s.px[..3], &[0, 0, 0]);
        assert_eq!(&s.px[7 * 3..7 * 3 + 3], &[240, 240, 240]);
        s.blur(1, 1);
        // the hard edge got soft, the far ends stay
        assert!(s.px[3 * 3] > 0 && s.px[4 * 3] < 240);
        assert_eq!(s.px[0], 0);
    }

    #[test]
    fn soften_smooths_noise_and_keeps_edges() {
        // left half: grey with fine noise (skin), right half: white; a hard edge between them
        let (mut v, stride) = frame(64, 32, |x, y| if x < 32 { let n = if (x + y) % 2 == 0 { 110 } else { 130 }; [n, n, n] } else { [250, 250, 250] });
        soften(&mut Img { w: 64, h: 32, stride, px: &mut v }, 1.0, None);
        let (a, b) = (at(&v, stride, 10, 10)[0], at(&v, stride, 11, 10)[0]);
        assert!(a.abs_diff(b) < 10, "noise smoothed: {a} {b}");
        assert!(at(&v, stride, 33, 10)[0] > 235 && at(&v, stride, 30, 10)[0] < 140, "edge kept");
        // with a mask of zeros (no person): nothing happens
        let (mut v2, _) = frame(64, 32, |x, y| if (x + y) % 2 == 0 { [110; 3] } else { [130; 3] });
        let before = v2.clone();
        soften(&mut Img { w: 64, h: 32, stride, px: &mut v2 }, 1.0, Some((&[0u8; 16], 4, 4)));
        assert_eq!(v2, before);
    }

    #[test]
    fn composite_puts_the_person_over_the_background() {
        // mask: left 7 columns person, column 7 half, the rest background
        let mask: Vec<u8> = (0..16 * 8).map(|i| match i % 16 { 0..7 => 255, 7 => 128, _ => 0 }).collect();
        let (mut v, stride) = frame(16, 8, |_, _| [200, 10, 10]);
        let pic: Vec<u8> = [10u8, 200, 10, 255].repeat(16 * 8);
        composite(&mut Img { w: 16, h: 8, stride, px: &mut v }, &mask, &Behind::Picture(&pic));
        assert_eq!(at(&v, stride, 1, 3), [200, 10, 10]);
        assert_eq!(at(&v, stride, 14, 3), [10, 200, 10]);
        // the soft edge: a blend in proportion to the alpha
        assert_eq!(at(&v, stride, 7, 3), [105, 105, 10]);
        // blur behind with no person: the background becomes the blurred frame
        let (mut v, stride) = frame(64, 32, |x, _| if x < 32 { [255, 0, 0] } else { [0, 0, 255] });
        let img = Img { w: 64, h: 32, stride, px: &mut v };
        let bg = blurred_behind(&img, &[0u8; 64 * 32], 2);
        let mut px = v.clone();
        composite(&mut Img { w: 64, h: 32, stride, px: &mut px }, &[0u8; 64 * 32], &Behind::Blur(bg));
        let edge = at(&px, stride, 31, 16);
        assert!(edge[0] < 250 && edge[2] > 5, "blurred across the edge: {edge:?}");
        assert!(at(&px, stride, 0, 16)[0] > 200, "far from the edge it stays red");
    }

    /// The blur behind the person leaves the person's colours out: no halo of them around the person, and the room's
    /// colour carried in behind them.
    #[test]
    fn blur_leaves_the_person_out() {
        let (w, h) = (256, 128);
        // a white person (x 96..160) in a dark blue room
        let person = |x: usize| (96..160).contains(&x);
        let (mut v, stride) = frame(w, h, |x, _| if person(x) { [250, 250, 250] } else { [10, 20, 90] });
        let alpha: Vec<u8> = (0..w * h).map(|i| if person(i % w) { 255 } else { 0 }).collect();
        let img = Img { w, h, stride, px: &mut v };
        let s = blurred_behind(&img, &alpha, 4);
        // right next to the person (and behind them) the blurred background stays the room's colour
        for x in [90usize, 100, 128] {
            let i = (h / 16 * s.w + x / 8) * 3;
            assert!(s.px[i] < 20 && s.px[i + 2] > 80, "x {x}: {:?}", &s.px[i..i + 3]);
        }
        // the old, unweighted blur bleeds white into it
        let mut plain = Small::of(&img, 8);
        plain.blur(4, 3);
        let i = (h / 16 * plain.w + 90 / 8) * 3;
        assert!(plain.px[i] > 60, "{:?}", &plain.px[i..i + 3]);
        // all person: no background anywhere, falls back to the plain blur
        let s = blurred_behind(&img, &vec![255u8; w * h], 4);
        assert!(s.px.iter().zip(&plain.px).all(|(a, b)| a.abs_diff(*b) <= 3));
    }

    #[test]
    fn float_box_filter() {
        // a step in channel 0, a constant in channel 1
        let (w, h) = (9, 3);
        let mut d: Vec<f32> = (0..w * h).flat_map(|i| [if i % w < 4 { 0.0 } else { 1.0 }, 0.5]).collect();
        box_f32(&mut d, w, h, 2, 1);
        let row: Vec<f32> = (0..w).map(|x| d[(w + x) * 2]).collect();
        let want = [0.0, 0.0, 0.0, 1.0 / 3.0, 2.0 / 3.0, 1.0, 1.0, 1.0, 1.0];
        assert!(row.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-5), "{row:?}");
        assert!(d.chunks(2).all(|p| (p[1] - 0.5).abs() < 1e-6));
        // radius larger than the image: everything becomes the (edge-weighted) mean, no panic
        let mut d = vec![1.0f32, 3.0];
        box_f32(&mut d, 2, 1, 1, 5);
        assert!(d.iter().all(|v| (1.0..=3.0).contains(v)));
    }
}
