use crate::core::fs_entry::{display_filename, display_path};
use crate::core::archive::ArchiveFormat;
use crate::core::diff::{ComparisonEditor, FileDiffResult, SyncEntry};
use crate::core::duplicates::{DuplicateGroup, DuplicateQuery};
use crate::core::encode::EncodeFormat;
use crate::core::fs_entry::FileEntry;
use crate::core::fs_meta::FileProperties;
use crate::core::multi_rename::{MultiRenameConfig, RenamePreviewItem};
use crate::core::operations::OverwritePolicy;
use crate::core::search::{SearchHit, SearchQuery};
use crate::core::tools::FileChecksums;
use crate::core::transfer::ArchiveLocation;
use crate::i18n::{message, Lang};
use crate::ui::icons::{file_icon_kind, paint_icon, IconKind};
use crate::ui::remote::RemoteBrowser;
use crate::ui::theme::ThemePalette;
use std::path::PathBuf;

type RenamePreviewReply = Result<Vec<RenamePreviewItem>, String>;

pub(super) struct DialogWindow<'open> {
    window: egui::Window<'open>,
    has_close: bool,
}

impl<'open> DialogWindow<'open> {
    pub(super) fn id(mut self, id: egui::Id) -> Self {
        self.window = self.window.id(id);
        self
    }

    pub(super) fn open(mut self, open: &'open mut bool) -> Self {
        self.has_close = true;
        self.window = self.window.open(open);
        self
    }

    pub(super) fn collapsible(mut self, collapsible: bool) -> Self {
        self.window = self.window.collapsible(collapsible);
        self
    }

    pub(super) fn resizable(mut self, resizable: impl Into<egui::Vec2b>) -> Self {
        self.window = self.window.resizable(resizable);
        self
    }

    pub(super) fn auto_sized(mut self) -> Self {
        self.window = self.window.auto_sized();
        self
    }

    pub(super) fn default_size(mut self, default_size: impl Into<egui::Vec2>) -> Self {
        self.window = self.window.default_size(default_size);
        self
    }

    pub(super) fn default_width(mut self, default_width: f32) -> Self {
        self.window = self.window.default_width(default_width);
        self
    }

    pub(super) fn min_width(mut self, min_width: f32) -> Self {
        self.window = self.window.min_width(min_width);
        self
    }

    pub(super) fn max_width(mut self, max_width: f32) -> Self {
        self.window = self.window.max_width(max_width);
        self
    }

    pub(super) fn fixed_size(mut self, size: impl Into<egui::Vec2>) -> Self {
        self.window = self.window.fixed_size(size);
        self
    }

    pub(super) fn show<R>(
        self,
        ctx: &egui::Context,
        add_contents: impl FnOnce(&mut egui::Ui) -> R,
    ) -> Option<egui::InnerResponse<Option<R>>> {
        let has_close = self.has_close;
        let inner = self.window.show(ctx, add_contents);
        if has_close {
            if let Some(ref resp) = inner {
                paint_dialog_close_hover(ctx, resp.response.rect, resp.response.layer_id);
            }
        }
        inner
    }
}

fn paint_dialog_close_hover(ctx: &egui::Context, window_rect: egui::Rect, layer_id: egui::LayerId) {
    let style = ctx.style();
    let frame = egui::Frame::window(&style);
    let margin = frame.inner_margin;
    let heading_h = style
        .text_styles
        .get(&egui::TextStyle::Heading)
        .map_or(14.5, |f| f.size);
    let title_h = heading_h.max(style.spacing.interact_size.y);
    let close_center = egui::pos2(
        window_rect.right() - margin.right - title_h * 0.5,
        window_rect.top() + margin.top + title_h * 0.5,
    );
    let hit_rect = egui::Rect::from_center_size(close_center, egui::vec2(title_h, title_h));

    let (hover_pos, primary_down) = ctx.input(|i| (i.pointer.hover_pos(), i.pointer.primary_down()));
    if hover_pos.is_some_and(|pos| hit_rect.contains(pos)) {
        let painter = ctx.layer_painter(layer_id);
        let pill_rect = egui::Rect::from_center_size(close_center, egui::vec2(20.0, 20.0));
        let bg = if primary_down {
            egui::Color32::from_rgb(190, 42, 42)
        } else {
            egui::Color32::from_rgb(224, 62, 62)
        };
        painter.rect_filled(pill_rect, 4.0, bg);
        let r = 4.2;
        let stroke = egui::Stroke::new(1.6_f32, egui::Color32::WHITE);
        painter.line_segment(
            [
                egui::pos2(close_center.x - r, close_center.y - r),
                egui::pos2(close_center.x + r, close_center.y + r),
            ],
            stroke,
        );
        painter.line_segment(
            [
                egui::pos2(close_center.x + r, close_center.y - r),
                egui::pos2(close_center.x - r, close_center.y + r),
            ],
            stroke,
        );
        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
    }
}

pub(super) fn dialog_window<'open>(
    ctx: &egui::Context,
    title: impl Into<String>,
) -> DialogWindow<'open> {
    DialogWindow {
        window: egui::Window::new(egui::RichText::new(title.into()).strong())
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(ctx.screen_rect().center()),
        has_close: false,
    }
}

pub(super) fn dialog_buttons<R>(
    ui: &mut egui::Ui,
    add_buttons: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    ui.separator();
    ui.horizontal(add_buttons).inner
}

/// Renders a `TextEdit` and focuses it on the first frame it appears.
pub(super) fn focused_text_edit(
    ui: &mut egui::Ui,
    text_edit: egui::TextEdit<'_>,
) -> egui::Response {
    let id = ui.next_auto_id();
    let first_frame = ui.ctx().read_response(id).is_none();
    let output = text_edit.id(id).show(ui);
    if first_frame {
        output.response.request_focus();
    }
    output.response
}

/// Renders a `TextEdit`, focuses it on the first frame it appears, and selects `select_chars`
/// leading characters (e.g. full text or filename stem).
pub(super) fn focused_text_edit_selected(
    ui: &mut egui::Ui,
    text_edit: egui::TextEdit<'_>,
    select_chars: usize,
) -> egui::Response {
    let id = ui.next_auto_id();
    let first_frame = ui.ctx().read_response(id).is_none();
    let mut output = text_edit.id(id).show(ui);
    if first_frame {
        output.response.request_focus();
        if select_chars > 0 {
            output.state.cursor.set_char_range(Some(
                egui::text::CCursorRange::two(
                    egui::text::CCursor::new(0),
                    egui::text::CCursor::new(select_chars),
                ),
            ));
            output.state.store(ui.ctx(), output.response.id);
        }
    }
    output.response
}

pub(super) fn stem_char_len(text: &str) -> usize {
    if let Some(dot) = text.rfind('.') {
        if dot > 0 && dot + 1 < text.len() {
            return text[..dot].chars().count();
        }
    }
    text.chars().count()
}

pub(super) fn confirm_button(
    ui: &mut egui::Ui,
    enabled: bool,
    text: impl Into<egui::WidgetText>,
) -> bool {
    // The Enter that opens a dialog must not also confirm it.
    let already_visible = ui.ctx().read_response(ui.next_auto_id()).is_some();
    let button = ui.add_enabled(enabled, egui::Button::new(text).shortcut_text("↵"));
    if button.clicked() {
        return true;
    }
    if !button.enabled() || !already_visible {
        return false;
    }

    let focused = ui.memory(|memory| memory.focused());
    if focused
        .filter(|id| *id != button.id)
        .and_then(|id| ui.ctx().read_response(id))
        .is_some_and(|focused| focused.layer_id == button.layer_id)
    {
        return false;
    }

    ui.input_mut(|input| {
        let mut confirm = false;
        input.events.retain(|event| {
            let enter = matches!(
                event,
                egui::Event::Key {
                    key: egui::Key::Enter,
                    pressed: true,
                    repeat: false,
                    modifiers,
                    ..
                } if *modifiers == egui::Modifiers::NONE
            );
            confirm |= enter;
            !enter
        });
        confirm
    })
}

pub struct FileTarget {
    pub path: PathBuf,
    icon: IconKind,
}

impl From<&FileEntry> for FileTarget {
    fn from(entry: &FileEntry) -> Self {
        Self {
            path: entry.path.clone(),
            icon: file_icon_kind(
                false,
                entry.is_dir,
                entry.is_symlink,
                entry.is_archive,
                &entry.extension,
            ),
        }
    }
}

pub(super) fn target_list(
    ui: &mut egui::Ui,
    targets: &[FileTarget],
    lang: Lang,
    palette: &ThemePalette,
) {
    ui.strong(message(
        lang,
        "{0} items selected",
        &[&targets.len().to_string()],
    ));
    egui::Frame::none()
        .stroke(egui::Stroke::new(1.0_f32, palette.border))
        .rounding(6.0)
        .inner_margin(5.0)
        .show(ui, |ui| {
            ui.set_min_width(380.0);
            egui::ScrollArea::vertical()
                .max_height(174.0)
                .auto_shrink([false, true])
                .show_rows(ui, 35.0, targets.len(), |ui, rows| {
                    for index in rows {
                        let target = &targets[index];
                        egui::Frame::none()
                            .fill(palette.alt_row_bg)
                            .rounding(4.0)
                            .inner_margin(egui::Margin::symmetric(7.0, 2.0))
                            .show(ui, |ui| {
                                ui.set_min_height(31.0);
                                ui.set_min_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    let (rect, _) = ui.allocate_exact_size(
                                        egui::Vec2::splat(23.0),
                                        egui::Sense::hover(),
                                    );
                                    paint_icon(
                                        ui.painter(),
                                        rect,
                                        target.icon,
                                        palette.file_fg,
                                        palette.accent,
                                    );
                                    ui.vertical(|ui| {
                                        let raw_name = target
                                            .path
                                            .file_name()
                                            .unwrap_or(target.path.as_os_str())
                                            .to_string_lossy();
                                        let name = display_filename(&raw_name);
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(name.as_ref()).strong(),
                                            )
                                            .truncate(),
                                        );
                                        if let Some(parent) = target.path.parent() {
                                            let parent_str = parent.to_string_lossy();
                                            let parent_disp = display_filename(&parent_str);
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(parent_disp.as_ref())
                                                    .small()
                                                    .color(palette.muted_fg),
                                                )
                                                .truncate(),
                                            );
                                        }
                                    });
                                });
                            })
                            .response
                            .on_hover_text(display_path(&target.path));
                    }
                });
        });
}

pub enum ActiveDialog {
    CopyMove {
        is_move: bool,
        sources: Vec<FileTarget>,
        source_archive: Option<ArchiveLocation>,
        dest_dir: String,
        dest_archive: Option<(ArchiveLocation, String)>,
        policy: OverwritePolicy,
        background: bool,
    },
    RenameInPlace {
        target: PathBuf,
        archive_path: Option<PathBuf>,
        new_name: String,
    },
    NewFolder {
        base_dir: PathBuf,
        name: String,
    },
    NewFile {
        base_dir: PathBuf,
        name: String,
    },
    DeleteConfirm {
        paths: Vec<FileTarget>,
        archive_path: Option<PathBuf>,
        permanent: bool,
    },
    RepackArchiveFile {
        edit_id: u64,
        archive_path: PathBuf,
        internal_path: String,
        display_name: String,
        temp_file: PathBuf,
    },
    SelectPattern {
        select: bool,
        pattern: String,
    },
    MultiRename {
        paths: Vec<PathBuf>,
        config: MultiRenameConfig,
        preview: Vec<RenamePreviewItem>,
        preview_error: Option<String>,
        preview_worker: Option<std::sync::mpsc::Receiver<RenamePreviewReply>>,
        preview_dirty: bool,
        last_undo: Vec<(PathBuf, PathBuf)>,
        preset_name: String,
    },
    FindFiles {
        query: SearchQuery,
        min_kb: String,
        max_kb: String,
        min_date: String,
        max_date: String,
        hits: Vec<SearchHit>,
        results_root: PathBuf,
        searched: bool,
        error: Option<String>,
    },
    DuplicateFiles {
        query: DuplicateQuery,
        min_kb: String,
        groups: Vec<DuplicateGroup>,
        searched: bool,
        error: Option<String>,
    },
    NetworkShare {
        address: String,
    },
    CompareFiles {
        result: FileDiffResult,
        only_diffs: bool,
        editor: Option<ComparisonEditor>,
        error: Option<String>,
    },
    SyncDirs {
        left_dir: PathBuf,
        right_dir: PathBuf,
        recursive: bool,
        by_content: bool,
        empty_dirs: bool,
        entries: Vec<SyncEntry>,
        compared: bool,
        show_equal: bool,
        error: Option<String>,
    },
    PackArchive {
        sources: Vec<PathBuf>,
        output_path: String,
        format: ArchiveFormat,
    },
    UnpackArchive {
        archive_path: PathBuf,
        dest_dir: String,
        current_dir: PathBuf,
        opposite_dir: PathBuf,
        create_subfolder: bool,
    },
    Checksums {
        results: Vec<FileChecksums>,
        verify_input: String,
    },
    SplitFile {
        source: PathBuf,
        dest_dir: String,
        chunk_mb: String,
    },
    CombineFiles {
        first_part: PathBuf,
        dest_file: String,
    },
    Hotlist {
        new_title: String,
        new_path: String,
    },
    History {
        entries: Vec<PathBuf>,
    },
    Properties {
        props: FileProperties,
    },
    Attributes {
        paths: Vec<PathBuf>,
        mode: u32,
        mode_text: String,
        recursive: bool,
    },
    EncodeDecode {
        source: PathBuf,
        dest: String,
        format: EncodeFormat,
        decoding: bool,
        error: Option<String>,
    },
    UserCommands {
        new_title: String,
        new_command: String,
    },
    SelectionFile {
        save: bool,
        path: String,
    },
    FileList {
        dir: PathBuf,
        entries: Vec<crate::core::fs_entry::FileEntry>,
        text: String,
        dest: String,
        csv: bool,
        detail: bool,
        full_paths: bool,
        include_files: bool,
        include_dirs: bool,
        copied: bool,
    },
    Comment {
        dir: PathBuf,
        name: String,
        text: String,
        error: Option<String>,
    },
    RemoteBrowser(RemoteBrowser),
    VeloDrop(Box<crate::ui::velodrop::VeloDropDialog>),
    WebDev(Box<crate::ui::webdev::WebDevDialog>),
    Preferences(Box<crate::ui::preferences::SettingsWindow>),
    About,
    Updates,
}

#[cfg(test)]
mod tests {
    use super::{
        confirm_button, dialog_window, focused_text_edit, focused_text_edit_selected,
        stem_char_len,
    };
    use egui::{pos2, vec2, Context, Event, Id, Key, Modifiers, PointerButton, Rect};

    #[test]
    fn focused_text_edit_focuses_on_open_and_accepts_typing_and_enter() {
        let ctx = Context::default();
        let mut name = String::new();
        let render = |name: &mut String, events| {
            let mut has_focus = false;
            let mut confirmed = false;
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    dialog_window(ctx, "New Folder").show(ctx, |ui| {
                        let resp = focused_text_edit(ui, egui::TextEdit::singleline(name));
                        has_focus = resp.has_focus();
                        confirmed = confirm_button(ui, true, "Create");
                    });
                },
            );
            (has_focus, confirmed)
        };

        // First frame requests focus for the next frame.
        render(&mut name, vec![]);
        // Second frame has focus and receives typed text immediately.
        let (has_focus, confirmed) = render(&mut name, vec![Event::Text("docs".into())]);
        assert!(has_focus);
        assert_eq!(name, "docs");
        assert!(!confirmed);

        // Pressing Enter confirms the dialog.
        let (_, confirmed) = render(
            &mut name,
            vec![Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert!(confirmed);
    }

    #[test]
    fn focused_text_edit_selected_replaces_filename_stem_on_type() {
        assert_eq!(stem_char_len("report.pdf"), 6);
        assert_eq!(stem_char_len(".gitignore"), 10);
        assert_eq!(stem_char_len("README"), 6);
        assert_eq!(stem_char_len("문서.txt"), 2);

        let ctx = Context::default();
        let mut name = String::from("report.pdf");
        let render = |name: &mut String, events| {
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    dialog_window(ctx, "Rename").show(ctx, |ui| {
                        let len = stem_char_len(name);
                        focused_text_edit_selected(ui, egui::TextEdit::singleline(name), len);
                    });
                },
            );
        };

        render(&mut name, vec![]);
        render(&mut name, vec![Event::Text("summary".into())]);
        assert_eq!(name, "summary.pdf");
    }

    #[test]
    fn enter_confirms_an_open_dialog_and_respects_other_controls() {
        let ctx = Context::default();
        let field = Id::new("test_name");
        let key = |modifiers, repeat| Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat,
            modifiers,
        };
        let mut name = String::from("sample");
        let mut cancel_id = None;
        let mut render = |events, enabled, focus_field, focus_cancel| {
            let mut action = (false, false);
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    if focus_field {
                        ctx.memory_mut(|memory| memory.request_focus(field));
                    }
                    if let Some(id) = cancel_id.filter(|_| focus_cancel) {
                        ctx.memory_mut(|memory| memory.request_focus(id));
                    }
                    dialog_window(ctx, "Confirmation").show(ctx, |ui| {
                        ui.add(egui::TextEdit::singleline(&mut name).id(field));
                        action.0 = confirm_button(ui, enabled, "Confirm");
                        let cancel = ui.button("Cancel");
                        cancel_id = Some(cancel.id);
                        action.1 = cancel.clicked();
                    });
                },
            );
            action
        };

        let enter = || vec![key(Modifiers::NONE, false)];
        assert_eq!(render(enter(), true, false, false), (false, false));
        // Release Enter between independent key presses.
        let release = || {
            vec![Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: false,
                repeat: false,
                modifiers: Modifiers::NONE,
            }]
        };
        render(release(), true, false, false);
        assert_eq!(render(enter(), true, false, false), (true, false));
        render(release(), true, false, false);
        assert_eq!(render(enter(), true, true, false), (true, false));
        render(release(), true, false, false);
        assert_eq!(render(enter(), false, false, false), (false, false));
        render(release(), true, false, false);
        assert_eq!(render(enter(), true, false, true), (false, true));
    }

    #[test]
    fn dialogs_start_centered_and_reopen_where_they_were_moved() {
        let ctx = Context::default();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 700.0));
        let id = Id::new("dialog_position");
        let render = |title, visible, events| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    if visible {
                        dialog_window(ctx, title)
                            .id(id)
                            .default_size([360.0, 180.0])
                            .show(ctx, |ui| {
                                ui.label("Dialog content");
                            });
                    }
                },
            );
            ctx.memory(|memory| memory.area_rect(id)).unwrap()
        };

        render("First title", true, vec![]);
        let original = render("First title", true, vec![]);
        assert!((original.center() - screen.center()).length() < 2.0);

        let grab = pos2(original.center().x, original.top() + 12.0);
        let moved = grab + vec2(120.0, 70.0);
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        render(
            "First title",
            true,
            vec![Event::PointerMoved(grab), button(grab, true)],
        );
        render("First title", true, vec![Event::PointerMoved(moved)]);
        let dragged = render("First title", true, vec![button(moved, false)]);
        assert!((dragged.center() - original.center() - vec2(120.0, 70.0)).length() < 2.0);
        render("First title", false, vec![]);
        let reopened = render("Renamed title", true, vec![]);
        assert_eq!(reopened.center(), dragged.center());
    }

    #[test]
    fn close_button_hover_highlights_the_window_x() {
        let ctx = Context::default();
        let palette = crate::ui::theme::palette_by_name("Windows Gray");
        crate::ui::theme::apply_theme(&ctx, &palette);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        let mut open = true;
        let run_frame = |open: &mut bool, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    dialog_window(ctx, "Test Dialog")
                        .open(open)
                        .collapsible(false)
                        .resizable(false)
                        .show(ctx, |ui| {
                            ui.label("Body");
                        });
                },
            )
        };
        let _ = run_frame(&mut open, vec![]);
        let out = run_frame(&mut open, vec![]);
        let win_rect = ctx
            .memory(|m| m.area_rect(egui::Id::new("Test Dialog")))
            .unwrap();
        // Find egui's diagonal close 'X' line segment
        let x_center = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::LineSegment { points: [a, b], .. }
                    if (a.x - b.x).abs() > 3.0 && (a.y - b.y).abs() > 3.0 =>
                {
                    Some(egui::pos2((a.x + b.x) * 0.5, (a.y + b.y) * 0.5))
                }
                _ => None,
            })
            .expect("window should render an X close button");

        let hovered = run_frame(&mut open, vec![Event::PointerMoved(x_center)]);
        let pill = hovered
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Rect(r) if r.fill == egui::Color32::from_rgb(224, 62, 62) => {
                    Some(r.rect)
                }
                _ => None,
            })
            .unwrap_or_else(|| {
                panic!("hovering X at {x_center:?} inside {win_rect:?} did not paint red pill")
            });
        let dist = (pill.center() - x_center).length();
        assert!(
            dist <= 0.5,
            "hover pill center {:?} too far from X center {:?} (dist={dist:.2})",
            pill.center(),
            x_center
        );
    }
}
