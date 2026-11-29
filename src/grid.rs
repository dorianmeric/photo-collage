//! Page geometry: turns a page size plus a list of photo shapes into slot rectangles.
//!
//! The whole layout problem lives here so that both front-ends (the GUI in [`crate::app`] and
//! the headless exporter in [`crate::main`]) produce exactly the same grid for the same seed.
//!
//! Two ideas do the heavy lifting:
//!
//! 1. [`split_bsp`] recursively cuts the printable area in half, alternating cut direction and
//!    jittering the cut point. The result is the deliberately lopsided "editorial" grid instead
//!    of an even table of cells.
//! 2. [`pair_by_aspect`] then sorts both the slots and the photos by aspect ratio and zips them,
//!    so portrait photos land in tall slots and landscape photos land in wide ones.

use rand::rngs::StdRng;
use rand::seq::{IndexedRandom, SliceRandom};
use rand::{RngExt, SeedableRng};

/// Portrait vs. landscape sheet. Only A4 is supported, but everything downstream just asks
/// [`Orientation::canvas_px`] for pixels, so adding another size is a local change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Orientation {
    Portrait,
    Landscape,
}

impl Orientation {
    /// A4 in millimetres (width, height) for the portrait case.
    pub const A4_PORTRAIT_MM: (f32, f32) = (210.0, 297.0);
    /// A4 in millimetres (width, height) for the landscape case.
    pub const A4_LANDSCAPE_MM: (f32, f32) = (297.0, 210.0);

    /// Human-readable name, used in the GUI combo box, the status bar and the CLI help.
    pub fn label(self) -> &'static str {
        match self {
            Self::Portrait => "Portrait",
            Self::Landscape => "Landscape",
        }
    }

    /// The sheet size in millimetres as `(width, height)`.
    ///
    /// # How to use
    /// `Orientation::Landscape.page_mm()` returns `(297.0, 210.0)`.
    pub fn page_mm(self) -> (f32, f32) {
        match self {
            Self::Portrait => Self::A4_PORTRAIT_MM,
            Self::Landscape => Self::A4_LANDSCAPE_MM,
        }
    }

    /// The export canvas size in whole pixels at the given print resolution.
    ///
    /// # How to use
    /// `Orientation::Portrait.canvas_px(300)` yields `(2480, 3508)` — a true 300 PPI A4 page.
    ///
    /// # Output
    /// `(width_px, height_px)`; never zero (a 1 DPI request still yields a 1-pixel-tall page).
    pub fn canvas_px(self, dpi: u32) -> (u32, u32) {
        let (w_mm, h_mm) = self.page_mm();
        (mm_to_px(w_mm, dpi), mm_to_px(h_mm, dpi))
    }
}

/// Lowest print resolution the app accepts: roughly screen quality, tiny files.
pub const MIN_DPI: u32 = 72;

/// Highest print resolution the app accepts. An A4 page is about 420 MB of RGB pixels at this
/// size, which is why the GUI warns above 600 ppi.
pub const MAX_DPI: u32 = 1200;

/// Convert millimetres to whole pixels at `dpi`.
///
/// # How to use
/// `mm_to_px(10.0, 300)` returns `118` (10 mm at 300 PPI, rounded to the nearest pixel).
///
/// # Output
/// The rounded pixel count as `u32`, clamped to at least `1` so downstream code never divides
/// by zero or creates zero-sized image buffers.
pub fn mm_to_px(mm: f32, dpi: u32) -> u32 {
    let px = (mm.max(0.0) / 25.4) * dpi as f32;
    (px.round() as i64).clamp(1, u32::MAX as i64) as u32
}

/// One photo cell on the page, in canvas pixel coordinates (`x`/`y` = top-left corner).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Slot {
    /// Width divided by height, i.e. the crop shape this slot wants.
    ///
    /// # Output
    /// Always positive; a zero-height slot (which the splitter never produces) reports `1.0`.
    pub fn aspect(&self) -> f32 {
        self.w as f32 / self.h.max(1) as f32
    }

    /// Pixel area of the slot, handy for logging which cell got the "hero" treatment.
    pub fn area(&self) -> u64 {
        self.w as u64 * self.h as u64
    }
}

/// A complete, renderable arrangement: the cells, which photo sits in each cell, and the crop
/// anchor chosen for each cell.
///
/// `assignment[slot] -> photo index` and `crop[slot] -> index into [`crate::render::CROP_ANCHORS`]`.
/// All three vectors have the same length (`slots.len()`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub slots: Vec<Slot>,
    pub assignment: Vec<usize>,
    pub crop: Vec<usize>,
}

impl Layout {
    /// Number of cells (== number of photos placed).
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    /// True when nothing has been arranged yet.
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// Which photo index is currently shown in `slot`.
    ///
    /// # How to use
    /// Returns `0` for an out-of-range slot so painting code can't panic on stale indices.
    pub fn photo_for_slot(&self, slot: usize) -> usize {
        self.assignment.get(slot).copied().unwrap_or(0)
    }

    /// Exchange the photos of two cells (the crop anchors stay with the cells).
    ///
    /// # How to use
    /// Called both by the click-to-swap interaction and when a drag-and-drop is released over
    /// another cell. Out-of-range or identical indices are ignored.
    pub fn swap(&mut self, a: usize, b: usize) {
        if a == b || a >= self.assignment.len() || b >= self.assignment.len() {
            return;
        }
        self.assignment.swap(a, b);
    }

    /// Advance a cell to the next focal crop anchor, wrapping around.
    ///
    /// # How to use
    /// `layout.cycle_crop(slot, CROP_ANCHORS.len())` is what the right-click handler calls.
    pub fn cycle_crop(&mut self, slot: usize, anchor_count: usize) {
        if let Some(current) = self.crop.get_mut(slot) {
            *current = (*current + 1) % anchor_count.max(1);
        }
    }

    /// Randomize which photo sits in which cell, keeping the grid itself intact.
    ///
    /// # How to use
    /// The GUI's "Shuffle" button; `rng` is any `StdRng` from [`make_rng`].
    pub fn shuffle(&mut self, rng: &mut StdRng) {
        self.assignment.shuffle(rng);
    }
}

/// Build a random number generator, optionally from a fixed seed.
///
/// # What it does
/// When `seed` is `Some(s)` the layout is fully reproducible; when it is `None` a fresh random
/// seed is drawn from the OS-backed thread RNG so every run looks different.
///
/// # How to use
/// ```ignore
/// let (mut rng, seed) = make_rng(config.seed);
/// log::info!("layout seed {seed}"); // tell the user so they can reproduce the grid
/// let layout = build_layout(&aspects, canvas, margin_px, gutter_px, &mut rng);
/// ```
///
/// # Output
/// `(rng, seed)` — the generator and the seed actually used, which is what gets logged and
/// shown in the GUI so a nice layout can be reproduced with `--seed`.
pub fn make_rng(seed: Option<u64>) -> (StdRng, u64) {
    let seed = seed.unwrap_or_else(|| rand::rng().random::<u64>());
    (StdRng::seed_from_u64(seed), seed)
}

/// Turn a list of photo aspect ratios into a complete [`Layout`] for the given canvas.
///
/// # What it does
/// 1. Draws a weight per photo (a quarter of them are "heroes" and get roughly twice the area).
/// 2. Cuts the printable area into exactly `aspects.len()` slots with [`split_bsp`].
/// 3. Matches slots to photos by aspect ratio with [`pair_by_aspect`].
/// 4. Starts every cell at the centred crop anchor (`0`).
///
/// # How to use
/// ```ignore
/// let layout = build_layout(&[0.75, 1.5, 0.66], (2480, 3508), 118, 47, &mut rng);
/// assert_eq!(layout.len(), 3);
/// ```
///
/// # Output
/// A [`Layout`] whose `slots`, `assignment` and `crop` all have `aspects.len()` entries. An empty
/// input yields an empty layout.
pub fn build_layout(
    aspects: &[f32],
    canvas: (u32, u32),
    margin_px: u32,
    gutter_px: u32,
    rng: &mut StdRng,
) -> Layout {
    let count = aspects.len();
    if count == 0 {
        return Layout::default();
    }

    // Printable area = page minus margins on both sides. `saturating_sub` keeps a silly margin
    // from underflowing, and `.max(1)` guarantees a non-degenerate rectangle to split.
    let inner_w = canvas.0.saturating_sub(margin_px.saturating_mul(2)).max(1);
    let inner_h = canvas.1.saturating_sub(margin_px.saturating_mul(2)).max(1);

    let weights = photo_weights(count, rng);
    let mut slots = split_bsp(
        margin_px, margin_px, inner_w, inner_h, &weights, gutter_px, rng,
    );

    // The splitter returns one slot per weight, but clamp defensively: painting code indexes
    // `assignment` with slot indices, so the vectors must agree in length.
    slots.truncate(count);
    while slots.len() < count {
        slots.push(Slot {
            x: margin_px,
            y: margin_px,
            w: inner_w,
            h: inner_h,
        });
    }

    let assignment = pair_by_aspect(&slots, aspects);
    Layout {
        slots,
        assignment,
        crop: vec![0; count],
    }
}

/// Draw one layout weight per photo.
///
/// # What it does
/// A quarter of the photos (at least one) are "heroes" with weights in `1.65..=2.15`; the rest
/// get `0.85..=1.15`. Weights are shuffled so heroes are not always the first photos, then fed
/// to [`split_bsp`] which gives heavier leaves proportionally more area.
///
/// # How to use
/// Internal helper for [`build_layout`]. Split out so the weighting rule is easy to tune.
///
/// # Output
/// A `Vec<f32>` with exactly `count` positive entries.
fn photo_weights(count: usize, rng: &mut StdRng) -> Vec<f32> {
    let hero_count = (count / 4).max(1);
    let mut weights = Vec::with_capacity(count);
    for index in 0..count {
        weights.push(if index < hero_count {
            rng.random_range(1.65..=2.15)
        } else {
            rng.random_range(0.85..=1.15)
        });
    }
    weights.shuffle(rng);
    weights
}

/// Sort slot indices and photo indices by aspect ratio, then zip them together.
///
/// # What it does
/// Turns `[slot]` + `[photo_aspect]` into `assignment[slot] = photo`, pairing the tallest slots
/// with the most portrait photos and the widest slots with the most landscape ones.
///
/// # How to use
/// Internal helper for [`build_layout`]; also the reason a portrait shot stops getting
/// letterboxed into a wide hero cell.
///
/// # Output
/// A vector of length `slots.len()` where every photo index appears exactly once (when the input
/// lengths match; on a mismatch the tail is left pointing at photo `0`).
fn pair_by_aspect(slots: &[Slot], photo_aspects: &[f32]) -> Vec<usize> {
    let mut slot_order: Vec<usize> = (0..slots.len()).collect();
    slot_order.sort_by(|&a, &b| slots[a].aspect().total_cmp(&slots[b].aspect()));

    let mut photo_order: Vec<usize> = (0..photo_aspects.len()).collect();
    photo_order.sort_by(|&a, &b| photo_aspects[a].total_cmp(&photo_aspects[b]));

    let mut assignment = vec![0; slots.len()];
    for (slot_index, photo_index) in slot_order.into_iter().zip(photo_order) {
        assignment[slot_index] = photo_index;
    }
    assignment
}

/// Recursively cut a rectangle into `weights.len()` proportional, aspect-balanced cells.
///
/// # What it does
/// Binary space partitioning with three deliberate "anti-grid" touches:
/// * the cut point is placed by cumulative weight, then clamped to `0.32..=0.68` so no cell
///   becomes a sliver;
/// * the cut runs perpendicular to the longer side, so cells stay roughly photo-shaped;
/// * with four or more weights the recursion index is nudged by `-1/0/+1`, which breaks the
///   symmetry you get from a plain `mid = n / 2` split.
///
/// # How to use
/// ```
/// # use photo_collage_script::grid::{make_rng, split_bsp};
/// let (mut rng, _) = make_rng(Some(42));
/// let slots = split_bsp(0, 0, 1000, 1000, &[1.0, 1.0, 1.0], 10, &mut rng);
/// assert_eq!(slots.len(), 3);
/// ```
///
/// # Output
/// Exactly one [`Slot`] per weight, laid out inside the input rectangle (the gutter is subtracted
/// from the usable length before splitting, so gaps never push cells outside the page).
pub fn split_bsp(
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    weights: &[f32],
    gutter: u32,
    rng: &mut StdRng,
) -> Vec<Slot> {
    let count = weights.len();
    if count <= 1 {
        // Leaf: a single cell. `.max(1)` keeps degenerate input from producing 0-pixel photos.
        return vec![Slot {
            x,
            y,
            w: w.max(1),
            h: h.max(1),
        }];
    }

    // Where to cut the weight list: half, jittered by one when there are enough weights that the
    // jitter stays meaningful. Clamped so both halves are non-empty.
    let mut mid = count / 2;
    if count >= 4 {
        let jitter = [-1_isize, 0, 0, 1].choose(rng).copied().unwrap_or(0);
        mid = (mid as isize + jitter).clamp(1, (count - 1) as isize) as usize;
    }

    let (left_weights, right_weights) = weights.split_at(mid);
    let sum_left: f32 = left_weights.iter().sum();
    let sum_total: f32 = weights.iter().sum();
    // Clamp so a heavy hero can't squeeze its neighbour to nothing.
    let ratio = (sum_left / sum_total.max(0.001)).clamp(0.32, 0.68);

    // Prefer splitting the long side: wide rectangles are cut vertically, tall ones horizontally,
    // and squares get a coin flip.
    let aspect = w as f32 / h.max(1) as f32;
    let split_vertical = if aspect > 1.15 {
        true
    } else if aspect < 1.0 / 1.15 {
        false
    } else {
        rng.random_bool(0.5)
    };

    if split_vertical {
        let available = w.saturating_sub(gutter);
        let w1 = ((available as f32) * ratio).round() as u32;
        let w2 = available.saturating_sub(w1);
        let mut slots = split_bsp(x, y, w1, h, left_weights, gutter, rng);
        // `gutter.min(..)` keeps the second origin inside the page, and the extra `min` keeps a
        // 1-px leaf from spilling past the parent when the gutter ate the whole width.
        let second_x =
            (x + w1 + gutter.min(w.saturating_sub(w1))).min(x + w.saturating_sub(w2.max(1)));
        slots.extend(split_bsp(second_x, y, w2, h, right_weights, gutter, rng));
        slots
    } else {
        let available = h.saturating_sub(gutter);
        let h1 = ((available as f32) * ratio).round() as u32;
        let h2 = available.saturating_sub(h1);
        let mut slots = split_bsp(x, y, w, h1, left_weights, gutter, rng);
        let second_y =
            (y + h1 + gutter.min(h.saturating_sub(h1))).min(y + h.saturating_sub(h2.max(1)));
        slots.extend(split_bsp(x, second_y, w, h2, right_weights, gutter, rng));
        slots
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every slot must stay inside the page and never collapse to zero pixels.
    #[test]
    fn slots_stay_inside_the_page_and_are_non_degenerate() {
        let canvas = Orientation::Portrait.canvas_px(300);
        for count in 1..=16 {
            let aspects = vec![1.0; count];
            let (mut rng, _) = make_rng(Some(count as u64));
            let layout = build_layout(&aspects, canvas, 118, 47, &mut rng);
            assert_eq!(layout.len(), count);
            assert_eq!(layout.assignment.len(), count);
            for slot in &layout.slots {
                assert!(slot.w >= 1 && slot.h >= 1);
                assert!(slot.x + slot.w <= canvas.0);
                assert!(slot.y + slot.h <= canvas.1);
            }
        }
    }

    /// The same seed must produce the same grid, and every photo must be used exactly once.
    #[test]
    fn layout_is_deterministic_and_assigns_each_photo_once() {
        let aspects = [0.75_f32, 1.5, 0.66, 1.0, 1.33, 0.5];
        let canvas = Orientation::Landscape.canvas_px(300);
        let (mut rng_a, _) = make_rng(Some(7));
        let (mut rng_b, _) = make_rng(Some(7));
        let a = build_layout(&aspects, canvas, 118, 47, &mut rng_a);
        let b = build_layout(&aspects, canvas, 118, 47, &mut rng_b);
        assert_eq!(a, b);

        let mut seen = a.assignment.clone();
        seen.sort_unstable();
        assert_eq!(seen, (0..aspects.len()).collect::<Vec<_>>());
    }

    /// The page size must scale linearly with the chosen resolution.
    #[test]
    fn canvas_size_scales_with_dpi() {
        let at_300 = Orientation::Portrait.canvas_px(300);
        let at_600 = Orientation::Portrait.canvas_px(600);
        let at_150 = Orientation::Portrait.canvas_px(150);
        assert_eq!(at_300, (2480, 3508));
        assert_eq!(at_600, (4961, 7016));
        assert_eq!(at_150, (1240, 1754));
        // Landscape simply swaps the axes.
        assert_eq!(Orientation::Landscape.canvas_px(300), (at_300.1, at_300.0));
    }

    /// Swapping is a no-op for identical or out-of-range indices and never panics.
    #[test]
    fn swap_ignores_bad_indices() {
        let mut layout = Layout {
            slots: vec![
                Slot {
                    x: 0,
                    y: 0,
                    w: 10,
                    h: 10
                };
                3
            ],
            assignment: vec![0, 1, 2],
            crop: vec![0, 0, 0],
        };
        layout.swap(0, 0);
        layout.swap(9, 1);
        assert_eq!(layout.assignment, vec![0, 1, 2]);
        layout.swap(0, 2);
        assert_eq!(layout.assignment, vec![2, 1, 0]);
    }

    /// Right-click cycling wraps from the last anchor back to the first.
    #[test]
    fn cycle_crop_wraps_around() {
        let mut layout = Layout {
            slots: vec![Slot {
                x: 0,
                y: 0,
                w: 10,
                h: 10,
            }],
            assignment: vec![0],
            crop: vec![0],
        };
        for expected in [1, 2, 3, 4, 0] {
            layout.cycle_crop(0, 5);
            assert_eq!(layout.crop[0], expected);
        }
    }
}
