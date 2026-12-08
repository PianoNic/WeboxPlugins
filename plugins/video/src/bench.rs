//! By hand: the cost of each effect on a 1280 x 720 frame, and a before / after picture of each.
//!
//! `cargo test --release -p collabhost_video bench -- --ignored --nocapture`
//!
//! `VIDEO_BENCH_PHOTO=<png>` uses that picture (scaled to 1280 x 720) instead of the synthetic one, `VIDEO_BENCH_BG=<png>` a
//! background picture, `VIDEO_BENCH_OUT=<folder>` writes `before.png` and one PNG per effect there.
//!
//! `segmentation_quality` (also ignored) measures the person mask against known ones: `VIDEO_BENCH_DATA=<folder>` with
//! sub-folders of `NNN_f.png` (frame) / `NNN_a.png` (true alpha, grey). Folders named `seq*` are played as a video (30 fps,
//! the mask smoothed over time as in a call); the others are single pictures. Prints IoU, mean alpha error, the error near
//! the outline and, for videos, the flicker where nothing moves.
use crate::fx::{self, Behind, Img};
use crate::{seg, text};
use std::time::Instant;

const W: usize = 1280;
const H: usize = 720;

fn load(path: &str) -> Option<Vec<u8>> {
    let img = image::open(path).ok()?.to_rgba8();
    let (w, h) = (img.width() as usize, img.height() as usize);
    // cover-scale with nearest samples: good enough for a test picture
    let s = (W as f32 / w as f32).max(H as f32 / h as f32);
    let (ox, oy) = ((w as f32 - W as f32 / s) / 2.0, (h as f32 - H as f32 / s) / 2.0);
    let mut out = vec![255u8; W * H * 4];
    for y in 0..H { for x in 0..W {
        let (sx, sy) = (((x as f32 + 0.5) / s + ox) as usize, ((y as f32 + 0.5) / s + oy) as usize);
        let p = img.get_pixel(sx.min(w - 1) as u32, sy.min(h - 1) as u32).0;
        out[(y * W + x) * 4..(y * W + x) * 4 + 4].copy_from_slice(&p);
    } }
    Some(out)
}

/// A camera-like test picture: a lit "head and shoulders" shape on a busy background, with fine noise.
fn synthetic() -> Vec<u8> {
    let mut v = vec![255u8; W * H * 4];
    for y in 0..H { for x in 0..W {
        let (fx, fy) = (x as f32 / W as f32, y as f32 / H as f32);
        let head = ((fx - 0.5) / 0.11).powi(2) + ((fy - 0.38) / 0.2).powi(2) < 1.0;
        let body = fy > 0.6 && ((fx - 0.5) / 0.3).powi(2) + ((fy - 1.05) / 0.45).powi(2) < 1.0;
        let n = ((x * 7919 + y * 104_729) % 23) as u8;
        let c = if head { [196 + n / 2, 150 + n / 2, 120 + n / 2] } else if body { [40 + n, 70 + n, 140 + n] }
            else if (x / 80 + y / 80) % 2 == 0 { [90 + n, 110 + n, 90 + n] } else { [160 + n, 150 + n, 130 + n] };
        v[(y * W + x) * 4..(y * W + x) * 4 + 3].copy_from_slice(&c);
    } }
    v
}

fn save(dir: &Option<String>, name: &str, px: &[u8]) {
    if let Some(d) = dir { let _ = image::save_buffer(format!("{d}/{name}.png"), px, W as u32, H as u32, image::ExtendedColorType::Rgba8); }
}

/// Median time of `n` runs of `f` on a fresh copy of `src`, in ms; leaves the last result in `out`.
fn time(src: &[u8], out: &mut Vec<u8>, n: usize, mut f: impl FnMut(&mut Img)) -> f64 {
    let mut t = vec![];
    for _ in 0..n {
        out.clear();
        out.extend_from_slice(src);
        let s = Instant::now();
        f(&mut Img { w: W, h: H, stride: W * 4, px: out });
        t.push(s.elapsed().as_secs_f64() * 1000.0);
    }
    t.sort_by(|a, b| a.partial_cmp(b).unwrap());
    t[n / 2]
}

#[test]
#[ignore]
fn bench() {
    let dir = std::env::var("VIDEO_BENCH_OUT").ok();
    let src = std::env::var("VIDEO_BENCH_PHOTO").ok().and_then(|p| load(&p)).unwrap_or_else(synthetic);
    let bg = std::env::var("VIDEO_BENCH_BG").ok().and_then(|p| load(&p))
        .unwrap_or_else(|| (0..W * H).flat_map(|i| { let (x, y) = (i % W, i / W); [(x * 255 / W) as u8, 120, (y * 255 / H) as u8, 255] }).collect());
    save(&dir, "before", &src);
    let mut out = vec![];
    let n = 30;
    let mut rows: Vec<(&str, f64)> = vec![];

    rows.push(("Brightness/contrast (+30/+20)", time(&src, &mut out, n, |i| fx::apply_lut(i, &fx::tone_lut(30.0, 20.0, 1.0)))));
    save(&dir, "brightness_contrast", &out);
    rows.push(("Low-light boost", time(&src, &mut out, n, |i| { let g = fx::low_light_gain(fx::mean_luma(i) * 0.4); fx::apply_lut(i, &fx::tone_lut(0.0, 0.0, g)) })));
    save(&dir, "low_light", &out);
    rows.push(("Mirror", time(&src, &mut out, n, fx::mirror)));
    save(&dir, "mirror", &out);
    rows.push(("Soft focus for the face (100)", time(&src, &mut out, n, |i| fx::soften(i, 1.0, None))));
    save(&dir, "soften", &out);
    let label = text::Label::new("Anna Smith", H, W * 2 / 3).unwrap();
    rows.push(("Show name", time(&src, &mut out, n, |i| label.draw(i))));
    save(&dir, "name", &out);

    let t = Instant::now();
    let mut s = seg::Segmenter::new().unwrap();
    let load_ms = t.elapsed().as_secs_f64() * 1000.0;
    let mut matte = seg::Matte::default();
    rows.push(("Segmentation: model input (box-averaged)", time(&src, &mut out, n, |i| matte.prepare(i))));
    let mut mask = vec![];
    rows.push(("Segmentation: model (256x144, tract)", time(&src, &mut out, n, |_| { mask = s.infer(&matte.input).unwrap(); })));
    let m = seg::Mask { mask: mask.clone(), lum: matte.lum.clone() };
    rows.push(("Segmentation: temporal smoothing", time(&src, &mut out, n, |_| matte.update(&m))));
    let other: Vec<f32> = matte.lum.iter().map(|v| v * 0.9).collect();
    rows.push(("Segmentation: late mask, person shift", time(&src, &mut out, n, |_| { std::hint::black_box(seg::person_shift(&other, &matte.lum, &mask)); })));
    rows.push(("Segmentation: guided upsampling to 720p", time(&src, &mut out, n, |i| matte.upsample(i))));
    let alpha = matte.alpha.clone();
    rows.push(("Background blur (without segm.)", time(&src, &mut out, n, |i| { let b = fx::blurred_behind(i, &alpha, 5); fx::composite(i, &alpha, &Behind::Blur(b)) })));
    save(&dir, "background_blur", &out);
    rows.push(("Picture background (without segm.)", time(&src, &mut out, n, |i| fx::composite(i, &alpha, &Behind::Picture(&bg)))));
    save(&dir, "background_picture", &out);
    // blur, as the filter runs it on a moving picture (the model on every frame)
    rows.push(("Blur background, all steps incl. model", time(&src, &mut out, n, |i| {
        matte.prepare(i);
        let m = seg::Mask { mask: s.infer(&matte.input).unwrap(), lum: matte.lum.clone() };
        matte.update(&m);
        matte.upsample(i);
        let b = fx::blurred_behind(i, &matte.alpha, 5);
        fx::composite(i, &matte.alpha, &Behind::Blur(b));
    })));
    // everything on with a picture background
    rows.push(("Everything on (picture bg), incl. model", time(&src, &mut out, n, |i| {
        fx::apply_lut(i, &fx::tone_lut(10.0, 10.0, 1.2));
        matte.prepare(i);
        let m = seg::Mask { mask: s.infer(&matte.input).unwrap(), lum: matte.lum.clone() };
        matte.update(&m);
        matte.upsample(i);
        fx::composite(i, &matte.alpha, &Behind::Picture(&bg));
        fx::soften(i, 0.5, Some((&matte.alpha, i.w, i.h)));
        fx::mirror(i);
        label.draw(i);
    })));
    save(&dir, "all", &out);

    println!("1280x720, median of {n} runs, release build:");
    println!("  Model load (once): {load_ms:.1} ms");
    for (name, ms) in rows { println!("  {name:<44} {ms:6.2} ms"); }
}

/// IoU (alpha > 0.5), mean |alpha - truth| and that error within ~15 px of the true outline, all in 0..1.
fn score(alpha: &[u8], truth: &[u8], w: usize, h: usize) -> [f64; 3] {
    let (mut inter, mut union, mut err) = (0u64, 0u64, 0f64);
    for (&a, &t) in alpha.iter().zip(truth) {
        let (pa, pt) = (a > 127, t > 127);
        inter += (pa && pt) as u64;
        union += (pa || pt) as u64;
        err += (a as f64 - t as f64).abs() / 255.0;
    }
    // the outline band: where a 31 x 31 box around the pixel holds both person and background
    let mut b: Vec<f32> = truth.iter().map(|&t| (t > 127) as u8 as f32).collect();
    fx::box_f32(&mut b, w, h, 1, 15);
    let (mut be, mut bn) = (0f64, 0u64);
    for ((&a, &t), &m) in alpha.iter().zip(truth).zip(&b) {
        if m > 1e-4 && m < 1.0 - 1e-4 { be += (a as f64 - t as f64).abs() / 255.0; bn += 1; }
    }
    [inter as f64 / union.max(1) as f64, err / alpha.len() as f64, be / bn.max(1) as f64]
}

fn read_pair(dir: &std::path::Path, i: usize) -> Option<(Vec<u8>, Vec<u8>, usize, usize)> {
    let f = image::open(dir.join(format!("{i:03}_f.png"))).ok()?.to_rgba8();
    let a = image::open(dir.join(format!("{i:03}_a.png"))).ok()?.to_luma8();
    let (w, h) = (f.width() as usize, f.height() as usize);
    Some((f.into_raw(), a.into_raw(), w, h))
}

#[test]
#[ignore]
fn segmentation_quality() {
    let Ok(root) = std::env::var("VIDEO_BENCH_DATA") else { return };
    let out = std::env::var("VIDEO_BENCH_OUT").ok();
    let mut s = seg::Segmenter::new().unwrap();
    let mut dirs: Vec<_> = std::fs::read_dir(&root).unwrap().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    for dir in dirs {
        let name = dir.file_name().unwrap().to_string_lossy().to_string();
        let video = name.starts_with("seq");
        let mut matte = seg::Matte::default();
        let (mut sum, mut n, mut runs) = ([0f64; 3], 0usize, 0usize);
        let (mut flicker, mut fl_n, mut prev): (f64, usize, Vec<u8>) = (0.0, 0, vec![]);
        let mut prev_truth: Vec<u8> = vec![];
        let late = std::env::var("VIDEO_BENCH_LATE").is_ok();
        let mut pending: Option<seg::Mask> = None;
        for i in 0.. {
            let Some((mut px, truth, w, h)) = read_pair(&dir, i) else { break };
            if !video { matte = seg::Matte::default(); }
            let img = Img { w, h, stride: w * 4, px: &mut px };
            matte.prepare(&img);
            if matte.wants_inference() {
                runs += 1;
                let m = seg::Mask { mask: s.infer(&matte.input).unwrap(), lum: matte.lum.clone() };
                // VIDEO_BENCH_LATE=1: the model never makes the wait, so each mask is used one frame late (a slow machine)
                let m = if late && video { pending.replace(m).unwrap_or_else(|| seg::Mask { mask: pending.as_ref().unwrap().mask.clone(), lum: matte.lum.clone() }) } else { m };
                matte.update(&m);
            }
            matte.upsample(&img);
            let r = score(&matte.alpha, &truth, w, h);
            for k in 0..3 { sum[k] += r[k]; }
            n += 1;
            // flicker: how much the alpha changes from frame to frame where the true one does not
            if video && prev.len() == truth.len() && prev_truth == truth {
                flicker += matte.alpha.iter().zip(&prev).map(|(a, b)| a.abs_diff(*b) as f64).sum::<f64>() / 255.0 / truth.len() as f64;
                fl_n += 1;
            }
            if let Some(o) = &out {
                if i % 15 == 7 || (!video && i < 4) {
                    let mut c = px.clone();
                    let green: Vec<u8> = [0u8, 200, 0, 255].repeat(w * h);
                    fx::composite(&mut Img { w, h, stride: w * 4, px: &mut c }, &matte.alpha, &Behind::Picture(&green));
                    let _ = image::save_buffer(format!("{o}/{name}_{i:03}_green.png"), &c, w as u32, h as u32, image::ExtendedColorType::Rgba8);
                    let mut c = px.clone();
                    let img = Img { w, h, stride: w * 4, px: &mut c };
                    let b = fx::blurred_behind(&img, &matte.alpha, 5);
                    fx::composite(&mut Img { w, h, stride: w * 4, px: &mut c }, &matte.alpha, &Behind::Blur(b));
                    let _ = image::save_buffer(format!("{o}/{name}_{i:03}_blur.png"), &c, w as u32, h as u32, image::ExtendedColorType::Rgba8);
                }
            }
            prev.clone_from(&matte.alpha);
            prev_truth = truth;
        }
        let k = n.max(1) as f64;
        print!("{name:<8} {n:3} frames: IoU {:.4}  MAD {:5.1}  outline MAD {:6.1}  (x1000)", sum[0] / k, sum[1] / k * 1000.0, sum[2] / k * 1000.0);
        if video { print!("  flicker {:.2} (x1000)  model runs {runs}/{n}", flicker / fl_n.max(1) as f64 * 1000.0); }
        println!();
    }
}
