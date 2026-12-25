# Project Spec: Phase 8: Vector Fill and Cut Quality

## 1. Overview and Goal
* **Purpose:** Engrave filled vector shapes (hatching) and improve cut quality with kerf
  offsets, better ordering, and tabs.
* **Success Criteria:**
  * Fill layers hatch closed shapes with a configurable interval, angle, and cross-hatch. Holes stay unfilled (even-odd and non-zero rules).
  * Kerf offset moves cut paths inward/outward by a given distance without self-intersections on test fixtures.
  * Travel distance on the ordering benchmark fixture drops by ≥ 30% compared with Phase 2 nearest-neighbor.
  * Tabs leave uncut bridges of a configured width and count.
  * Every feature has golden tests.

**Current implementation:** even-odd/non-zero scanline fill, cross-hatch, all-at-once/grouped/individual fill grouping, layer controls, solid canvas fill-rule rendering, shared preview/G-code toolpaths, signed closed-path kerf compensation, bounded deterministic 2-opt travel improvement, and opt-in cut tabs are implemented locally. Automated and manual verification remains open.

## 2. Tech Stack and Architecture
* **Crates:** `pf-core` (fill settings and scanline hatching), `pf-gcode` (fill emission, kerf compensation, ordering, tabs).
* **Geometry:** reuses the workspace `geo` dependency for closed-path buffering and canvas boolean fill. Scanline hatching is hand-rolled: intersect hatch rows with polygon edges and sort crossings.
* **Ordering:** 2-opt improvement on top of nearest neighbor, bounded by an iteration budget so it stays deterministic.

## 3. Executable Commands
* **Test:** `cargo test -p pf-core fill offset && cargo test -p pf-gcode fill order tabs`
* **Update goldens:** `PF_UPDATE_GOLDEN=1 cargo test -p pf-gcode`
* **Ordering benchmark (manual):** `cargo test -p pf-gcode --release order_benchmark -- --ignored --nocapture`

## 4. Project Structure
* `crates/pf-core/src/fill.rs`: `hatch(polygons, FillSettings) -> Vec<LineSegment>`, `FillRule`.
* `crates/pf-core/src/offset.rs`: `offset_path(path, distance) -> Result<Vec<Path>, GeometryError>`.
* `crates/pf-gcode/src/fill.rs`: fill toolpaths (bidirectional rows, overscan shared with raster).
* `crates/pf-gcode/src/order.rs`: extended with 2-opt and layer priority.
* `crates/pf-gcode/src/tabs.rs`: splits closed cut paths at tab positions.
* `crates/pf-core/src/layer.rs`: adds `FillSettings`, `kerf_mm`, and `TabSettings` to `Layer`.
* `crates/pf-app/src/panels/layers.rs`: fill, kerf, and tab controls.

## 5. Code Style and Conventions
* Sort hatch crossings by x with `f64::total_cmp`, never with `partial_cmp().unwrap()`.
* Example:
  ```rust
  pub struct FillSettings {
      pub interval_mm: f64,   // > 0, validated
      pub angle_deg: f64,
      pub cross_hatch: bool,
      pub rule: FillRule,     // EvenOdd | NonZero
  }

  pub fn hatch(polys: &[Vec<Point>], s: &FillSettings) -> Result<Vec<LineSegment>, GeometryError> {
      // rotate by -angle, scan horizontally, rotate the segments back by +angle
  }
  ```

## 6. Boundaries and Guardrails
* **Always do:** Add fixtures for nasty geometry (self-intersections, tiny holes, collinear edges). Keep the ordering deterministic.
* **Ask first:** Before adding `i_overlay` or any other geometry crate, and before changing the default ordering for existing goldens.
* **Never do:** Never let a kerf offset move a path outside the work area without validation. Never make tabs the default (opt-in only). Never use randomized ordering heuristics.

## 7. Implementation Phases
* **8.1 Hatching (implemented locally):** scanline polygon fill with even-odd/non-zero fill rules, grouping modes, angle, and cross-hatch. Manual verification remains.
* **8.2 Fill G-code (implemented locally):** Fill layer hatches use the shared job planner and are included in preview and G-code. Golden verification remains.
* **8.3 Offsets (partially implemented locally):** signed kerf offset on Line layers affects closed paths only; nested paths invert direction. Robustness verification remains.
* **8.4 Ordering (implemented locally):** bounded 2-opt within same-layer, same-depth paths; benchmark fixture and goldens remain.
* **8.5 Tabs (implemented locally):** evenly spaced uncut bridges on closed Line paths, with laser-off G-code spans; golden verification remains.
* **8.6 GUI (implemented locally):** layer controls for fill, kerf, and tabs; preview draws the uncut tab spans in amber.
