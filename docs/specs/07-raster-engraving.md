# Project Spec: Phase 7: Raster Images, Tracing, and Engraving

## 1. Overview and Goal
* **Purpose:** First import raster images and trace them into editable vectors. Later, process and dither retained images and generate scanline G-code for engraving.
* **Success Criteria:**
* **7.1 (current):** PNG, JPEG, BMP, GIF, TIFF, and WebP import (up to 20 megapixels), project retention, display, and binary contour tracing into editable vectors.
  * Trace preview supports brightness range, transparency, crop boundary, fade, point display, small-region filtering, smoothing, and simplification.
  * Preview zoom supports fit, zoom buttons, wheel zoom, and Shift-drag pan.
  * Raster images do not emit laser output until 7.3.
  * **7.2 (in progress):** centerline trace via Zhang–Suen thinning, plus Sketch mode using local adaptive thresholding for uneven lighting. Manual quality/performance checks remain open.
  * **M4 / 7.3:** a photo is engraved with recognizable tonal detail; image adjustment, dithering, scanline options, and golden checks are required first.

## 2. Tech Stack and Architecture
* **Crates:**
  * `pf-io` and `pf-app`: `image = "0.25"` with `png`, `jpeg`, `bmp`, `gif`, `tiff`, and `webp` enabled for raster import, display, and tracing.
  * `pf-core`: a `GrayImage` type of its own (`width`, `height`, `Vec<u8>`) and the processing functions. No dependency on `image`.
  * `pf-gcode`: `raster.rs` for scanline emission.
* **Tracing pipeline (7.1):**
  ```
  file ──pf-io──► retained raster ──pf-app: threshold/trace──► editable vector paths
  ```
* **Engraving pipeline (7.3):**
  ```
  raster ──pf-core: adjust → resample(line interval) → dither──► Bitmap/GrayImage
         ──pf-gcode: scanlines(overscan, bidirectional) ──► G-code
  ```
* **Resampling:** resample to 1 pixel per scan line (`line_interval_mm`, default 0.1 mm = 254 DPI) using area averaging.

## 3. Executable Commands
* **Test:** `cargo test -p pf-core raster && cargo test -p pf-gcode raster`
* **Update goldens:** `PF_UPDATE_GOLDEN=1 cargo test -p pf-gcode`
* **Workspace:** `cargo test --workspace`

## 4. Project Structure
* `crates/pf-core/src/raster/image.rs`: `GrayImage`, `Bitmap`.
* `src/raster/adjust.rs`: brightness, contrast, gamma, invert.
* `src/raster/resample.rs`: area-average resample.
* `src/raster/dither.rs`: `DitherMode` and the error-diffusion kernels as data tables.
* `src/shape.rs`: adds `ShapeKind::Image { image, settings }`.
* `crates/pf-io/src/raster.rs`: `import_image(bytes) -> Result<GrayImage, IoError>`.
* `crates/pf-gcode/src/raster.rs`: `emit_raster(&RasterJob) -> Result<String, GcodeError>`.
* `crates/pf-gcode/tests/golden/raster_*.gcode`: goldens.
* `crates/pf-app/src/panels/image_settings.rs`: GUI controls with a live dither preview.

## 5. Code Style and Conventions
* Error-diffusion kernels are data, not separate functions:
  ```rust
  pub struct Kernel { pub divisor: u16, pub taps: &'static [(i8, i8, u8)] } // (dx, dy, weight)

  pub const FLOYD_STEINBERG: Kernel = Kernel {
      divisor: 16,
      taps: &[(1, 0, 7), (-1, 1, 3), (0, 1, 5), (1, 1, 1)],
  };
  ```
* Use serpentine scanning for error diffusion to reduce directional artifacts.
* Raster G-code: each row turns on with `M4` and changes `S` within one `G1` move per run. Overscan uses `S0` beyond the image edge.

## 6. Boundaries and Guardrails
* **Always do:** Golden-test every dither mode and scan option. Validate the image placement against the work area before emitting.
* **Ask first:** Before adding the `image` dependency or extra features, before adding SIMD or parallel crates (`rayon`), and before changing the default line interval.
* **Never do:** Never exceed the layer's max power or the profile max in grayscale mode. Never put the overscan outside the work area. If it doesn't fit, reduce the overscan and warn. Never block the GUI thread while dithering large images.

## 7. Implementation Phases
* **7.1 Image input and contour trace (implemented locally; manual check open):** embedded raster shape, canvas preview, native project save/load, zoomable contour preview and controls, editable grouped vector output. Verify manually before marking complete.
* **7.2 Centerline and sketch tracing (in progress):** Zhang–Suen skeletonization creates editable open or closed paths; short-path filtering and simplification are available. Sketch mode uses crop-aware Sauvola-style local thresholding with window radius and sensitivity controls, then creates grouped editable contour paths. Manually verify junctions, loops, uneven lighting, and large images. Spur cleanup remains.
* **7.3 Image editing tools (implemented locally; manual check open):** non-destructive brightness/contrast/gamma adjustment with presets, refresh/replace/replace-to-fit from the source file, editable vector masks with remove/flatten/crop operations, and vector-to-bitmap conversion with DPI and render-mode controls. These features prepare and edit project images; they do not generate raster laser output.
* **7.4 Engraving preparation (implemented locally):** codec-independent grayscale image data, alpha compositing onto white during decode, brightness/contrast/gamma/invert, enhancement, pass-through, and bilinear physical resampling by scan interval or rotated scan grid. Shared engraving settings are stored on the Image layer in project version 4; v1–v3 projects migrate on load.
* **7.5 Dithering (core implemented locally):** threshold, Floyd–Steinberg, Jarvis–Judice–Ninke, Stucki, 4×4 Bayer, and grayscale output. Test tiny known outputs.
* **7.6 Scanline G-code (implemented locally):** angled and bidirectional scan rows, work-area-validated speed-based overscan, threshold edge ramps, fill grouping, rapid blank-run skipping, and variable `S` output for grayscale. Mixed vector/raster output, preview, and frame bounds are connected; manual and golden checks remain.
* **7.8 Manual verification remains:** check angled engraving alignment and bounds, pass-through at native pixel dimensions, enhancement appearance, threshold ramps, and all fill-grouping modes on a mixed raster/vector job.
* **7.7 M4 hardware run:** engrave a test photo and record settings and result. ⚠️ Uses the Phase 6 hardware path.
