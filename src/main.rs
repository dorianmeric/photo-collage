use std::error::Error;
use std::fs::File;
use std::path::{Path, PathBuf};

use eframe::egui;
use image::codecs::jpeg::{JpegEncoder, PixelDensity};
use image::imageops::{replace, FilterType};
use image::{DynamicImage, GenericImageView, ImageDecoder, ImageReader, Rgb, RgbImage};
use rand::seq::{IndexedRandom, SliceRandom};
use rand::{Rng, RngExt};
use rayon::prelude::*;

// A4 at 300 PPI (210 x 297 mm)
const A4_PORTRAIT: (u32, u32) = (2480, 3508);
const A4_LANDSCAPE: (u32, u32) = (3508, 2480);
const MM_TO_PX: f32 = 300.0 / 25.4;

const CROP_ANCHORS: [(f32, f32); 5] = [
    (0.5, 0.5), // Center
    (0.5, 0.2), // Top bias (portraits / heads)
    (0.5, 0.8), // Bottom bias
    (0.2, 0.5), // Left bias
    (0.8, 0.5), // Right bias
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Orientation {
    Portrait,
    Landscape,
}

#[derive(Clone, Copy)]
struct Slot {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

struct PhotoItem {
    path: PathBuf,
    texture: egui::TextureHandle,
    aspect: f32,
}

/// Recursively partition a rectangle into proportional, aspect-balanced slots.
fn split_bsp(
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    weights: &[f32],
    gutter: u32,
    rng: &mut impl Rng,
) -> Vec<Slot> {
    let n = weights.len();
    if n <= 1 {
        return vec![Slot {
            x,
            y,
            w: w.max(1),
            h: h.max(1),
        }];
    }

    let mut mid = n / 2;
    if n >= 4 {
        let jitter = [-1_isize, 0, 0, 1].choose(rng).copied().unwrap_or(0);
        mid = (mid as isize + jitter).clamp(1, (n - 1) as isize) as usize;
    }

    let (left_w, right_w) = weights.split_at(mid);
    let sum_left: f32 = left_w.iter().sum();
    let sum_total: f32 = weights.iter().sum();
    let ratio = (sum_left / sum_total.max(0.001)).clamp(0.32, 0.68);

    // Split perpendicular to the longer side to preserve healthy photo aspect ratios
    let aspect = w as f32 / h.max(1) as f32;
    let split_vertical = if aspect > 1.15 {
        true
    } else if aspect < 1.0 / 1.15 {
        false
    } else {
        rng.random_bool(0.5)
    };

    if split_vertical {
        let avail_w = w.saturating_sub(gutter);
        let w1 = ((avail_w as f32) * ratio).round() as u32;
        let w2 = avail_w.saturating_sub(w1);
        let mut res = split_bsp(x, y, w1, h, left_w, gutter, rng);
        res.extend(split_bsp(
            x + w1 + gutter.min(w.saturating_sub(w1)),
            y,
            w2,
            h,
            right_w,
            gutter,
            rng,
        ));
        res
    } else {
        let avail_h = h.saturating_sub(gutter);
        let h1 = ((avail_h as f32) * ratio).round() as u32;
        let h2 = avail_h.saturating_sub(h1);
        let mut res = split_bsp(x, y, w, h1, left_w, gutter, rng);
        res.extend(split_bsp(
            x,
            y + h1 + gutter.min(h.saturating_sub(h1)),
            w,
            h2,
            right_w,
            gutter,
            rng,
        ));
        res
    }
}

/// Compute normalized [0..1] crop UV bounds matching ImageOps.fit centering behavior.
fn compute_crop_uv(img_aspect: f32, slot_aspect: f32, anchor: (f32, f32)) -> (f32, f32, f32, f32) {
    if img_aspect > slot_aspect {
        let u_span = (slot_aspect / img_aspect).clamp(0.01, 1.0);
        let u_min = (1.0 - u_span) * anchor.0;
        (u_min, 0.0, u_min + u_span, 1.0)
    } else {
        let v_span = (img_aspect / slot_aspect).clamp(0.01, 1.0);
        let v_min = (1.0 - v_span) * anchor.1;
        (0.0, v_min, 1.0, v_min + v_span)
    }
}

fn load_oriented_image(path: &Path) -> Result<DynamicImage, Box<dyn Error>> {
    let mut decoder = ImageReader::open(path)?
        .with_guessed_format()?
        .into_decoder()?;
    let orientation = decoder.orientation()?;
    let mut img = DynamicImage::from_decoder(decoder)?;
    img.apply_orientation(orientation);
    Ok(img)
}

struct CollageApp {
    photos: Vec<PhotoItem>,
    slots: Vec<Slot>,
    slot_assignment: Vec<usize>,
    crop_indices: Vec<usize>,
    selected_slot: Option<usize>,
    orientation: Orientation,
    margin_mm: f32,
    gutter_mm: f32,
    status: String,
}

impl Default for CollageApp {
    fn default() -> Self {
        Self {
            photos: Vec::new(),
            slots: Vec::new(),
            slot_assignment: Vec::new(),
            crop_indices: Vec::new(),
            selected_slot: None,
            orientation: Orientation::Portrait,
            margin_mm: 10.0,
            gutter_mm: 4.0,
            status: "Click 'Select Photos' to choose 6–12 images. Left-click two photos to swap; right-click to shift crop.".into(),
        }
    }
}

impl CollageApp {
    fn canvas_size(&self) -> (u32, u32) {
        match self.orientation {
            Orientation::Portrait => A4_PORTRAIT,
            Orientation::Landscape => A4_LANDSCAPE,
        }
    }

    fn load_photos(&mut self, ctx: &egui::Context) {
        let Some(paths) = rfd::FileDialog::new()
            .set_title("Select Photos for Collage")
            .add_filter("Images", &["jpg", "jpeg", "png", "webp", "tif", "tiff"])
            .pick_files()
        else {
            return;
        };

        // Decode and build thumbnails in parallel across CPU cores
        let decoded: Vec<(PathBuf, f32, egui::ColorImage)> = paths
            .par_iter()
            .filter_map(|path| {
                let img = load_oriented_image(path).ok()?;
                let (w, h) = img.dimensions();
                let aspect = w as f32 / h.max(1) as f32;
                let thumb = img.thumbnail(1200, 1200).to_rgb8();
                let size = [thumb.width() as usize, thumb.height() as usize];
                let color_img = egui::ColorImage::from_rgb(size, thumb.as_raw());
                Some((path.clone(), aspect, color_img))
            })
            .collect();

        if decoded.is_empty() {
            self.status = "No readable images found in selection.".into();
            return;
        }

        self.photos = decoded
            .into_iter()
            .enumerate()
            .map(|(i, (path, aspect, color_img))| {
                let tex = ctx.load_texture(
                    format!("photo_{i}_{}", path.display()),
                    color_img,
                    egui::TextureOptions::LINEAR,
                );
                PhotoItem {
                    path,
                    texture: tex,
                    aspect,
                }
            })
            .collect();

        self.regenerate_grid();
    }

    fn regenerate_grid(&mut self) {
        let n = self.photos.len();
        if n == 0 {
            return;
        }

        let (cw, ch) = self.canvas_size();
        let margin = (self.margin_mm * MM_TO_PX).round() as u32;
        let gutter = (self.gutter_mm * MM_TO_PX).round() as u32;

        let mut rng = rand::rng();
        let hero_count = (n / 4).max(1);
        let mut weights: Vec<f32> = Vec::with_capacity(n);
        for i in 0..n {
            // Hero slots get noticeably more area so the grid reads as editorial
            weights.push(if i < hero_count {
                rng.random_range(1.65..=2.15)
            } else {
                rng.random_range(0.85..=1.15)
            });
        }
        weights.shuffle(&mut rng);

        let inner_w = cw.saturating_sub(2 * margin);
        let inner_h = ch.saturating_sub(2 * margin);
        self.slots = split_bsp(margin, margin, inner_w, inner_h, &weights, gutter, &mut rng);

        // Pair portrait photos with portrait slots and landscape photos with landscape slots
        let mut slot_order: Vec<usize> = (0..n).collect();
        slot_order.sort_by(|&a, &b| {
            let ar_a = self.slots[a].w as f32 / self.slots[a].h.max(1) as f32;
            let ar_b = self.slots[b].w as f32 / self.slots[b].h.max(1) as f32;
            ar_a.total_cmp(&ar_b)
        });

        let mut photo_order: Vec<usize> = (0..n).collect();
        photo_order.sort_by(|&a, &b| self.photos[a].aspect.total_cmp(&self.photos[b].aspect));

        self.slot_assignment = vec![0; n];
        for (s_idx, p_idx) in slot_order.into_iter().zip(photo_order) {
            self.slot_assignment[s_idx] = p_idx;
        }

        self.crop_indices = vec![0; n];
        self.selected_slot = None;
        self.status = format!(
            "{n} photos arranged. Left-click two photos to swap; right-click a photo to cycle crop anchor."
        );
    }

    fn shuffle_photos(&mut self) {
        if self.slot_assignment.is_empty() {
            return;
        }
        let mut rng = rand::rng();
        self.slot_assignment.shuffle(&mut rng);
        self.selected_slot = None;
        self.status = "Shuffled photo positions.".into();
    }

    fn export_collage(&mut self) {
        if self.slots.is_empty() {
            return;
        }

        let Some(out_path) = rfd::FileDialog::new()
            .set_title("Save High-Res A4 Collage")
            .set_file_name("A4_Collage_300DPI.jpg")
            .add_filter("JPEG (Print Quality)", &["jpg", "jpeg"])
            .add_filter("PNG (Lossless)", &["png"])
            .save_file()
        else {
            return;
        };

        let (cw, ch) = self.canvas_size();

        // Crop and Lanczos3-resize every slot in parallel from original source files
        let rendered_tiles: Vec<Option<(u32, u32, RgbImage)>> = self
            .slots
            .par_iter()
            .enumerate()
            .map(|(idx, slot)| {
                let photo = &self.photos[self.slot_assignment[idx]];
                let anchor = CROP_ANCHORS[self.crop_indices[idx]];
                let img = load_oriented_image(&photo.path).ok()?;
                let (iw, ih) = img.dimensions();

                let img_aspect = iw as f32 / ih.max(1) as f32;
                let slot_aspect = slot.w as f32 / slot.h.max(1) as f32;
                let (u0, v0, u1, v1) = compute_crop_uv(img_aspect, slot_aspect, anchor);

                let cx = (u0 * iw as f32).round() as u32;
                let cy = (v0 * ih as f32).round() as u32;
                let cw_crop = ((u1 - u0) * iw as f32)
                    .round()
                    .max(1.0)
                    .min((iw.saturating_sub(cx)) as f32) as u32;
                let ch_crop = ((v1 - v0) * ih as f32)
                    .round()
                    .max(1.0)
                    .min((ih.saturating_sub(cy)) as f32) as u32;

                let cropped = img.crop_imm(cx, cy, cw_crop, ch_crop);
                let resized = cropped.resize_exact(slot.w, slot.h, FilterType::Lanczos3);
                Some((slot.x, slot.y, resized.to_rgb8()))
            })
            .collect();

        let mut full_canvas = RgbImage::from_pixel(cw, ch, Rgb([255, 255, 255]));
        for tile in rendered_tiles.into_iter().flatten() {
            replace(&mut full_canvas, &tile.2, tile.0 as i64, tile.1 as i64);
        }

        let save_result: Result<(), Box<dyn Error>> = (|| {
            let is_png = out_path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("png"))
                .unwrap_or(false);

            if is_png {
                full_canvas.save(&out_path)?;
            } else {
                let file = File::create(&out_path)?;
                let mut encoder = JpegEncoder::new_with_quality(file, 95);
                encoder.set_pixel_density(PixelDensity::dpi(300));
                encoder.encode_image(&full_canvas)?;
            }
            Ok(())
        })();

        match save_result {
            Ok(()) => {
                self.status = format!("Exported 300 PPI A4 collage to {}", out_path.display());
            }
            Err(err) => {
                self.status = format!("Export failed: {err}");
            }
        }
    }
}

impl eframe::App for CollageApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        egui::Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if ui.button("1. Select Photos").clicked() {
                    self.load_photos(&ctx);
                }
                if ui.button("New Asymmetric Grid").clicked() {
                    self.regenerate_grid();
                }
                if ui.button("Shuffle Photos").clicked() {
                    self.shuffle_photos();
                }

                ui.separator();
                ui.label("A4:");
                let prev_orient = self.orientation;
                egui::ComboBox::from_id_salt("orientation_box")
                    .selected_text(match self.orientation {
                        Orientation::Portrait => "Portrait",
                        Orientation::Landscape => "Landscape",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.orientation, Orientation::Portrait, "Portrait");
                        ui.selectable_value(
                            &mut self.orientation,
                            Orientation::Landscape,
                            "Landscape",
                        );
                    });
                if self.orientation != prev_orient {
                    self.regenerate_grid();
                }

                ui.label("Margin:");
                if ui
                    .add(
                        egui::DragValue::new(&mut self.margin_mm)
                            .range(0.0..=30.0)
                            .speed(0.5)
                            .suffix(" mm"),
                    )
                    .changed()
                {
                    self.regenerate_grid();
                }

                ui.label("Gap:");
                if ui
                    .add(
                        egui::DragValue::new(&mut self.gutter_mm)
                            .range(0.0..=20.0)
                            .speed(0.5)
                            .suffix(" mm"),
                    )
                    .changed()
                {
                    self.regenerate_grid();
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Export A4 (300 PPI)").clicked() {
                        self.export_collage();
                    }
                });
            });
            ui.add_space(4.0);
        });

        egui::Panel::bottom("status_bar").show(ui, |ui| {
            ui.add_space(2.0);
            ui.label(&self.status);
            ui.add_space(2.0);
        });

        egui::CentralPanel::no_frame()
            .frame(egui::Frame::NONE.fill(egui::Color32::from_rgb(43, 43, 43)))
            .show(ui, |ui| {
                let avail = ui.available_size();
                let (rect, response) = ui.allocate_exact_size(avail, egui::Sense::click());

                if self.slots.is_empty() || self.photos.is_empty() {
                    return;
                }

                let (cw, ch) = self.canvas_size();
                let pad = 20.0;
                let scale = ((rect.width() - pad * 2.0) / cw as f32)
                    .min((rect.height() - pad * 2.0) / ch as f32)
                    .max(0.01);

                let pw = cw as f32 * scale;
                let ph = ch as f32 * scale;
                let ox = rect.center().x - pw * 0.5;
                let oy = rect.center().y - ph * 0.5;

                let painter = ui.painter_at(rect);
                let page_rect =
                    egui::Rect::from_min_size(egui::pos2(ox, oy), egui::vec2(pw, ph));
                painter.rect_filled(page_rect, 0.0, egui::Color32::WHITE);

                let mut screen_boxes = Vec::with_capacity(self.slots.len());

                for (idx, slot) in self.slots.iter().enumerate() {
                    let s_rect = egui::Rect::from_min_size(
                        egui::pos2(ox + slot.x as f32 * scale, oy + slot.y as f32 * scale),
                        egui::vec2(slot.w as f32 * scale, slot.h as f32 * scale),
                    );
                    screen_boxes.push(s_rect);

                    let photo = &self.photos[self.slot_assignment[idx]];
                    let slot_aspect = slot.w as f32 / slot.h.max(1) as f32;
                    let anchor = CROP_ANCHORS[self.crop_indices[idx]];
                    let (u0, v0, u1, v1) = compute_crop_uv(photo.aspect, slot_aspect, anchor);
                    let uv =
                        egui::Rect::from_min_max(egui::pos2(u0, v0), egui::pos2(u1, v1));

                    painter.image(photo.texture.id(), s_rect, uv, egui::Color32::WHITE);
                }

                if let Some(sel) = self.selected_slot {
                    if let Some(&sel_rect) = screen_boxes.get(sel) {
                        painter.rect_stroke(
                            sel_rect,
                            0.0,
                            egui::Stroke::new(4.0, egui::Color32::from_rgb(0, 168, 255)),
                            egui::StrokeKind::Inside,
                        );
                    }
                }

                // Left-click: select / swap two slots
                if response.clicked() {
                    if let Some(pos) = response.interact_pointer_pos() {
                        let clicked = screen_boxes.iter().position(|r| r.contains(pos));
                        match (self.selected_slot, clicked) {
                            (_, None) => {
                                self.selected_slot = None;
                            }
                            (None, Some(idx)) => {
                                self.selected_slot = Some(idx);
                                self.status = "Now click a second photo to swap them.".into();
                            }
                            (Some(a), Some(b)) if a == b => {
                                self.selected_slot = None;
                                self.status = "Selection cleared.".into();
                            }
                            (Some(a), Some(b)) => {
                                self.slot_assignment.swap(a, b);
                                self.selected_slot = None;
                                self.status = "Swapped photos.".into();
                            }
                        }
                    }
                }

                // Right-click: cycle focal crop anchor
                if response.secondary_clicked() {
                    if let Some(pos) = response.interact_pointer_pos() {
                        if let Some(idx) = screen_boxes.iter().position(|r| r.contains(pos)) {
                            self.crop_indices[idx] =
                                (self.crop_indices[idx] + 1) % CROP_ANCHORS.len();
                        }
                    }
                }
            });
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1080.0, 840.0]),
        ..Default::default()
    };
    eframe::run_native(
        "A4 Editorial Collage Builder",
        options,
        Box::new(|_cc| Ok(Box::new(CollageApp::default()))),
    )
}

