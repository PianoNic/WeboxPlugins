# Video

More camera options for Webox. Everything is off by default, and everything runs on this computer: no picture goes
anywhere except, as usual, into the call. The effects show in the preview under Settings > Video.

| Setting | What it does |
|---|---|
| Video source: Camera / Video file / Picture, File | A video file (looping, at its own frame rate) or a picture instead of the camera. The camera stays off. Webox decodes the file with the system's own video framework (Media Foundation, GStreamer, AVFoundation), so what plays inline in Webox works here too. |
| Background: Off / Blur / Picture / Video, Background file, Blur strength | Finds you in the picture and blurs everything behind you, or replaces it with a picture or a looping video. |
| Mirror | The others see you mirrored (your own preview in Webox is mirrored anyway). |
| Brightness, Contrast | -100..100, 0 = unchanged. |
| Soft focus for the face | Smooths skin and flat areas, keeps edges sharp; only on you when a background effect is on. |
| Show name | Your name as a lower third, bottom left. |
| Low-light boost | Brightens a dark picture automatically (at most 3x, eased in, never darkens). |

## How it works

It needs Webox with plugin-api 1.6.1 (contract 1.6): the host methods `camera.filter`, `camera.source` and `media.*`
(Webox `docs/plugins.md`, "Camera pictures"). On an older Webox it says so in a toast and does nothing.

- **Video source** is `camera.source`: Webox itself opens the file in place of the camera.
- **Every other effect** runs in a frame filter (`Host::camera_filter`) that Webox calls once per camera picture with the
  full-size RGBA frame, on a thread of its own, under a 20 ms budget. A frame the plugin does not finish in time is skipped
  (Webox shows the previous one), so the camera never stutters because of the plugin. The filter is only registered
  while an effect is on: with everything off the plugin costs nothing per frame.
- **Order per frame:** brightness / contrast / low-light gain as one tone curve, background, soft focus, mirror, name (last,
  so it stays readable).
- **Background:** person segmentation with
  [MediaPipe Selfie Segmentation](https://developers.google.com/mediapipe/solutions/vision/image_segmenter) (landscape
  variant, 256 x 144), run on the CPU with [tract](https://github.com/sonos/tract) (pure Rust). Per frame (`src/seg.rs`):
  - the frame is box-averaged into the model input (no aliasing), letterboxed so a 4:3 or portrait camera is not squashed;
  - the model runs on a thread of its own and the filter waits a few ms for the mask of *this* frame, so mask and picture
    line up while you move (on a machine too slow for that it goes on with the newest mask it has); when nothing moves
    the model runs on every third frame only;
  - the model's soft mask is smoothed over time per pixel: slowly where the picture is still (no flicker), at once where
    it changed (no lag behind a movement);
  - a fast guided filter takes the mask to full size with the frame as the guide, so the edge follows the real outline
    (hair, shoulders) instead of the model's coarse grid, and a gentle curve feathers it.

  The blur works on a picture shrunk by 8 and weights each pixel by how much it is background, so the person's colours do
  not smear into the room as a halo. Picture and video backgrounds are decoded by Webox (`media.open` / `media.read`) at
  the frame's size.

## Cost

Per 1280 x 720 frame, release build (median of 30 runs; `cargo test --release -p collabhost_video bench -- --ignored
--nocapture`). The per-pixel passes split the frame into up to 4 bands on scoped threads.

| Effect | ms |
|---|---|
| Brightness / Contrast | 1.0 |
| Low-light boost | 0.9 |
| Mirror | 0.7 |
| Soft focus for the face (100) | 5.9 |
| Show name | 0.05 |
| Segmentation: model input (box average) | 1.0 |
| Segmentation: temporal smoothing | 0.25 |
| Segmentation: moving a late mask along with the person | 0.5 - 1.0 |
| Segmentation: guided upsampling to 720p | 3.3 |
| Background blur (without the model) | 4.0 - 5.6 |
| Picture background (without the model) | 0.9 - 1.1 |
| Segmentation model, on its own thread | 16 (load once: 80) |

Measured on a desktop CPU that was busy with other builds at the time (spread shown where runs differed). The model
runs on a thread of its own; the filter waits at most 6 ms for the mask of the current frame and otherwise moves the
newest mask along with the person. While nothing moves, the model runs on every third frame only. Before the first mask
the whole picture counts as background, so the room never shows while the model loads.

### Mask quality

`segmentation_quality` (same command, `VIDEO_BENCH_DATA=<folder>`) measures the mask against known ones: people cut out of
public-domain portraits (NASA image library) with a reference matting model and composited onto busy synthetic rooms,
the photos themselves (reference masks from the same matting model), the composites at 4:3, and two 90-frame clips (30
still, 30 moving up to 14 px per frame, 30 still, with sensor noise). Errors are x 1000 (0..1 alpha); "outline" is the
error within 15 px of the true edge; flicker is the mean alpha change per frame where the true mask does not change.
The test pictures are not in the repository.

| Set | 1.0.3 IoU / error / outline | 1.0.4 IoU / error / outline |
|---|---|---|
| Composites (30) | 0.965 / 13.8 / 153 | 0.965 / 13.6 / 148 |
| Composites 4:3 (15) | 0.974 / 14.9 / 98 | 0.974 / 15.4 / 99 |
| Photos (15) | 0.912 / 13.9 / 130 | 0.945 / 11.0 / 118 |
| Clip 1 (90) | 0.949 / 20.9 / 208, flicker 1.46 | 0.971 / 12.0 / 119, flicker 0.49 |
| Clip 2 (90) | 0.957 / 18.1 / 218, flicker 1.52 | 0.978 / 10.7 / 141, flicker 0.66 |
| Clip 1, every mask a frame late | (as above: 1.0.3 always was) | 0.971 / 12.1 / 120 |
| Clip 2, every mask a frame late | | 0.978 / 10.6 / 140 |

## Third-party files

| File | Origin | Licence |
|---|---|---|
| `assets/selfie_segmentation_landscape_fast.onnx` | MediaPipe Selfie Segmentation (landscape), (c) Google LLC; ONNX conversion `onnx/model.onnx` from [onnx-community/mediapipe_selfie_segmentation_landscape](https://huggingface.co/onnx-community/mediapipe_selfie_segmentation_landscape) (SHA-256 `7a0adcfdb1715d3b0ff0f61486d8a181c33f4a208343a5abfccbc6540e872d24`). **Modified** by `tools/fast_resize.py` (input fixed to 1 x 3 x 144 x 256; the three bilinear 2x `Resize` nodes rewritten as the same arithmetic in element-wise ops, because tract's `Resize` took 16 of the model's ~25 ms; output identical up to 1e-7). Result SHA-256 `c81c19dfccbc733dfecde7c2ce2a949f093895d9ab514931df9b236b010bc2be`, embedded in the library | [Apache License 2.0](assets/LICENSE-APACHE-2.0.txt) |
| `assets/selawksb.ttf` | Selawik Semibold, (c) Microsoft Corporation (the font Webox ships) | [SIL Open Font License 1.1](assets/Selawik-OFL.txt) |
