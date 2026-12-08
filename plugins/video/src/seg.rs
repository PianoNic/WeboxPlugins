//! Person segmentation for the background effects: MediaPipe Selfie Segmentation, landscape variant (Google, Apache-2.0; the
//! ONNX conversion from huggingface.co/onnx-community/mediapipe_selfie_segmentation_landscape, `onnx/model.onnx`, with its
//! bilinear upsamplings rewritten by `tools/fast_resize.py` because tract runs `Resize` slowly), run with tract on the CPU
//! at 256 x 144. The model ships inside the plugin (450 KB); nothing is downloaded and no picture leaves the machine.
//!
//! Per frame (`Matte`):
//! 1. `sample`: the frame, box-averaged (not point-sampled, which aliases) into the model input. Other aspect ratios are
//!    stretched like MediaPipe does (measured: letterboxing a 4:3 frame is worse).
//! 2. The model runs on a thread of its own (`Worker`); the filter waits a few ms for the mask of *this* frame, so mask and
//!    picture line up while you move. When the model does not make it in time (a slow machine), the newest mask is used,
//!    moved along with the person (`person_shift`). When nothing moves, the model runs on every third frame only.
//! 3. `update`: the model's soft (float) mask is blended into the last one per pixel: where the picture is still, slowly
//!    (no flicker); where it changed, at once (no lag behind a movement).
//! 4. `upsample`: a fast guided filter takes the 256 x 144 mask to full size with the frame as the guide, so the edge
//!    follows the real outline (hair, shoulders) instead of the model's coarse grid, and a gentle curve feathers it.
use crate::fx::{axis, box_f32, luma, Img, Small};
use std::time::Duration;
use tract_onnx::prelude::*;

/// The model's input size (16:9, the same as most camera frames).
pub const W: usize = 256;
pub const H: usize = 144;
static MODEL: &[u8] = include_bytes!("../assets/selfie_segmentation_landscape_fast.onnx");

/// How long the filter waits for the mask of the current frame (Webox's budget for all filters is 20 ms per frame; the
/// rest of the background effect takes a few ms).
pub const WAIT: Duration = Duration::from_millis(6);
/// Temporal smoothing: the share of a new mask taken where the picture is still (lower = steadier) ...
const RATE_STILL: f32 = 0.4;
/// ... and how fast that rises to 1 with the change in brightness at a pixel (0..1 luma): a change of 0.05 takes the new
/// mask as it is.
const RATE_MOTION: f32 = 12.0;
/// The guided filter: done at a quarter of the frame size, radius 2 there (8 px in the frame), regularisation `EPS`
/// (luma 0..1: edges with a brightness step of more than ~0.03 are followed).
const GUIDE_SCALE: usize = 8;
const GUIDE_R: usize = 1;
const GUIDE_EPS: f32 = 1e-3;
/// The feathering curve on the filtered mask: below `LO` background, above `HI` person, a smooth step between.
const LO: f32 = 0.05;
const HI: f32 = 0.95;
/// When nothing moves the model may skip frames, but runs on at least every `MAX_SKIP + 1`th frame.
const MAX_SKIP: u32 = 2;
/// How far (model pixels, each way) `person_shift` looks: 6 = 30 px of a 720p frame between two frames.
const SHIFT_RANGE: i32 = 6;

pub struct Segmenter { plan: TypedRunnableModel<TypedModel> }

impl Segmenter {
    /// Loads and optimises the model (done once, when a background effect is first switched on).
    pub fn new() -> TractResult<Segmenter> {
        let mut model = tract_onnx::onnx().model_for_read(&mut std::io::Cursor::new(MODEL))?;
        // Intermediate shapes in the file may carry an open batch size, which then cannot meet the fixed one below: forget
        // them (tract works them out again) and feed one picture at a time.
        for id in 0..model.nodes().len() {
            if model.input_outlets()?.iter().any(|o| o.node == id) { continue; }
            for slot in 0..model.nodes()[id].outputs.len() { model.set_outlet_fact(OutletId::new(id, slot), InferenceFact::default())?; }
        }
        let plan = model.with_input_fact(0, f32::fact([1, 3, H, W]).into())?.into_optimized()?.into_runnable()?;
        Ok(Segmenter { plan })
    }

    /// The person probability (0..1) per model pixel for a model input made by `sample`, row by row.
    pub fn infer(&mut self, input: &[f32]) -> TractResult<Vec<f32>> {
        let t = Tensor::from_shape(&[1, 3, H, W], input)?;
        let out = self.plan.run(tvec!(t.into()))?;
        Ok(out[0].as_slice::<f32>()?.to_vec())
    }
}

/// Source pixels [a, b) for cell `i` of `n` across `len` pixels (at least one).
fn span(i: usize, n: usize, len: usize) -> (usize, usize) {
    let a = (i * len / n).min(len - 1);
    (a, ((i + 1) * len / n).clamp(a + 1, len))
}

/// The model input for an RGBA frame (planes R, G, B, 0..1, `W` x `H`) and its luma (0..1, `W` x `H`). Each cell is the
/// mean of all pixels in its box.
pub fn sample(px: &[u8], w: usize, h: usize, stride: usize, input: &mut Vec<f32>, lum: &mut Vec<f32>) {
    let plane = W * H;
    input.resize(3 * plane, 0.0);
    lum.resize(plane, 0.0);
    let xs: Vec<(usize, usize)> = (0..W).map(|i| span(i, W, w)).collect();
    let mut acc = vec![[0u32; 4]; W];
    for cy in 0..H {
        let (y0, y1) = span(cy, H, h);
        acc.iter_mut().for_each(|a| *a = [0; 4]);
        for y in y0..y1 {
            let row = &px[y * stride..y * stride + w * 4];
            for (a, &(x0, x1)) in acc.iter_mut().zip(&xs) {
                for p in row[x0 * 4..x1 * 4].as_chunks::<4>().0 {
                    a[0] += p[0] as u32; a[1] += p[1] as u32; a[2] += p[2] as u32; a[3] += 1;
                }
            }
        }
        for (cx, a) in acc.iter().enumerate() {
            let n = a[3] as f32 * 255.0;
            let (r, g, b) = (a[0] as f32 / n, a[1] as f32 / n, a[2] as f32 / n);
            let o = cy * W + cx;
            input[o] = r; input[plane + o] = g; input[2 * plane + o] = b;
            lum[o] = 0.299 * r + 0.587 * g + 0.114 * b;
        }
    }
}

/// A model mask (`W` x `H`, 0..1) and the luma of the frame it was made from.
pub struct Mask { pub mask: Vec<f32>, pub lum: Vec<f32> }

type Job = (Vec<f32>, Vec<f32>);
type Done = (Result<Vec<f32>, String>, Vec<f32>, f32);

/// The model on a thread of its own, so a slow run never blocks the camera: `run` hands a frame over when the thread is free
/// and waits up to `wait` for its mask. Dropping it ends and joins the thread (a plugin keeps no thread after `stop`).
pub struct Worker {
    tx: Option<std::sync::mpsc::SyncSender<Job>>,
    rx: std::sync::mpsc::Receiver<Done>,
    thread: Option<std::thread::JoinHandle<()>>,
    busy: bool,
    /// Why the model cannot run (it failed to load).
    pub failed: Option<String>,
    /// Inference time of the last mask, ms.
    pub last_ms: f32,
}

impl Worker {
    pub fn start() -> Worker {
        let (tx, jobs) = std::sync::mpsc::sync_channel::<Job>(1);
        let (done, rx) = std::sync::mpsc::channel::<Done>();
        let thread = std::thread::Builder::new().name("video-segmentation".into()).spawn(move || {
            let mut s = match Segmenter::new() {
                Ok(s) => s,
                Err(e) => { let _ = done.send((Err(format!("model does not load: {e}")), vec![], 0.0)); return; }
            };
            while let Ok((input, lum)) = jobs.recv() {
                let t = std::time::Instant::now();
                let r = s.infer(&input).map_err(|e| e.to_string());
                let _ = done.send((r, lum, t.elapsed().as_secs_f32() * 1000.0));
            }
        }).ok();
        Worker { tx: Some(tx), rx, thread, busy: false, failed: None, last_ms: 0.0 }
    }

    fn take(&mut self, d: Done, newest: &mut Option<Mask>) {
        self.busy = false;
        match d.0 { Ok(mask) => { self.last_ms = d.2; *newest = Some(Mask { mask, lum: d.1 }) } Err(e) => self.failed = Some(e) }
    }

    /// Hands a frame's model input and luma over (when there is one and the thread is free) and waits up to `wait` for its
    /// mask. Returns the newest mask that arrived, if any: the one for this frame when it came in time, else an older one.
    pub fn run(&mut self, frame: Option<(&[f32], &[f32])>, wait: Duration) -> Option<Mask> {
        let mut newest = None;
        while let Ok(d) = self.rx.try_recv() { self.take(d, &mut newest); }
        let Some((input, lum)) = frame else { return newest };
        if self.busy || self.failed.is_some() { return newest; }
        if self.tx.as_ref().is_none_or(|tx| tx.try_send((input.to_vec(), lum.to_vec())).is_err()) { return newest; }
        self.busy = true;
        if let Ok(d) = self.rx.recv_timeout(wait) { self.take(d, &mut newest); }
        newest
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.tx = None; // ends the thread's loop after the running inference
        if let Some(t) = self.thread.take() { let _ = t.join(); }
    }
}

/// The shift (dx, dy) in model pixels that best moves the person (`mask` > 0.5) of the frame with luma `from` onto the
/// frame with luma `to` (mean absolute difference over every second person pixel, `SHIFT_RANGE` each way); (0, 0) when no
/// shift is clearly better. For a mask that comes a frame or two late.
pub fn person_shift(from: &[f32], to: &[f32], mask: &[f32]) -> (i32, i32) {
    let pts: Vec<(i32, i32)> = (0..H).step_by(2).flat_map(|y| (0..W).step_by(2).map(move |x| (x, y)))
        .filter(|&(x, y)| mask[y * W + x] > 0.5).map(|(x, y)| (x as i32, y as i32)).collect();
    if pts.len() < 50 { return (0, 0); }
    let diff = |dx: i32, dy: i32| {
        let (mut s, mut n) = (0f32, 0usize);
        for &(x, y) in &pts {
            let (tx, ty) = (x + dx, y + dy);
            if tx < 0 || ty < 0 || tx >= W as i32 || ty >= H as i32 { continue; }
            s += (to[ty as usize * W + tx as usize] - from[y as usize * W + x as usize]).abs();
            n += 1;
        }
        if n * 2 < pts.len() { f32::MAX } else { s / n as f32 }
    };
    let still = diff(0, 0);
    let mut best = (0, 0, still);
    for dy in -SHIFT_RANGE..=SHIFT_RANGE {
        for dx in -SHIFT_RANGE..=SHIFT_RANGE {
            let d = diff(dx, dy);
            if d < best.2 { best = (dx, dy, d); }
        }
    }
    if still - best.2 > 0.004 { (best.0, best.1) } else { (0, 0) }
}

/// `mask` (`W` x `H`) moved by (dx, dy); the edges repeat.
fn shifted(mask: &[f32], (dx, dy): (i32, i32)) -> Vec<f32> {
    let at = |v: i32, n: usize| v.clamp(0, n as i32 - 1) as usize;
    (0..H).flat_map(|y| (0..W).map(move |x| (x, y))).map(|(x, y)| mask[at(y as i32 - dy, H) * W + at(x as i32 - dx, W)]).collect()
}

/// The person mask from frame to frame: the model input, the smoothed low-resolution mask, and the full-size alpha.
#[derive(Default)]
pub struct Matte {
    /// The frame size the state belongs to.
    size: (usize, usize),
    /// The model input and the luma of the current frame (`sample`).
    pub input: Vec<f32>,
    pub lum: Vec<f32>,
    /// The smoothed mask, `W` x `H` (empty until the first mask).
    avg: Vec<f32>,
    /// The luma when `avg` was last updated, and when the model last got a frame.
    lum_at_update: Vec<f32>,
    lum_at_infer: Vec<f32>,
    skipped: u32,
    /// The alpha at the frame's size (0 = background, 255 = person), row by row.
    pub alpha: Vec<u8>,
}

impl Matte {
    /// Samples `img` into the model input. A new frame size starts over.
    pub fn prepare(&mut self, img: &Img) {
        sample(img.px, img.w, img.h, img.stride, &mut self.input, &mut self.lum);
        if self.size != (img.w, img.h) { self.reset(); self.size = (img.w, img.h); }
    }

    /// Whether the model should run on this frame: always while there is no mask or something moved, else every
    /// `MAX_SKIP + 1`th frame (a still picture needs no new mask on every frame).
    pub fn wants_inference(&mut self) -> bool {
        let still = self.lum_at_infer.len() == self.lum.len() && {
            let moved = self.lum.iter().zip(&self.lum_at_infer).filter(|(a, b)| (*a - *b).abs() > 0.03).count();
            moved * 500 <= self.lum.len()
        };
        if self.avg.is_empty() || !still || self.skipped >= MAX_SKIP {
            self.skipped = 0;
            self.lum_at_infer.clone_from(&self.lum);
            true
        } else {
            self.skipped += 1;
            false
        }
    }

    pub fn has_mask(&self) -> bool { !self.avg.is_empty() }

    /// Blends a model mask into the smoothed one. A mask made from an earlier frame is first moved along with the person.
    /// Then per pixel: slowly where the picture stayed the same since the last update, at once where it changed.
    pub fn update(&mut self, m: &Mask) {
        if m.mask.len() != W * H || self.lum.len() != W * H { return; }
        let late = m.lum.len() == W * H && m.lum != self.lum;
        let cur = if late { shifted(&m.mask, person_shift(&m.lum, &self.lum, &m.mask)) } else { m.mask.clone() };
        if self.avg.len() != cur.len() || self.lum_at_update.len() != self.lum.len() {
            self.avg = cur;
        } else {
            let mut moved: Vec<f32> = self.lum.iter().zip(&self.lum_at_update).map(|(a, b)| (a - b).abs()).collect();
            box_f32(&mut moved, W, H, 1, 1);
            for ((a, c), m) in self.avg.iter_mut().zip(&cur).zip(&moved) {
                *a += (c - *a) * (RATE_STILL + m * RATE_MOTION).min(1.0);
            }
        }
        self.lum_at_update.clone_from(&self.lum);
    }

    /// Takes the mask to the frame's size (`alpha`) with a fast guided filter (`guided`) and the feathering curve. Without a
    /// mask yet the whole frame counts as background, so the room never shows while the model loads.
    pub fn upsample(&mut self, img: &Img) {
        let (w, h) = (img.w, img.h);
        self.alpha.resize(w * h, 0);
        if !self.has_mask() { self.alpha.fill(0); return; }
        // guide and mask at a quarter of the frame size
        let s = Small::of(img, GUIDE_SCALE);
        let (sw, sh) = (s.w, s.h);
        let guide: Vec<f32> = s.px.as_chunks::<3>().0.iter().map(|p| luma(p[0], p[1], p[2]) as f32 / 255.0).collect();
        let (mx, my) = (axis(sw, W), axis(sh, H));
        let mut p = vec![0f32; sw * sh];
        for (y, row) in p.chunks_exact_mut(sw).enumerate() {
            let (y0, y1, fy) = my[y];
            let fy = fy as f32 / 256.0;
            let (r0, r1) = (&self.avg[y0 * W..][..W], &self.avg[y1 * W..][..W]);
            for (o, &(x0, x1, fx)) in row.iter_mut().zip(&mx) {
                let fx = fx as f32 / 256.0;
                let top = r0[x0] + (r0[x1] - r0[x0]) * fx;
                let bot = r1[x0] + (r1[x1] - r1[x0]) * fx;
                *o = top + (bot - top) * fy;
            }
        }
        let (a, b) = guided(&guide, &p, sw, sh, GUIDE_R, GUIDE_EPS);
        // full size: alpha = curve(A * luma + B), A and B scaled up bilinearly
        let (ax, ay) = (axis(w, sw), axis(h, sh));
        let (px, stride) = (&*img.px, img.stride);
        par_bands(&mut self.alpha, w, h, |band, y0| {
            let (mut la, mut lb) = (vec![0f32; sw], vec![0f32; sw]);
            for (y, out) in band.chunks_exact_mut(w).enumerate() {
                let (r0, r1, fy) = ay[y0 + y];
                let fy = fy as f32 / 256.0;
                for (i, (oa, ob)) in la.iter_mut().zip(lb.iter_mut()).enumerate() {
                    let (a0, a1, b0, b1) = (a[r0 * sw + i], a[r1 * sw + i], b[r0 * sw + i], b[r1 * sw + i]);
                    *oa = a0 + (a1 - a0) * fy;
                    *ob = b0 + (b1 - b0) * fy;
                }
                let row = &px[(y0 + y) * stride..][..w * 4];
                for ((o, p), &(x0, x1, fx)) in out.iter_mut().zip(row.as_chunks::<4>().0).zip(&ax) {
                    let fx = fx as f32 / 256.0;
                    let ca = la[x0] + (la[x1] - la[x0]) * fx;
                    let cb = lb[x0] + (lb[x1] - lb[x0]) * fx;
                    let v = ca * (luma(p[0], p[1], p[2]) as f32 / 255.0) + cb;
                    *o = (curve(v) * 255.0 + 0.5) as u8;
                }
            }
        });
    }

    pub fn reset(&mut self) {
        self.avg.clear();
        self.lum_at_update.clear();
        self.lum_at_infer.clear();
        self.skipped = 0;
    }
}

/// The feathering curve: a smooth step from `LO` to `HI`.
#[inline]
fn curve(v: f32) -> f32 {
    let t = ((v - LO) / (HI - LO)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The guided filter (He, Sun, Tang 2010) of `p` with the guide `i` (both `w` x `h`): the coefficients (A, B), already
/// averaged, so that the output is `A * i + B`. Where the guide has an edge the output follows it; elsewhere it is `p`
/// smoothed with a box of radius `r`.
pub fn guided(i: &[f32], p: &[f32], w: usize, h: usize, r: usize, eps: f32) -> (Vec<f32>, Vec<f32>) {
    let mut m: Vec<f32> = i.iter().zip(p).flat_map(|(&i, &p)| [i, p, i * i, i * p]).collect();
    box_f32(&mut m, w, h, 4, r);
    let mut ab: Vec<f32> = m.as_chunks::<4>().0.iter().flat_map(|v| {
        let a = (v[3] - v[0] * v[1]) / (v[2] - v[0] * v[0] + eps);
        [a, v[1] - a * v[0]]
    }).collect();
    box_f32(&mut ab, w, h, 2, r);
    ab.as_chunks::<2>().0.iter().map(|v| (v[0], v[1])).unzip()
}

/// Runs `f(band, first row)` on horizontal bands of a `w` x `h` one-byte-per-pixel image, on up to 4 scoped threads.
fn par_bands(out: &mut [u8], w: usize, h: usize, f: impl Fn(&mut [u8], usize) + Sync) {
    let n = std::thread::available_parallelism().map_or(1, |n| n.get()).min(4);
    if n < 2 || h < 64 { return f(out, 0); }
    let rows = h.div_ceil(n);
    std::thread::scope(|sc| {
        let mut parts = out.chunks_mut(w * rows).enumerate();
        let first = parts.next();
        for (i, part) in parts { let f = &f; sc.spawn(move || f(part, i * rows)); }
        if let Some((_, part)) = first { f(part, 0); }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgba(w: usize, h: usize, f: impl Fn(usize, usize) -> u8) -> Vec<u8> {
        (0..w * h).flat_map(|i| { let v = f(i % w, i / w); [v, v, v, 255] }).collect()
    }

    /// Box means (no aliasing on fine stripes); a 4:3 frame is stretched over the whole input.
    #[test]
    fn sample_averages_and_stretches() {
        // 1-pixel black / white stripes: point sampling would see only one of them, the mean is mid grey
        let px = rgba(1280, 720, |x, _| if x % 2 == 0 { 0 } else { 255 });
        let (mut input, mut lum) = (vec![], vec![]);
        sample(&px, 1280, 720, 1280 * 4, &mut input, &mut lum);
        assert!(input.iter().all(|v| (v - 0.5).abs() < 0.15), "{:?}", &input[..4]);
        assert_eq!(lum.len(), W * H);
        // 4:3, left half dark, right half bright: the edge lands in the middle of the input
        let px = rgba(640, 480, |x, _| if x < 320 { 20 } else { 230 });
        sample(&px, 640, 480, 640 * 4, &mut input, &mut lum);
        let at = |x: usize, y: usize| input[y * W + x];
        assert!((at(0, 70) - 20.0 / 255.0).abs() < 1e-3 && (at(127, 70) - 20.0 / 255.0).abs() < 1e-3);
        assert!((at(128, 70) - 230.0 / 255.0).abs() < 1e-3 && (at(255, 0) - 230.0 / 255.0).abs() < 1e-3);
    }

    /// The guided filter keeps a flat mask flat, and moves a blurry mask edge onto the guide's sharp edge.
    #[test]
    fn guided_filter_snaps_to_the_guide_edge() {
        let (w, h) = (40, 8);
        // guide: sharp edge between x = 19 and 20; mask: a soft ramp from x = 16 to 24 (a coarse model edge)
        let i: Vec<f32> = (0..w * h).map(|k| if k % w < 20 { 0.1 } else { 0.9 }).collect();
        let p: Vec<f32> = (0..w * h).map(|k| (((k % w) as f32 - 16.0) / 8.0).clamp(0.0, 1.0)).collect();
        let (a, b) = guided(&i, &p, w, h, 2, 1e-3);
        let q: Vec<f32> = (0..w).map(|x| a[4 * w + x] * i[4 * w + x] + b[4 * w + x]).collect();
        // most of the ramp now happens in one step, at the guide's edge
        assert!(q[20] - q[19] > 2.5 * (p[20] - p[19]), "{q:?}");
        assert!(q[18] < p[18] && q[21] > p[21], "{q:?}");
        assert!(q[0].abs() < 1e-3 && (q[39] - 1.0).abs() < 1e-3);
        // flat guide and flat mask: unchanged
        let (a, b) = guided(&[0.5; 64], &[0.7; 64], 8, 8, 2, 1e-3);
        assert!(a.iter().zip(&b).all(|(a, b)| (a * 0.5 + b - 0.7).abs() < 1e-4));
    }

    fn mask(v: f32) -> Mask { Mask { mask: vec![v; W * H], lum: vec![] } }

    /// Where the picture is still a wrong mask moves the smoothed one only part of the way (no flicker); where the picture
    /// changed, the new mask is taken at once (no lag).
    #[test]
    fn smoothing_damps_flicker_but_follows_movement() {
        let (w, h) = (256, 144);
        let mut px = rgba(w, h, |_, _| 100);
        let mut m = Matte::default();
        m.prepare(&Img { w, h, stride: w * 4, px: &mut px });
        m.update(&mask(1.0));
        m.update(&mask(0.0));
        assert!((m.avg[0] - (1.0 - RATE_STILL)).abs() < 1e-4, "{}", m.avg[0]);
        // the picture changes on the left half: there the next mask is taken as it is, on the right still only in part
        let mut px2 = rgba(w, h, |x, _| if x < 128 { 200 } else { 100 });
        m.prepare(&Img { w, h, stride: w * 4, px: &mut px2 });
        m.update(&mask(1.0));
        assert!((m.avg[72 * W + 20] - 1.0).abs() < 1e-4);
        assert!(m.avg[72 * W + 200] < 0.99);
        // another frame size starts over
        let mut px3 = rgba(64, 48, |_, _| 100);
        m.prepare(&Img { w: 64, h: 48, stride: 64 * 4, px: &mut px3 });
        assert!(!m.has_mask());
    }

    /// A still picture runs the model on every third frame only, a moving one on every frame.
    #[test]
    fn inference_skips_only_still_frames() {
        let (w, h) = (256, 144);
        let mut px = rgba(w, h, |_, _| 100);
        let mut m = Matte::default();
        m.prepare(&Img { w, h, stride: w * 4, px: &mut px });
        assert!(m.wants_inference(), "no mask yet");
        m.update(&mask(1.0));
        let runs: Vec<bool> = (0..6).map(|_| m.wants_inference()).collect();
        assert_eq!(runs, [false, false, true, false, false, true]);
        for k in 0..4 {
            let mut px = rgba(w, h, |x, _| if (x + k * 16) % 64 < 32 { 0 } else { 255 });
            m.prepare(&Img { w, h, stride: w * 4, px: &mut px });
            assert!(m.wants_inference());
        }
    }

    /// A textured "person" that moved by (4, -2) between the mask's frame and now is found, and a late mask follows it.
    #[test]
    fn a_late_mask_moves_with_the_person() {
        let person = |x: i32, y: i32, (dx, dy): (i32, i32)| ((x - dx - 128) as f32 / 40.0).powi(2) + ((y - dy - 80) as f32 / 50.0).powi(2) < 1.0;
        let frame = |d: (i32, i32)| -> Vec<f32> {
            (0..W * H).map(|i| {
                let (x, y) = ((i % W) as i32, (i / W) as i32);
                if person(x, y, d) { 0.6 + 0.2 * (((x - d.0) * 7 + (y - d.1) * 13) % 5) as f32 / 5.0 } else { 0.2 + 0.1 * ((x / 9 + y / 7) % 2) as f32 }
            }).collect()
        };
        let then = frame((0, 0));
        let now = frame((4, -2));
        let old: Vec<f32> = (0..W * H).map(|i| person((i % W) as i32, (i / W) as i32, (0, 0)) as u8 as f32).collect();
        assert_eq!(person_shift(&then, &now, &old), (4, -2));
        assert_eq!(person_shift(&then, &then, &old), (0, 0));
        let moved = shifted(&old, (4, -2));
        let want: Vec<f32> = (0..W * H).map(|i| person((i % W) as i32, (i / W) as i32, (4, -2)) as u8 as f32).collect();
        assert_eq!(moved, want);
        // through `update`: a fresh matte given the late mask ends up with the moved one
        let mut m = Matte { lum: now.clone(), size: (W, H), ..Matte::default() };
        m.update(&Mask { mask: old, lum: then });
        assert_eq!(m.avg, want);
        // no person in the mask: nothing to follow
        assert_eq!(person_shift(&now, &now, &[0.0; W * H]), (0, 0));
    }

    /// The full-size alpha takes the frame's real edge, which the coarse mask does not have.
    #[test]
    fn upsampled_alpha_follows_the_frame() {
        let (w, h) = (640, 360);
        // the person: bright on the left of x = 301 (not on the model's grid), the room dark
        let mut px = rgba(w, h, |x, _| if x < 301 { 220 } else { 40 });
        let mut m = Matte::default();
        m.prepare(&Img { w, h, stride: w * 4, px: &mut px });
        // a coarse mask: person up to model column 124 (= x 310), i.e. 9 px too far right
        m.update(&Mask { mask: (0..W * H).map(|k| if k % W < 124 { 1.0 } else { 0.0 }).collect(), lum: vec![] });
        m.upsample(&Img { w, h, stride: w * 4, px: &mut px });
        let row = &m.alpha[180 * w..181 * w];
        assert_eq!((row[100], row[500]), (255, 0));
        // the mask is flat (person) up to x ~307; the alpha steps down right at the picture's edge (x 300 -> 301), then
        // fades out towards the mask's edge
        assert_eq!(row[300], 255, "{:?}", &row[290..320]);
        assert!(row[300] - row[301] >= 15, "{:?}", &row[290..320]);
        let half = row.iter().position(|&a| a < 128).unwrap();
        assert!((301..=314).contains(&half), "{half} {:?}", &row[290..320]);
        // no mask yet: all background
        let mut fresh = Matte::default();
        fresh.prepare(&Img { w, h, stride: w * 4, px: &mut px });
        fresh.upsample(&Img { w, h, stride: w * 4, px: &mut px });
        assert!(fresh.alpha.iter().all(|&a| a == 0));
    }

    /// The model runs and finds no person in a flat grey picture.
    #[test]
    fn model_runs() {
        let mut s = Segmenter::new().expect("model loads");
        let (mut input, mut lum) = (vec![], vec![]);
        sample(&vec![128u8; 320 * 180 * 4], 320, 180, 320 * 4, &mut input, &mut lum);
        let m = s.infer(&input).unwrap();
        assert_eq!(m.len(), W * H);
        assert!(m.iter().all(|v| (0.0..=1.0).contains(v)));
        assert!(m.iter().sum::<f32>() / (m.len() as f32) < 0.3, "no person in grey");
    }

    /// The worker hands back the mask of the frame it was given (with that frame's luma), and ends when dropped.
    #[test]
    fn worker_delivers_masks_and_ends() {
        let mut w = Worker::start();
        let (mut input, mut lum) = (vec![], vec![]);
        sample(&vec![128u8; 320 * 180 * 4], 320, 180, 320 * 4, &mut input, &mut lum);
        // the first run also loads the model: give it time
        let m = w.run(Some((&input, &lum)), Duration::from_secs(30)).expect("a mask");
        assert_eq!((m.mask.len(), &m.lum), (W * H, &lum));
        assert!(w.failed.is_none() && w.last_ms > 0.0);
        assert!(w.run(None, Duration::ZERO).is_none(), "no frame given, none pending");
        assert!(w.run(Some((&input, &lum)), Duration::from_secs(30)).is_some(), "the next one too");
        drop(w); // joins the thread
    }
}
