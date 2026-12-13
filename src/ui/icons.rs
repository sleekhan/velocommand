use egui::{pos2, vec2, Color32, Painter, Rect, Response, Sense, Stroke, Ui};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconKind {
    // File list icons
    Folder,
    ParentUp,
    FileGeneric,
    FileCode,
    FileImage,
    FileArchive,
    FileMedia,
    FileDoc,
    Symlink,
    // Navigation & pane header
    Back,
    Forward,
    Root,
    Home,
    Hotlist,
    Lock,
    History,
    Drive,
    // Toolbar actions
    Refresh,
    SwapPanes,
    EqualPanes,
    ViewFull,
    ViewBrief,
    ViewThumbs,
    BranchView,
    QuickView,
    HiddenFiles,
    FindFiles,
    Duplicates,
    MultiRename,
    SyncDirs,
    CompareDiff,
    Pack,
    Unpack,
    Checksum,
    Attributes,
    EncodeDecode,
    Terminal,
    Settings,
}

/// Sleek vector icon button for the main toolbar with hover/active pill states.
pub fn toolbar_icon_btn(
    ui: &mut Ui,
    kind: IconKind,
    active: bool,
    accent: Color32,
    fg: Color32,
    tooltip: &str,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(31.0, 30.0), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), tooltip)
    });
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let visuals = ui.visuals();
        let style = visuals.widgets.style(&response);
        let fill = if active {
            visuals.selection.bg_fill
        } else if response.hovered() || response.is_pointer_button_down_on() {
            style.bg_fill
        } else {
            visuals.widgets.inactive.bg_fill.linear_multiply(0.55)
        };
        painter.rect_filled(rect, 8.0, fill);
        if active || response.hovered() || response.has_focus() {
            let stroke = if active || response.has_focus() {
                Stroke::new(1.0_f32, accent)
            } else {
                style.bg_stroke
            };
            painter.rect_stroke(rect, 8.0, stroke);
        }
        let icon_color = if active { accent } else { fg };
        let icon_rect = Rect::from_center_size(rect.center(), vec2(16.0, 16.0));
        paint_icon(painter, icon_rect, kind, icon_color, accent);
    }

    response.on_hover_text(tooltip)
}

/// Compact mini icon button for pane headers (Back, Forward, Up, Home, Star, History).
pub fn mini_icon_btn(
    ui: &mut Ui,
    kind: IconKind,
    fg: Color32,
    accent: Color32,
    tooltip: &str,
) -> Response {
    let size = vec2(24.0, 23.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());

    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), tooltip)
    });
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        if response.is_pointer_button_down_on() {
            p.rect_filled(
                rect,
                3.0,
                Color32::from_rgba_unmultiplied(fg.r(), fg.g(), fg.b(), 44),
            );
        } else if response.hovered() {
            p.rect_filled(
                rect,
                3.0,
                Color32::from_rgba_unmultiplied(fg.r(), fg.g(), fg.b(), 26),
            );
        }
        let icon_rect = Rect::from_center_size(rect.center(), vec2(12.5, 12.5));
        paint_icon(p, icon_rect, kind, fg, accent);
    }

    response.on_hover_text(tooltip)
}

pub fn file_icon_kind(
    is_parent: bool,
    is_dir: bool,
    is_symlink: bool,
    is_archive: bool,
    ext: &str,
) -> IconKind {
    if is_parent {
        return IconKind::ParentUp;
    }
    if is_symlink {
        return IconKind::Symlink;
    }
    if is_dir {
        return IconKind::Folder;
    }
    if is_archive {
        return IconKind::FileArchive;
    }
    match ext.to_ascii_lowercase().as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "svg" | "ico" | "icns" | "tiff" => {
            IconKind::FileImage
        }
        "rs" | "c" | "h" | "cpp" | "hpp" | "py" | "js" | "ts" | "tsx" | "jsx" | "go" | "java"
        | "kt" | "swift" | "rb" | "php" | "sh" | "zsh" | "bash" | "toml" | "yaml" | "yml"
        | "json" | "xml" | "html" | "css" | "sql" | "m" | "mm" => IconKind::FileCode,
        "mp3" | "wav" | "flac" | "aac" | "ogg" | "m4a" | "mp4" | "mov" | "mkv" | "avi" | "webm" => {
            IconKind::FileMedia
        }
        "pdf" | "md" | "txt" | "doc" | "docx" | "rtf" | "csv" | "xls" | "xlsx" | "ppt" | "pptx" => {
            IconKind::FileDoc
        }
        _ => IconKind::FileGeneric,
    }
}

pub fn paint_icon(p: &Painter, r: Rect, kind: IconKind, fg: Color32, accent: Color32) {
    let s = Stroke::new(1.35_f32, fg);
    let s_thin = Stroke::new(1.1_f32, fg);
    let s_acc = Stroke::new(1.4_f32, accent);
    let l = r.left();
    let t = r.top();
    let w = r.width();
    let h = r.height();
    let cx = r.center().x;
    let cy = r.center().y;

    match kind {
        IconKind::Folder => {
            let fill = Color32::from_rgba_unmultiplied(245, 180, 48, 225);
            let stroke = Stroke::new(1.15_f32, Color32::from_rgb(217, 145, 22));
            let pts = vec![
                pos2(l + w * 0.08, t + h * 0.22),
                pos2(l + w * 0.42, t + h * 0.22),
                pos2(l + w * 0.52, t + h * 0.34),
                pos2(l + w * 0.92, t + h * 0.34),
                pos2(l + w * 0.92, t + h * 0.84),
                pos2(l + w * 0.08, t + h * 0.84),
            ];
            p.add(egui::Shape::convex_polygon(
                vec![
                    pos2(l + w * 0.08, t + h * 0.34),
                    pos2(l + w * 0.92, t + h * 0.34),
                    pos2(l + w * 0.92, t + h * 0.84),
                    pos2(l + w * 0.08, t + h * 0.84),
                ],
                fill,
                Stroke::NONE,
            ));
            p.add(egui::Shape::convex_polygon(
                vec![
                    pos2(l + w * 0.08, t + h * 0.22),
                    pos2(l + w * 0.42, t + h * 0.22),
                    pos2(l + w * 0.52, t + h * 0.35),
                    pos2(l + w * 0.08, t + h * 0.35),
                ],
                Color32::from_rgba_unmultiplied(251, 198, 72, 240),
                Stroke::NONE,
            ));
            let mut outline = pts;
            outline.push(pos2(l + w * 0.08, t + h * 0.22));
            p.add(egui::Shape::line(outline, stroke));
        }
        IconKind::ParentUp => {
            p.line_segment([pos2(cx, t + h * 0.82), pos2(cx, t + h * 0.20)], s_acc);
            p.line_segment(
                [pos2(cx, t + h * 0.20), pos2(l + w * 0.24, t + h * 0.48)],
                s_acc,
            );
            p.line_segment(
                [pos2(cx, t + h * 0.20), pos2(l + w * 0.76, t + h * 0.48)],
                s_acc,
            );
            p.line_segment(
                [
                    pos2(l + w * 0.26, t + h * 0.82),
                    pos2(l + w * 0.74, t + h * 0.82),
                ],
                s_thin,
            );
        }
        IconKind::FileGeneric | IconKind::FileDoc => {
            let fold = w * 0.28;
            let pts = vec![
                pos2(l + w * 0.18, t + h * 0.10),
                pos2(l + w * 0.82 - fold, t + h * 0.10),
                pos2(l + w * 0.82, t + h * 0.10 + fold),
                pos2(l + w * 0.82, t + h * 0.90),
                pos2(l + w * 0.18, t + h * 0.90),
                pos2(l + w * 0.18, t + h * 0.10),
            ];
            p.add(egui::Shape::line(pts, s_thin));
            p.line_segment(
                [
                    pos2(l + w * 0.82 - fold, t + h * 0.10),
                    pos2(l + w * 0.82 - fold, t + h * 0.10 + fold),
                ],
                s_thin,
            );
            p.line_segment(
                [
                    pos2(l + w * 0.82 - fold, t + h * 0.10 + fold),
                    pos2(l + w * 0.82, t + h * 0.10 + fold),
                ],
                s_thin,
            );
            if kind == IconKind::FileDoc {
                p.line_segment(
                    [
                        pos2(l + w * 0.30, t + h * 0.52),
                        pos2(l + w * 0.70, t + h * 0.52),
                    ],
                    s_thin,
                );
                p.line_segment(
                    [
                        pos2(l + w * 0.30, t + h * 0.70),
                        pos2(l + w * 0.62, t + h * 0.70),
                    ],
                    s_thin,
                );
            }
        }
        IconKind::FileCode => {
            let cs = Stroke::new(1.3_f32, Color32::from_rgb(56, 189, 248));
            // < >
            p.line_segment(
                [pos2(l + w * 0.38, t + h * 0.26), pos2(l + w * 0.14, cy)],
                cs,
            );
            p.line_segment(
                [pos2(l + w * 0.14, cy), pos2(l + w * 0.38, t + h * 0.74)],
                cs,
            );
            p.line_segment(
                [pos2(l + w * 0.62, t + h * 0.26), pos2(l + w * 0.86, cy)],
                cs,
            );
            p.line_segment(
                [pos2(l + w * 0.86, cy), pos2(l + w * 0.62, t + h * 0.74)],
                cs,
            );
            p.line_segment(
                [
                    pos2(l + w * 0.56, t + h * 0.22),
                    pos2(l + w * 0.44, t + h * 0.78),
                ],
                s_thin,
            );
        }
        IconKind::FileImage => {
            let frame = Rect::from_min_max(
                pos2(l + w * 0.12, t + h * 0.16),
                pos2(l + w * 0.88, t + h * 0.84),
            );
            let is = Stroke::new(1.2_f32, Color32::from_rgb(52, 211, 153));
            p.rect_stroke(frame, 1.5, is);
            p.circle_filled(
                pos2(l + w * 0.34, t + h * 0.36),
                w * 0.08,
                Color32::from_rgb(251, 191, 36),
            );
            p.add(egui::Shape::line(
                vec![
                    pos2(l + w * 0.18, t + h * 0.78),
                    pos2(l + w * 0.44, t + h * 0.50),
                    pos2(l + w * 0.62, t + h * 0.66),
                    pos2(l + w * 0.74, t + h * 0.54),
                    pos2(l + w * 0.84, t + h * 0.78),
                ],
                is,
            ));
        }
        IconKind::FileArchive => {
            let zs = Stroke::new(1.25_f32, Color32::from_rgb(244, 114, 182));
            let box_r = Rect::from_min_max(
                pos2(l + w * 0.14, t + h * 0.16),
                pos2(l + w * 0.86, t + h * 0.86),
            );
            p.rect_stroke(box_r, 1.8, zs);
            // Zipper teeth
            for step in 0..4 {
                let y = t + h * (0.26 + step as f32 * 0.14);
                let dx = if step % 2 == 0 { -w * 0.08 } else { w * 0.08 };
                p.line_segment([pos2(cx, y), pos2(cx + dx, y)], zs);
            }
            p.line_segment(
                [pos2(cx, t + h * 0.18), pos2(cx, t + h * 0.84)],
                Stroke::new(1.0_f32, Color32::from_rgb(244, 114, 182)),
            );
        }
        IconKind::FileMedia => {
            let ms = Stroke::new(1.25_f32, Color32::from_rgb(192, 132, 252));
            p.circle_stroke(r.center(), w * 0.38, ms);
            p.add(egui::Shape::convex_polygon(
                vec![
                    pos2(cx - w * 0.12, cy - h * 0.18),
                    pos2(cx + w * 0.22, cy),
                    pos2(cx - w * 0.12, cy + h * 0.18),
                ],
                Color32::from_rgb(192, 132, 252),
                Stroke::NONE,
            ));
        }
        IconKind::Symlink => {
            let ls = Stroke::new(1.3_f32, Color32::from_rgb(94, 234, 212));
            p.rect_stroke(
                Rect::from_min_max(
                    pos2(l + w * 0.12, t + h * 0.36),
                    pos2(l + w * 0.62, t + h * 0.86),
                ),
                1.5,
                s_thin,
            );
            p.line_segment(
                [
                    pos2(l + w * 0.42, t + h * 0.58),
                    pos2(l + w * 0.86, t + h * 0.14),
                ],
                ls,
            );
            p.line_segment(
                [
                    pos2(l + w * 0.58, t + h * 0.14),
                    pos2(l + w * 0.86, t + h * 0.14),
                ],
                ls,
            );
            p.line_segment(
                [
                    pos2(l + w * 0.86, t + h * 0.14),
                    pos2(l + w * 0.86, t + h * 0.42),
                ],
                ls,
            );
        }
        IconKind::Back => {
            p.line_segment([pos2(l + w * 0.78, cy), pos2(l + w * 0.22, cy)], s);
            p.line_segment(
                [pos2(l + w * 0.22, cy), pos2(l + w * 0.48, t + h * 0.24)],
                s,
            );
            p.line_segment(
                [pos2(l + w * 0.22, cy), pos2(l + w * 0.48, t + h * 0.76)],
                s,
            );
        }
        IconKind::Forward => {
            p.line_segment([pos2(l + w * 0.22, cy), pos2(l + w * 0.78, cy)], s);
            p.line_segment(
                [pos2(l + w * 0.78, cy), pos2(l + w * 0.52, t + h * 0.24)],
                s,
            );
            p.line_segment(
                [pos2(l + w * 0.78, cy), pos2(l + w * 0.52, t + h * 0.76)],
                s,
            );
        }
        IconKind::Root => {
            p.line_segment(
                [
                    pos2(l + w * 0.34, t + h * 0.82),
                    pos2(l + w * 0.66, t + h * 0.18),
                ],
                Stroke::new(1.6_f32, fg),
            );
        }
        IconKind::Home => {
            p.add(egui::Shape::line(
                vec![
                    pos2(l + w * 0.12, t + h * 0.52),
                    pos2(cx, t + h * 0.16),
                    pos2(l + w * 0.88, t + h * 0.52),
                ],
                s,
            ));
            p.add(egui::Shape::line(
                vec![
                    pos2(l + w * 0.24, t + h * 0.46),
                    pos2(l + w * 0.24, t + h * 0.86),
                    pos2(l + w * 0.76, t + h * 0.86),
                    pos2(l + w * 0.76, t + h * 0.46),
                ],
                s,
            ));
        }
        IconKind::Hotlist => {
            // 5-point star outline
            let mut pts = Vec::with_capacity(11);
            for i in 0..=10 {
                let ang = -std::f32::consts::FRAC_PI_2 + (i as f32) * std::f32::consts::PI / 5.0;
                let rad = if i % 2 == 0 { w * 0.42 } else { w * 0.19 };
                pts.push(pos2(cx + rad * ang.cos(), cy + rad * ang.sin()));
            }
            p.add(egui::Shape::line(pts, s_acc));
        }
        IconKind::Lock => {
            p.rect_stroke(
                Rect::from_min_max(
                    pos2(l + w * 0.22, t + h * 0.46),
                    pos2(l + w * 0.78, t + h * 0.88),
                ),
                1.5,
                s,
            );
            p.add(egui::Shape::line(
                vec![
                    pos2(l + w * 0.34, t + h * 0.46),
                    pos2(l + w * 0.34, t + h * 0.28),
                    pos2(l + w * 0.44, t + h * 0.18),
                    pos2(l + w * 0.56, t + h * 0.18),
                    pos2(l + w * 0.66, t + h * 0.28),
                    pos2(l + w * 0.66, t + h * 0.46),
                ],
                s_thin,
            ));
        }
        IconKind::History => {
            p.circle_stroke(r.center(), w * 0.36, s_thin);
            p.line_segment([r.center(), pos2(cx, t + h * 0.26)], s);
            p.line_segment([r.center(), pos2(l + w * 0.70, cy)], s);
        }
        IconKind::Drive => {
            p.rect_stroke(
                Rect::from_min_max(
                    pos2(l + w * 0.12, t + h * 0.24),
                    pos2(l + w * 0.88, t + h * 0.76),
                ),
                2.0,
                s_thin,
            );
            p.line_segment(
                [
                    pos2(l + w * 0.16, t + h * 0.56),
                    pos2(l + w * 0.84, t + h * 0.56),
                ],
                s_thin,
            );
            p.circle_filled(pos2(l + w * 0.74, t + h * 0.66), 1.4, accent);
        }
        IconKind::Refresh => {
            let mut pts = Vec::new();
            for i in 0..=14 {
                let ang = -0.4 + (i as f32) * (std::f32::consts::TAU * 0.76 / 14.0);
                pts.push(pos2(cx + w * 0.34 * ang.cos(), cy + h * 0.34 * ang.sin()));
            }
            p.add(egui::Shape::line(pts, s));
            p.line_segment(
                [
                    pos2(l + w * 0.78, t + h * 0.14),
                    pos2(l + w * 0.82, t + h * 0.40),
                ],
                s,
            );
            p.line_segment(
                [
                    pos2(l + w * 0.58, t + h * 0.34),
                    pos2(l + w * 0.82, t + h * 0.40),
                ],
                s,
            );
        }
        IconKind::SwapPanes => {
            p.line_segment(
                [
                    pos2(l + w * 0.14, t + h * 0.32),
                    pos2(l + w * 0.84, t + h * 0.32),
                ],
                s,
            );
            p.line_segment(
                [
                    pos2(l + w * 0.66, t + h * 0.16),
                    pos2(l + w * 0.84, t + h * 0.32),
                ],
                s,
            );
            p.line_segment(
                [
                    pos2(l + w * 0.66, t + h * 0.48),
                    pos2(l + w * 0.84, t + h * 0.32),
                ],
                s,
            );
            p.line_segment(
                [
                    pos2(l + w * 0.86, t + h * 0.68),
                    pos2(l + w * 0.16, t + h * 0.68),
                ],
                s_acc,
            );
            p.line_segment(
                [
                    pos2(l + w * 0.34, t + h * 0.52),
                    pos2(l + w * 0.16, t + h * 0.68),
                ],
                s_acc,
            );
            p.line_segment(
                [
                    pos2(l + w * 0.34, t + h * 0.84),
                    pos2(l + w * 0.16, t + h * 0.68),
                ],
                s_acc,
            );
        }
        IconKind::EqualPanes => {
            p.rect_stroke(
                Rect::from_min_max(
                    pos2(l + w * 0.10, t + h * 0.18),
                    pos2(l + w * 0.44, t + h * 0.82),
                ),
                1.2,
                s_thin,
            );
            p.rect_stroke(
                Rect::from_min_max(
                    pos2(l + w * 0.56, t + h * 0.18),
                    pos2(l + w * 0.90, t + h * 0.82),
                ),
                1.2,
                s_acc,
            );
            p.line_segment(
                [pos2(l + w * 0.38, cy - 2.0), pos2(l + w * 0.62, cy - 2.0)],
                s,
            );
            p.line_segment(
                [pos2(l + w * 0.38, cy + 2.0), pos2(l + w * 0.62, cy + 2.0)],
                s,
            );
        }
        IconKind::ViewFull => {
            for i in 0..4 {
                let y = t + h * (0.20 + i as f32 * 0.20);
                p.line_segment([pos2(l + w * 0.12, y), pos2(l + w * 0.56, y)], s);
                p.line_segment([pos2(l + w * 0.66, y), pos2(l + w * 0.88, y)], s_thin);
            }
        }
        IconKind::ViewBrief => {
            for col in 0..2 {
                let x0 = l + w * (0.10 + col as f32 * 0.46);
                for row in 0..4 {
                    let y = t + h * (0.20 + row as f32 * 0.20);
                    p.line_segment([pos2(x0, y), pos2(x0 + w * 0.34, y)], s_thin);
                }
            }
        }
        IconKind::ViewThumbs => {
            let s1 = Rect::from_min_max(
                pos2(l + w * 0.12, t + h * 0.12),
                pos2(l + w * 0.45, t + h * 0.45),
            );
            let s2 = Rect::from_min_max(
                pos2(l + w * 0.55, t + h * 0.12),
                pos2(l + w * 0.88, t + h * 0.45),
            );
            let s3 = Rect::from_min_max(
                pos2(l + w * 0.12, t + h * 0.55),
                pos2(l + w * 0.45, t + h * 0.88),
            );
            let s4 = Rect::from_min_max(
                pos2(l + w * 0.55, t + h * 0.55),
                pos2(l + w * 0.88, t + h * 0.88),
            );
            for sq in [s1, s2, s3, s4] {
                p.rect_stroke(sq, 1.2, s_thin);
            }
        }
        IconKind::BranchView => {
            // Tree flattened into branch lines
            p.line_segment(
                [
                    pos2(l + w * 0.22, t + h * 0.14),
                    pos2(l + w * 0.22, t + h * 0.84),
                ],
                s_acc,
            );
            for y_f in [0.28, 0.54, 0.80] {
                p.line_segment(
                    [
                        pos2(l + w * 0.22, t + h * y_f),
                        pos2(l + w * 0.84, t + h * y_f),
                    ],
                    s,
                );
            }
        }
        IconKind::QuickView => {
            p.rect_stroke(
                Rect::from_min_max(
                    pos2(l + w * 0.10, t + h * 0.18),
                    pos2(l + w * 0.90, t + h * 0.82),
                ),
                1.5,
                s_thin,
            );
            p.line_segment([pos2(cx, t + h * 0.18), pos2(cx, t + h * 0.82)], s_thin);
            p.circle_stroke(pos2(l + w * 0.70, cy), w * 0.12, s_acc);
        }
        IconKind::HiddenFiles => {
            // Dashed eye / dotfile icon
            p.circle_filled(pos2(l + w * 0.24, cy), 1.6, accent);
            p.line_segment(
                [pos2(l + w * 0.40, cy - 3.0), pos2(l + w * 0.86, cy - 3.0)],
                s,
            );
            p.line_segment(
                [pos2(l + w * 0.40, cy + 3.0), pos2(l + w * 0.76, cy + 3.0)],
                s_thin,
            );
        }
        IconKind::FindFiles => {
            let c = pos2(l + w * 0.42, t + h * 0.42);
            p.circle_stroke(c, w * 0.28, s);
            p.line_segment(
                [
                    pos2(l + w * 0.62, t + h * 0.62),
                    pos2(l + w * 0.88, t + h * 0.88),
                ],
                Stroke::new(1.7_f32, fg),
            );
        }
        IconKind::Duplicates => {
            let r1 = Rect::from_min_max(
                pos2(l + w * 0.14, t + h * 0.14),
                pos2(l + w * 0.64, t + h * 0.68),
            );
            let r2 = Rect::from_min_max(
                pos2(l + w * 0.36, t + h * 0.32),
                pos2(l + w * 0.86, t + h * 0.86),
            );
            p.rect_stroke(r1, 1.2, s_thin);
            p.rect_stroke(r2, 1.2, s_acc);
        }
        IconKind::MultiRename => {
            p.line_segment(
                [
                    pos2(l + w * 0.14, t + h * 0.84),
                    pos2(l + w * 0.74, t + h * 0.24),
                ],
                s_acc,
            );
            p.line_segment(
                [
                    pos2(l + w * 0.62, t + h * 0.14),
                    pos2(l + w * 0.86, t + h * 0.38),
                ],
                s,
            );
            p.line_segment(
                [
                    pos2(l + w * 0.14, t + h * 0.84),
                    pos2(l + w * 0.32, t + h * 0.82),
                ],
                s,
            );
            p.line_segment(
                [
                    pos2(l + w * 0.14, t + h * 0.26),
                    pos2(l + w * 0.46, t + h * 0.26),
                ],
                s_thin,
            );
        }
        IconKind::SyncDirs => {
            p.line_segment(
                [
                    pos2(l + w * 0.16, t + h * 0.30),
                    pos2(l + w * 0.82, t + h * 0.30),
                ],
                s,
            );
            p.line_segment(
                [
                    pos2(l + w * 0.64, t + h * 0.14),
                    pos2(l + w * 0.82, t + h * 0.30),
                ],
                s,
            );
            p.line_segment(
                [
                    pos2(l + w * 0.84, t + h * 0.70),
                    pos2(l + w * 0.18, t + h * 0.70),
                ],
                s_acc,
            );
            p.line_segment(
                [
                    pos2(l + w * 0.36, t + h * 0.86),
                    pos2(l + w * 0.18, t + h * 0.70),
                ],
                s_acc,
            );
            p.line_segment([pos2(cx, t + h * 0.14), pos2(cx, t + h * 0.86)], s_thin);
        }
        IconKind::CompareDiff => {
            p.rect_stroke(
                Rect::from_min_max(
                    pos2(l + w * 0.10, t + h * 0.16),
                    pos2(l + w * 0.46, t + h * 0.84),
                ),
                1.0,
                s_thin,
            );
            p.rect_stroke(
                Rect::from_min_max(
                    pos2(l + w * 0.54, t + h * 0.16),
                    pos2(l + w * 0.90, t + h * 0.84),
                ),
                1.0,
                s_thin,
            );
            p.line_segment(
                [
                    pos2(l + w * 0.18, t + h * 0.42),
                    pos2(l + w * 0.38, t + h * 0.42),
                ],
                Stroke::new(1.5_f32, Color32::from_rgb(248, 113, 113)),
            );
            p.line_segment(
                [
                    pos2(l + w * 0.62, t + h * 0.58),
                    pos2(l + w * 0.82, t + h * 0.58),
                ],
                Stroke::new(1.5_f32, Color32::from_rgb(52, 211, 153)),
            );
        }
        IconKind::Pack => {
            p.rect_stroke(
                Rect::from_min_max(
                    pos2(l + w * 0.16, t + h * 0.32),
                    pos2(l + w * 0.84, t + h * 0.88),
                ),
                1.5,
                s,
            );
            p.line_segment([pos2(cx, t + h * 0.10), pos2(cx, t + h * 0.56)], s_acc);
            p.line_segment(
                [pos2(cx, t + h * 0.56), pos2(l + w * 0.34, t + h * 0.40)],
                s_acc,
            );
            p.line_segment(
                [pos2(cx, t + h * 0.56), pos2(l + w * 0.66, t + h * 0.40)],
                s_acc,
            );
        }
        IconKind::Unpack => {
            p.rect_stroke(
                Rect::from_min_max(
                    pos2(l + w * 0.16, t + h * 0.36),
                    pos2(l + w * 0.84, t + h * 0.88),
                ),
                1.5,
                s,
            );
            p.line_segment([pos2(cx, t + h * 0.58), pos2(cx, t + h * 0.12)], s_acc);
            p.line_segment(
                [pos2(cx, t + h * 0.12), pos2(l + w * 0.34, t + h * 0.28)],
                s_acc,
            );
            p.line_segment(
                [pos2(cx, t + h * 0.12), pos2(l + w * 0.66, t + h * 0.28)],
                s_acc,
            );
        }
        IconKind::Checksum => {
            // Crisp # hash symbol
            p.line_segment(
                [
                    pos2(l + w * 0.34, t + h * 0.16),
                    pos2(l + w * 0.26, t + h * 0.84),
                ],
                s,
            );
            p.line_segment(
                [
                    pos2(l + w * 0.72, t + h * 0.16),
                    pos2(l + w * 0.64, t + h * 0.84),
                ],
                s,
            );
            p.line_segment(
                [
                    pos2(l + w * 0.16, t + h * 0.38),
                    pos2(l + w * 0.84, t + h * 0.38),
                ],
                s_acc,
            );
            p.line_segment(
                [
                    pos2(l + w * 0.14, t + h * 0.64),
                    pos2(l + w * 0.82, t + h * 0.64),
                ],
                s_acc,
            );
        }
        IconKind::Attributes => {
            // Sliders / permissions
            for (y_f, knob_x) in [(0.26, 0.36), (0.52, 0.68), (0.78, 0.46)] {
                p.line_segment(
                    [
                        pos2(l + w * 0.14, t + h * y_f),
                        pos2(l + w * 0.86, t + h * y_f),
                    ],
                    s_thin,
                );
                p.circle_filled(pos2(l + w * knob_x, t + h * y_f), 2.2, accent);
            }
        }
        IconKind::EncodeDecode => {
            // 01 / Base64 brackets
            p.add(egui::Shape::line(
                vec![
                    pos2(l + w * 0.30, t + h * 0.18),
                    pos2(l + w * 0.16, t + h * 0.18),
                    pos2(l + w * 0.16, t + h * 0.82),
                    pos2(l + w * 0.30, t + h * 0.82),
                ],
                s,
            ));
            p.add(egui::Shape::line(
                vec![
                    pos2(l + w * 0.70, t + h * 0.18),
                    pos2(l + w * 0.84, t + h * 0.18),
                    pos2(l + w * 0.84, t + h * 0.82),
                    pos2(l + w * 0.70, t + h * 0.82),
                ],
                s,
            ));
            p.circle_stroke(pos2(l + w * 0.42, cy), w * 0.10, s_acc);
            p.line_segment(
                [
                    pos2(l + w * 0.62, t + h * 0.32),
                    pos2(l + w * 0.62, t + h * 0.68),
                ],
                s_acc,
            );
        }
        IconKind::Terminal => {
            p.rect_stroke(
                Rect::from_min_max(
                    pos2(l + w * 0.10, t + h * 0.16),
                    pos2(l + w * 0.90, t + h * 0.84),
                ),
                1.8,
                s_thin,
            );
            p.line_segment(
                [pos2(l + w * 0.24, t + h * 0.36), pos2(l + w * 0.44, cy)],
                s_acc,
            );
            p.line_segment(
                [pos2(l + w * 0.44, cy), pos2(l + w * 0.24, t + h * 0.64)],
                s_acc,
            );
            p.line_segment(
                [
                    pos2(l + w * 0.50, t + h * 0.64),
                    pos2(l + w * 0.76, t + h * 0.64),
                ],
                s,
            );
        }
        IconKind::Settings => {
            p.circle_stroke(r.center(), w * 0.18, s_acc);
            p.circle_stroke(r.center(), w * 0.36, s_thin);
        }
    }
}
