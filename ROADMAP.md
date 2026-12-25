# PhotonForge Roadmap

This roadmap orders the work so each phase produces something testable before the
next one starts. The first runnable vertical slice (SVG in, G-code file out)
lands before any code talks to hardware.

Legend: ⚠️ = needs explicit approval per `CLAUDE.md` (new dependency, hardware
motion/laser path, safety limits, or project file format). ✅ = done.
🟡 = code done, a manual check is still open. ⬜ = not started.

## Status

Last updated: 2026-11-27.

| Phase | Status | Notes |
|-------|--------|-------|
| 0. Workspace bootstrap | ✅ Done | CI runs fmt, clippy and tests on Windows, Linux and macOS |
| 1. Core geometry | ✅ Done | |
| 2. Vector G-code generation | ✅ Done | Golden tests pass. The G-code simulator run is not recorded |
| 3. SVG import | ✅ Done | **M1 reached:** `m1_sample_svg_to_gcode` |
| 4. GUI MVP | ✅ Done | **M2 reached** in code: `m2_import_arrange_edit_undo_redo_and_generate`. The manual GUI walkthrough is not recorded |
| 5. GRBL connection, read-only | 🟡 Code done | The hardware smoke test (5.6) is open: [`docs/hardware/grbl-readonly-smoke.md`](docs/hardware/grbl-readonly-smoke.md) |
| 6. Machine control and streaming | ⬜ Not started | ⚠️ Hardware gate |
| 7. Raster images and tracing | 🟡 In progress | Raster adjustment controls, per-image scan settings, processed-pixel reuse during moves, and mixed vector/raster G-code generation are implemented locally. Manual image and laser-output checks remain. |
| 8. Vector fill and cut quality | ⬜ Not started | |
| 9. Project files | 🟡 Implemented locally | Versioned project save/load code is present; confirm round-trip behavior on the current build |
| 10. Editing tools and polish | 🟡 In progress | Drawing, node editing, text, modifiers, measurement, and context-menu features are in the local tree; several recent additions still need manual confirmation |
| 11. Release | ⬜ Not started | |

**Right-side control layout:** the resizable right dock is being kept as the home for task panels. Detailed layer controls open from the layer list; when Phase 6 movement controls are completed, split Move/Jog and Laser/Job controls into dedicated right-dock tabs or sections, following LightBurn's workflow.

---

## Phase 0: Workspace bootstrap ✅

**Status:** done.

**Goal:** an empty but green workspace.

- Create the Cargo workspace (edition 2024) with the five crates: `pf-core`, `pf-io`,
  `pf-gcode`, `pf-device`, `pf-app`.
- Wire the crate dependency direction:
  `pf-app → {pf-io, pf-gcode, pf-device} → pf-core`. `pf-core` depends on nothing internal.
- Add `rustfmt.toml`, workspace-level clippy lints, and a CI workflow (fmt, clippy `-D warnings`, test)
  for Windows, Linux and macOS.
- ✅ GPL-3.0 `LICENSE` file added. Set `license = "GPL-3.0-or-later"` in the workspace `Cargo.toml`.
- ✅ Baseline dependencies approved: `thiserror` (libs), `anyhow` (app), `eframe`/`egui` (app).
  Golden tests need no dependency (Decision D1).

**Done when:** `cargo check/test/clippy/fmt` all pass, and `cargo run -p pf-app` opens an empty window.

---

## Phase 1: Core geometry (`pf-core`) ✅

**Status:** done.

**Goal:** the in-memory model everything else builds on. Pure, no I/O.

- Primitives: `Point`, `Vec2`, `Rect`/bounding box, 2D affine `Transform`. All units in mm.
- Paths: segments (line, cubic Bézier, quadratic Bézier, arc), open and closed subpaths.
- Flattening: Bézier/arc → polyline with a configurable tolerance.
- Shapes: rectangle, ellipse, polygon, generic path. Each shape has its own transform.
- Layers: id, display color, mode (`Line`, `Fill`, `Image`), speed, power min/max, passes, enabled/output flags.
- `Document`: ordered layers and the shapes assigned to them.
- `MachineProfile`: work area, origin corner, max S value (`$30`), max speed, with
  **conservative defaults** and validation helpers (`is_inside_work_area`, power clamping).
  ✅ Defaults signed off (300 × 200 mm, bottom-left origin, S1000, 6000 mm/min, 100 % max power,
  0 % frame power). They are never relaxed afterwards.

**Done when:** unit tests cover transforms, bounding boxes, flattening tolerance, and the profile validation.

---

## Phase 2: Vector G-code generation (`pf-gcode`) ✅

**Status:** done. Golden tests pass. Running the sample output through a G-code simulator
has not been recorded yet.

**Goal:** `Document` + `MachineProfile` → G-code string for line (cut/score) layers.

- Pure function: `generate(&Document, &MachineProfile, &JobOptions) -> Result<String, GcodeError>`.
- GRBL laser-mode output: `G21`, `G90`, `M4` dynamic power (`M3` optional), `S` scaled to `$30`,
  `G0` travel with laser off, `G1` cuts with `F`, multiple passes, `M5` at the end.
- Header/footer templates and a job origin option (absolute / current position / user origin).
- Basic path ordering: nearest-neighbor between subpaths, inner shapes before outer for cuts.
- **Refuse to generate** when any toolpath leaves the work area or power exceeds the profile limits.
- Golden/snapshot tests for every output variant (single line, multi-pass, multi-layer, out-of-bounds error).
- Cite the GRBL laser-mode docs for any power/mode behavior.

**Done when:** golden tests pass and the output for a sample file runs cleanly in a G-code simulator
(e.g. NC Viewer or CAMotics). No hardware involved.

---

## Phase 3: SVG import (`pf-io`) ✅

**Status:** done. M1 reached.

**Goal:** real files feed the pipeline.

- SVG → `Document` via `usvg` (already in the stack). Resolve viewBox, units, DPI
  (Inkscape 96, Illustrator 72), and nested transforms into mm.
- Map stroke colors to layers, as LightBurn does.
- Handle unsupported content explicitly (text without paths, embedded images): skip with warnings, never silently.
- Fixture-based tests: `tests/fixtures/*.svg` → expected shape count, bounding boxes, layer assignment.
- G-code export to a file (`pf-io`), so the slice is complete end to end.

**Milestone M1:** an integration test that imports an SVG, generates G-code, and matches a golden file.

---

## Phase 4: GUI MVP (`pf-app`) ✅

**Status:** done ([spec](docs/specs/04-gui-mvp.md)). M2 is covered by the integration test
`m2_import_arrange_edit_undo_redo_and_generate` and its golden file. A canvas frame with 10k
segments takes about 1 ms of CPU in release (about 4.6 ms with everything selected and moving).
The GPU side and a recorded manual GUI walkthrough are still open.

Also delivered beyond the original list: pure `pf-core` modules `viewport`, `history`, `hit` and
`handles`; SVG import that merges layers by color; a background thread for import and export;
and an import-warnings dialog.

**Goal:** a usable offline designer. Still no hardware.

- Canvas: pan, zoom, grid, work-area outline, shapes drawn in layer colors.
- Import SVG (file dialog), select / move / scale / rotate shapes.
- Layers panel: mode, speed, power, passes, output toggle.
- Machine profile settings screen (with the defaults from Phase 1).
- Toolpath preview: travel vs. cut lines, estimated job time (the estimate itself lives in `pf-gcode`).
- "Save G-code…" export.
- Undo/redo as a plain command stack in `pf-core`. The app only calls into it.
- ✅ `rfd` approved for native file dialogs.

**Milestone M2:** design → preview → export G-code entirely from the GUI.

---

## Phase 5: GRBL connection, read-only (`pf-device`) 🟡

**Status:** code done for 5.1–5.5 ([spec](docs/specs/05-grbl-readonly.md)). **Open:** 5.6, the
hardware smoke test on a real board, using
[`docs/hardware/grbl-readonly-smoke.md`](docs/hardware/grbl-readonly-smoke.md). Record the
board and firmware in the PR.

- Only `?`, `$$`, `$I` and `$G` can be sent, enforced by the `ReadOnlyRequest` type and tested.
- Code and setting tables come from the GRBL v1.1h docs and CSVs, and the state rules from
  `system.c`.
- DTR is off by default and documented in [`docs/hardware/dtr.md`](docs/hardware/dtr.md).
  Linux always pulses DTR on open, so most Arduino-based boards reset there.
- Identification works without a reset: a welcome message, or `$I` after 2 s.

**Goal:** talk to the controller **without** moving it or firing the laser.

- ✅ `serialport` 4.10 approved (`default-features = false`, so no `libudev` on Linux).
- Port listing, connect/disconnect, baud selection, welcome-banner detection (`Grbl 1.1x`).
- A `Transport` trait boundary (real serial plus an in-memory mock), the one justified abstraction, used for tests.
- Parsers (pure, heavily unit-tested): status reports `<Idle|MPos:…|FS:…>`, `ok`, `error:N`,
  `ALARM:N`, `$$` settings, `[MSG:…]`. Map codes to messages per the GRBL docs.
- Status polling with `?` and reading `$$` / `$I`.
- GUI: connection panel, live status/position, console log.

**Done when:** the app connects to a real GRBL board and shows live status, and the code contains no motion or laser commands.

---

## Phase 6: Machine control and job streaming (`pf-device`) ⚠️ hardware gate

**Goal:** run jobs on real hardware safely. **Each item is proposed and approved before it is implemented.**

- Streaming using GRBL's character-counting protocol (128-byte RX buffer), with the
  simple send-response mode as a fallback. Tested against the mock transport first.
- Realtime commands: feed hold `!`, resume `~`, soft reset `0x18`, plus `$X` unlock and `$H` homing.
- Jogging (`$J=`), with jog-cancel on key release.
- Frame (bounding-box trace) with the laser **off** by default. Any low-power frame option
  follows the profile's frame-power limit.
- Pre-flight checks before every job: connected, idle, no alarm, job inside work area, laser mode `$32=1`.
- Stop or disconnect always ends with `M5` / reset. A lost connection pauses the UI state, and the job never auto-resumes.

**Milestone M3:** cut a simple SVG on a real machine end to end.

---

## Phase 7: Raster images and tracing

The work is intentionally split: raster files are tracing inputs first. Raster engraving
uses the same retained image data later, but is a separate phase and does not block tracing.

### 7.1 Image input and contour tracing 🟡

**Goal:** import a raster image, preview its vector trace, and add editable vectors.
**Status:** first implementation is in the local working tree; manual app check is still open.

Use **File → Import Image…**, select the image, then **Tools → Trace Image…** with the image selected.

- ✅ Import PNG, JPEG, BMP, GIF, TIFF, and WebP images (maximum 20 megapixels); retain the original pixels in the project.
- ✅ Display/select images on the canvas and preserve them through project save/load.
- ✅ Trace preview with image fade, point display, a draggable/clearable rectangular trace boundary, zoom controls, wheel zoom, and Shift-drag pan.
- ✅ Brightness cutoff/threshold and transparent-background tracing.
- ✅ Ignore small traced regions by contour area, adjust curve smoothness, and simplify contour nodes.
- ✅ Apply contours as grouped editable vector paths; optionally remove the source image.
- ✅ Exclude raster images from generated laser output until 7.3.
- ⬜ Manually verify import, trace preview/settings, editing the traced vectors, and save/reopen behavior.

### 7.2 Centerline and sketch tracing 🟡

- ✅ Centerline tracing for line art using Zhang–Suen skeletonization; emits editable open and closed paths with short-path filtering and simplification.
- ⬜ Manually verify centerline results on thin line drawings, junctions, loops, and noise.
- ⬜ Spur cleanup controls for centerline output.
- ✅ Sketch mode for uneven lighting using Sauvola-style local adaptive thresholding; local radius and sensitivity controls, crop-aware sliding window sums, and grouped editable contour output.
- ⬜ Manually verify sketch results across uneven lighting, transparent images, and large crops; refine quality and processing performance from those results.
- Sketch spur cleanup and additional sketch-specific controls.

### 7.3 Raster engraving 🟡

**Goal:** engrave photos and bitmaps using retained raster data.

- ✅ Core processing: grayscale pixels, brightness/contrast/gamma, invert, physical resampling to scan interval, threshold, Floyd–Steinberg, Jarvis–Judice–Ninke, Stucki, Bayer 4×4, and grayscale modes.
- ✅ Project integration: version 9 saves image-processing, vector-fill, kerf, and tab settings on layers; versions 1–8 migrate on load, including conversion of legacy overscan distance to speed-based percentage.
- ✅ Layer settings controls: Threshold, Ordered, Atkinson, Dither, Stucki, Jarvis, Newsprint, Halftone, Sketch, and Grayscale; mode descriptions and a live style sample; interval and linked DPI, scan angle, halftone cells/angle, brightness, contrast, gamma, enhance radius/amount, negative image, pass-through, bidirectional scan, speed-based overscan, threshold ramp length, fill grouping, dot-width correction, and blank-run skipping.
- ✅ Scanline G-code: angled scan-grid resampling and rotated path emission, bidirectional scans, work-area-checked overscan, threshold edge ramping, grouped/interleaved raster output, rapid blank-run skips, and per-pixel variable `S` for grayscale.
- ✅ Mixed vector/raster G-code is emitted in document layer order; preview and frame bounds include raster images.
- ✅ Processed raster pixels are reused when an unmasked image is moved; changes to its pixels, size, flips, or processing settings invalidate the cache.
- ⬜ Manual checks with detailed images and a mixed vector/raster job remain.
- ⬜ Manual checks with angled engraving, pass-through resolution, threshold ramps, and multiple images in each fill-grouping mode.
- Golden checks on tiny synthetic images (e.g. 8×8 gradients).

**Milestone M4:** engrave a photo.

---

## Phase 8: Vector fill and cut quality

- 🟡 **M1 implemented locally:** Fill layers generate even-odd or non-zero-winding scanline hatching for closed vector shapes. Layer settings include fill rule, all-shapes/grouped/individual fill grouping, line interval, angle, and cross-hatch; canvas preview and job output use matching fill regions.
- ⬜ Manual verification of fill preview, G-code export, setting persistence, and behavior with intersecting contours is still needed.
- Fill improvements: further quality and performance refinements.
- 🟡 **Kerf offset implemented locally:** signed kerf offset on Line layers; closed paths only, nested objects invert direction, preview and G-code share the adjusted geometry. Manual checks remain.
- Remaining cut-quality work: robustness at sharp/small geometry and user-facing offset preview refinement.
- 🟡 Bounded deterministic 2-opt improves travel within same-layer, same-nesting-depth paths; layer order and inner-before-outer priority remain. Benchmark and manual checks remain.
- 🟡 Opt-in cut tabs split closed Line paths into powered cuts and laser-off bridges; layer settings, project persistence, G-code, and amber preview rendering are implemented locally. Manual checks and cut-tab behavior around complex contours remain.
- Golden tests for every fill variant.

---

## Phase 9: Project files 🟡

**Status:** versioned JSON save/load is implemented locally in `crates/pf-app/src/project.rs`. Versions 1–8 migrate to version 9, including vector-fill grouping and cut-tab settings.

**Goal:** save and reopen work.

- Write a format proposal before any code: schema, a `version` field, and the migration strategy (see Decision D2).
- Serialize the document, layers, images (embedded or referenced), and machine profile.
- Round-trip tests plus fixtures for each format version, so future migrations stay tested.
- ⚠️ `serde` plus a format crate.

---

## Phase 10: Editing tools and polish

**Status:** in progress. These additions are local work and are not all committed yet.

- ✅ Primary drawing tools, connected lines and snapping, node editing, grouping, and align/array/boolean/offset/rounding modifiers are implemented.
- ✅ Text creation/editing controls, text-on-path/curving options, measurement, and the initial object context menu are implemented locally.
- ✅ Right-click menu currently supports cut/copy/paste/duplicate/delete, select all, group/ungroup, and relevant object actions. Clipboard is session-only; nested group structure is not retained.
- 🟡 Node drag-box selection has been added; manual confirmation is still open.
- ⬜ Material presets and multiple machine profiles remain planned.

- Drawing tools: rectangle, ellipse, line, polygon, node editing.
- Text to paths. ⚠️ Needs a font crate (e.g. `ttf-parser`), to be proposed.
- Align/distribute, arrays (grid/circular), boolean ops (union/difference). ⚠️ Possibly a geometry crate.
- [x] **10.8 Context menus (initial):** right-click an object to target it, preserve an existing multi-selection when applicable, and access cut/copy/paste/duplicate/delete, select all, group/ungroup, plus relevant Edit Nodes, Edit Text, Trace Image, and Round Corners actions. Clipboard is in-memory for this session; nested group structure is not preserved by copy/paste yet.
- Material library (named speed/power presets).
- Multiple machine profiles.

---

## Phase 11: Release

- Packaging for Windows (MSI/zip), Linux (AppImage), and macOS (dmg).
- User docs: first-run setup, GRBL configuration (`$30`, `$32`, `$130/131`), and a safety section.
- Versioning, changelog, and a contributor guide.

---

## Later / out of scope for v1

Camera alignment, rotary attachments, other controllers (Ruida, Marlin, Smoothieware),
DXF/PDF import, and print-and-cut.

---

## Decisions

| ID | Decision | Chosen | Rationale |
|----|----------|--------|-----------|
| D1 | G-code golden tests | Hand-rolled: `.gcode` files in `tests/golden/`, compared with `assert_eq!`. An env var (`PF_UPDATE_GOLDEN=1`) rewrites them | No dependency, and the expected output stays plain and reviewable in diffs. Moving to `insta` later is easy if review gets painful |
| D2 | Project file format | JSON via `serde_json`, with a top-level `version` field | Universal, diff-friendly, and other tools can read it. Still goes through the Phase 9 migration proposal |
| D3 | Default power mode | `M4` dynamic, with a per-layer option to use `M3` constant | `M4` avoids burn marks at corners and speed changes, and `M3` is still there for layers that need constant power |
| D4 | Phase order | As written: offline GUI (4) before hardware (5–6) | Most of the app can be built and tested with no machine attached, and hardware work starts on a stable core |
