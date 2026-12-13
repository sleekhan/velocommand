use crate::core::archive::ArchiveFormat;
use crate::core::diff::{ComparisonEditor, FileDiffResult, SyncEntry};
use crate::core::duplicates::{DuplicateGroup, DuplicateQuery};
use crate::core::encode::EncodeFormat;
use crate::core::fs_meta::FileProperties;
use crate::core::multi_rename::{MultiRenameConfig, RenamePreviewItem};
use crate::core::operations::OverwritePolicy;
use crate::core::search::{SearchHit, SearchQuery};
use crate::core::tools::FileChecksums;
use crate::ui::remote::RemoteBrowser;
use std::path::PathBuf;

type SearchReply = (PathBuf, Result<Vec<SearchHit>, String>);

pub(super) fn dialog_window<'open>(
    ctx: &egui::Context,
    title: impl Into<egui::WidgetText>,
) -> egui::Window<'open> {
    egui::Window::new(title)
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(ctx.screen_rect().center())
}

pub enum ActiveDialog {
    CopyMove {
        is_move: bool,
        sources: Vec<PathBuf>,
        dest_dir: String,
        policy: OverwritePolicy,
        background: bool,
    },
    RenameInPlace {
        target: PathBuf,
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
        paths: Vec<PathBuf>,
        permanent: bool,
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
        worker: Option<std::sync::mpsc::Receiver<SearchReply>>,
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
    Preferences(Box<crate::ui::preferences::SettingsWindow>),
    About,
    Updates,
}

#[cfg(test)]
mod tests {
    use super::dialog_window;
    use egui::{pos2, vec2, Context, Event, Id, Modifiers, PointerButton, Rect};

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
}
