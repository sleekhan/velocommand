use crate::core::fs_entry::{display_filename, display_path, format_size};
use crate::core::operations::calculate_dir_size;
use crate::core::tools::{decode_text_preview, format_hex_dump, is_image_ext, is_likely_binary};
use crate::i18n::{tr, Lang};
use egui::{ColorImage, TextureHandle, TextureOptions};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Text,
    Hex,
    Image,
}

pub struct FileViewerState {
    pub path: Option<PathBuf>,
    pub mode: ViewMode,
    pub text_content: String,
    pub hex_content: String,
    pub encoding_name: String,
    pub file_size: u64,
    pub image_texture: Option<TextureHandle>,
    pub image_dims: Option<(usize, usize)>,
    pub dir_summary: Option<String>,
    pub error: Option<String>,
    pub search_query: String,
    pub wrap_lines: bool,
    loading: Option<Receiver<FileViewerState>>,
}

impl Default for FileViewerState {
    fn default() -> Self {
        Self {
            path: None,
            mode: ViewMode::Text,
            text_content: String::new(),
            hex_content: String::new(),
            encoding_name: "UTF-8".to_string(),
            file_size: 0,
            image_texture: None,
            image_dims: None,
            dir_summary: None,
            error: None,
            search_query: String::new(),
            wrap_lines: false,
            loading: None,
        }
    }
}

impl FileViewerState {
    pub fn load_path(&mut self, ctx: &egui::Context, path: &Path) {
        if self.path.as_deref() == Some(path) {
            return;
        }
        let path = path.to_path_buf();
        self.path = Some(path.clone());
        let textures = ctx.clone();
        self.loading = Some(super::startup::background(ctx, "preview", move || {
            let mut viewer = Self::default();
            viewer.read_path(&textures, &path);
            viewer
        }));
    }

    fn read_path(&mut self, ctx: &egui::Context, path: &Path) {
        self.path = Some(path.to_path_buf());
        self.text_content.clear();
        self.hex_content.clear();
        self.image_texture = None;
        self.image_dims = None;
        self.dir_summary = None;
        self.error = None;

        if path.is_dir() {
            let (bytes, files, dirs) = calculate_dir_size(path);
            self.file_size = bytes;
            self.dir_summary = Some(format!(
                "Directory: {}\n\nFiles: {}\nSubdirectories: {}\nTotal Size: {} ({} bytes)",
                display_path(path),
                files,
                dirs,
                format_size(bytes),
                bytes
            ));
            self.mode = ViewMode::Text;
            return;
        }

        let meta = match fs::metadata(path) {
            Ok(m) => m,
            Err(e) => {
                self.error = Some(format!("Cannot inspect file: {}", e));
                return;
            }
        };
        self.file_size = meta.len();

        // Image preview if supported image extension & reasonable size (<= 25 MB)
        if is_image_ext(path) && self.file_size <= 25 * 1024 * 1024 {
            if let Ok(bytes) = fs::read(path) {
                if let Ok(img) = image::load_from_memory(&bytes) {
                    let rgba = img.to_rgba8();
                    let size = [rgba.width() as usize, rgba.height() as usize];
                    let color_image = ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                    let tex = ctx.load_texture(
                        format!("viewer_img_{}", path.display()),
                        color_image,
                        TextureOptions::LINEAR,
                    );
                    self.image_texture = Some(tex);
                    self.image_dims = Some((size[0], size[1]));
                    self.hex_content = format_hex_dump(&bytes, 16 * 1024);
                    self.mode = ViewMode::Image;
                    return;
                }
            }
        }

        // Read up to 2 MB for fast Lister preview
        const MAX_READ: usize = 2 * 1024 * 1024;
        let mut buf = Vec::new();
        match File::open(path) {
            Ok(mut f) => {
                let mut handle = f.by_ref().take(MAX_READ as u64);
                if let Err(e) = handle.read_to_end(&mut buf) {
                    self.error = Some(format!("Read error: {}", e));
                    return;
                }
            }
            Err(e) => {
                self.error = Some(format!("Open error: {}", e));
                return;
            }
        }

        self.hex_content = format_hex_dump(&buf, 64 * 1024);
        if is_likely_binary(&buf) {
            self.mode = ViewMode::Hex;
            self.encoding_name = "Binary".to_string();
            self.text_content = String::from_utf8_lossy(&buf).into_owned();
        } else {
            let (mut text, enc) = decode_text_preview(&buf);
            if self.file_size > MAX_READ as u64 {
                text.push_str(&format!(
                    "\n\n--- Truncated at {} (total file size: {}) ---",
                    format_size(MAX_READ as u64),
                    format_size(self.file_size)
                ));
            }
            self.text_content = text;
            self.encoding_name = enc;
            self.mode = ViewMode::Text;
        }
    }

    /// Load a file that lives inside an archive into the Lister / Quick View directly.
    pub fn load_archive_entry(
        &mut self,
        ctx: &egui::Context,
        archive_path: &Path,
        internal_path: &str,
    ) {
        let label = PathBuf::from(format!(
            "{}::/{}",
            display_path(archive_path),
            display_filename(internal_path.trim_start_matches('/'))
        ));
        if self.path.as_ref() == Some(&label) {
            return;
        }
        self.path = Some(label.clone());
        let (textures, archive, member) = (
            ctx.clone(),
            archive_path.to_path_buf(),
            internal_path.to_owned(),
        );
        self.loading = Some(super::startup::background(
            ctx,
            "archive preview",
            move || {
                let mut viewer = Self::default();
                viewer.read_archive_entry(&textures, &archive, &member, label);
                viewer
            },
        ));
    }

    fn read_archive_entry(
        &mut self,
        ctx: &egui::Context,
        archive_path: &Path,
        internal_path: &str,
        label: PathBuf,
    ) {
        match crate::core::archive::read_archive_entry(
            archive_path,
            internal_path,
            32 * 1024 * 1024,
        ) {
            Ok(bytes) => {
                let total = bytes.len() as u64;
                let truncated = bytes.len() >= 32 * 1024 * 1024;
                self.load_bytes_internal(ctx, label, bytes, total, truncated);
            }
            Err(e) => {
                self.path = Some(label);
                self.error = Some(e);
                self.text_content.clear();
                self.hex_content.clear();
                self.image_texture = None;
                self.dir_summary = None;
            }
        }
    }

    /// Load arbitrary bytes (archive entry, clipboard, etc.) under a display label.
    pub fn load_virtual_bytes(
        &mut self,
        ctx: &egui::Context,
        label: &Path,
        bytes: Vec<u8>,
        total_size: u64,
    ) {
        self.loading = None;
        self.load_bytes_internal(ctx, label.to_path_buf(), bytes, total_size, false);
    }

    fn load_bytes_internal(
        &mut self,
        ctx: &egui::Context,
        label: PathBuf,
        bytes: Vec<u8>,
        total_size: u64,
        truncated: bool,
    ) {
        self.path = Some(label.clone());
        self.text_content.clear();
        self.hex_content.clear();
        self.image_texture = None;
        self.image_dims = None;
        self.dir_summary = None;
        self.error = None;
        self.file_size = total_size;

        if is_image_ext(&label) {
            if let Ok(img) = image::load_from_memory(&bytes) {
                let rgba = img.to_rgba8();
                let size = [rgba.width() as usize, rgba.height() as usize];
                let color_image = ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                let tex = ctx.load_texture(
                    format!("viewer_img_{}", label.display()),
                    color_image,
                    TextureOptions::LINEAR,
                );
                self.image_texture = Some(tex);
                self.image_dims = Some((size[0], size[1]));
                self.hex_content = format_hex_dump(&bytes, 16 * 1024);
                self.mode = ViewMode::Image;
                return;
            }
        }

        self.hex_content = format_hex_dump(&bytes, 64 * 1024);
        if is_likely_binary(&bytes) {
            self.mode = ViewMode::Hex;
            self.encoding_name = "Binary".to_string();
            self.text_content = String::from_utf8_lossy(&bytes).into_owned();
        } else {
            let (mut text, enc) = decode_text_preview(&bytes);
            if truncated || total_size > bytes.len() as u64 {
                text.push_str(&format!(
                    "\n\n--- Preview limited to {} (total size: {}) ---",
                    format_size(bytes.len() as u64),
                    format_size(total_size)
                ));
            }
            self.text_content = text;
            self.encoding_name = enc;
            self.mode = ViewMode::Text;
        }
    }

    pub fn render_body(&mut self, ui: &mut egui::Ui, font_size: f32, lang: Lang) {
        let t = |key| tr(lang, key);
        if let Some(worker) = &self.loading {
            match worker.try_recv() {
                Ok(mut loaded) => {
                    loaded.wrap_lines = self.wrap_lines;
                    loaded.search_query = std::mem::take(&mut self.search_query);
                    *self = loaded;
                }
                Err(TryRecvError::Empty) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(t("Loading preview…"));
                    });
                    return;
                }
                Err(TryRecvError::Disconnected) => {
                    self.loading = None;
                    self.error = Some(t("Operation interrupted.").into());
                }
            }
        }
        if let Some(ref err) = self.error {
            ui.colored_label(ui.visuals().error_fg_color, err);
            return;
        }
        if let Some(ref summary) = self.dir_summary {
            ui.add_space(8.0);
            ui.label(egui::RichText::new(summary).monospace().size(font_size));
            return;
        }

        // Mode bar
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.mode, ViewMode::Text, t("1 Text"));
            ui.selectable_value(&mut self.mode, ViewMode::Hex, t("2 Hex"));
            if self.image_texture.is_some() {
                ui.selectable_value(&mut self.mode, ViewMode::Image, t("3 Image"));
            }
            ui.separator();
            ui.checkbox(&mut self.wrap_lines, t("Wrap"));
            ui.separator();
            ui.label(format!(
                "{} | {}",
                format_size(self.file_size),
                self.encoding_name
            ));
            if let Some((w, h)) = self.image_dims {
                ui.label(format!("({}x{})", w, h));
            }
        });
        if self.mode == ViewMode::Text {
            ui.horizontal(|ui| {
                ui.label(t("Find:"));
                ui.add(
                    egui::TextEdit::singleline(&mut self.search_query)
                        .desired_width(200.0)
                        .hint_text(t("Filter matching lines...")),
                );
                if !self.search_query.is_empty() && ui.button("X").clicked() {
                    self.search_query.clear();
                }
            });
        }
        ui.separator();

        match self.mode {
            ViewMode::Image => {
                if let Some(ref tex) = self.image_texture {
                    egui::ScrollArea::both().show(ui, |ui| {
                        let avail = ui.available_size();
                        let tex_size = tex.size_vec2();
                        let scale = (avail.x / tex_size.x.max(1.0))
                            .min(avail.y / tex_size.y.max(1.0))
                            .min(1.0);
                        ui.image((tex.id(), tex_size * scale));
                    });
                }
            }
            ViewMode::Hex => {
                egui::ScrollArea::both()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&self.hex_content)
                                    .monospace()
                                    .size(font_size - 0.5),
                            )
                            .selectable(true),
                        );
                    });
            }
            ViewMode::Text => {
                let q = self.search_query.trim().to_lowercase();
                egui::ScrollArea::both()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if q.is_empty() {
                            let label = egui::Label::new(
                                egui::RichText::new(&self.text_content)
                                    .monospace()
                                    .size(font_size),
                            )
                            .selectable(true);
                            if self.wrap_lines {
                                ui.add(label.wrap());
                            } else {
                                ui.add(label.extend());
                            }
                        } else {
                            let mut shown = 0usize;
                            for (i, line) in self.text_content.lines().enumerate() {
                                if line.to_lowercase().contains(&q) {
                                    ui.label(
                                        egui::RichText::new(format!("{:>6} | {}", i + 1, line))
                                            .monospace()
                                            .size(font_size),
                                    );
                                    shown += 1;
                                    if shown >= 1500 {
                                        ui.label(t("... (more matches truncated)"));
                                        break;
                                    }
                                }
                            }
                            if shown == 0 {
                                ui.label(t("No matches found."));
                            }
                        }
                    });
            }
        }
    }
}
