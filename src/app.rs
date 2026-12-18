use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, FontId, Frame, Id, LayerId, Layout, Margin, Order,
    Rect, RichText, Rounding, ScrollArea, Sense, Stroke, Ui,
};
use eframe::{App, CreationContext, Storage};

use crate::images::{self, ImageItem, ThumbRequest, ThumbResponse, ThumbState};
use crate::model::{plan_page, FitMode, PageOrientation, PagePreset, Quality, Settings};
use crate::pdf::{self, ExportEvent, ExportInput};
use crate::theme;

const CARD_W: f32 = 180.0;
const CARD_H: f32 = 170.0;
const CARD_GAP: f32 = 14.0;

pub struct PixPress {
    items: Vec<ImageItem>,
    selected: HashSet<u64>,
    next_id: u64,
    last_clicked: Option<usize>,
    settings: Settings,
    dark: bool,
    thumb_tx: Sender<ThumbRequest>,
    thumb_rx: Receiver<ThumbResponse>,
    export: Option<ExportState>,
    toasts: Vec<Toast>,
    undo: Option<UndoState>,
    preview: Option<u64>,
    drag: Option<DragState>,
    card_rects: Vec<(u64, Rect)>,
    last_input_dir: Option<PathBuf>,
    last_export: Option<PathBuf>,
    now: f64,
    first_frame: bool,
    about_open: bool,
}

struct ExportState {
    rx: Receiver<ExportEvent>,
    cancel: Arc<AtomicBool>,
    done: usize,
    total: usize,
    label: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ToastKind {
    Info,
    Success,
    Error,
}

#[derive(Clone, PartialEq, Eq)]
enum ToastAction {
    Undo,
    Open(PathBuf),
    Reveal(PathBuf),
}

struct Toast {
    text: String,
    kind: ToastKind,
    action: Option<ToastAction>,
    created: f64,
    ttl: f64,
}

struct UndoState {
    items: Vec<(usize, ImageItem)>,
}

struct DragState {
    from: usize,
    hover: usize,
}

#[derive(Clone, Copy)]
enum PreviewAction {
    Prev,
    Next,
    RotateLeft,
    RotateRight,
    Remove,
}

impl PixPress {
    pub fn new(cc: &CreationContext<'_>) -> Self {
        theme::install_fonts(&cc.egui_ctx);

        let mut settings = cc
            .storage
            .and_then(|storage| eframe::get_value::<Settings>(storage, "settings"))
            .unwrap_or_default();
        settings.sanitize();
        let dark = cc
            .storage
            .and_then(|storage| eframe::get_value::<bool>(storage, "dark"))
            .unwrap_or(true);
        theme::apply(&cc.egui_ctx, dark);

        let (thumb_tx, thumb_rx) = images::spawn_thumbnail_workers(cc.egui_ctx.clone(), 4);

        let mut app = Self {
            items: Vec::new(),
            selected: HashSet::new(),
            next_id: 1,
            last_clicked: None,
            settings,
            dark,
            thumb_tx,
            thumb_rx,
            export: None,
            toasts: Vec::new(),
            undo: None,
            preview: None,
            drag: None,
            card_rects: Vec::new(),
            last_input_dir: None,
            last_export: None,
            now: 0.0,
            first_frame: true,
            about_open: std::env::var("PIXPRESS_ABOUT").is_ok_and(|value| value == "1"),
        };

        // Dev convenience: preload a folder for screenshots/demos.
        if let Ok(dir) = std::env::var("PIXPRESS_DEMO_DIR") {
            if !dir.is_empty() {
                app.add_paths(vec![PathBuf::from(dir)], &cc.egui_ctx);
            }
        }

        app
    }

    fn total_bytes(&self) -> u64 {
        self.items.iter().map(|item| item.bytes).sum()
    }

    fn poll_thumbnails(&mut self, ctx: &egui::Context) {
        while let Ok(response) = self.thumb_rx.try_recv() {
            let Some(index) = self
                .items
                .iter()
                .position(|item| item.id == response.id)
            else {
                continue;
            };
            if self.items[index].thumb_gen != response.gen {
                continue;
            }
            match response.result {
                Ok(data) => {
                    let full_size = data.full_size;
                    let thumb_size = data.thumb_size;
                    let texture = ctx.load_texture(
                        format!("thumb-{}-{}", response.id, response.gen),
                        data.image,
                        egui::TextureOptions::LINEAR,
                    );
                    let item = &mut self.items[index];
                    item.width = full_size[0];
                    item.height = full_size[1];
                    item.thumb = ThumbState::Ready {
                        texture,
                        size: thumb_size,
                    };
                }
                Err(error) => {
                    self.items[index].thumb = ThumbState::Failed(error);
                }
            }
        }
    }

    fn poll_export(&mut self) {
        let Some(job) = &mut self.export else {
            return;
        };
        let mut finished = None;
        let mut disconnected = false;
        loop {
            match job.rx.try_recv() {
                Ok(ExportEvent::Progress {
                    done,
                    total,
                    label,
                }) => {
                    job.done = done;
                    job.total = total;
                    job.label = label;
                }
                Ok(other) => {
                    finished = Some(other);
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
        if let Some(event) = finished {
            self.export = None;
            self.handle_export_event(event);
        } else if disconnected {
            self.export = None;
            self.push_toast(
                "Export stopped unexpectedly.".to_owned(),
                ToastKind::Error,
                None,
            );
        }
    }

    fn handle_export_event(&mut self, event: ExportEvent) {
        match event {
            ExportEvent::Done {
                path,
                bytes,
                pages,
                skipped,
            } => {
                self.last_export = Some(path.clone());
                self.push_toast(
                    format!(
                        "PDF saved — {} page{}, {}",
                        pages,
                        if pages == 1 { "" } else { "s" },
                        human_bytes(bytes)
                    ),
                    ToastKind::Success,
                    Some(ToastAction::Open(path)),
                );
                if !skipped.is_empty() {
                    self.push_toast(
                        format!(
                            "{} image{} skipped:\n{}",
                            skipped.len(),
                            if skipped.len() == 1 { "" } else { "s" },
                            skipped.join("\n")
                        ),
                        ToastKind::Error,
                        None,
                    );
                }
            }
            ExportEvent::Failed(message) => {
                self.push_toast(message, ToastKind::Error, None);
            }
            ExportEvent::Cancelled => {
                self.toast("Export cancelled.", ToastKind::Info);
            }
            ExportEvent::Progress { .. } => {}
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .filter_map(|file| file.path.clone())
                .collect()
        });
        if !dropped.is_empty() {
            self.add_paths(dropped, ctx);
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        use egui::{Key, Modifiers};
        let has_items = !self.items.is_empty();
        let (open, export, select_all, delete, escape) = ctx.input_mut(|input| {
            (
                input.consume_key(Modifiers::CTRL, Key::O),
                input.consume_key(Modifiers::CTRL, Key::E),
                input.consume_key(Modifiers::CTRL, Key::A),
                input.consume_key(Modifiers::NONE, Key::Delete),
                input.consume_key(Modifiers::NONE, Key::Escape),
            )
        });

        if open {
            self.pick_files(ctx);
        }
        if export && has_items && self.export.is_none() {
            self.begin_export(ctx);
        }
        if select_all && has_items {
            if self.selected.len() == self.items.len() {
                self.selected.clear();
            } else {
                self.selected = self.items.iter().map(|item| item.id).collect();
            }
        }
        if delete && !self.selected.is_empty() {
            self.remove_selected();
        }
        if escape {
            self.preview = None;
            self.about_open = false;
        }
    }

    fn add_paths(&mut self, paths: Vec<PathBuf>, ctx: &egui::Context) {
        let mut files = Vec::new();
        for path in paths {
            if path.is_dir() {
                collect_image_files(&path, &mut files, 0);
                self.last_input_dir = Some(path);
            } else if images::is_supported_image(&path) {
                self.last_input_dir = path.parent().map(Path::to_path_buf);
                files.push(path);
            }
        }

        let mut known: HashSet<String> = self
            .items
            .iter()
            .map(|item| normalized_path_key(&item.path))
            .collect();
        let mut duplicates = 0usize;
        let mut added = Vec::new();
        for file in files {
            if !file.exists() {
                continue;
            }
            let key = normalized_path_key(&file);
            if !known.insert(key) {
                duplicates += 1;
                continue;
            }
            let mut item = ImageItem::new(self.next_id, file);
            self.next_id += 1;
            self.request_thumb(&mut item);
            added.push(item);
        }

        let count = added.len();
        self.items.extend(added);
        if count > 0 {
            self.toast(
                format!(
                    "Added {} image{}",
                    count,
                    if count == 1 { "" } else { "s" }
                ),
                ToastKind::Info,
            );
        } else if duplicates > 0 {
            self.toast("Those images are already in the list.", ToastKind::Info);
        } else {
            self.toast("No supported images were found.", ToastKind::Error);
        }
        ctx.request_repaint();
    }

    fn request_thumb(&self, item: &mut ImageItem) {
        item.thumb_gen += 1;
        item.thumb = ThumbState::Loading;
        let _ = self.thumb_tx.send(ThumbRequest {
            id: item.id,
            gen: item.thumb_gen,
            path: item.path.clone(),
            rotation: item.rotation,
            max: 640,
        });
    }

    fn pick_files(&mut self, ctx: &egui::Context) {
        let mut dialog = rfd::FileDialog::new()
            .add_filter(
                "Images",
                &[
                    "png", "jpg", "jpeg", "jfif", "webp", "bmp", "gif", "tif", "tiff", "ico",
                ],
            )
            .set_title("Add images");
        if let Some(dir) = &self.last_input_dir {
            dialog = dialog.set_directory(dir);
        }
        if let Some(files) = dialog.pick_files() {
            self.add_paths(files, ctx);
        }
    }

    fn pick_folder(&mut self, ctx: &egui::Context) {
        let mut dialog = rfd::FileDialog::new().set_title("Add a folder of images");
        if let Some(dir) = &self.last_input_dir {
            dialog = dialog.set_directory(dir);
        }
        if let Some(folder) = dialog.pick_folder() {
            self.add_paths(vec![folder], ctx);
        }
    }

    fn rotate_item(&mut self, index: usize, delta: i32) {
        let Some(item) = self.items.get_mut(index) else {
            return;
        };
        item.rotation = ((item.rotation as i32 + delta).rem_euclid(360)) as u16;
        item.thumb_gen += 1;
        item.thumb = ThumbState::Loading;
        let _ = self.thumb_tx.send(ThumbRequest {
            id: item.id,
            gen: item.thumb_gen,
            path: item.path.clone(),
            rotation: item.rotation,
            max: 640,
        });
    }

    fn rotate_selected(&mut self, delta: i32) {
        let selected = self.selected.clone();
        for index in 0..self.items.len() {
            if selected.contains(&self.items[index].id) {
                self.rotate_item(index, delta);
            }
        }
    }

    fn remove_selected(&mut self) {
        let ids = self.selected.clone();
        self.remove_ids(&ids);
    }

    fn remove_id(&mut self, id: u64) {
        let mut ids = HashSet::new();
        ids.insert(id);
        self.remove_ids(&ids);
    }

    fn remove_ids(&mut self, ids: &HashSet<u64>) {
        let indices: Vec<(usize, u64)> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| ids.contains(&item.id))
            .map(|(index, item)| (index, item.id))
            .collect();
        if indices.is_empty() {
            return;
        }

        let mut backup = Vec::new();
        for (index, id) in indices.iter().rev() {
            let item = self.items.remove(*index);
            self.selected.remove(id);
            backup.push((*index, item));
        }
        backup.reverse();
        self.undo = Some(UndoState { items: backup });
        self.last_clicked = None;
        if self.preview.map_or(false, |id| ids.contains(&id)) {
            self.preview = None;
        }

        let count = indices.len();
        self.push_toast(
            format!(
                "Removed {} image{}",
                count,
                if count == 1 { "" } else { "s" }
            ),
            ToastKind::Info,
            Some(ToastAction::Undo),
        );
    }

    fn undo_remove(&mut self) {
        let Some(undo) = self.undo.take() else {
            return;
        };
        let mut restored = 0usize;
        for (index, item) in undo.items {
            let index = index.min(self.items.len());
            self.items.insert(index, item);
            restored += 1;
        }
        self.toast(
            format!(
                "Restored {} image{}",
                restored,
                if restored == 1 { "" } else { "s" }
            ),
            ToastKind::Info,
        );
    }

    fn select_on_click(&mut self, index: usize, modifiers: &egui::Modifiers) {
        let Some(item) = self.items.get(index) else {
            return;
        };
        let id = item.id;
        if modifiers.command || modifiers.ctrl {
            if !self.selected.insert(id) {
                self.selected.remove(&id);
            }
            self.last_clicked = Some(index);
        } else if modifiers.shift {
            if let Some(anchor) = self.last_clicked {
                let (start, end) = if anchor <= index {
                    (anchor, index)
                } else {
                    (index, anchor)
                };
                self.selected.clear();
                for i in start..=end {
                    if let Some(item) = self.items.get(i) {
                        self.selected.insert(item.id);
                    }
                }
            } else {
                self.selected.clear();
                self.selected.insert(id);
                self.last_clicked = Some(index);
            }
        } else {
            self.selected.clear();
            self.selected.insert(id);
            self.last_clicked = Some(index);
        }
    }

    fn sort_by_name(&mut self, descending: bool) {
        self.items.sort_by(|a, b| {
            let left = a.name.to_lowercase();
            let right = b.name.to_lowercase();
            if descending {
                right.cmp(&left)
            } else {
                left.cmp(&right)
            }
        });
        self.last_clicked = None;
    }

    fn default_pdf_name(&self) -> String {
        let stem = if self.items.len() == 1 {
            self.items[0]
                .path
                .file_stem()
                .map(|stem| stem.to_string_lossy().to_string())
                .unwrap_or_else(|| "images".to_owned())
        } else {
            "images".to_owned()
        };
        format!("{stem}.pdf")
    }

    fn begin_export(&mut self, ctx: &egui::Context) {
        if self.items.is_empty() || self.export.is_some() {
            return;
        }
        let mut dialog = rfd::FileDialog::new()
            .add_filter("PDF document", &["pdf"])
            .set_title("Save PDF");
        if let Some(dir) = self.settings.output_dir.clone() {
            dialog = dialog.set_directory(dir);
        }
        dialog = dialog.set_file_name(self.default_pdf_name());
        let Some(mut path) = dialog.save_file() else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension("pdf");
        }
        self.settings.output_dir = path
            .parent()
            .map(|parent| parent.to_string_lossy().to_string());

        let inputs: Vec<ExportInput> = self
            .items
            .iter()
            .map(|item| ExportInput {
                path: item.path.clone(),
                rotation: item.rotation,
            })
            .collect();
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        pdf::spawn_export(
            inputs,
            self.settings.clone(),
            path.clone(),
            tx,
            cancel.clone(),
        );
        self.export = Some(ExportState {
            rx,
            cancel,
            done: 0,
            total: self.items.len(),
            label: "Preparing…".to_owned(),
        });
        ctx.request_repaint();
    }

    fn toast(&mut self, text: impl Into<String>, kind: ToastKind) {
        self.push_toast(text, kind, None);
    }

    fn push_toast(
        &mut self,
        text: impl Into<String>,
        kind: ToastKind,
        action: Option<ToastAction>,
    ) {
        let ttl = if action.is_some() { 12.0 } else { 6.5 };
        self.toasts.push(Toast {
            text: text.into(),
            kind,
            action,
            created: self.now,
            ttl,
        });
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
    }

    fn update(&mut self, ctx: &egui::Context) {
        self.now = ctx.input(|input| input.time);
        if std::mem::take(&mut self.first_frame) {
            fit_window_to_monitor(ctx);
        }
        self.poll_thumbnails(ctx);
        self.poll_export();
        self.handle_dropped_files(ctx);
        self.handle_shortcuts(ctx);

        self.top_bar(ctx);
        self.settings_panel(ctx);
        self.status_bar(ctx);
        self.central(ctx);
        self.preview_window(ctx);
        self.about_window(ctx);
        self.toasts_ui(ctx);
        self.drop_overlay(ctx);

        self.toasts.retain(|toast| self.now - toast.created < toast.ttl);
        if self.export.is_some() {
            ctx.request_repaint_after(Duration::from_millis(80));
        }
    }

    fn top_bar(&mut self, ctx: &egui::Context) {
        let dark = self.dark;
        let bg = theme::panel_bg(dark);
        egui::TopBottomPanel::top("top_bar")
            .exact_height(64.0)
            .frame(
                Frame::none()
                    .fill(bg)
                    .inner_margin(Margin::symmetric(20.0, 12.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    let (logo_rect, _) =
                        ui.allocate_exact_size(vec2(36.0, 36.0), Sense::hover());
                    let painter = ui.painter();
                    painter.rect_filled(logo_rect, Rounding::same(10.0), theme::ACCENT);
                    painter.text(
                        logo_rect.center(),
                        Align2::CENTER_CENTER,
                        "P",
                        FontId::proportional(20.0),
                        Color32::WHITE,
                    );
                    ui.add_space(10.0);
                    ui.vertical(|ui| {
                        ui.add_space(2.0);
                        ui.label(RichText::new("PixPress").size(18.0).strong());
                        ui.label(
                            RichText::new("IMAGES  →  PDF")
                                .size(9.5)
                                .color(theme::muted(dark)),
                        );
                    });

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let can_export = !self.items.is_empty() && self.export.is_none();
                        let export = egui::Button::new(
                            RichText::new("Export PDF")
                                .strong()
                                .color(Color32::WHITE),
                        )
                        .fill(if can_export {
                            theme::ACCENT
                        } else {
                            theme::ACCENT.gamma_multiply(0.45)
                        })
                        .min_size(vec2(128.0, 38.0));
                        if ui
                            .add_enabled(can_export, export)
                            .on_hover_text("Ctrl + E")
                            .clicked()
                        {
                            self.begin_export(ctx);
                        }

                        let add = egui::Button::new(RichText::new("+  Add images").size(13.5))
                            .min_size(vec2(120.0, 38.0));
                        if ui.add(add).on_hover_text("Ctrl + O").clicked() {
                            self.pick_files(ctx);
                        }

                        let theme_label = if dark { "Light" } else { "Dark" };
                        if ui
                            .add(egui::Button::new(RichText::new(theme_label).size(12.5)))
                            .on_hover_text("Toggle appearance")
                            .clicked()
                        {
                            self.dark = !self.dark;
                            theme::apply(ctx, self.dark);
                        }
                        if ui
                            .add(egui::Button::new(RichText::new("About").size(12.5)))
                            .on_hover_text("About PixPress")
                            .clicked()
                        {
                            self.about_open = true;
                        }
                    });
                });
            });
    }

    fn settings_panel(&mut self, ctx: &egui::Context) {
        let dark = self.dark;
        let bg = theme::panel_bg(dark);
        let muted = theme::muted(dark);

        egui::SidePanel::right("settings_panel")
            .exact_width(306.0)
            .resizable(false)
            .frame(
                Frame::none()
                    .fill(bg)
                    .inner_margin(Margin::symmetric(18.0, 16.0)),
            )
            .show(ctx, |ui| {
                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                    .show(ui, |ui| {
                        ui.label(RichText::new("Page setup").size(15.0).strong());

                        field_label(ui, "Page size", dark);
                        egui::ComboBox::from_id_salt("page_size")
                            .width(ui.available_width())
                            .selected_text(self.settings.page.label())
                            .show_ui(ui, |ui| {
                                for preset in PagePreset::all() {
                                    ui.selectable_value(
                                        &mut self.settings.page,
                                        preset,
                                        preset.label(),
                                    );
                                }
                            });
                        let page_description = if self.settings.page == PagePreset::Auto {
                            PagePreset::Auto.description()
                        } else {
                            ""
                        };
                        hint_line(ui, page_description, dark, 20.0);

                        field_label(ui, "Orientation", dark);
                        chip_row(
                            ui,
                            &mut self.settings.orientation,
                            &PageOrientation::all()
                                .map(|option| (option, option.label())),
                            dark,
                        );

                        field_label(ui, "Image fit", dark);
                        chip_row(
                            ui,
                            &mut self.settings.fit,
                            &FitMode::all().map(|option| (option, option.label())),
                            dark,
                        );
                        hint_line(ui, self.settings.fit.hint(), dark, 20.0);

                        field_label(ui, "Margin", dark);
                        ui.add(
                            egui::Slider::new(&mut self.settings.margin_mm, 0.0..=30.0)
                                .step_by(0.5)
                                .suffix(" mm"),
                        );

                        ui.add_space(14.0);
                        ui.separator();
                        ui.add_space(12.0);
                        ui.label(RichText::new("Output").size(15.0).strong());

                        field_label(ui, "Quality", dark);
                        egui::ComboBox::from_id_salt("quality")
                            .width(ui.available_width())
                            .selected_text(self.settings.quality.label())
                            .show_ui(ui, |ui| {
                                for quality in Quality::all() {
                                    ui.selectable_value(
                                        &mut self.settings.quality,
                                        quality,
                                        quality.label(),
                                    );
                                }
                            });
                        hint_line(ui, self.settings.quality.hint(), dark, 32.0);

                        ui.add_space(8.0);
                        ui.checkbox(
                            &mut self.settings.optimize,
                            RichText::new("Limit resolution to 300 DPI").size(12.5),
                        )
                        .on_hover_text(
                            "Downscales huge photos to keep PDFs small. Sharp at print size.",
                        );

                        ui.add_space(16.0);
                        summary_card(ui, dark, self);

                        ui.add_space(16.0);
                        if let Some(job) = &mut self.export {
                            let fraction =
                                job.done as f32 / job.total.max(1) as f32;
                            ui.add(
                                egui::ProgressBar::new(fraction)
                                    .show_percentage()
                                    .animate(true),
                            );
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(format!(
                                    "Page {} of {} — {}",
                                    job.done, job.total, job.label
                                ))
                                .size(11.0)
                                .color(muted),
                            );
                            ui.add_space(6.0);
                            let cancel = job.cancel.clone();
                            if ui
                                .add(
                                    egui::Button::new("Cancel export")
                                        .min_size(vec2(ui.available_width(), 32.0)),
                                )
                                .clicked()
                            {
                                cancel.store(true, Ordering::Relaxed);
                            }
                        } else {
                            let export = egui::Button::new(
                                RichText::new("Export PDF")
                                    .strong()
                                    .color(Color32::WHITE),
                            )
                            .fill(theme::ACCENT)
                            .min_size(vec2(ui.available_width(), 42.0));
                            if ui
                                .add_enabled(!self.items.is_empty(), export)
                                .clicked()
                            {
                                self.begin_export(ctx);
                            }
                            if self.items.is_empty() {
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new("Add a few images first.")
                                        .size(11.0)
                                        .color(muted),
                                );
                            }
                        }

                        if let Some(dir) = &self.settings.output_dir {
                            ui.add_space(10.0);
                            let name = Path::new(dir)
                                .file_name()
                                .map(|name| name.to_string_lossy().to_string())
                                .unwrap_or_else(|| dir.clone());
                            ui.label(
                                RichText::new(format!("Saves to  {name}"))
                                    .size(10.5)
                                    .color(muted),
                            );
                        }
                    });
            });
    }

    fn status_bar(&mut self, ctx: &egui::Context) {
        let dark = self.dark;
        let bg = theme::panel_bg(dark);
        let muted = theme::muted(dark);
        let count = self.items.len();
        let total = self.total_bytes();
        let last_export = self.last_export.clone();

        egui::TopBottomPanel::bottom("status_bar")
            .exact_height(32.0)
            .frame(
                Frame::none()
                    .fill(bg)
                    .inner_margin(Margin::symmetric(20.0, 6.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    if count == 0 {
                        ui.label(
                            RichText::new("Ready — drop images anywhere to begin")
                                .size(11.0)
                                .color(muted),
                        );
                    } else {
                        ui.label(
                            RichText::new(format!(
                                "{} image{}  ·  {}",
                                count,
                                if count == 1 { "" } else { "s" },
                                human_bytes(total)
                            ))
                            .size(11.0)
                            .color(muted),
                        );
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new("Drag cards to reorder  ·  Double-click to preview")
                                .size(11.0)
                                .color(muted),
                        );
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if let Some(path) = &last_export {
                            if ui
                                .link(
                                    RichText::new("Open last PDF")
                                        .size(11.0)
                                        .color(theme::ACCENT),
                                )
                                .clicked()
                            {
                                pdf::open_in_shell(path);
                            }
                        }
                    });
                });
            });
    }

    fn central(&mut self, ctx: &egui::Context) {
        let dark = self.dark;
        egui::CentralPanel::default()
            .frame(
                Frame::none()
                    .fill(theme::app_bg(dark))
                    .inner_margin(Margin::symmetric(22.0, 16.0)),
            )
            .show(ctx, |ui| {
                if self.items.is_empty() {
                    self.empty_state(ui);
                    return;
                }

                self.toolbar(ui);
                ui.add_space(10.0);

                self.card_rects.clear();
                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let total = self.items.len();
                        let cols = (((ui.available_width() + CARD_GAP)
                            / (CARD_W + CARD_GAP))
                            .floor() as usize)
                            .max(1);
                        let mut start = 0;
                        while start < total {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = CARD_GAP;
                                for index in start..(start + cols).min(total) {
                                    self.card(ui, index);
                                }
                            });
                            ui.add_space(CARD_GAP - 8.0);
                            start += cols;
                        }
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = CARD_GAP;
                            self.add_tile(ui);
                        });
                        ui.add_space(18.0);
                    });

                self.drag_overlay(ctx);
            });
    }

    fn toolbar(&mut self, ui: &mut Ui) {
        let dark = self.dark;
        let total = self.items.len();
        let selected_count = self.selected.len();

        ui.horizontal(|ui| {
            let label = if selected_count > 0 {
                format!("{selected_count} of {total} selected")
            } else {
                format!("{total} image{}", if total == 1 { "" } else { "s" })
            };
            let color = if selected_count > 0 {
                theme::ACCENT
            } else {
                theme::text(dark)
            };
            ui.label(RichText::new(label).strong().size(14.0).color(color));

            if selected_count > 0 {
                if ui
                    .add(egui::Button::new(RichText::new("Rotate ↺").size(12.0)).small())
                    .clicked()
                {
                    self.rotate_selected(-90);
                }
                if ui
                    .add(egui::Button::new(RichText::new("Rotate ↻").size(12.0)).small())
                    .clicked()
                {
                    self.rotate_selected(90);
                }
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new("Remove")
                                .size(12.0)
                                .color(theme::DANGER),
                        )
                        .small(),
                    )
                    .clicked()
                {
                    self.remove_selected();
                }
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(egui::Button::new(RichText::new("Clear all").size(12.0)).small())
                    .clicked()
                {
                    let ids: HashSet<u64> = self.items.iter().map(|item| item.id).collect();
                    self.remove_ids(&ids);
                }
                ui.menu_button(RichText::new("Sort").size(12.0), |ui| {
                    if ui.button("Name  A → Z").clicked() {
                        self.sort_by_name(false);
                        ui.close_menu();
                    }
                    if ui.button("Name  Z → A").clicked() {
                        self.sort_by_name(true);
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.button("Reverse current order").clicked() {
                        self.items.reverse();
                        self.last_clicked = None;
                        ui.close_menu();
                    }
                });
                let toggle_label = if selected_count == total && total > 0 {
                    "Deselect all"
                } else {
                    "Select all"
                };
                if ui
                    .add(egui::Button::new(RichText::new(toggle_label).size(12.0)).small())
                    .clicked()
                {
                    if selected_count == total {
                        self.selected.clear();
                    } else {
                        self.selected = self.items.iter().map(|item| item.id).collect();
                    }
                }
                if ui
                    .add(egui::Button::new(RichText::new("+ Folder").size(12.0)).small())
                    .clicked()
                {
                    self.pick_folder(ui.ctx());
                }
            });
        });
    }

    fn card(&mut self, ui: &mut Ui, index: usize) {
        let (id, name, rotation, bytes, width, height, selected, texture) = {
            let item = &self.items[index];
            (
                item.id,
                item.name.clone(),
                item.rotation,
                item.bytes,
                item.width,
                item.height,
                self.selected.contains(&item.id),
                item.texture().cloned(),
            )
        };
        let dark = self.dark;
        let muted = theme::muted(dark);

        let size = vec2(CARD_W, CARD_H);
        let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
        self.card_rects.push((id, rect));

        let hovered = response.contains_pointer();
        let painter = ui.painter_at(rect);

        let bg = if selected {
            if dark {
                Color32::from_rgb(52, 40, 34)
            } else {
                Color32::from_rgb(255, 240, 231)
            }
        } else if hovered {
            theme::card_hover(dark)
        } else {
            theme::card_bg(dark)
        };
        painter.rect_filled(rect, Rounding::same(11.0), bg);
        painter.rect_stroke(
            rect,
            Rounding::same(11.0),
            Stroke::new(
                if selected { 1.8_f32 } else { 1.0_f32 },
                if selected {
                    theme::ACCENT
                } else {
                    theme::border(dark)
                },
            ),
        );

        let thumb_rect = Rect::from_min_max(
            pos2(rect.left() + 7.0, rect.top() + 7.0),
            pos2(rect.right() - 7.0, rect.bottom() - 49.0),
        );
        painter.rect_filled(thumb_rect, Rounding::same(8.0), theme::thumb_bg(dark));

        if let Some(texture) = &texture {
            let texture_size = texture.size_vec2();
            let scale = (thumb_rect.width() / texture_size.x.max(1.0))
                .min(thumb_rect.height() / texture_size.y.max(1.0));
            let image_rect =
                Rect::from_center_size(thumb_rect.center(), texture_size * scale.max(0.001));
            painter.image(
                texture.id(),
                image_rect,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        } else {
            let message = match &self.items[index].thumb {
                ThumbState::Failed(_) => "Preview unavailable".to_owned(),
                _ => "Loading…".to_owned(),
            };
            painter.text(
                thumb_rect.center(),
                Align2::CENTER_CENTER,
                message,
                FontId::proportional(11.5),
                muted,
            );
        }

        // Order badge
        let number = format!("{}", index + 1);
        let badge_width = 12.0 + number.len() as f32 * 6.5;
        let badge_rect = Rect::from_min_size(
            pos2(rect.left() + 12.0, rect.top() + 12.0),
            vec2(badge_width, 19.0),
        );
        painter.rect_filled(badge_rect, Rounding::same(6.0), Color32::from_black_alpha(155));
        painter.text(
            badge_rect.center(),
            Align2::CENTER_CENTER,
            &number,
            FontId::proportional(10.5),
            Color32::WHITE,
        );

        // Rotated indicator (hidden while action buttons are shown)
        if rotation % 360 != 0 && !hovered && !selected {
            painter.text(
                pos2(rect.right() - 15.0, rect.top() + 22.0),
                Align2::CENTER_CENTER,
                format!("{}°", rotation % 360),
                FontId::proportional(10.5),
                Color32::from_rgb(255, 220, 196),
            );
        }

        // File name + meta
        let font = FontId::proportional(12.0);
        let display_name = ellipsize(ui, &name, font.clone(), rect.width() - 24.0);
        painter.text(
            pos2(rect.left() + 12.0, rect.bottom() - 31.0),
            Align2::LEFT_CENTER,
            display_name,
            font,
            theme::text(dark),
        );
        let meta = if width > 0 {
            format!("{} × {}  ·  {}", width, height, human_bytes(bytes))
        } else {
            human_bytes(bytes)
        };
        painter.text(
            pos2(rect.left() + 12.0, rect.bottom() - 14.0),
            Align2::LEFT_CENTER,
            meta,
            FontId::proportional(9.5),
            muted,
        );

        // Hover action buttons: rotate left, rotate right, remove
        if hovered || selected {
            let icons = [("↺", 0u8), ("↻", 1u8), ("✕", 2u8)];
            let mut right = rect.right() - 9.0;
            for (icon, tag) in icons {
                let button_rect = Rect::from_min_size(
                    pos2(right - 23.0, rect.top() + 10.0),
                    vec2(23.0, 23.0),
                );
                right -= 26.0;
                let button_response =
                    ui.interact(button_rect, ui.id().with((id, tag)), Sense::click());
                let fill = if button_response.hovered() {
                    if tag == 2 {
                        theme::DANGER
                    } else {
                        theme::ACCENT
                    }
                } else {
                    Color32::from_black_alpha(170)
                };
                ui.painter()
                    .circle_filled(button_rect.center(), 11.5, fill);
                ui.painter().text(
                    button_rect.center(),
                    Align2::CENTER_CENTER,
                    icon,
                    FontId::proportional(13.0),
                    Color32::WHITE,
                );
                if button_response.clicked() {
                    match tag {
                        0 => self.rotate_item(index, -90),
                        1 => self.rotate_item(index, 90),
                        _ => self.remove_id(id),
                    }
                    return;
                }
            }
        }

        if response.double_clicked() {
            self.preview = Some(id);
        } else if response.clicked() {
            let modifiers = ui.input(|input| input.modifiers);
            self.select_on_click(index, &modifiers);
        }

        if response.drag_started() {
            self.drag = Some(DragState {
                from: index,
                hover: index,
            });
        }
    }

    fn add_tile(&mut self, ui: &mut Ui) {
        let dark = self.dark;
        let (rect, response) = ui.allocate_exact_size(vec2(CARD_W, CARD_H), Sense::click());
        let painter = ui.painter();
        let fill = if response.contains_pointer() {
            theme::card_hover(dark)
        } else {
            Color32::TRANSPARENT
        };
        painter.rect_filled(rect, Rounding::same(11.0), fill);
        painter.rect_stroke(
            rect,
            Rounding::same(11.0),
            Stroke::new(1.0_f32, theme::border(dark)),
        );
        let color = if response.contains_pointer() {
            theme::ACCENT
        } else {
            theme::muted(dark)
        };
        painter.text(
            rect.center() - vec2(0.0, 12.0),
            Align2::CENTER_CENTER,
            "+",
            FontId::proportional(30.0),
            color,
        );
        painter.text(
            rect.center() + vec2(0.0, 20.0),
            Align2::CENTER_CENTER,
            "Add more",
            FontId::proportional(12.0),
            color,
        );
        if response.clicked() {
            self.pick_files(ui.ctx());
        }
    }

    fn empty_state(&mut self, ui: &mut Ui) {
        let dark = self.dark;
        let muted = theme::muted(dark);
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() * 0.08).clamp(10.0, 60.0));
            let (rect, _) = ui.allocate_exact_size(vec2(260.0, 150.0), Sense::hover());
            paint_empty_illustration(ui, rect, dark);

            ui.add_space(16.0);
            ui.label(RichText::new("Turn images into a PDF").size(24.0).strong());
            ui.add_space(4.0);
            ui.label(
                RichText::new("Drag & drop photos, screenshots or scans anywhere in this window.")
                    .size(13.5)
                    .color(muted),
            );
            ui.label(
                RichText::new("PixPress arranges them into a clean, ready-to-share PDF.")
                    .size(13.5)
                    .color(muted),
            );

            ui.add_space(18.0);
            ui.horizontal(|ui| {
                let row_width = 252.0;
                ui.add_space(((ui.available_width() - row_width) / 2.0).max(0.0));
                let add = egui::Button::new(
                    RichText::new("+  Add images")
                        .strong()
                        .color(Color32::WHITE),
                )
                .fill(theme::ACCENT)
                .min_size(vec2(132.0, 40.0));
                if ui.add(add).clicked() {
                    self.pick_files(ui.ctx());
                }
                let folder = egui::Button::new(RichText::new("Add folder").size(13.5))
                    .min_size(vec2(112.0, 40.0));
                if ui.add(folder).clicked() {
                    self.pick_folder(ui.ctx());
                }
            });

            ui.add_space(14.0);
            ui.label(
                RichText::new("PNG · JPG · WebP · GIF · TIFF · BMP      Ctrl + O to browse")
                    .size(11.0)
                    .color(muted),
            );
        });
    }

    fn drag_overlay(&mut self, ctx: &egui::Context) {
        let mut release: Option<(usize, usize)> = None;

        if let Some(drag) = self.drag.as_mut() {
            let pointer = ctx.input(|input| input.pointer.interact_pos());
            if let Some(pointer) = pointer {
                let mut best: Option<(usize, f32)> = None;
                for (index, (_, rect)) in self.card_rects.iter().enumerate() {
                    let score = if rect.contains(pointer) {
                        -1.0
                    } else {
                        rect.center().distance(pointer)
                    };
                    if best.map_or(true, |(_, best_score)| score < best_score) {
                        best = Some((index, score));
                    }
                }
                if let Some((index, _)) = best {
                    drag.hover = index;
                }
            }

            let hover = drag.hover;
            if let Some((_, rect)) = self.card_rects.get(hover) {
                let painter =
                    ctx.layer_painter(LayerId::new(Order::Foreground, Id::new("drag_target")));
                painter.rect_stroke(
                    rect.expand(2.0),
                    Rounding::same(13.0),
                    Stroke::new(2.2_f32, theme::ACCENT),
                );
            }
            if let Some(pointer) = pointer {
                let painter =
                    ctx.layer_painter(LayerId::new(Order::Foreground, Id::new("drag_ghost")));
                let ghost = Rect::from_center_size(
                    pointer + vec2(34.0, 22.0),
                    vec2(70.0, 26.0),
                );
                painter.rect_filled(ghost, Rounding::same(8.0), theme::ACCENT);
                painter.text(
                    ghost.center(),
                    Align2::CENTER_CENTER,
                    format!("Page {}", hover + 1),
                    FontId::proportional(12.0),
                    Color32::WHITE,
                );
            }
            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);

            if ctx.input(|input| input.pointer.any_released()) {
                release = Some((drag.from, drag.hover));
            }
        }

        if let Some((from, to)) = release {
            self.drag = None;
            if from != to && from < self.items.len() && to < self.items.len() {
                let item = self.items.remove(from);
                self.items.insert(to, item);
                self.toast(format!("Moved to page {}", to + 1), ToastKind::Info);
            }
        }
    }

    fn preview_window(&mut self, ctx: &egui::Context) {
        let Some(preview_id) = self.preview else {
            return;
        };
        let Some(index) = self
            .items
            .iter()
            .position(|item| item.id == preview_id)
        else {
            self.preview = None;
            return;
        };

        let (name, rotation, bytes, width, height, texture, failed) = {
            let item = &self.items[index];
            (
                item.name.clone(),
                item.rotation % 360,
                item.bytes,
                item.width,
                item.height,
                item.texture().cloned(),
                matches!(item.thumb, ThumbState::Failed(_)),
            )
        };
        let dark = self.dark;
        let muted = theme::muted(dark);
        let settings = self.settings.clone();
        let count = self.items.len();
        let mut open = true;
        let mut action: Option<PreviewAction> = None;

        egui::Window::new("Preview")
            .id(Id::new("preview_window"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(660.0)
            .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.set_max_width(650.0);
                ui.label(RichText::new(&name).size(15.0).strong());
                ui.add_space(8.0);

                let plan = plan_page(width.max(1), height.max(1), &settings);
                let max_size = vec2(590.0, 410.0);
                let scale = (max_size.x / plan.width).min(max_size.y / plan.height);
                let paper_size = vec2(plan.width * scale, plan.height * scale);

                ui.horizontal(|ui| {
                    ui.add_space(((ui.available_width() - paper_size.x) / 2.0).max(0.0));
                    let (paper_rect, _) = ui.allocate_exact_size(paper_size, Sense::hover());
                    let painter = ui.painter().clone();
                    let shadow = paper_rect.translate(vec2(0.0, 5.0)).expand(2.0);
                    painter.rect_filled(
                        shadow,
                        Rounding::same(4.0),
                        Color32::from_black_alpha(if dark { 100 } else { 40 }),
                    );
                    painter.rect_filled(paper_rect, Rounding::same(2.0), Color32::WHITE);

                    if let Some(texture) = &texture {
                        let image_rect = Rect::from_min_size(
                            pos2(
                                paper_rect.left() + plan.x * scale,
                                paper_rect.top()
                                    + (plan.height - plan.y - plan.h) * scale,
                            ),
                            vec2(plan.w * scale, plan.h * scale),
                        );
                        ui.painter_at(paper_rect).image(
                            texture.id(),
                            image_rect,
                            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    } else {
                        painter.text(
                            paper_rect.center(),
                            Align2::CENTER_CENTER,
                            if failed {
                                "Preview unavailable"
                            } else {
                                "Loading…"
                            },
                            FontId::proportional(12.0),
                            Color32::from_gray(120),
                        );
                    }
                    painter.rect_stroke(
                        paper_rect,
                        Rounding::same(2.0),
                        Stroke::new(1.0_f32, Color32::from_black_alpha(30)),
                    );
                });

                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(egui::Button::new(RichText::new("‹  Previous").size(12.5)).small())
                        .clicked()
                    {
                        action = Some(PreviewAction::Prev);
                    }
                    if ui
                        .add(egui::Button::new(RichText::new("Next  ›").size(12.5)).small())
                        .clicked()
                    {
                        action = Some(PreviewAction::Next);
                    }
                    ui.label(
                        RichText::new(format!("{} of {}", index + 1, count))
                            .size(11.5)
                            .color(muted),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("Remove").size(12.5).color(theme::DANGER),
                                )
                                .small(),
                            )
                            .clicked()
                        {
                            action = Some(PreviewAction::Remove);
                        }
                        if ui
                            .add(egui::Button::new(RichText::new("Rotate ↻").size(12.5)).small())
                            .clicked()
                        {
                            action = Some(PreviewAction::RotateRight);
                        }
                        if ui
                            .add(egui::Button::new(RichText::new("Rotate ↺").size(12.5)).small())
                            .clicked()
                        {
                            action = Some(PreviewAction::RotateLeft);
                        }
                    });
                });

                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!(
                        "{} × {} px  ·  {}  ·  {}° rotation  ·  {:.0} × {:.0} mm page",
                        width.max(1),
                        height.max(1),
                        human_bytes(bytes),
                        rotation,
                        plan.width / crate::model::PT_PER_MM,
                        plan.height / crate::model::PT_PER_MM
                    ))
                    .size(10.5)
                    .color(muted),
                );
            });

        if !open {
            self.preview = None;
            return;
        }
        match action {
            Some(PreviewAction::Prev) => {
                let target = (index + count - 1) % count;
                self.preview = Some(self.items[target].id);
            }
            Some(PreviewAction::Next) => {
                let target = (index + 1) % count;
                self.preview = Some(self.items[target].id);
            }
            Some(PreviewAction::RotateLeft) => self.rotate_item(index, -90),
            Some(PreviewAction::RotateRight) => self.rotate_item(index, 90),
            Some(PreviewAction::Remove) => self.remove_id(preview_id),
            None => {}
        }
    }

    fn about_window(&mut self, ctx: &egui::Context) {
        if !self.about_open {
            return;
        }
        let dark = self.dark;
        let muted = theme::muted(dark);
        let text = theme::text(dark);
        let mut open = true;
        let mut close = false;

        egui::Window::new("About PixPress")
            .id(Id::new("about_window"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .default_width(430.0)
            .show(ctx, |ui| {
                ui.set_max_width(430.0);
                ui.add_space(4.0);

                ui.vertical_centered(|ui| {
                    let (logo_rect, _) = ui.allocate_exact_size(vec2(68.0, 68.0), Sense::hover());
                    let painter = ui.painter();
                    painter.rect_filled(logo_rect, Rounding::same(18.0), theme::ACCENT);
                    painter.text(
                        logo_rect.center(),
                        Align2::CENTER_CENTER,
                        "P",
                        FontId::proportional(36.0),
                        Color32::WHITE,
                    );
                    ui.add_space(10.0);
                    ui.label(RichText::new("PixPress").size(23.0).strong());
                    ui.label(
                        RichText::new("Images in. One polished PDF out.")
                            .size(12.5)
                            .color(muted),
                    );
                    ui.label(
                        RichText::new(format!("Version {}", env!("CARGO_PKG_VERSION")))
                            .size(10.5)
                            .color(muted),
                    );
                });

                ui.add_space(14.0);
                ui.separator();
                ui.add_space(12.0);

                ui.label(
                    RichText::new(
                        "PixPress turns a pile of images into a single, neatly paginated PDF. \
                         Drop in photos or whole folders, arrange the pages, choose paper size, \
                         orientation, fit and quality, then export. Everything runs locally on \
                         your computer — nothing is ever uploaded.",
                    )
                    .size(12.5)
                    .color(text),
                );
                ui.add_space(8.0);
                ui.label(
                    RichText::new(
                        "Portable by design: one executable, preferences saved next to it, \
                         no installer and no registry entries.",
                    )
                    .size(11.0)
                    .color(muted),
                );

                ui.add_space(14.0);
                ui.separator();
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Created by").size(12.0).color(muted));
                    ui.label(
                        RichText::new("Salehefx")
                            .size(13.0)
                            .strong()
                            .color(theme::ACCENT),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new("Rust + egui  ·  MIT")
                                .size(10.5)
                                .color(muted),
                        );
                    });
                });

                ui.add_space(12.0);
                ui.vertical_centered(|ui| {
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Close").size(12.5))
                                .min_size(vec2(100.0, 30.0)),
                        )
                        .clicked()
                    {
                        close = true;
                    }
                });
                ui.add_space(2.0);
            });

        if close || !open {
            self.about_open = false;
        }
    }

    fn toasts_ui(&mut self, ctx: &egui::Context) {
        let now = self.now;
        self.toasts.retain(|toast| now - toast.created < toast.ttl);
        if self.toasts.is_empty() {
            return;
        }
        let dark = self.dark;
        let mut clicked_action: Option<ToastAction> = None;

        egui::Area::new(Id::new("toasts"))
            .anchor(Align2::RIGHT_BOTTOM, vec2(-18.0, -46.0))
            .order(Order::Foreground)
            .show(ctx, |ui| {
                ui.set_max_width(360.0);
                for toast in self.toasts.iter() {
                    Frame::none()
                        .fill(if dark {
                            Color32::from_rgb(33, 37, 45)
                        } else {
                            Color32::WHITE
                        })
                        .stroke(Stroke::new(1.0_f32, theme::border(dark)))
                        .rounding(Rounding::same(11.0))
                        .inner_margin(Margin::symmetric(14.0, 10.0))
                        .show(ui, |ui| {
                            ui.set_min_width(260.0);
                            ui.horizontal(|ui| {
                                let (dot_rect, _) =
                                    ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                                ui.painter().circle_filled(
                                    dot_rect.center(),
                                    4.0,
                                    toast_color(toast.kind),
                                );
                                ui.add_space(2.0);
                                ui.label(
                                    RichText::new(&toast.text)
                                        .size(12.5)
                                        .color(theme::text(dark)),
                                );
                            });
                            if let Some(action) = &toast.action {
                                ui.add_space(4.0);
                                ui.horizontal(|ui| match action {
                                    ToastAction::Undo => {
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new("Undo").size(12.0),
                                                )
                                                .small(),
                                            )
                                            .clicked()
                                        {
                                            clicked_action = Some(ToastAction::Undo);
                                        }
                                    }
                                    ToastAction::Open(path) => {
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new("Open PDF")
                                                        .size(12.0)
                                                        .color(Color32::WHITE),
                                                )
                                                .fill(theme::ACCENT)
                                                .small(),
                                            )
                                            .clicked()
                                        {
                                            clicked_action =
                                                Some(ToastAction::Open(path.clone()));
                                        }
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new("Show folder").size(12.0),
                                                )
                                                .small(),
                                            )
                                            .clicked()
                                        {
                                            clicked_action =
                                                Some(ToastAction::Reveal(path.clone()));
                                        }
                                    }
                                    ToastAction::Reveal(path) => {
                                        if ui
                                            .add(egui::Button::new("Show folder").small())
                                            .clicked()
                                        {
                                            clicked_action =
                                                Some(ToastAction::Reveal(path.clone()));
                                        }
                                    }
                                });
                            }
                        });
                    ui.add_space(6.0);
                }
            });

        match clicked_action {
            Some(ToastAction::Undo) => self.undo_remove(),
            Some(ToastAction::Open(path)) => pdf::open_in_shell(&path),
            Some(ToastAction::Reveal(path)) => pdf::reveal_in_folder(&path),
            None => {}
        }
    }

    fn drop_overlay(&mut self, ctx: &egui::Context) {
        let hovering = ctx.input(|input| input.raw.hovered_files.len());
        if hovering == 0 {
            return;
        }
        let screen = ctx.screen_rect();
        let painter = ctx.layer_painter(LayerId::new(Order::Foreground, Id::new("drop_overlay")));
        painter.rect_filled(screen, Rounding::same(0.0), Color32::from_black_alpha(165));
        let inner = screen.shrink(22.0);
        painter.rect_filled(
            inner,
            Rounding::same(18.0),
            Color32::from_rgba_unmultiplied(255, 142, 84, 26),
        );
        painter.rect_stroke(
            inner,
            Rounding::same(18.0),
            Stroke::new(2.5_f32, theme::ACCENT),
        );
        painter.text(
            screen.center() - vec2(0.0, 14.0),
            Align2::CENTER_CENTER,
            "Drop to add images",
            FontId::proportional(26.0),
            Color32::WHITE,
        );
        painter.text(
            screen.center() + vec2(0.0, 22.0),
            Align2::CENTER_CENTER,
            "PNG · JPG · WebP · GIF · TIFF · BMP",
            FontId::proportional(12.5),
            Color32::from_gray(205),
        );
    }
}

impl App for PixPress {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        PixPress::update(self, ctx);
    }

    fn save(&mut self, storage: &mut dyn Storage) {
        eframe::set_value(storage, "settings", &self.settings);
        eframe::set_value(storage, "dark", &self.dark);
    }
}

/// Keeps the first window on-screen even when the OS places it badly or a
/// saved size no longer fits the current monitor (small screens, scaling).
fn fit_window_to_monitor(ctx: &egui::Context) {
    let info = ctx.input(|input| {
        let viewport = input.viewport();
        (
            viewport.monitor_size,
            viewport.outer_rect,
            viewport.inner_rect,
        )
    });
    let (Some(monitor), Some(outer), Some(inner)) = info else {
        return;
    };
    if monitor.x < 1.0 || monitor.y < 1.0 {
        return;
    }

    let decoration = (outer.size() - inner.size()).max(vec2(0.0, 0.0));
    let margin = 8.0;
    let max_size = vec2(
        (monitor.x - decoration.x - 2.0 * margin).max(400.0),
        (monitor.y - decoration.y - 2.0 * margin).max(300.0),
    );
    let size = vec2(inner.width().min(max_size.x), inner.height().min(max_size.y));
    // `outer_rect` is in desktop coordinates while `monitor_size` describes only
    // the current monitor, so leave windows that live on another monitor alone.
    if outer.min.x > monitor.x || outer.min.y > monitor.y {
        return;
    }
    let fits = outer.min.x >= -0.5
        && outer.min.y >= -0.5
        && outer.max.x <= monitor.x + 0.5
        && outer.max.y <= monitor.y + 0.5;
    if fits {
        return;
    }

    let outer_size = size + decoration;
    let position = pos2(
        ((monitor.x - outer_size.x) * 0.5).max(margin),
        ((monitor.y - outer_size.y) * 0.5).max(margin),
    );
    if size != inner.size() {
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
    }
    ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(position));
}

fn normalized_path_key(path: &Path) -> String {
    path.canonicalize()
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .to_lowercase()
}

fn collect_image_files(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > 6 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort_by_key(|path| {
        path.file_name()
            .map(|name| name.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    });
    for path in paths {
        if path.is_dir() {
            collect_image_files(&path, out, depth + 1);
        } else if images::is_supported_image(&path) {
            out.push(path);
        }
    }
}

fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn toast_color(kind: ToastKind) -> Color32 {
    match kind {
        ToastKind::Info => theme::ACCENT,
        ToastKind::Success => theme::OK,
        ToastKind::Error => theme::DANGER,
    }
}

fn field_label(ui: &mut Ui, text: &str, dark: bool) {
    ui.add_space(12.0);
    ui.label(
        RichText::new(text.to_uppercase())
            .size(10.0)
            .color(theme::muted(dark)),
    );
    ui.add_space(1.0);
}

fn chip_row<T: PartialEq + Copy>(ui: &mut Ui, value: &mut T, options: &[(T, &str)], dark: bool) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        for (option, label) in options {
            let selected = *value == *option;
            let text = RichText::new(*label).size(12.0).color(if selected {
                Color32::WHITE
            } else {
                theme::text(dark)
            });
            let button = egui::Button::new(text)
                .min_size(vec2(0.0, 28.0))
                .fill(if selected {
                    theme::ACCENT
                } else if dark {
                    Color32::from_rgb(36, 40, 48)
                } else {
                    Color32::from_rgb(234, 230, 223)
                });
            if ui.add(button).clicked() {
                *value = *option;
            }
        }
    });
}

fn summary_card(ui: &mut Ui, dark: bool, app: &PixPress) {
    let muted = theme::muted(dark);
    let fill = if dark {
        Color32::from_rgb(27, 31, 38)
    } else {
        Color32::from_rgb(241, 238, 232)
    };
    Frame::none()
        .fill(fill)
        .rounding(Rounding::same(10.0))
        .inner_margin(Margin::symmetric(12.0, 10.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            summary_row(ui, "Pages", &app.items.len().to_string(), dark, muted);
            summary_row(ui, "Source", &human_bytes(app.total_bytes()), dark, muted);
        });
}

/// Fixed-height helper label so switching options doesn't resize the side panel
/// and make the scroll handle jump around.
fn hint_line(ui: &mut Ui, text: &str, dark: bool, height: f32) {
    let width = ui.available_width();
    ui.allocate_ui_with_layout(
        vec2(width, height),
        Layout::top_down(Align::Min),
        |ui| {
            ui.set_min_width(width);
            ui.set_max_width(width);
            if !text.is_empty() {
                ui.label(RichText::new(text).size(11.0).color(theme::muted(dark)));
            }
        },
    );
}

fn summary_row(ui: &mut Ui, label: &str, value: &str, dark: bool, muted: Color32) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(12.0).color(muted));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(
                RichText::new(value)
                    .size(12.0)
                    .strong()
                    .color(theme::text(dark)),
            );
        });
    });
}

fn paint_empty_illustration(ui: &Ui, rect: Rect, dark: bool) {
    let painter = ui.painter_at(rect.expand(24.0));
    let center = rect.center();
    let card = vec2(96.0, 74.0);
    let back = Rect::from_center_size(center + vec2(-52.0, -4.0), card);
    let middle = Rect::from_center_size(center + vec2(0.0, 4.0), card);
    let front = Rect::from_center_size(center + vec2(52.0, 12.0), card);

    for (index, card_rect) in [back, middle, front].into_iter().enumerate() {
        let shadow_offset = vec2(0.0, 4.0);
        painter.rect_filled(
            card_rect.translate(shadow_offset),
            Rounding::same(10.0),
            Color32::from_black_alpha(if dark { 70 } else { 22 }),
        );
        painter.rect_filled(
            card_rect,
            Rounding::same(10.0),
            if index < 2 {
                theme::card_hover(dark)
            } else {
                theme::card_bg(dark)
            },
        );
        painter.rect_stroke(
            card_rect,
            Rounding::same(10.0),
            Stroke::new(1.0_f32, theme::border(dark)),
        );
        if index < 2 {
            let inner = card_rect.shrink(7.0);
            painter.rect_filled(inner, Rounding::same(6.0), theme::border(dark));
        }
    }

    // Postcard on the front card
    let inner = front.shrink(7.0);
    painter.rect_filled(inner, Rounding::same(6.0), Color32::from_rgb(255, 203, 158));
    let sun = pos2(
        inner.left() + inner.width() * 0.72,
        inner.top() + inner.height() * 0.28,
    );
    painter.circle_filled(sun, 7.0, Color32::from_rgb(255, 244, 222));
    let base = inner.bottom();
    painter.add(egui::Shape::convex_polygon(
        vec![
            pos2(inner.left(), base),
            pos2(inner.left() + inner.width() * 0.38, base - inner.height() * 0.56),
            pos2(inner.left() + inner.width() * 0.70, base),
        ],
        Color32::from_rgb(232, 122, 74),
        Stroke::NONE,
    ));
    painter.add(egui::Shape::convex_polygon(
        vec![
            pos2(inner.left() + inner.width() * 0.40, base),
            pos2(inner.left() + inner.width() * 0.72, base - inner.height() * 0.38),
            pos2(inner.right(), base),
        ],
        Color32::from_rgb(190, 88, 56),
        Stroke::NONE,
    ));

    let badge = center + vec2(82.0, 52.0);
    painter.circle_filled(badge, 20.0, theme::ACCENT);
    painter.circle_stroke(badge, 20.0, Stroke::new(3.0_f32, theme::app_bg(dark)));
    painter.text(
        badge,
        Align2::CENTER_CENTER,
        "+",
        FontId::proportional(25.0),
        Color32::WHITE,
    );
}

fn ellipsize(ui: &Ui, text: &str, font: FontId, max_width: f32) -> String {
    let galley = ui.fonts(|fonts| {
        fonts.layout_no_wrap(text.to_owned(), font.clone(), Color32::WHITE)
    });
    if galley.size().x <= max_width {
        return text.to_owned();
    }
    let mut out = String::new();
    for ch in text.chars() {
        let mut candidate = out.clone();
        candidate.push(ch);
        candidate.push('…');
        let galley = ui.fonts(|fonts| {
            fonts.layout_no_wrap(candidate.clone(), font.clone(), Color32::WHITE)
        });
        if galley.size().x > max_width {
            break;
        }
        out.push(ch);
    }
    out.push('…');
    out
}
