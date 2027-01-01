use crate::core::archive::{self, ArchiveFormat};
use crate::core::cancel::{Cancellation, CANCELLED};
use crate::core::comments;
use crate::core::diff::{self, DiffTag, SyncAction, SyncStatus};
use crate::core::duplicates::{self, DuplicateQuery};
use crate::core::encode::{self, EncodeFormat};
use crate::core::file_list::{self, FileListOptions};
use crate::core::fs_entry::{
    discover_volumes, display_filename, display_path, format_size, is_supported_archive_path,
    PaneViewMode, SortField, SortOrder, VolumeShortcut,
};
use crate::core::fs_meta;
use crate::core::multi_rename::{self, MultiRenameConfig, RenameCase};
use crate::core::operations::{self, CopyMeter, OverwritePolicy};
use crate::core::search::{self, SearchQuery};
use crate::core::tools;
use crate::core::transfer::{run_transfer_with_progress, ArchiveLocation, TransferKind, TransferQueue, TransferState};
use crate::i18n::{tr, Lang};
use crate::platform::macos_bridge;
use crate::storage::config::{
    load_config, save_config, AppConfig, BookmarkEntry, RenamePreset, UserCommand,
};
use crate::storage::shortcuts::ShortcutAction;
use crate::ui::dialogs::{
    confirm_button, dialog_buttons, dialog_window, focused_text_edit, focused_text_edit_selected,
    stem_char_len, target_list, ActiveDialog, FileTarget,
};
use crate::ui::fonts::load_fonts;
use crate::ui::startup;
use crate::ui::preferences::SettingsWindow;
use crate::ui::icons::{
    file_icon_kind, mini_icon_btn, paint_icon, pane_view_icon_btn, toolbar_icon_btn, IconKind,
};
use crate::ui::pane::{ActivatedEntry, PaneSide, PaneState, RemoteContext, TabState};
use crate::ui::remote::{ActiveRemote, ConnectedRemote};
use crate::ui::theme::{apply_theme, file_list_palette, interface_palette, ThemePalette, THEME_NAMES};
use crate::ui::thumbnails::{supports_thumbnail, ThumbnailCache};
use crate::ui::viewer::FileViewerState;
use egui::{Color32, Key, RichText, Sense, Stroke};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant, SystemTime};

type WorkResult = Box<dyn FnOnce(&mut VeloCommandApp) + Send>;

struct ForegroundWork {
    label: &'static str,
    result: Receiver<WorkResult>,
    progress: Receiver<operations::CopyProgress>,
    latest: Option<operations::CopyProgress>,
    cancel: Cancellation,
}

struct ThumbnailMarquee {
    side: PaneSide,
    visible: Rc<[usize]>,
    origin: egui::Vec2,
    initial_selection: HashSet<String>,
}

struct ArrowSelection {
    visible: Rc<[usize]>,
    anchor: usize,
    end: usize,
    initial: HashSet<String>,
    select: bool,
    shift: bool,
}

struct FileDrag {
    side: PaneSide,
    paths: Vec<PathBuf>,
    external_armed: bool,
}

struct TrackedArchiveEdit {
    id: u64,
    archive_path: PathBuf,
    internal_path: String,
    display_name: String,
    _temp_dir: tempfile::TempDir,
    temp_file: PathBuf,
    last_modified: Option<SystemTime>,
    last_len: u64,
    writable: bool,
}

pub struct VeloCommandApp {
    config: AppConfig,
    lang: Lang,
    palette: ThemePalette,
    left: PaneState,
    right: PaneState,
    active_side: PaneSide,
    volumes: Vec<VolumeShortcut>,
    volume_load: Option<Receiver<Vec<VolumeShortcut>>>,
    font_load: Option<Receiver<egui::FontDefinitions>>,
    first_frame_started: Option<Instant>,
    quick_view: bool,
    quick_viewer: FileViewerState,
    lister_open: bool,
    lister: FileViewerState,
    dialog: Option<ActiveDialog>,
    foreground_work: Option<ForegroundWork>,
    updates: super::updates::UpdateCheck,
    update_notice_pending: bool,
    cmd_input: String,
    cmd_output: String,
    show_cmd_output: bool,
    status_message: String,
    delegate_attached: bool,
    config_dirty: bool,
    thumbnails: ThumbnailCache,
    focus_filter: Option<PaneSide>,
    op_log: Vec<String>,
    show_op_log: bool,
    transfers: TransferQueue,
    show_transfers: bool,
    tree_cache: HashMap<PathBuf, Vec<PathBuf>>,
    tree_expanded: HashSet<(PaneSide, PathBuf)>,
    file_drag: Option<FileDrag>,
    thumbnail_marquee: Option<ThumbnailMarquee>,
    arrow_selection: Option<ArrowSelection>,
    menu_to_toggle: Option<ShortcutAction>,
    archive_edits: Vec<TrackedArchiveEdit>,
    next_archive_edit_id: u64,
    last_archive_edit_poll: Instant,
    remote_connections: Vec<ActiveRemote>,
    webdev_static: Option<crate::core::webdev::StaticServer>,
    webdev_command: Option<crate::core::webdev::CommandSession>,
    webdev_log: Vec<String>,
    webdev_detected_url: Option<String>,
}

impl VeloCommandApp {
    pub fn new(cc: &eframe::CreationContext<'_>, initial_paths: Vec<PathBuf>) -> Self {
        macos_bridge::register_egui_context(cc.egui_ctx.clone());
        Self::with_config(&cc.egui_ctx, load_config(), initial_paths)
    }

    fn with_config(ctx: &egui::Context, config: AppConfig, initial_paths: Vec<PathBuf>) -> Self {
        let started = Instant::now();
        let lang = Lang::resolve(&config.language);
        let palette = interface_palette(&config, &config.theme);
        apply_theme(ctx, &palette);

        let mut left = PaneState::from_saved(&config.left_tabs, config.left_active_tab);
        let right = PaneState::from_saved(&config.right_tabs, config.right_active_tab);
        if let Some(first) = initial_paths.into_iter().next() {
            left.tab_mut().defer_open_path(first);
        }
        let font = config.font_family.clone();
        let font_load = startup::background(ctx, "fonts", move || load_fonts(Some(&font), lang));
        let volume_load = startup::background(ctx, "volumes", discover_volumes);
        startup::trace("app construction", started);
        let mut tree_expanded = HashSet::new();
        if let Some(home) = dirs::home_dir() {
            tree_expanded.insert((PaneSide::Left, home.clone()));
            tree_expanded.insert((PaneSide::Right, home));
        }
        let status_message = tr(lang, "VeloCommand ready").to_string();
        let mut updates = super::updates::UpdateCheck::default();
        if cfg!(target_os = "macos") && config.auto_check_updates {
            updates.start(ctx, &config.update_proxy, true);
        }

        Self {
            quick_view: config.quick_view_at_startup,
            config,
            lang,
            palette,
            left,
            right,
            active_side: PaneSide::Left,
            volumes: Vec::new(),
            volume_load: Some(volume_load),
            font_load: Some(font_load),
            first_frame_started: Some(started),
            quick_viewer: FileViewerState::default(),
            lister_open: false,
            lister: FileViewerState::default(),
            dialog: None,
            foreground_work: None,
            updates,
            update_notice_pending: false,
            cmd_input: String::new(),
            cmd_output: String::new(),
            show_cmd_output: false,
            status_message,
            delegate_attached: false,
            config_dirty: false,
            thumbnails: ThumbnailCache::default(),
            focus_filter: None,
            op_log: Vec::new(),
            show_op_log: false,
            transfers: TransferQueue::new(),
            show_transfers: false,
            tree_cache: HashMap::new(),
            tree_expanded,
            file_drag: None,
            thumbnail_marquee: None,
            arrow_selection: None,
            menu_to_toggle: None,
            archive_edits: Vec::new(),
            next_archive_edit_id: 1,
            last_archive_edit_poll: Instant::now(),
            remote_connections: Vec::new(),
            webdev_static: None,
            webdev_command: None,
            webdev_log: Vec::new(),
            webdev_detected_url: None,
        }
    }

    fn t(&self, key: &'static str) -> &'static str {
        tr(self.lang, key)
    }

    fn run_work<T: Send + 'static>(
        &mut self,
        ctx: &egui::Context,
        label: &'static str,
        job: impl FnOnce(Sender<operations::CopyProgress>) -> T + Send + 'static,
        apply: impl FnOnce(&mut Self, T) + Send + 'static,
    ) {
        self.start_work(ctx, label, Cancellation::default(), move |progress, _| job(progress), apply);
    }

    fn run_cancellable_work<T: Send + 'static>(
        &mut self,
        ctx: &egui::Context,
        label: &'static str,
        job: impl FnOnce(Sender<operations::CopyProgress>, Cancellation) -> T + Send + 'static,
        apply: impl FnOnce(&mut Self, T) + Send + 'static,
    ) {
        self.start_work(ctx, label, Cancellation::new(), job, apply);
    }

    fn start_work<T: Send + 'static>(
        &mut self,
        ctx: &egui::Context,
        label: &'static str,
        cancel: Cancellation,
        job: impl FnOnce(Sender<operations::CopyProgress>, Cancellation) -> T + Send + 'static,
        apply: impl FnOnce(&mut Self, T) + Send + 'static,
    ) {
        if self.foreground_work.is_some() {
            return;
        }
        let (sender, progress) = mpsc::channel();
        let worker_cancel = cancel.clone();
        let result = startup::background(ctx, label, move || {
            let value = job(sender, worker_cancel);
            Box::new(move |app: &mut Self| apply(app, value)) as WorkResult
        });
        ctx.memory_mut(|memory| {
            if let Some(focused) = memory.focused() {
                memory.surrender_focus(focused);
            }
        });
        self.foreground_work = Some(ForegroundWork {
            label,
            result,
            progress,
            latest: None,
            cancel,
        });
    }

    fn poll_work(&mut self) {
        let Some(work) = &mut self.foreground_work else {
            return;
        };
        if let Some(progress) = work.progress.try_iter().last() {
            work.latest = Some(progress);
        }
        match work.result.try_recv() {
            Ok(apply) => {
                self.foreground_work = None;
                apply(self);
            }
            Err(TryRecvError::Disconnected) => {
                self.foreground_work = None;
                self.status_message = self.t("Operation interrupted.").into();
            }
            Err(TryRecvError::Empty) => {}
        }
    }

    fn run_file_work(
        &mut self,
        ctx: &egui::Context,
        label: &'static str,
        job: impl FnOnce(Sender<operations::CopyProgress>, Cancellation) -> Result<String, String> + Send + 'static,
    ) {
        self.run_cancellable_work(ctx, label, job, |app, result| {
            match result {
                Ok(message) => {
                    app.status_message = message;
                    app.log_op(app.status_message.clone());
                }
                Err(error) if error == CANCELLED => app.status_message = app.t(CANCELLED).into(),
                Err(error) => app.status_message = error,
            }
            app.refresh_both();
        });
    }

    fn render_work(&self, ctx: &egui::Context) {
        let Some(work) = &self.foreground_work else {
            return;
        };
        let screen = ctx.screen_rect();
        let progress = work
            .latest
            .as_ref()
            .filter(|progress| progress.total_bytes > 0 || progress.total_items > 0);
        let can_cancel = work.cancel.is_enabled();
        egui::Area::new(egui::Id::new("operation_progress"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                ui.allocate_rect(screen, Sense::click_and_drag());
                ui.painter().rect_filled(screen, 0.0, Color32::from_black_alpha(110));
                let height = if can_cancel && progress.is_some() { 156.0 } else { 112.0 };
                let content = egui::Rect::from_center_size(screen.center(), egui::vec2(430.0, height));
                let mut card = ui.new_child(egui::UiBuilder::new().max_rect(content));
                egui::Frame::popup(card.style()).inner_margin(16.0).show(&mut card, |ui| {
                    ui.set_width(398.0);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.heading(self.t(work.label));
                    });
                    ui.add_space(6.0);
                    if let Some(progress) = progress {
                        let ratio = if progress.total_bytes > 0 {
                            progress.processed_bytes as f64 / progress.total_bytes as f64
                        } else {
                            progress.processed_items as f64 / progress.total_items as f64
                        };
                        // Completion is confirmed by the worker, after the final file is committed.
                        ui.add(egui::ProgressBar::new(ratio.min(0.99) as f32).show_percentage());
                        if let Some((path, name)) = progress.current.as_deref()
                            .and_then(|path| path.file_name().map(|name| (path, name)))
                        {
                            ui.add(egui::Label::new(display_filename(&name.to_string_lossy()).as_ref()).truncate())
                                .on_hover_text(display_path(path));
                        }
                        if progress.total_bytes > 0 {
                            let processed = progress.processed_bytes.min(progress.total_bytes);
                            ui.small(format!("{} / {}", format_size(processed), format_size(progress.total_bytes)));
                        } else {
                            ui.small(format!("{} / {}", progress.processed_items.min(progress.total_items), progress.total_items));
                        }
                    }
                    if can_cancel {
                        ui.add_space(6.0);
                        ui.separator();
                        ui.add_space(4.0);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let cancelling = work.cancel.is_requested();
                            let label = if cancelling { self.t("Cancelling…") } else { self.t("Cancel") };
                            let button = egui::Button::new(label).min_size(egui::vec2(88.0, 28.0));
                            if ui.add_enabled(!cancelling, button).clicked() {
                                work.cancel.request();
                            }
                        });
                    }
                });
            });
        ctx.request_repaint_after(Duration::from_millis(50));
    }

    fn reload_fonts(&mut self, ctx: &egui::Context) {
        let font = self.config.font_family.clone();
        let lang = self.lang;
        self.font_load = Some(startup::background(ctx, "fonts", move || load_fonts(Some(&font), lang)));
    }

    fn active_pane(&self) -> &PaneState {
        match self.active_side {
            PaneSide::Left => &self.left,
            PaneSide::Right => &self.right,
        }
    }

    fn active_pane_mut(&mut self) -> &mut PaneState {
        match self.active_side {
            PaneSide::Left => &mut self.left,
            PaneSide::Right => &mut self.right,
        }
    }

    fn opposite_pane(&self) -> &PaneState {
        match self.active_side {
            PaneSide::Left => &self.right,
            PaneSide::Right => &self.left,
        }
    }

    fn opposite_pane_mut(&mut self) -> &mut PaneState {
        match self.active_side {
            PaneSide::Left => &mut self.right,
            PaneSide::Right => &mut self.left,
        }
    }

    fn pane_mut(&mut self, side: PaneSide) -> &mut PaneState {
        match side {
            PaneSide::Left => &mut self.left,
            PaneSide::Right => &mut self.right,
        }
    }

    fn focus_file_pane(&mut self, ctx: &egui::Context, side: PaneSide) {
        self.active_side = side;
        ctx.memory_mut(|memory| memory.request_focus(pane_focus_id(side)));
    }

    fn release_file_pane_focus(&self, ctx: &egui::Context) {
        ctx.memory_mut(|memory| memory.surrender_focus(pane_focus_id(self.active_side)));
    }

    fn refresh_both(&mut self) {
        let sh = self.config.show_hidden;
        let df = self.config.dirs_first;
        self.left.refresh_all(sh, df);
        self.right.refresh_all(sh, df);
        self.volumes = discover_volumes();
        self.tree_cache.clear();
        self.thumbnails.clear();
    }

    fn persist_config(&mut self) {
        self.config.left_tabs = self.left.tabs.iter().map(|t| t.to_saved()).collect();
        self.config.left_active_tab = self.left.active_tab;
        self.config.right_tabs = self.right.tabs.iter().map(|t| t.to_saved()).collect();
        self.config.right_active_tab = self.right.active_tab;
        save_config(&self.config);
        self.config_dirty = false;
    }

    /// Append a timestamped entry to the in-app operation log.
    fn log_op(&mut self, message: impl Into<String>) {
        let stamp = chrono::Local::now().format("%H:%M:%S");
        self.op_log.push(format!("[{}] {}", stamp, message.into()));
        if self.op_log.len() > 800 {
            self.op_log.drain(..self.op_log.len() - 800);
        }
    }

    fn snapshot_active_selection(&mut self) {
        self.active_pane_mut().tab_mut().snapshot_selection();
    }

    /// Execute a user-defined command in the active directory and capture its output.
    fn run_user_command(&mut self, ctx: &egui::Context, command: &str) {
        let command = command.trim();
        if !command.is_empty() {
            self.run_shell_command(ctx, command.to_owned(), true);
        }
    }

    fn run_shell_command(&mut self, ctx: &egui::Context, command: String, from_menu: bool) {
        let cwd = self.active_pane().tab().current_dir.clone();
        if from_menu {
            self.log_op(format!("User command in {}: {}", cwd.display(), command));
        }
        self.run_work(ctx, "Running command…", move |_| {
            let result = Command::new("/bin/zsh").arg("-lc").arg(&command).current_dir(cwd).output();
            (command, result)
        }, move |app, (command, result)| {
            match result {
                Ok(output) => {
                    let stdout = String::from_utf8_lossy(&output.stdout);
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    let stderr = if stderr.is_empty() { String::new() } else { format!("\n[stderr]\n{stderr}") };
                    app.cmd_output = format!("$ {command}\n{stdout}{stderr}");
                    app.show_cmd_output = true;
                    let label = if from_menu { "User command exited with {0}" } else { "Command exited with {0}" };
                    app.status_message = crate::i18n::message(app.lang, label, &[&output.status.to_string()]);
                    if from_menu {
                        app.log_op(format!("User command finished: {}", output.status));
                    } else {
                        app.cmd_input.clear();
                    }
                    app.refresh_both();
                }
                Err(error) => {
                    app.status_message = crate::i18n::message(app.lang, "Failed to run command: {0}", &[&error.to_string()]);
                    if from_menu {
                        app.log_op(format!("User command failed: {error}"));
                    }
                }
            }
        });
    }

    // ---- Core Actions ----

    fn find_remote(&self, id: u64) -> Option<ActiveRemote> {
        self.remote_connections.iter().find(|r| r.id == id).cloned()
    }

    fn mount_connected_remote(&mut self, connected: ConnectedRemote) {
        let side = self.active_side;
        let id = connected.remote.id;
        let label = connected.remote.label.clone();
        let host = connected.remote.host.clone();
        let port = connected.remote.port;
        self.remote_connections.push(connected.remote);
        let df = self.config.dirs_first;
        self.pane_mut(side).tab_mut().set_remote_listing(
            RemoteContext {
                connection_id: id,
                label,
                cwd: connected.cwd,
            },
            connected.entries,
            df,
        );
        self.status_message = crate::i18n::message(
            self.lang,
            "Connected to {0}:{1}",
            &[&host, &port.to_string()],
        );
        self.log_op(self.status_message.clone());
    }

    fn open_remote_in_pane(&mut self, ctx: &egui::Context, side: PaneSide, id: u64) {
        let Some(remote) = self.find_remote(id) else {
            return;
        };
        let session = remote.session.clone();
        let label = remote.label.clone();
        self.run_work(
            ctx,
            "Working…",
            move |_| {
                let mut guard = session
                    .lock()
                    .map_err(|_| "Remote session lock poisoned.".to_string())?;
                let cwd = guard.cwd();
                let entries = guard.list_current()?;
                Ok::<_, String>((cwd, entries))
            },
            move |app, result| match result {
                Ok((cwd, entries)) => {
                    let df = app.config.dirs_first;
                    app.pane_mut(side).tab_mut().set_remote_listing(
                        RemoteContext {
                            connection_id: id,
                            label,
                            cwd,
                        },
                        entries,
                        df,
                    );
                }
                Err(e) => app.status_message = e,
            },
        );
    }

    fn disconnect_remote(&mut self, id: u64) {
        let removed = self
            .remote_connections
            .iter()
            .position(|r| r.id == id)
            .map(|idx| self.remote_connections.remove(idx));
        let sh = self.config.show_hidden;
        let df = self.config.dirs_first;
        for tab in self.left.tabs.iter_mut().chain(self.right.tabs.iter_mut()) {
            if tab
                .remote_ctx
                .as_ref()
                .is_some_and(|r| r.connection_id == id)
            {
                tab.exit_remote(sh, df);
            }
        }
        if let Some(r) = removed {
            self.status_message = format!("Disconnected: {}", r.label);
            self.log_op(self.status_message.clone());
        }
    }

    fn remote_navigate(
        &mut self,
        ctx: &egui::Context,
        side: PaneSide,
        connection_id: u64,
        target: String,
    ) {
        let Some(remote) = self.find_remote(connection_id) else {
            return;
        };
        let session = remote.session.clone();
        let label = remote.label.clone();
        self.run_work(
            ctx,
            "Working…",
            move |_| {
                let mut guard = session
                    .lock()
                    .map_err(|_| "Remote session lock poisoned.".to_string())?;
                guard.change_dir(&target)?;
                let cwd = guard.cwd();
                let entries = guard.list_current()?;
                Ok::<_, String>((cwd, entries))
            },
            move |app, result| match result {
                Ok((cwd, entries)) => {
                    let df = app.config.dirs_first;
                    app.pane_mut(side).tab_mut().set_remote_listing(
                        RemoteContext {
                            connection_id,
                            label,
                            cwd,
                        },
                        entries,
                        df,
                    );
                }
                Err(e) => app.status_message = e,
            },
        );
    }

    fn remote_download_files(
        &mut self,
        ctx: &egui::Context,
        connection_id: u64,
        names: Vec<String>,
        dest_dir: PathBuf,
    ) {
        let Some(remote) = self.find_remote(connection_id) else {
            return;
        };
        let session = remote.session.clone();
        self.run_work(
            ctx,
            "Working…",
            move |_| {
                let mut guard = session
                    .lock()
                    .map_err(|_| "Remote session lock poisoned.".to_string())?;
                let mut downloaded = 0usize;
                let mut total_bytes = 0u64;
                for name in names {
                    let dest = dest_dir.join(&name);
                    let mut temp = tempfile::NamedTempFile::new_in(&dest_dir)
                        .map_err(|e| format!("Create temp file: {e}"))?;
                    let sz = guard.download_to(&name, temp.as_file_mut())?;
                    temp.persist(&dest)
                        .map_err(|e| format!("Save {}: {}", dest.display(), e.error))?;
                    downloaded += 1;
                    total_bytes += sz;
                }
                Ok::<_, String>((downloaded, total_bytes))
            },
            |app, result| match result {
                Ok((n, bytes)) => {
                    app.status_message = format!("Downloaded {} file(s) ({})", n, format_size(bytes));
                    app.log_op(app.status_message.clone());
                    app.refresh_both();
                }
                Err(e) => app.status_message = e,
            },
        );
    }

    fn remote_upload_files(
        &mut self,
        ctx: &egui::Context,
        connection_id: u64,
        sources: Vec<PathBuf>,
        remote_side: PaneSide,
    ) {
        let Some(remote) = self.find_remote(connection_id) else {
            return;
        };
        let session = remote.session.clone();
        let label = remote.label.clone();
        self.run_work(
            ctx,
            "Working…",
            move |_| {
                let mut guard = session
                    .lock()
                    .map_err(|_| "Remote session lock poisoned.".to_string())?;
                let mut uploaded = 0usize;
                for src in sources {
                    if !src.is_file() {
                        continue;
                    }
                    let name = src
                        .file_name()
                        .and_then(|s| s.to_str())
                        .ok_or_else(|| "Invalid UTF-8 file name.".to_string())?;
                    guard.upload(&src, name)?;
                    uploaded += 1;
                }
                let cwd = guard.cwd();
                let entries = guard.list_current()?;
                Ok::<_, String>((uploaded, cwd, entries))
            },
            move |app, result| match result {
                Ok((n, cwd, entries)) => {
                    let df = app.config.dirs_first;
                    app.pane_mut(remote_side).tab_mut().set_remote_listing(
                        RemoteContext {
                            connection_id,
                            label,
                            cwd,
                        },
                        entries,
                        df,
                    );
                    app.status_message = crate::i18n::message(
                        app.lang,
                        "Uploaded {0} file(s)",
                        &[&n.to_string()],
                    );
                    app.log_op(app.status_message.clone());
                }
                Err(e) => app.status_message = e,
            },
        );
    }

    fn remote_view_file(&mut self, ctx: &egui::Context, connection_id: u64, name: String) {
        let Some(remote) = self.find_remote(connection_id) else {
            return;
        };
        let session = remote.session.clone();
        let ctx_clone = ctx.clone();
        self.run_work(
            ctx,
            "Working…",
            move |_| {
                let mut guard = session
                    .lock()
                    .map_err(|_| "Remote session lock poisoned.".to_string())?;
                let dir = std::env::temp_dir().join("velocommand_remote_view");
                let _ = fs::create_dir_all(&dir);
                let out_path = dir.join(&name);
                let mut f = fs::File::create(&out_path).map_err(|e| e.to_string())?;
                guard.download_to(&name, &mut f)?;
                Ok::<_, String>(out_path)
            },
            move |app, result| match result {
                Ok(path) => {
                    app.lister.path = None;
                    app.lister.load_path(&ctx_clone, &path);
                    app.lister_open = true;
                }
                Err(e) => app.status_message = e,
            },
        );
    }

    fn remote_mkdir(
        &mut self,
        ctx: &egui::Context,
        side: PaneSide,
        connection_id: u64,
        name: String,
    ) {
        let Some(remote) = self.find_remote(connection_id) else {
            return;
        };
        let session = remote.session.clone();
        let label = remote.label.clone();
        self.run_work(
            ctx,
            "Working…",
            move |_| {
                let mut guard = session
                    .lock()
                    .map_err(|_| "Remote session lock poisoned.".to_string())?;
                guard.make_dir(name.trim())?;
                let cwd = guard.cwd();
                let entries = guard.list_current()?;
                Ok::<_, String>((cwd, entries))
            },
            move |app, result| match result {
                Ok((cwd, entries)) => {
                    let df = app.config.dirs_first;
                    app.pane_mut(side).tab_mut().set_remote_listing(
                        RemoteContext {
                            connection_id,
                            label,
                            cwd,
                        },
                        entries,
                        df,
                    );
                    app.status_message = "Created 1 folder(s)".to_string();
                }
                Err(e) => app.status_message = e,
            },
        );
    }

    fn remote_rename(
        &mut self,
        ctx: &egui::Context,
        side: PaneSide,
        connection_id: u64,
        from: String,
        to: String,
    ) {
        let Some(remote) = self.find_remote(connection_id) else {
            return;
        };
        let session = remote.session.clone();
        let label = remote.label.clone();
        let to_msg = to.clone();
        self.run_work(
            ctx,
            "Working…",
            move |_| {
                let mut guard = session
                    .lock()
                    .map_err(|_| "Remote session lock poisoned.".to_string())?;
                guard.rename(&from, to.trim())?;
                let cwd = guard.cwd();
                let entries = guard.list_current()?;
                Ok::<_, String>((cwd, entries))
            },
            move |app, result| match result {
                Ok((cwd, entries)) => {
                    let df = app.config.dirs_first;
                    app.pane_mut(side).tab_mut().set_remote_listing(
                        RemoteContext {
                            connection_id,
                            label,
                            cwd,
                        },
                        entries,
                        df,
                    );
                    app.status_message =
                        crate::i18n::message(app.lang, "Renamed to {0}", &[&to_msg]);
                }
                Err(e) => app.status_message = e,
            },
        );
    }

    fn remote_delete(
        &mut self,
        ctx: &egui::Context,
        side: PaneSide,
        connection_id: u64,
        items: Vec<(String, bool)>,
    ) {
        let Some(remote) = self.find_remote(connection_id) else {
            return;
        };
        let session = remote.session.clone();
        let label = remote.label.clone();
        let count = items.len();
        self.run_work(
            ctx,
            "Working…",
            move |_| {
                let mut guard = session
                    .lock()
                    .map_err(|_| "Remote session lock poisoned.".to_string())?;
                for (name, is_dir) in items {
                    if is_dir {
                        guard.remove_dir(&name)?;
                    } else {
                        guard.delete_file(&name)?;
                    }
                }
                let cwd = guard.cwd();
                let entries = guard.list_current()?;
                Ok::<_, String>((cwd, entries))
            },
            move |app, result| match result {
                Ok((cwd, entries)) => {
                    let df = app.config.dirs_first;
                    app.pane_mut(side).tab_mut().set_remote_listing(
                        RemoteContext {
                            connection_id,
                            label,
                            cwd,
                        },
                        entries,
                        df,
                    );
                    app.status_message = format!("Deleted {count} remote item(s)");
                }
                Err(e) => app.status_message = e,
            },
        );
    }

    fn action_view_lister(&mut self, ctx: &egui::Context) {
        let Some(entry) = self.active_pane().tab().current_entry().cloned() else {
            return;
        };
        if entry.is_parent {
            return;
        }
        if let Some(remote) = self.active_pane().tab().remote_ctx.clone() {
            if !entry.is_dir {
                self.remote_view_file(ctx, remote.connection_id, entry.name);
            }
            return;
        }
        if let Some(arc) = self.active_pane().tab().archive_ctx.clone() {
            if entry.is_dir {
                return;
            }
            let internal = entry.path.to_string_lossy().into_owned();
            self.lister.path = None;
            self.lister
                .load_archive_entry(ctx, &arc.archive_path, &internal);
            self.lister_open = true;
            return;
        }
        self.lister.path = None; // force reload
        self.lister.load_path(ctx, &entry.path);
        self.lister_open = true;
    }

    fn open_archive_entry_externally(
        &mut self,
        ctx: &egui::Context,
        archive_path: PathBuf,
        internal_path: String,
        display_name: String,
        in_editor: bool,
    ) {
        let arc_for_job = archive_path.clone();
        let internal_for_job = internal_path.clone();
        self.run_work(
            ctx,
            "Extracting archive…",
            move |_| archive::extract_entry_to_temp(&arc_for_job, &internal_for_job),
            move |app, result| match result {
                Ok((temp_dir, temp_file)) => {
                    let meta = fs::metadata(&temp_file).ok();
                    let last_modified = meta.as_ref().and_then(|m| m.modified().ok());
                    let last_len = meta.as_ref().map(|m| m.len()).unwrap_or(0);
                    let writable = archive::is_writable_archive(&archive_path);
                    if in_editor {
                        macos_bridge::open_in_editor(&temp_file, &app.config.external_editor);
                        let key = if writable {
                            "Opened in editor: {0}"
                        } else {
                            "Opened read-only copy in editor: {0}"
                        };
                        app.status_message =
                            crate::i18n::message(app.lang, key, &[&display_name]);
                    } else {
                        macos_bridge::open_with_default_app(&temp_file);
                        app.status_message = crate::i18n::message(
                            app.lang,
                            "Opened from archive: {0}",
                            &[&display_name],
                        );
                    }
                    app.log_op(app.status_message.clone());
                    app.archive_edits.retain(|e| {
                        !(e.archive_path == archive_path && e.internal_path == internal_path)
                    });
                    let id = app.next_archive_edit_id;
                    app.next_archive_edit_id += 1;
                    app.archive_edits.push(TrackedArchiveEdit {
                        id,
                        archive_path,
                        internal_path,
                        display_name,
                        _temp_dir: temp_dir,
                        temp_file,
                        last_modified,
                        last_len,
                        writable,
                    });
                }
                Err(error) => {
                    app.status_message = error;
                }
            },
        );
    }

    fn poll_archive_edits(&mut self, ctx: &egui::Context) {
        if self.archive_edits.is_empty() {
            return;
        }
        if self.archive_edits.iter().any(|e| e.writable) {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
        if self.last_archive_edit_poll.elapsed() < Duration::from_millis(800)
            || self.dialog.is_some()
            || self.foreground_work.is_some()
        {
            return;
        }
        self.last_archive_edit_poll = Instant::now();
        for edit in &self.archive_edits {
            if !edit.writable {
                continue;
            }
            if let Ok(meta) = fs::metadata(&edit.temp_file) {
                let mtime = meta.modified().ok();
                let len = meta.len();
                if mtime != edit.last_modified || len != edit.last_len {
                    self.dialog = Some(ActiveDialog::RepackArchiveFile {
                        edit_id: edit.id,
                        archive_path: edit.archive_path.clone(),
                        internal_path: edit.internal_path.clone(),
                        display_name: edit.display_name.clone(),
                        temp_file: edit.temp_file.clone(),
                    });
                    break;
                }
            }
        }
    }

    fn sync_archive_edit_metadata(&mut self, edit_id: u64) {
        if let Some(edit) = self.archive_edits.iter_mut().find(|e| e.id == edit_id) {
            if let Ok(meta) = fs::metadata(&edit.temp_file) {
                edit.last_modified = meta.modified().ok();
                edit.last_len = meta.len();
            }
        }
    }

    fn activate_entry(&mut self, ctx: &egui::Context, side: PaneSide) {
        let sh = self.config.show_hidden;
        let df = self.config.dirs_first;
        match self.pane_mut(side).tab_mut().activate_current(sh, df) {
            Some(ActivatedEntry::LocalFile(file_path)) => {
                macos_bridge::open_with_default_app(&file_path);
            }
            Some(ActivatedEntry::ArchiveFile {
                archive_path,
                internal_path,
                name,
            }) => {
                self.open_archive_entry_externally(ctx, archive_path, internal_path, name, false);
            }
            Some(ActivatedEntry::RemoteDir {
                connection_id,
                target,
            }) => {
                self.remote_navigate(ctx, side, connection_id, target);
            }
            Some(ActivatedEntry::RemoteFile {
                connection_id,
                name,
            }) => {
                let opp_side = side.opposite();
                let opp_is_local = match opp_side {
                    PaneSide::Left => self.left.tab().remote_ctx.is_none(),
                    PaneSide::Right => self.right.tab().remote_ctx.is_none(),
                };
                if opp_is_local {
                    let dest_dir = match opp_side {
                        PaneSide::Left => self.left.tab().current_dir.clone(),
                        PaneSide::Right => self.right.tab().current_dir.clone(),
                    };
                    self.remote_download_files(ctx, connection_id, vec![name], dest_dir);
                } else {
                    self.remote_view_file(ctx, connection_id, name);
                }
            }
            None => {}
        }
        self.config_dirty = true;
    }

    fn action_edit_external(&mut self, ctx: &egui::Context) {
        let Some(entry) = self.active_pane().tab().current_entry().cloned() else {
            return;
        };
        if entry.is_parent || entry.is_dir {
            return;
        }
        if let Some(arc) = self.active_pane().tab().archive_ctx.clone() {
            let internal = entry.path.to_string_lossy().into_owned();
            self.open_archive_entry_externally(ctx, arc.archive_path, internal, entry.name, true);
            return;
        }
        macos_bridge::open_in_editor(&entry.path, &self.config.external_editor);
        self.status_message = crate::i18n::message(self.lang, "Opened in editor: {0}", &[&(entry.name).to_string()]);
    }

    fn action_open_copy_move(&mut self, ctx: &egui::Context, is_move: bool) {
        // Remote <-> Local direct transfer when either pane is showing an active FTP/SFTP session
        let active_remote = self.active_pane().tab().remote_ctx.clone();
        let opp_remote = self.opposite_pane().tab().remote_ctx.clone();
        if let Some(remote) = active_remote {
            let names: Vec<String> = self
                .active_pane()
                .tab()
                .target_entries()
                .into_iter()
                .filter(|e| !e.is_dir)
                .map(|e| e.name.clone())
                .collect();
            if names.is_empty() {
                self.status_message = self.t("No files selected.").to_string();
                return;
            }
            if opp_remote.is_some() {
                self.status_message = "Select a local folder in the opposite pane to download.".to_string();
                return;
            }
            let dest_dir = self.opposite_pane().tab().current_dir.clone();
            self.remote_download_files(ctx, remote.connection_id, names, dest_dir);
            return;
        }
        if let Some(remote) = opp_remote {
            let sources: Vec<PathBuf> = self
                .active_pane()
                .tab()
                .target_paths()
                .into_iter()
                .filter(|p| p.is_file())
                .collect();
            if sources.is_empty() {
                self.status_message = self.t("Select local files to upload.").to_string();
                return;
            }
            let opp_side = self.active_side.opposite();
            self.remote_upload_files(ctx, remote.connection_id, sources, opp_side);
            return;
        }

        let source_archive = self.active_pane().tab().archive_ctx.as_ref().map(|arc| {
            ArchiveLocation {
                archive_path: arc.archive_path.clone(),
                inner_dir: arc.inner_dir.clone(),
            }
        });
        if is_move
            && source_archive
                .as_ref()
                .is_some_and(|arc| !archive::is_writable_archive(&arc.archive_path))
        {
            self.status_message = self
                .t("Modifying this archive format is not supported.")
                .to_string();
            return;
        }
        let sources: Vec<_> = self.active_pane().tab().target_entries().into_iter().map(FileTarget::from).collect();
        if sources.is_empty() {
            self.status_message = self.t("No files selected.").to_string();
            return;
        }
        self.snapshot_active_selection();
        let (dest_dir, dest_archive) = match self.opposite_pane().tab().archive_ctx.as_ref() {
            Some(arc) if archive::is_writable_archive(&arc.archive_path) => {
                let formatted = if arc.inner_dir.is_empty() {
                    display_path(&arc.archive_path)
                } else {
                    format!(
                        "{}/{}",
                        display_path(&arc.archive_path),
                        display_filename(&arc.inner_dir)
                    )
                };
                let loc = ArchiveLocation {
                    archive_path: arc.archive_path.clone(),
                    inner_dir: arc.inner_dir.clone(),
                };
                (formatted.clone(), Some((loc, formatted)))
            }
            _ => (
                display_path(&self.opposite_pane().tab().current_dir),
                None,
            ),
        };
        self.dialog = Some(ActiveDialog::CopyMove {
            is_move,
            sources,
            source_archive,
            dest_dir,
            dest_archive,
            policy: self.config.default_overwrite_policy,
            background: self.config.default_background_transfer,
        });
    }

    fn action_open_rename(&mut self) {
        let Some(entry) = self.active_pane().tab().current_entry().cloned() else {
            return;
        };
        if entry.is_parent {
            return;
        }
        let archive_path = if let Some(arc) = self.active_pane().tab().archive_ctx.as_ref() {
            if !archive::is_writable_archive(&arc.archive_path) {
                self.status_message = self
                    .t("Modifying this archive format is not supported.")
                    .to_string();
                return;
            }
            Some(arc.archive_path.clone())
        } else {
            None
        };
        self.dialog = Some(ActiveDialog::RenameInPlace {
            target: entry.path,
            archive_path,
            new_name: display_filename(&entry.name).into_owned(),
        });
    }

    fn action_open_mkdir(&mut self) {
        if self.active_pane().tab().archive_ctx.is_some() {
            return;
        }
        let base_dir = self.active_pane().tab().current_dir.clone();
        self.dialog = Some(ActiveDialog::NewFolder {
            base_dir,
            name: String::new(),
        });
    }

    fn action_open_new_file(&mut self) {
        if self.active_pane().tab().archive_ctx.is_some() {
            return;
        }
        let base_dir = self.active_pane().tab().current_dir.clone();
        self.dialog = Some(ActiveDialog::NewFile {
            base_dir,
            name: "untitled.txt".to_string(),
        });
    }

    fn action_open_delete(&mut self, ctx: &egui::Context, permanent: bool) {
        let archive_path = if let Some(arc) = self.active_pane().tab().archive_ctx.as_ref() {
            if !archive::is_writable_archive(&arc.archive_path) {
                self.status_message = self
                    .t("Modifying this archive format is not supported.")
                    .to_string();
                return;
            }
            Some(arc.archive_path.clone())
        } else {
            None
        };
        let paths: Vec<_> = self.active_pane().tab().target_entries().into_iter().map(FileTarget::from).collect();
        if paths.is_empty() {
            return;
        }
        self.snapshot_active_selection();
        let in_remote = self.active_pane().tab().remote_ctx.is_some();
        if archive_path.is_none() && !in_remote && !self.config.confirm_delete && !permanent {
            self.run_delete(ctx, paths.into_iter().map(|target| target.path).collect(), false);
        } else {
            let permanent = permanent || archive_path.is_some() || in_remote;
            self.dialog = Some(ActiveDialog::DeleteConfirm {
                paths,
                archive_path,
                permanent,
            });
        }
    }

    fn run_delete(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>, permanent: bool) {
        self.run_work(ctx, if permanent { "Deleting files…" } else { "Moving items to Trash…" },
            move |_| operations::delete_paths(&paths, permanent),
            |app, summary| {
                app.status_message = if let Some(error) = summary.errors.first() {
                    format!("Delete error: {error}")
                } else {
                    format!("Deleted {} files, {} dirs", summary.files_processed, summary.dirs_processed)
                };
                app.log_op(app.status_message.clone());
                app.refresh_both();
            },
        );
    }

    fn action_open_multi_rename(&mut self, ctx: &egui::Context) {
        let paths = self.active_pane().tab().target_paths();
        if paths.is_empty() {
            self.status_message = self.t("Select files for Multi-Rename Tool.").to_string();
            return;
        }
        self.snapshot_active_selection();
        self.run_work(ctx, "Preparing rename preview…", move |_| {
            let config = MultiRenameConfig::default();
            let preview = multi_rename::build_rename_preview(&paths, &config);
            (paths, config, preview)
        }, |app, (paths, config, result)| {
            let (preview, preview_error) = match result {
                Ok(preview) => (preview, None),
                Err(error) => (Vec::new(), Some(error)),
            };
            app.dialog = Some(ActiveDialog::MultiRename {
                paths, config, preview, preview_error,
                preview_worker: None, preview_dirty: false,
                last_undo: Vec::new(), preset_name: String::new(),
            });
        });
    }

    fn open_preferences(&mut self) {
        if !matches!(self.dialog, Some(ActiveDialog::Preferences(_))) {
            self.dialog = Some(ActiveDialog::Preferences(Box::new(SettingsWindow::new(&self.config))));
        }
    }

    fn action_open_find_files(&mut self) {
        let root_dir = self.active_pane().tab().current_dir.clone();
        let mut query = SearchQuery::default();
        query.root_dir = root_dir;
        self.dialog = Some(ActiveDialog::FindFiles {
            query,
            min_kb: String::new(),
            max_kb: String::new(),
            min_date: String::new(),
            max_date: String::new(),
            hits: Vec::new(),
            results_root: PathBuf::new(),
            searched: false,
            error: None,
        });
    }

    fn action_open_duplicates(&mut self) {
        let root_dir = self.active_pane().tab().current_dir.clone();
        let mut query = DuplicateQuery::default();
        query.root_dir = root_dir;
        self.dialog = Some(ActiveDialog::DuplicateFiles {
            query,
            min_kb: "0".to_string(),
            groups: Vec::new(),
            searched: false,
            error: None,
        });
    }

    fn action_show_properties(&mut self, ctx: &egui::Context) {
        let tab = self.active_pane().tab();
        let Some(entry) = tab.current_entry().cloned() else {
            return;
        };
        if entry.is_parent || tab.archive_ctx.is_some() {
            return;
        }
        self.run_work(ctx, "Reading properties…", move |_| fs_meta::read_properties(&entry.path),
            |app, result| match result {
                Ok(props) => app.dialog = Some(ActiveDialog::Properties { props }),
                Err(error) => app.status_message = error,
            },
        );
    }

    fn action_open_attributes(&mut self, ctx: &egui::Context) {
        let paths = self.active_pane().tab().target_paths();
        if paths.is_empty() {
            return;
        }
        self.snapshot_active_selection();
        self.open_permissions(ctx, paths);
    }

    fn open_permissions(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        self.run_work(
            ctx,
            "Reading properties…",
            move |_| (fs_meta::read_mode(&paths[0]), paths),
            |app, (result, paths)| match result {
                Ok(mode) => {
                    app.dialog = Some(ActiveDialog::Attributes {
                        paths,
                        mode,
                        mode_text: fs_meta::mode_to_octal(mode),
                        recursive: false,
                    });
                }
                Err(error) => {
                    app.status_message = format!("{}: {}", paths[0].display(), error);
                }
            },
        );
    }

    fn action_open_encode(&mut self) {
        let Some(entry) = self.active_pane().tab().current_entry().cloned() else {
            return;
        };
        if entry.is_parent || entry.is_dir {
            self.status_message = self.t("Select a file to encode or decode.").to_string();
            return;
        }
        let name = entry.name.to_lowercase();
        let (decoding, format, dest) = if name.ends_with(".uu") {
            (
                true,
                EncodeFormat::Uuencode,
                entry
                    .path
                    .with_extension("")
                    .to_string_lossy()
                    .into_owned(),
            )
        } else if name.ends_with(".b64") {
            (
                true,
                EncodeFormat::Base64,
                entry
                    .path
                    .with_extension("")
                    .to_string_lossy()
                    .into_owned(),
            )
        } else {
            (
                false,
                EncodeFormat::Base64,
                format!("{}.b64", entry.path.to_string_lossy()),
            )
        };
        self.snapshot_active_selection();
        self.dialog = Some(ActiveDialog::EncodeDecode {
            source: entry.path,
            dest,
            format,
            decoding,
            error: None,
        });
    }

    fn action_open_history(&mut self) {
        let tab = self.active_pane().tab();
        let mut entries: Vec<PathBuf> = tab.history_back.clone();
        entries.push(tab.current_dir.clone());
        entries.extend(tab.history_forward.iter().rev().cloned());
        entries.reverse();
        let mut seen = std::collections::HashSet::new();
        entries.retain(|p| seen.insert(p.clone()));
        self.dialog = Some(ActiveDialog::History { entries });
    }

    fn action_open_ftp(&mut self) {
        self.dialog = Some(ActiveDialog::RemoteBrowser(Default::default()));
    }

    fn action_open_velodrop(&mut self) {
        let files = self.active_pane().tab().target_paths();
        if files.is_empty() {
            self.status_message =
                self.t("Select local files to send with VeloDrop.").to_string();
            return;
        }
        let cli_path = self.config.velodrop_cli_path.clone();
        let last_target = self.config.velodrop_last_target.clone();
        self.dialog = Some(ActiveDialog::VeloDrop(Box::new(
            crate::ui::velodrop::VeloDropDialog::new(files, &cli_path, &last_target),
        )));
    }

    fn action_open_webdev(&mut self) {
        let tab = self.active_pane().tab();
        if tab.archive_ctx.is_some() || tab.remote_ctx.is_some() {
            self.status_message = self
                .t("Web Development is not available inside archives or remote connections.")
                .to_string();
            return;
        }
        let dir = tab.current_dir.clone();
        self.dialog = Some(ActiveDialog::WebDev(Box::new(
            crate::ui::webdev::WebDevDialog::new(
                dir,
                self.config.webdev_port,
                self.config.webdev_open_browser,
            ),
        )));
    }

    fn action_copy_filenames(&mut self, full_paths: bool) {
        let tab = self.active_pane().tab();
        let mut chosen: Vec<&crate::core::fs_entry::FileEntry> = if tab.selected.is_empty() {
            tab.entries.iter().filter(|e| !e.is_parent).collect()
        } else {
            tab.entries
                .iter()
                .filter(|e| !e.is_parent && tab.selected.contains(&e.name))
                .collect()
        };
        chosen.retain(|e| !e.is_parent);
        if chosen.is_empty() {
            self.status_message = self.t("No filenames to copy.").to_string();
            return;
        }
        let text = chosen
            .iter()
            .map(|e| {
                if full_paths {
                    e.path.to_string_lossy().into_owned()
                } else {
                    e.name.clone()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        macos_bridge::copy_text(&text);
        self.status_message = format!(
            "Copied {} {} to clipboard.",
            chosen.len(),
            if full_paths { "full path(s)" } else { "filename(s)" }
        );
        self.log_op(self.status_message.clone());
    }

    fn action_open_file_list(&mut self) {
        let tab = self.active_pane().tab();
        let dir = tab.current_dir.clone();
        let entries = tab.entries.clone();
        let opts = FileListOptions::default();
        let text = file_list::build_file_list(&dir, &entries, opts);
        let dest = dir.join("filelist.txt").to_string_lossy().into_owned();
        self.dialog = Some(ActiveDialog::FileList {
            dir,
            entries,
            text,
            dest,
            csv: opts.csv,
            detail: opts.detail,
            full_paths: opts.full_paths,
            include_files: opts.include_files,
            include_dirs: opts.include_dirs,
            copied: false,
        });
    }

    fn action_open_comment(&mut self) {
        let Some(entry) = self.active_pane().tab().current_entry().cloned() else {
            return;
        };
        if entry.is_parent {
            return;
        }
        let Some(parent) = entry.path.parent().map(|p| p.to_path_buf()) else {
            return;
        };
        let text = comments::get_comment(&parent, &entry.name).unwrap_or_default();
        self.dialog = Some(ActiveDialog::Comment {
            dir: parent,
            name: entry.name.clone(),
            text,
            error: None,
        });
    }

    fn action_open_user_commands(&mut self) {
        self.dialog = Some(ActiveDialog::UserCommands {
            new_title: String::new(),
            new_command: String::new(),
        });
    }

    fn action_open_selection_file(&mut self, save: bool) {
        let path = self
            .active_pane()
            .tab()
            .current_dir
            .join(if save { "selection.txt" } else { "selection.txt" })
            .to_string_lossy()
            .into_owned();
        self.dialog = Some(ActiveDialog::SelectionFile { save, path });
    }

    fn action_set_view_mode(&mut self, mode: PaneViewMode) {
        self.active_pane_mut().tab_mut().set_view_mode(mode);
        self.config_dirty = true;
    }

    fn action_toggle_branch(&mut self) {
        if self.active_pane().tab().archive_ctx.is_some() {
            self.status_message = self.t("Branch view is not available inside archives.").to_string();
            return;
        }
        let sh = self.config.show_hidden;
        let df = self.config.dirs_first;
        self.active_pane_mut().tab_mut().toggle_branch_view(sh, df);
        self.config_dirty = true;
    }

    fn action_open_new_tab_for_current(&mut self) {
        let Some(entry) = self.active_pane().tab().current_entry().cloned() else {
            return;
        };
        if entry.is_parent {
            return;
        }
        let sh = self.config.show_hidden;
        let df = self.config.dirs_first;
        if entry.is_dir {
            self.active_pane_mut().new_tab(&entry.path, sh, df);
        } else if is_supported_archive_path(&entry.path) {
            self.active_pane_mut().new_archive_tab(entry.path, sh, df);
        } else {
            return;
        }
        self.config_dirty = true;
        self.log_op("Opened a new tab");
    }

    fn action_restore_selection(&mut self) {
        let restored = self.active_pane_mut().tab_mut().restore_selection();
        if restored == 0 {
            self.status_message = self.t("No previous selection to restore.").to_string();
        } else {
            self.status_message = crate::i18n::message(self.lang, "Restored {0} selected items.", &[&(restored).to_string()]);
        }
    }

    fn action_compare_by_content(&mut self, ctx: &egui::Context) {
        let active_paths = self.active_pane().tab().target_paths();
        let (left_p, right_p) = if active_paths.len() >= 2 {
            (active_paths[0].clone(), active_paths[1].clone())
        } else {
            let l = self.left.tab().current_entry().map(|e| e.path.clone());
            let r = self.right.tab().current_entry().map(|e| e.path.clone());
            match (l, r) {
                (Some(lp), Some(rp)) if lp.is_file() && rp.is_file() => (lp, rp),
                _ => {
                    self.status_message =
                        "Select two files (or one file in each pane) to compare.".to_string();
                    return;
                }
            }
        };
        self.run_work(ctx, "Comparing files…", move |_| diff::compare_files(&left_p, &right_p),
            |app, result| match result {
                Ok(result) => app.dialog = Some(ActiveDialog::CompareFiles { result, only_diffs: false, editor: None, error: None }),
                Err(error) => app.status_message = error,
            },
        );
    }

    fn action_open_sync_dirs(&mut self) {
        let left_dir = self.left.tab().current_dir.clone();
        let right_dir = self.right.tab().current_dir.clone();
        self.dialog = Some(ActiveDialog::SyncDirs {
            left_dir,
            right_dir,
            recursive: true,
            by_content: false,
            empty_dirs: true,
            entries: Vec::new(),
            compared: false,
            show_equal: false,
            error: None,
        });
    }

    fn action_open_pack(&mut self) {
        let sources = self.active_pane().tab().target_paths();
        if sources.is_empty() {
            return;
        }
        self.snapshot_active_selection();
        let stem = if sources.len() == 1 {
            sources[0]
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "archive".to_string())
        } else {
            self.active_pane()
                .tab()
                .current_dir
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "archive".to_string())
        };
        let out = self
            .active_pane()
            .tab()
            .current_dir
            .join(format!("{}.zip", stem));
        self.dialog = Some(ActiveDialog::PackArchive {
            sources,
            output_path: display_path(&operations::unique_dest_path(&out)),
            format: ArchiveFormat::Zip,
        });
    }

    fn render_file_panes(&mut self, ctx: &egui::Context) -> ([egui::Rect; 2], egui::LayerId) {
        // Central panel: dual panes and their resize handle.
        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(self.palette.panel_bg)
                    .inner_margin(4.0),
            )
            .show(ctx, |ui| {
                let ([left, right], released) =
                    split_panes(ui, &mut self.config.left_pane_fraction, &self.palette);
                self.config_dirty |= released;
                for (side, rect) in [(PaneSide::Left, left), (PaneSide::Right, right)] {
                    let mut pane = ui.new_child(
                        egui::UiBuilder::new()
                            .id_salt(side)
                            .max_rect(rect)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                    );
                    pane.set_clip_rect(ui.clip_rect().intersect(rect));
                    self.render_pane(ctx, &mut pane, side);
                }
                ([left, right], ui.layer_id())
            })
            .inner
    }

    fn queue_file_drag(&mut self, ctx: &egui::Context, side: PaneSide, row: usize) {
        if self.foreground_work.is_some() || self.dialog.is_some() {
            return;
        }
        let paths = self.pane_mut(side).tab().drag_paths(row);
        if !paths.is_empty() {
            self.focus_file_pane(ctx, side);
            self.pane_mut(side).tab_mut().cursor = row;
            self.file_drag = Some(FileDrag {
                side,
                paths,
                external_armed: false,
            });
        }
    }

    fn update_file_drag(
        &mut self,
        ctx: &egui::Context,
        panes: [egui::Rect; 2],
        layer: egui::LayerId,
    ) {
        let Some(drag) = self.file_drag.as_ref() else {
            return;
        };
        let (pane, rect) = match drag.side.opposite() {
            PaneSide::Left => (&self.left, panes[0]),
            PaneSide::Right => (&self.right, panes[1]),
        };
        let (release, held, focused, hover, shift) = ctx.input(|input| {
            let release = input.events.iter().rev().find_map(|event| match event {
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers,
                } => Some((*pos, modifiers.shift)),
                _ => None,
            });
            (
                release,
                input.pointer.primary_down(),
                input.focused,
                input.pointer.hover_pos(),
                input.modifiers.shift,
            )
        });
        if !focused || self.dialog.is_some() || self.foreground_work.is_some() {
            self.cancel_file_drag();
            return;
        }

        // Pane drops use the same coordinates and pointer release as the file rows.
        let destination = pane.tab().local_drop_dir().filter(|_| !self.quick_view);
        let hits_pane = |pos| rect.contains(pos) && ctx.layer_id_at(pos) == Some(layer);
        if let Some((pos, move_files)) = release {
            let target = destination.filter(|_| hits_pane(pos)).map(Path::to_path_buf);
            let Some(drag) = self.file_drag.take() else {
                return;
            };
            macos_bridge::disarm_file_drag();
            if let Some(target) = target {
                let kind = if move_files { TransferKind::Move } else { TransferKind::Copy };
                self.transfer_dropped_files(ctx, drag.paths, target, kind);
            }
        } else if !held {
            self.cancel_file_drag();
        } else if destination.is_some() && hover.is_some_and(hits_pane) {
            ctx.layer_painter(layer).rect_stroke(
                rect.shrink(2.0),
                8.0,
                Stroke::new(2.0_f32, self.palette.accent),
            );
            ctx.set_cursor_icon(if shift { egui::CursorIcon::Move } else { egui::CursorIcon::Copy });
        } else {
            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
        }
    }

    fn arm_external_file_drag(&mut self, frame: &eframe::Frame) {
        let Some(drag) = self.file_drag.as_mut().filter(|drag| !drag.external_armed) else {
            return;
        };
        let hide_mask = if self.config.hide_window_on_drag {
            self.config.drag_behind_modifiers.macos_mask()
        } else {
            0
        };
        let opposite = match drag.side.opposite() {
            PaneSide::Left => &self.left,
            PaneSide::Right => &self.right,
        };
        let reserve_shift = !self.quick_view && opposite.tab().local_drop_dir().is_some();
        macos_bridge::arm_file_drag(frame, &drag.paths, hide_mask, reserve_shift);
        drag.external_armed = true;
    }

    fn cancel_file_drag(&mut self) {
        if self.file_drag.take().is_some() {
            macos_bridge::disarm_file_drag();
        }
    }

    fn transfer_dropped_files(
        &mut self,
        ctx: &egui::Context,
        paths: Vec<PathBuf>,
        destination: PathBuf,
        kind: TransferKind,
    ) {
        let label = match kind {
            TransferKind::Copy => "Copying files…",
            TransferKind::Move => "Moving files…",
        };
        let unavailable = self.t("Destination folder is unavailable.");
        self.run_cancellable_work(
            ctx,
            label,
            move |progress, cancel| {
                if !destination.is_dir() {
                    return operations::OpSummary {
                        errors: vec![unavailable.to_owned()],
                        ..Default::default()
                    };
                }
                let mut report = |update| {
                    let _ = progress.send(update);
                };
                run_transfer_with_progress(
                    kind,
                    &paths,
                    None,
                    &destination,
                    None,
                    OverwritePolicy::AutoRename,
                    CopyMeter::new(Some(&mut report), cancel),
                )
            },
            move |app, summary| app.apply_transfer_summary(kind, summary),
        );
    }

    fn apply_transfer_summary(&mut self, kind: TransferKind, summary: operations::OpSummary) {
        self.status_message = if summary.cancelled {
            self.t(CANCELLED).into()
        } else if let Some(error) = summary.errors.first() {
            format!("Completed with errors: {error}")
        } else {
            format!(
                "{} complete: {} files, {} dirs ({}), {} skipped",
                self.t(kind.label()),
                summary.files_processed,
                summary.dirs_processed,
                format_size(summary.bytes_processed),
                summary.skipped
            )
        };
        self.log_op(self.status_message.clone());
        self.refresh_both();
    }

    fn selected_unpack_archive(&mut self) -> Option<PathBuf> {
        if let Some(ref arc) = self.active_pane().tab().archive_ctx {
            Some(arc.archive_path.clone())
        } else if let Some(e) = self.active_pane().tab().current_entry() {
            if is_supported_archive_path(&e.path) {
                Some(e.path.clone())
            } else {
                self.status_message = self.t("Select a .zip / .tar / .tar.gz archive to unpack.").to_string();
                None
            }
        } else {
            None
        }
    }

    fn action_open_unpack(&mut self) {
        let Some(archive_path) = self.selected_unpack_archive() else {
            return;
        };
        let current_dir = self.active_pane().tab().current_dir.clone();
        let opposite_dir = self.opposite_pane().tab().current_dir.clone();
        let dest_dir = display_path(&opposite_dir);
        self.dialog = Some(ActiveDialog::UnpackArchive {
            archive_path,
            dest_dir,
            current_dir,
            opposite_dir,
            create_subfolder: false,
        });
    }

    fn action_extract_here(&mut self, ctx: &egui::Context, create_subfolder: bool) {
        let Some(archive_path) = self.selected_unpack_archive() else {
            return;
        };
        let base_dir = self.active_pane().tab().current_dir.clone();
        let destination = if create_subfolder {
            base_dir.join(archive::archive_folder_stem(&archive_path))
        } else {
            base_dir
        };
        let lang = self.lang;
        self.run_file_work(ctx, "Extracting archive…", move |progress, cancel| {
            let mut report = |update| {
                let _ = progress.send(update);
            };
            archive::unpack_archive_with_progress(
                &archive_path,
                &destination,
                CopyMeter::new(Some(&mut report), cancel),
            )
            .map(|count| {
                crate::i18n::message(
                    lang,
                    "Extracted {0} items to {1}",
                    &[&count.to_string(), &destination.display().to_string()],
                )
            })
        });
    }

    fn action_checksums(&mut self, ctx: &egui::Context) {
        let paths: Vec<PathBuf> = self
            .active_pane()
            .tab()
            .target_paths()
            .into_iter()
            .filter(|p| p.is_file())
            .collect();
        if paths.is_empty() {
            self.status_message = self.t("Select at least one file for checksums.").to_string();
            return;
        }
        self.run_cancellable_work(ctx, "Calculating checksums…", move |_, cancel| {
            let mut results = Vec::new();
            let mut error = None;
            for path in paths {
                if cancel.is_requested() {
                    return (Vec::new(), Some(CANCELLED.into()));
                }
                match tools::compute_checksums_cancellable(&path, &cancel) {
                    Ok(result) => results.push(result),
                    Err(reason) => error = Some(reason),
                }
            }
            if cancel.is_requested() {
                return (Vec::new(), Some(CANCELLED.into()));
            }
            (results, error)
        }, |app, (results, error)| {
            if let Some(reason) = error {
                app.status_message = if reason == CANCELLED { app.t(CANCELLED).into() } else { reason };
            }
            if !results.is_empty() {
                app.dialog = Some(ActiveDialog::Checksums { results, verify_input: String::new() });
            }
        });
    }

    fn action_open_split(&mut self) {
        let Some(entry) = self.active_pane().tab().current_entry().cloned() else {
            return;
        };
        if !entry.path.is_file() {
            self.status_message = self.t("Select a file to split.").to_string();
            return;
        }
        self.snapshot_active_selection();
        let dest = self
            .opposite_pane()
            .tab()
            .current_dir
            .to_string_lossy()
            .into_owned();
        self.dialog = Some(ActiveDialog::SplitFile {
            source: entry.path,
            dest_dir: dest,
            chunk_mb: "10".to_string(),
        });
    }

    fn action_open_combine(&mut self) {
        let Some(entry) = self.active_pane().tab().current_entry().cloned() else {
            return;
        };
        if !entry.path.is_file() {
            return;
        }
        let out_name = entry.name.strip_suffix(".001").unwrap_or(&entry.name);
        let dest = self
            .opposite_pane()
            .tab()
            .current_dir
            .join(out_name)
            .to_string_lossy()
            .into_owned();
        self.dialog = Some(ActiveDialog::CombineFiles {
            first_part: entry.path,
            dest_file: dest,
        });
    }

    fn action_swap_panes(&mut self) {
        std::mem::swap(&mut self.left, &mut self.right);
        self.config_dirty = true;
    }

    fn action_target_equals_source(&mut self) {
        let dir = self.active_pane().tab().current_dir.clone();
        let sh = self.config.show_hidden;
        let df = self.config.dirs_first;
        self.opposite_pane_mut().tab_mut().navigate_to(dir, sh, df);
        self.config_dirty = true;
    }

    /// Classic Total Commander Shift+F2: mark files that are missing or newer in each pane.
    fn action_compare_dirs_mark_newer(&mut self) {
        let mut right_map: HashMap<String, Option<chrono::DateTime<chrono::Local>>> = HashMap::new();
        for e in &self.right.tab().entries {
            if !e.is_parent && !e.is_dir {
                right_map.insert(e.name.clone(), e.modified);
            }
        }
        let mut left_map: HashMap<String, Option<chrono::DateTime<chrono::Local>>> = HashMap::new();
        for e in &self.left.tab().entries {
            if !e.is_parent && !e.is_dir {
                left_map.insert(e.name.clone(), e.modified);
            }
        }

        let left_mark: Vec<String> = self
            .left
            .tab()
            .entries
            .iter()
            .filter(|e| !e.is_parent && !e.is_dir)
            .filter(|e| match right_map.get(&e.name) {
                None => true,
                Some(rm) => e.modified > *rm,
            })
            .map(|e| e.name.clone())
            .collect();
        let left_sel = left_mark.len();
        self.left.tab_mut().selected = left_mark.into_iter().collect();

        let right_mark: Vec<String> = self
            .right
            .tab()
            .entries
            .iter()
            .filter(|e| !e.is_parent && !e.is_dir)
            .filter(|e| match left_map.get(&e.name) {
                None => true,
                Some(lm) => e.modified > *lm,
            })
            .map(|e| e.name.clone())
            .collect();
        let right_sel = right_mark.len();
        self.right.tab_mut().selected = right_mark.into_iter().collect();
        self.status_message = format!(
            "Compare Dirs: marked {} left, {} right newer/unique files.",
            left_sel, right_sel
        );
    }

    fn run_command_line(&mut self, ctx: &egui::Context) {
        let cmd = self.cmd_input.trim().to_string();
        if cmd.is_empty() {
            return;
        }
        let cwd = self.active_pane().tab().current_dir.clone();
        if let Some(rest) = cmd.strip_prefix("cd ") {
            let target_str = rest.trim();
            let target = if target_str == "~" {
                dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"))
            } else if let Some(sub) = target_str.strip_prefix("~/") {
                dirs::home_dir()
                    .unwrap_or_else(|| PathBuf::from("/"))
                    .join(sub)
            } else {
                let p = PathBuf::from(target_str);
                if p.is_absolute() { p } else { cwd.join(p) }
            };
            if target.is_dir() {
                let sh = self.config.show_hidden;
                let df = self.config.dirs_first;
                self.active_pane_mut().tab_mut().navigate_to(target, sh, df);
                self.cmd_input.clear();
                self.config_dirty = true;
            } else {
                self.status_message = crate::i18n::message(self.lang, "Directory not found: {0}", &[&(target_str).to_string()]);
            }
            return;
        }

        self.run_shell_command(ctx, cmd, false);
    }

    // ---- Keyboard Shortcuts ----

    #[cfg(target_os = "macos")]
    fn copy_files_to_clipboard(&mut self) {
        let paths = self.active_pane().tab().target_paths();
        self.status_message = if paths.is_empty() {
            self.t("No files selected.").into()
        } else if macos_bridge::copy_files(&paths) {
            crate::i18n::message(
                self.lang,
                "Copied {0} items to the clipboard.",
                &[&paths.len().to_string()],
            )
        } else {
            self.t("Could not copy files to the clipboard.").into()
        };
    }

    #[cfg(target_os = "macos")]
    fn paste_files_from_clipboard(&mut self, ctx: &egui::Context) {
        let tab = self.active_pane().tab();
        if tab.archive_ctx.is_some() || tab.remote_ctx.is_some() || tab.listing_pending() {
            return;
        }
        let sources = macos_bridge::read_files();
        if sources.is_empty() {
            self.status_message = self.t("The clipboard contains no files.").into();
            return;
        }
        let destination = tab.current_dir.clone();
        let lang = self.lang;
        self.run_file_work(ctx, "Copying files…", move |progress, cancel| {
            if !destination.is_dir() {
                return Err(tr(lang, "Destination folder is unavailable.").into());
            }
            let mut report = |value| {
                let _ = progress.send(value);
            };
            let summary = operations::copy_paths_with_progress(
                &sources,
                &destination,
                OverwritePolicy::AutoRename,
                CopyMeter::new(Some(&mut report), cancel),
            );
            if summary.cancelled {
                return Err(CANCELLED.into());
            }
            if let Some(error) = summary.errors.into_iter().next() {
                return Err(error);
            }
            Ok(crate::i18n::message(
                lang,
                "Pasted {0} items.",
                &[&sources.len().to_string()],
            ))
        });
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        use ShortcutAction::*;
        #[cfg(target_os = "macos")]
        let paste_files = macos_bridge::take_file_paste_request();
        if self.file_drag.is_some()
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Escape))
        {
            self.cancel_file_drag();
            ctx.stop_dragging();
            return;
        }
        if ctx.input(|input| {
            input.pointer.any_pressed()
                || !input.focused
                || (!input.modifiers.shift
                    && self
                        .arrow_selection
                        .as_ref()
                        .is_some_and(|range| range.shift))
        }) {
            self.arrow_selection = None;
        }
        if let Some(work) = &self.foreground_work {
            if work.cancel.is_enabled()
                && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Escape))
            {
                work.cancel.request();
            }
            return;
        }
        if let Some(ActiveDialog::Preferences(window)) = &mut self.dialog {
            if window.capture_shortcut(ctx) {
                return;
            }
        }

        let focused = ctx.memory(|memory| memory.focused());
        let pane_has_focus = focused.is_none_or(|id| {
            id == pane_focus_id(PaneSide::Left) || id == pane_focus_id(PaneSide::Right)
        });
        let filter_side = [PaneSide::Left, PaneSide::Right]
            .into_iter()
            .find(|side| focused == Some(pane_filter_id(*side)));
        if (self.dialog.is_some() || self.lister_open)
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Escape))
        {
            if matches!(self.dialog, Some(ActiveDialog::Updates)) && self.updates.is_installing() {
                return;
            }
            if let Some(ActiveDialog::CompareFiles {
                editor: Some(editor),
                ..
            }) = &self.dialog
            {
                if editor.changed() {
                    return;
                }
            }
            if self.dialog.is_some() {
                self.dialog = None;
            } else if self.lister_open {
                self.lister_open = false;
            }
            return;
        }
        if self.dialog.is_some() {
            return;
        }

        #[cfg(target_os = "macos")]
        if pane_has_focus && !self.lister_open {
            if paste_files {
                self.paste_files_from_clipboard(ctx);
                return;
            }
            let copy_files = ctx.input_mut(|input| {
                let count = input.events.len();
                input
                    .events
                    .retain(|event| !matches!(event, egui::Event::Copy));
                input.events.len() != count
            });
            if copy_files {
                self.copy_files_to_clipboard();
                return;
            }
        }

        let tab = self.active_pane().tab();
        let thumbnails = tab.view_mode == PaneViewMode::Thumbnails;
        let mappings = &self.config.shortcuts;
        let action = ctx.input_mut(|input| {
            let (index, action, shift, repeat) =
                input.events.iter().enumerate().find_map(|(index, event)| {
                    let egui::Event::Key {
                        key,
                        pressed: true,
                        repeat,
                        modifiers,
                        ..
                    } = *event
                    else {
                        return None;
                    };
                    let mut action = ShortcutAction::matching(mappings, key, modifiers);
                    // Keep the macOS delete fallback for modified Backspace when no shortcut matches.
                    if cfg!(target_os = "macos")
                        && key == Key::Backspace
                        && !modifiers.alt
                        && !self.lister_open
                        && !mappings.contains_key(&Parent)
                        && action.is_none()
                        && (modifiers.command
                            || !tab.selected.is_empty()
                            || tab.current_entry().is_some_and(|entry| !entry.is_parent))
                    {
                        let delete = if modifiers.shift {
                            DeletePermanently
                        } else {
                            Delete
                        };
                        if !mappings.contains_key(&delete) {
                            action = Some(delete);
                        }
                    }
                    let action = action?;
                    let enabled = match action {
                        Preferences => true,
                        action if action.opens_menu() => !self.lister_open,
                        SwitchPane => {
                            !self.lister_open && (pane_has_focus || filter_side.is_some())
                        }
                        Left | Right | SelectLeft | SelectRight => pane_has_focus && thumbnails,
                        Delete | DeletePermanently => pane_has_focus && !self.lister_open,
                        _ => pane_has_focus,
                    };
                    (enabled && (!repeat || action.repeats() || action.opens_menu())).then_some((
                        index,
                        action,
                        modifiers.shift,
                        repeat,
                    ))
                })?;
            input.events.remove(index);
            // On macOS an Option shortcut can arrive with a printable character.
            if action.opens_menu() && matches!(input.events.get(index), Some(egui::Event::Text(_))) {
                input.events.remove(index);
            }
            (!repeat || !action.opens_menu()).then_some((action, shift))
        });
        let Some((action, shift)) = action else {
            return;
        };
        let (action, extend) = match action {
            SelectUp => (Up, true),
            SelectDown => (Down, true),
            SelectLeft => (Left, true),
            SelectRight => (Right, true),
            action => (action, false),
        };
        let selection = self.arrow_selection.take().filter(|_| extend);
        let sh = self.config.show_hidden;
        let df = self.config.dirs_first;
        match action {
            MenuFiles | MenuMark | MenuCommands | MenuShow | MenuConfiguration | MenuHelp => {
                self.menu_to_toggle = Some(action);
            }
            Preferences => self.open_preferences(),
            SwitchPane => {
                self.focus_file_pane(ctx, filter_side.unwrap_or(self.active_side).opposite());
                self.active_pane_mut().tab_mut().scroll_to_cursor = true;
            }
            Up | Down | Left | Right | PageUp | PageDown | FirstItem | LastItem => {
                let tab = self.active_pane_mut().tab_mut();
                let visible = tab.visible_indices();
                let len = visible.len();
                if len == 0 {
                    return;
                }
                let last = len - 1;
                let current = tab.cursor.min(last);
                let columns = tab.thumbnail_columns;
                let next = match action {
                    Up if thumbnails => current.checked_sub(columns).unwrap_or(current),
                    Down if thumbnails && current / columns < last / columns => {
                        (current + columns).min(last)
                    }
                    Down if thumbnails => current,
                    Left if current % columns != 0 => current - 1,
                    Right if current % columns != columns - 1 => (current + 1).min(last),
                    Left | Right => current,
                    Up => current.saturating_sub(1),
                    Down => (current + 1).min(last),
                    PageUp => current.saturating_sub(15),
                    PageDown => (current + 15).min(last),
                    FirstItem => 0,
                    LastItem => last,
                    _ => unreachable!(),
                };
                let mut selection = selection
                    .filter(|range| Rc::ptr_eq(&visible, &range.visible) && range.end == current);
                if extend && current != next {
                    let range = selection.get_or_insert_with(|| ArrowSelection {
                        visible,
                        anchor: current,
                        end: current,
                        initial: tab.selected.clone(),
                        select: !tab
                            .current_entry()
                            .is_some_and(|entry| tab.selected.contains(&entry.name)),
                        shift,
                    });
                    tab.selected.clone_from(&range.initial);
                    if range.anchor != next {
                        tab.set_range_selection(range.anchor, next, range.select);
                    }
                    range.end = next;
                }
                tab.cursor = next;
                tab.scroll_to_cursor = true;
                self.arrow_selection = selection;
            }
            SelectUp | SelectDown | SelectLeft | SelectRight => unreachable!(),
            Activate => {
                let side = self.active_side;
                self.activate_entry(ctx, side);
            }
            Parent => {
                let side = self.active_side;
                if let Some(remote) = self.pane_mut(side).tab().remote_ctx.clone() {
                    self.remote_navigate(ctx, side, remote.connection_id, "..".to_string());
                } else {
                    self.active_pane_mut().tab_mut().go_parent(sh, df);
                    self.config_dirty = true;
                }
            }
            ToggleSelection => self
                .active_pane_mut()
                .tab_mut()
                .toggle_select_current(ctx, true),
            View => self.action_view_lister(ctx),
            Edit => self.action_edit_external(ctx),
            NewFile => self.action_open_new_file(),
            Copy => self.action_open_copy_move(ctx, false),
            Pack => self.action_open_pack(),
            Move => self.action_open_copy_move(ctx, true),
            Rename => self.action_open_rename(),
            NewFolder => self.action_open_mkdir(),
            Find => self.action_open_find_files(),
            Delete => self.action_open_delete(ctx, false),
            DeletePermanently => self.action_open_delete(ctx, true),
            Unpack => self.action_open_unpack(),
            Refresh => {
                self.refresh_both();
                let side = self.active_side;
                if let Some(remote) = self.pane_mut(side).tab().remote_ctx.clone() {
                    self.open_remote_in_pane(ctx, side, remote.connection_id);
                }
            }
            NewTab => {
                let dir = self.active_pane().tab().current_dir.clone();
                self.active_pane_mut().new_tab(&dir, sh, df);
                self.config_dirty = true;
            }
            CloseTab => {
                self.active_pane_mut().close_active_tab();
                self.config_dirty = true;
            }
            Swap => self.action_swap_panes(),
            TargetEqualsSource => self.action_target_equals_source(),
            Hotlist => {
                let dir = self.active_pane().tab().current_dir.clone();
                let title = dir
                    .file_name()
                    .map(|s| display_filename(&s.to_string_lossy()).into_owned())
                    .unwrap_or_else(|| "/".to_string());
                self.dialog = Some(ActiveDialog::Hotlist {
                    new_title: title,
                    new_path: display_path(&dir),
                });
            }
            MultiRename => self.action_open_multi_rename(ctx),
            QuickView => self.quick_view = !self.quick_view,
            SelectAll => self.active_pane_mut().tab_mut().select_all(),
            Hidden => {
                self.config.show_hidden = !self.config.show_hidden;
                self.refresh_both();
                self.config_dirty = true;
            }
            Back => self.active_pane_mut().tab_mut().go_back(sh, df),
            Forward => self.active_pane_mut().tab_mut().go_forward(sh, df),
            SelectGroup => {
                self.dialog = Some(ActiveDialog::SelectPattern {
                    select: true,
                    pattern: "*.*".to_string(),
                });
            }
            UnselectGroup => {
                self.dialog = Some(ActiveDialog::SelectPattern {
                    select: false,
                    pattern: "*.*".to_string(),
                });
            }
            Thumbnails => self.action_set_view_mode(PaneViewMode::Thumbnails),
            DetailedList => self.action_set_view_mode(PaneViewMode::List),
            BriefList => self.action_set_view_mode(PaneViewMode::Brief),
            Branch => self.action_toggle_branch(),
            Duplicates => self.action_open_duplicates(),
            Encode => self.action_open_encode(),
            Properties => self.action_show_properties(ctx),
            History => self.action_open_history(),
            RestoreSelection => self.action_restore_selection(),
            Tree => {
                self.config.show_tree = !self.config.show_tree;
                self.config_dirty = true;
            }
            Transfers => self.show_transfers = !self.show_transfers,
            Ftp => self.action_open_ftp(),
            VeloDropSend => self.action_open_velodrop(),
            WebDev => self.action_open_webdev(),
            QuickFilter => {
                self.focus_filter = Some(self.active_side);
            }
        }
    }

    fn shortcut_label(&self, ctx: &egui::Context, label: &str, action: ShortcutAction) -> String {
        let shortcut = action.caption(ctx, &self.config.shortcuts);
        if shortcut.is_empty() {
            label.to_owned()
        } else {
            format!("{label} ({shortcut})")
        }
    }

    // ---- UI Rendering ----

    fn render_menu_bar(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        use ShortcutAction::*;
        let menu_to_toggle = self.menu_to_toggle.take();
        let [files, mark, commands, show, configuration, help] = [
            MenuFiles,
            MenuMark,
            MenuCommands,
            MenuShow,
            MenuConfiguration,
            MenuHelp,
        ]
        .map(|action| {
            (
                menu_to_toggle.map(|target| target == action),
                action.menu_key_label(&self.config.shortcuts),
                action.caption(ctx, &self.config.shortcuts),
            )
        });
        let lang = self.lang;
        let t = |key| tr(lang, key);
        let sh = self.config.show_hidden;
        let df = self.config.dirs_first;
        egui::menu::bar(ui, |ui| {
            menu_bar_button(ui, t("Files"), files, |ui| {
                #[cfg(target_os = "macos")]
                {
                    let tab = self.active_pane().tab();
                    let local = tab.archive_ctx.is_none() && tab.remote_ctx.is_none() && !tab.listing_pending();
                    if ui.add_enabled(local, egui::Button::new(t("Copy Files")).shortcut_text("⌘C")).clicked() {
                        self.copy_files_to_clipboard();
                        ui.close_menu();
                    }
                    if ui.add_enabled(local, egui::Button::new(t("Paste Files")).shortcut_text("⌘V")).clicked() {
                        self.paste_files_from_clipboard(ctx);
                        ui.close_menu();
                    }
                    ui.separator();
                }
                if ui.button(self.shortcut_label(ctx, t("View (Lister)"), ShortcutAction::View)).clicked() {
                    self.action_view_lister(ctx);
                    ui.close_menu();
                }
                if ui.button(self.shortcut_label(ctx, t("Edit"), ShortcutAction::Edit)).clicked() {
                    self.action_edit_external(ctx);
                    ui.close_menu();
                }
                if ui.button(self.shortcut_label(ctx, t("New File..."), ShortcutAction::NewFile)).clicked() {
                    self.action_open_new_file();
                    ui.close_menu();
                }
                ui.separator();
                if ui.button(self.shortcut_label(ctx, t("Copy..."), ShortcutAction::Copy)).clicked() {
                    self.action_open_copy_move(ctx, false);
                    ui.close_menu();
                }
                if ui.button(self.shortcut_label(ctx, t("Move / Rename..."), ShortcutAction::Move)).clicked() {
                    self.action_open_copy_move(ctx, true);
                    ui.close_menu();
                }
                if ui.button(self.shortcut_label(ctx, t("Rename In-Place..."), ShortcutAction::Rename)).clicked() {
                    self.action_open_rename();
                    ui.close_menu();
                }
                if ui.button(self.shortcut_label(ctx, t("New Folder..."), ShortcutAction::NewFolder)).clicked() {
                    self.action_open_mkdir();
                    ui.close_menu();
                }
                if ui.button(self.shortcut_label(ctx, t("Delete (Trash)"), ShortcutAction::Delete)).clicked() {
                    self.action_open_delete(ctx, false);
                    ui.close_menu();
                }
                if ui.button(self.shortcut_label(ctx, t("Delete Permanently"), ShortcutAction::DeletePermanently)).clicked() {
                    self.action_open_delete(ctx, true);
                    ui.close_menu();
                }
                ui.separator();
                if ui.button(self.shortcut_label(ctx, t("Pack Archive..."), ShortcutAction::Pack)).clicked() {
                    self.action_open_pack();
                    ui.close_menu();
                }
                if ui.button(self.shortcut_label(ctx, t("Unpack Archive..."), ShortcutAction::Unpack)).clicked() {
                    self.action_open_unpack();
                    ui.close_menu();
                }
                if ui.button(self.t("Extract Here")).clicked() {
                    self.action_extract_here(ctx, false);
                    ui.close_menu();
                }
                ui.separator();
                if ui.button(self.shortcut_label(ctx, t("Multi-Rename Tool..."), ShortcutAction::MultiRename)).clicked() {
                    self.action_open_multi_rename(ctx);
                    ui.close_menu();
                }
                if ui.button(self.t("Compare By Content...")).clicked() {
                    self.action_compare_by_content(ctx);
                    ui.close_menu();
                }
                if ui.button(self.t("Split File...")).clicked() {
                    self.action_open_split();
                    ui.close_menu();
                }
                if ui.button(self.t("Combine Files...")).clicked() {
                    self.action_open_combine();
                    ui.close_menu();
                }
                if ui.button(self.t("Calculate Checksums...")).clicked() {
                    self.action_checksums(ctx);
                    ui.close_menu();
                }
                if ui.button(self.t("Print / Export File List...")).clicked() {
                    self.action_open_file_list();
                    ui.close_menu();
                }
                ui.separator();
                if ui.button(self.shortcut_label(ctx, t("Properties..."), ShortcutAction::Properties)).clicked() {
                    self.action_show_properties(ctx);
                    ui.close_menu();
                }
                if ui.button(self.t("Change Attributes / Permissions...")).clicked() {
                    self.action_open_attributes(ctx);
                    ui.close_menu();
                }
                if ui.button(self.shortcut_label(ctx, t("Encode / Decode (UUE, Base64)..."), ShortcutAction::Encode)).clicked() {
                    self.action_open_encode();
                    ui.close_menu();
                }
                if ui.button(self.t("Open in New Tab")).clicked() {
                    self.action_open_new_tab_for_current();
                    ui.close_menu();
                }
                ui.separator();
                if cfg!(target_os = "macos") && ui.button(self.t("macOS Quick Look")).clicked() {
                    let paths = self.active_pane().tab().target_paths();
                    if let Err(error) = macos_bridge::quick_look(paths) {
                        self.status_message = error;
                    }
                    ui.close_menu();
                }
                if ui.button(self.t("Reveal in Finder")).clicked() {
                    if let Some(e) = self.active_pane().tab().current_entry() {
                        macos_bridge::reveal_in_finder(&e.path);
                    }
                    ui.close_menu();
                }
                if ui.button(self.t("Open with Default App")).clicked() {
                    if let Some(e) = self.active_pane().tab().current_entry() {
                        macos_bridge::open_with_default_app(&e.path);
                    }
                    ui.close_menu();
                }
                ui.separator();
                if ui.button(self.t("Quit")).clicked() {
                    self.persist_config();
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });

            menu_bar_button(ui, t("Mark"), mark, |ui| {
                if ui.button(self.shortcut_label(ctx, t("Select group"), ShortcutAction::SelectGroup)).clicked() {
                    self.dialog = Some(ActiveDialog::SelectPattern {
                        select: true,
                        pattern: "*.*".to_string(),
                    });
                    ui.close_menu();
                }
                if ui.button(self.shortcut_label(ctx, t("Unselect group"), ShortcutAction::UnselectGroup)).clicked() {
                    self.dialog = Some(ActiveDialog::SelectPattern {
                        select: false,
                        pattern: "*.*".to_string(),
                    });
                    ui.close_menu();
                }
                if ui.button(self.shortcut_label(ctx, t("Select All"), ShortcutAction::SelectAll)).clicked() {
                    self.active_pane_mut().tab_mut().select_all();
                    ui.close_menu();
                }
                if ui.button(self.t("Unselect All")).clicked() {
                    self.active_pane_mut().tab_mut().unselect_all();
                    ui.close_menu();
                }
                if ui.button(self.t("Invert Selection (*)")).clicked() {
                    self.active_pane_mut().tab_mut().invert_selection();
                    ui.close_menu();
                }
                ui.separator();
                if ui.button(self.t("Copy Filenames to Clipboard")).clicked() {
                    self.action_copy_filenames(false);
                    ui.close_menu();
                }
                if ui.button(self.t("Copy Full Paths to Clipboard")).clicked() {
                    self.action_copy_filenames(true);
                    ui.close_menu();
                }
                if ui.button(self.t("Edit Comment...")).clicked() {
                    self.action_open_comment();
                    ui.close_menu();
                }
                if ui.button(self.t("Print / Export File List...")).clicked() {
                    self.action_open_file_list();
                    ui.close_menu();
                }
                ui.separator();
                if ui.button(self.t("Compare Directories (Mark Newer)")).clicked() {
                    self.action_compare_dirs_mark_newer();
                    ui.close_menu();
                }
                ui.separator();
                if ui.button(self.shortcut_label(ctx, t("Restore Selection"), ShortcutAction::RestoreSelection)).clicked() {
                    self.action_restore_selection();
                    ui.close_menu();
                }
                if ui.button(self.t("Save Selection to File...")).clicked() {
                    self.action_open_selection_file(true);
                    ui.close_menu();
                }
                if ui.button(self.t("Load Selection from File...")).clicked() {
                    self.action_open_selection_file(false);
                    ui.close_menu();
                }
            });

            menu_bar_button(ui, t("Commands"), commands, |ui| {
                if ui.button(self.shortcut_label(ctx, t("Find Files..."), ShortcutAction::Find)).clicked() {
                    self.action_open_find_files();
                    ui.close_menu();
                }
                if ui.button(self.shortcut_label(ctx, t("Find Duplicate Files..."), ShortcutAction::Duplicates)).clicked() {
                    self.action_open_duplicates();
                    ui.close_menu();
                }
                if ui.button(self.shortcut_label(ctx, t("FTP / FTPS / SFTP Connection..."), ShortcutAction::Ftp)).clicked() {
                    self.action_open_ftp();
                    ui.close_menu();
                }
                if cfg!(target_os = "macos") && ui.button(self.t("Connect to SMB Server")).clicked() {
                    self.dialog = Some(ActiveDialog::NetworkShare { address: "smb://".to_string() });
                    ui.close_menu();
                }
                if ui.button(self.shortcut_label(ctx, t("Send with VeloDrop..."), ShortcutAction::VeloDropSend)).clicked() {
                    self.action_open_velodrop();
                    ui.close_menu();
                }
                if ui.button(self.shortcut_label(ctx, t("Web Development..."), ShortcutAction::WebDev)).clicked() {
                    self.action_open_webdev();
                    ui.close_menu();
                }
                if ui.button(self.t("Synchronize Dirs...")).clicked() {
                    self.action_open_sync_dirs();
                    ui.close_menu();
                }
                ui.separator();
                if ui.button(self.shortcut_label(ctx, t("Directory Hotlist (Bookmarks)..."), ShortcutAction::Hotlist))
                    .clicked()
                {
                    let dir = self.active_pane().tab().current_dir.clone();
                    let title = dir
                        .file_name()
                        .map(|s| display_filename(&s.to_string_lossy()).into_owned())
                        .unwrap_or_else(|| "/".to_string());
                    self.dialog = Some(ActiveDialog::Hotlist {
                        new_title: title,
                        new_path: display_path(&dir),
                    });
                    ui.close_menu();
                }
                if ui.button(self.t("Add Current Dir to Hotlist")).clicked() {
                    let dir = self.active_pane().tab().current_dir.clone();
                    let title = dir
                        .file_name()
                        .map(|s| display_filename(&s.to_string_lossy()).into_owned())
                        .unwrap_or_else(|| "/".to_string());
                    self.config.hotlist.push(BookmarkEntry { title, path: dir });
                    self.config_dirty = true;
                    ui.close_menu();
                }
                ui.separator();
                if ui.button(self.shortcut_label(ctx, t("Swap Panels (Left <-> Right)"), ShortcutAction::Swap))
                    .clicked()
                {
                    self.action_swap_panes();
                    ui.close_menu();
                }
                if ui
                    .button(self.shortcut_label(
                        ctx,
                        t("Target = Source"),
                        ShortcutAction::TargetEqualsSource,
                    ))
                    .clicked()
                {
                    self.action_target_equals_source();
                    ui.close_menu();
                }
                if ui.button(self.t("Calculate Dir Size")).clicked() {
                    self.active_pane_mut().tab_mut().calc_current_dir_size(ctx);
                    ui.close_menu();
                }
                ui.separator();
                if ui.button(self.t("Open Terminal Here")).clicked() {
                    macos_bridge::open_terminal_at(&self.active_pane().tab().current_dir);
                    ui.close_menu();
                }
                ui.separator();
                if ui.button(self.t("User Commands...")).clicked() {
                    self.action_open_user_commands();
                    ui.close_menu();
                }
                if ui.button(self.shortcut_label(ctx, t("History..."), ShortcutAction::History)).clicked() {
                    self.action_open_history();
                    ui.close_menu();
                }
            });

            menu_bar_button(ui, t("Show"), show, |ui| {
                let is_thumbs = self.active_pane().tab().view_mode == PaneViewMode::Thumbnails;
                let is_branch = self.active_pane().tab().branch_view;
                let lbl_thumbs = self.shortcut_label(ctx, t("Thumbnails View"), ShortcutAction::Thumbnails);
                let lbl_list = self.shortcut_label(ctx, t("Detailed List View"), ShortcutAction::DetailedList);
                let lbl_branch = self.shortcut_label(ctx, t("Branch View (All Files)"), ShortcutAction::Branch);
                if ui.selectable_label(is_thumbs, lbl_thumbs).clicked() {
                    self.action_set_view_mode(PaneViewMode::Thumbnails);
                    ui.close_menu();
                }
                let mode = self.active_pane().tab().view_mode;
                if ui.selectable_label(mode == PaneViewMode::Brief, self.shortcut_label(ctx, t("Brief List View"), ShortcutAction::BriefList)).clicked() {
                    self.action_set_view_mode(PaneViewMode::Brief);
                    ui.close_menu();
                }
                if ui.selectable_label(mode == PaneViewMode::List, lbl_list).clicked() {
                    self.action_set_view_mode(PaneViewMode::List);
                    ui.close_menu();
                }
                if ui.selectable_label(is_branch, lbl_branch).clicked() {
                    self.action_toggle_branch();
                    ui.close_menu();
                }
                let label = self.t("Branch view for selected folders");
                if ui.button(label).clicked() {
                    if !self.active_pane_mut().tab_mut().show_partial_branch(sh, df) {
                        self.status_message = self.t("Select one or more local folders.").to_string();
                    }
                    ui.close_menu();
                }
                ui.separator();
                if ui.button(self.shortcut_label(ctx, t("Quick Filter"), ShortcutAction::QuickFilter)).clicked() {
                    self.focus_filter = Some(self.active_side);
                    ui.close_menu();
                }
                if ui
                    .selectable_label(self.show_op_log, self.t("Operation Log"))
                    .clicked()
                {
                    self.show_op_log = !self.show_op_log;
                    ui.close_menu();
                }
                if ui
                    .selectable_label(self.config.show_tree, self.shortcut_label(ctx, t("Directory Tree"), ShortcutAction::Tree))
                    .clicked()
                {
                    self.config.show_tree = !self.config.show_tree;
                    self.config_dirty = true;
                    ui.close_menu();
                }
                let transfer_label = if self.transfers.is_busy() {
                    self.shortcut_label(ctx, t("Background transfers in progress"), ShortcutAction::Transfers)
                } else {
                    self.shortcut_label(ctx, t("Background Transfers"), ShortcutAction::Transfers)
                };
                if ui
                    .selectable_label(self.show_transfers, transfer_label)
                    .clicked()
                {
                    self.show_transfers = !self.show_transfers;
                    ui.close_menu();
                }
                ui.separator();
                let lbl_qv = self.shortcut_label(ctx, t("Quick View Panel"), ShortcutAction::QuickView);
                let lbl_hid = self.shortcut_label(ctx, t("Show Hidden Files"), ShortcutAction::Hidden);
                let lbl_df = self.t("Folders First").to_string();
                if ui.checkbox(&mut self.quick_view, lbl_qv).clicked() {
                    ui.close_menu();
                }
                if ui.checkbox(&mut self.config.show_hidden, lbl_hid).clicked() {
                    self.refresh_both();
                    self.config_dirty = true;
                    ui.close_menu();
                }
                if ui.checkbox(&mut self.config.dirs_first, lbl_df).clicked() {
                    self.refresh_both();
                    self.config_dirty = true;
                    ui.close_menu();
                }
                ui.separator();
                if ui.button(self.shortcut_label(ctx, t("Refresh"), ShortcutAction::Refresh)).clicked() {
                    self.refresh_both();
                    ui.close_menu();
                }
                if ui.button(self.shortcut_label(ctx, t("New Tab"), ShortcutAction::NewTab)).clicked() {
                    let dir = self.active_pane().tab().current_dir.clone();
                    self.active_pane_mut().new_tab(&dir, sh, df);
                    self.config_dirty = true;
                    ui.close_menu();
                }
                if ui.button(self.shortcut_label(ctx, t("Close Tab"), ShortcutAction::CloseTab)).clicked() {
                    self.active_pane_mut().close_active_tab();
                    self.config_dirty = true;
                    ui.close_menu();
                }
                if ui.button(self.t("Toggle Lock Tab")).clicked() {
                    let tab = self.active_pane_mut().tab_mut();
                    tab.locked = !tab.locked;
                    if tab.locked {
                        tab.locked_root = tab.current_dir.clone();
                    }
                    self.config_dirty = true;
                    ui.close_menu();
                }
            });

            menu_bar_button(ui, t("Configuration"), configuration, |ui| {
                ui.menu_button(self.t("Theme"), |ui| {
                    for &tname in THEME_NAMES {
                        if ui.selectable_label(self.config.theme == tname, tname).clicked() {
                            self.config.theme = tname.to_string();
                            self.palette = interface_palette(&self.config, tname);
                            apply_theme(ctx, &self.palette);
                            self.config_dirty = true;
                            ui.close_menu();
                        }
                    }
                });
                ui.menu_button(self.t("Language"), |ui| {
                    for (code, caption) in crate::i18n::language_options(lang) {
                        if ui.selectable_label(self.config.language == code, caption).clicked() {
                            self.config.language = code.to_string();
                            self.lang = Lang::resolve(code);
                            self.reload_fonts(ctx);
                            self.config_dirty = true;
                            ui.close_menu();
                        }
                    }
                });
                ui.separator();
                if ui.button(self.shortcut_label(ctx, t("Preferences..."), ShortcutAction::Preferences)).clicked() {
                    self.open_preferences();
                    ui.close_menu();
                }
            });

            menu_bar_button(ui, t("Help"), help, |ui| {
                if ui.button(t("Check for Updates…")).clicked() {
                    self.updates.start(ctx, &self.config.update_proxy, false);
                    self.dialog = Some(ActiveDialog::Updates);
                    ui.close_menu();
                }
                if ui.button(t("About VeloCommand")).clicked() {
                    self.dialog = Some(ActiveDialog::About);
                    ui.close_menu();
                }
            });
        });
    }

    fn render_toolbar(&mut self, ui: &mut egui::Ui) {
        let pending_cmd = egui::ScrollArea::horizontal()
            .id_salt("main_toolbar")
            .auto_shrink([false, true])
            .show(ui, |ui| self.render_toolbar_row(ui))
            .inner;
        if let Some(cmd) = pending_cmd {
            self.run_user_command(ui.ctx(), &cmd);
        }
    }

    fn render_toolbar_row(&mut self, ui: &mut egui::Ui) -> Option<String> {
        let ctx = ui.ctx().clone();
        let lang = self.lang;
        let t = |key| tr(lang, key);
        let mut pending_cmd: Option<String> = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            let fg = self.palette.inactive_header_fg;
            let accent = self.palette.accent;
            if toolbar_icon_btn(ui, IconKind::Refresh, false, accent, fg, &self.shortcut_label(&ctx, t("Refresh"), ShortcutAction::Refresh)).clicked() {
                self.refresh_both();
            }
            if toolbar_icon_btn(ui, IconKind::SwapPanes, false, accent, fg, &self.shortcut_label(&ctx, t("Swap Panels (Left <-> Right)"), ShortcutAction::Swap)).clicked() {
                self.action_swap_panes();
            }
            if toolbar_icon_btn(ui, IconKind::EqualPanes, false, accent, fg, &self.shortcut_label(&ctx, t("Target = Source"), ShortcutAction::TargetEqualsSource)).clicked() {
                self.action_target_equals_source();
            }
            ui.separator();
            if toolbar_icon_btn(ui, IconKind::FindFiles, false, accent, fg, &self.shortcut_label(&ctx, t("Find Files..."), ShortcutAction::Find)).clicked() {
                self.action_open_find_files();
            }
            if toolbar_icon_btn(ui, IconKind::Duplicates, false, accent, fg, &self.shortcut_label(&ctx, t("Find Duplicate Files..."), ShortcutAction::Duplicates)).clicked() {
                self.action_open_duplicates();
            }
            if toolbar_icon_btn(ui, IconKind::MultiRename, false, accent, fg, &self.shortcut_label(&ctx, t("Multi-Rename Tool..."), ShortcutAction::MultiRename)).clicked() {
                self.action_open_multi_rename(ui.ctx());
            }
            if toolbar_icon_btn(ui, IconKind::SyncDirs, false, accent, fg, t("Synchronize Directories")).clicked() {
                self.action_open_sync_dirs();
            }
            if toolbar_icon_btn(ui, IconKind::CompareDiff, false, accent, fg, t("Compare By Content")).clicked() {
                self.action_compare_by_content(ui.ctx());
            }
            ui.separator();
            if toolbar_icon_btn(ui, IconKind::Pack, false, accent, fg, &self.shortcut_label(&ctx, t("Pack Archive..."), ShortcutAction::Pack)).clicked() {
                self.action_open_pack();
            }
            if toolbar_icon_btn(ui, IconKind::Unpack, false, accent, fg, &self.shortcut_label(&ctx, t("Unpack Archive..."), ShortcutAction::Unpack)).clicked() {
                self.action_open_unpack();
            }
            if toolbar_icon_btn(ui, IconKind::Checksum, false, accent, fg, t("Checksums: CRC32 / MD5 / SHA-256")).clicked() {
                self.action_checksums(ui.ctx());
            }
            if toolbar_icon_btn(ui, IconKind::Attributes, false, accent, fg, t("Change Attributes / Permissions")).clicked() {
                self.action_open_attributes(ui.ctx());
            }
            if toolbar_icon_btn(ui, IconKind::EncodeDecode, false, accent, fg, &self.shortcut_label(&ctx, t("Encode / Decode (UUE, Base64)..."), ShortcutAction::Encode)).clicked() {
                self.action_open_encode();
            }
            ui.separator();
            let is_thumbs = self.active_pane().tab().view_mode == PaneViewMode::Thumbnails;
            let is_branch = self.active_pane().tab().branch_view;
            if toolbar_icon_btn(ui, IconKind::ViewThumbs, is_thumbs, accent, fg, &self.shortcut_label(&ctx, t("Thumbnails View"), ShortcutAction::Thumbnails)).clicked() {
                let target = if is_thumbs {
                    PaneViewMode::List
                } else {
                    PaneViewMode::Thumbnails
                };
                self.action_set_view_mode(target);
            }
            if toolbar_icon_btn(ui, IconKind::BranchView, is_branch, accent, fg, &self.shortcut_label(&ctx, t("Branch View (All Files)"), ShortcutAction::Branch)).clicked() {
                self.action_toggle_branch();
            }
            ui.separator();
            if toolbar_icon_btn(ui, IconKind::QuickView, self.quick_view, accent, fg, &self.shortcut_label(&ctx, t("Quick View Panel"), ShortcutAction::QuickView)).clicked() {
                self.quick_view = !self.quick_view;
            }
            if toolbar_icon_btn(ui, IconKind::HiddenFiles, self.config.show_hidden, accent, fg, &self.shortcut_label(&ctx, t("Show Hidden Files"), ShortcutAction::Hidden)).clicked() {
                self.config.show_hidden = !self.config.show_hidden;
                self.refresh_both();
                self.config_dirty = true;
            }
            if toolbar_icon_btn(ui, IconKind::Hotlist, false, accent, fg, &self.shortcut_label(&ctx, t("Directory Hotlist (Bookmarks)..."), ShortcutAction::Hotlist)).clicked() {
                let dir = self.active_pane().tab().current_dir.clone();
                let title = dir
                    .file_name()
                    .map(|s| display_filename(&s.to_string_lossy()).into_owned())
                    .unwrap_or_else(|| "/".to_string());
                self.dialog = Some(ActiveDialog::Hotlist {
                    new_title: title,
                    new_path: display_path(&dir),
                });
            }
            if toolbar_icon_btn(ui, IconKind::History, false, accent, fg, &self.shortcut_label(&ctx, t("History..."), ShortcutAction::History)).clicked() {
                self.action_open_history();
            }
            if toolbar_icon_btn(ui, IconKind::BranchView, self.config.show_tree, accent, fg, &self.shortcut_label(&ctx, t("Directory Tree"), ShortcutAction::Tree)).clicked() {
                self.config.show_tree = !self.config.show_tree;
                self.config_dirty = true;
            }
            let queue_tip = self.shortcut_label(&ctx, t(if self.transfers.is_busy() { "Background transfers in progress" } else { "Background Transfers" }), ShortcutAction::Transfers);
            if toolbar_icon_btn(ui, IconKind::SwapPanes, self.show_transfers, accent, fg, &queue_tip).clicked()
            {
                self.show_transfers = !self.show_transfers;
            }
            if toolbar_icon_btn(ui, IconKind::Terminal, false, accent, fg, t("Open Terminal in Active Directory")).clicked() {
                macos_bridge::open_terminal_at(&self.active_pane().tab().current_dir);
            }

            if toolbar_icon_btn(ui, IconKind::Drive, false, accent, fg, &self.shortcut_label(&ctx, t("FTP / FTPS / SFTP Connection..."), ShortcutAction::Ftp)).clicked() {
                self.action_open_ftp();
            }
            if toolbar_icon_btn(ui, IconKind::Settings, false, accent, fg, self.t("Preferences...")).clicked() {
                self.open_preferences();
            }

            let commands = self.config.user_commands.clone();
            ui.menu_button("⋯", |ui| {
                if commands.is_empty() {
                    ui.label(RichText::new(t("No user commands defined")).small());
                    if ui.button(t("Define User Commands...")).clicked() {
                        self.action_open_user_commands();
                        ui.close_menu();
                    }
                } else {
                    for cmd in &commands {
                        if ui.button(&cmd.title).on_hover_text(&cmd.command).clicked() {
                            pending_cmd = Some(cmd.command.clone());
                            ui.close_menu();
                        }
                    }
                    ui.separator();
                    if ui.button(t("Edit User Commands...")).clicked() {
                        self.action_open_user_commands();
                        ui.close_menu();
                    }
                }
            });
        });
        pending_cmd
    }

    fn render_drive_bar(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let sh = self.config.show_hidden;
        let df = self.config.dirs_first;
        let active_remote_id = self
            .active_pane()
            .tab()
            .remote_ctx
            .as_ref()
            .map(|r| r.connection_id);
        let current_active_dir = self.active_pane().tab().current_dir.clone();
        let disk = self.active_pane().tab().disk_space.clone();
        let mut open_remote_id: Option<u64> = None;
        let mut disconnect_id: Option<u64> = None;

        ui.add_space(2.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let vols = self.volumes.clone();
            for v in vols {
                let is_cur = active_remote_id.is_none() && current_active_dir == v.path;
                let (clicked, _) = drive_chip_button(
                    ui,
                    &display_filename(&v.label),
                    is_cur,
                    false,
                    None,
                    &display_path(&v.path),
                    &self.palette,
                );
                if clicked {
                    self.active_pane_mut().tab_mut().navigate_to(v.path, sh, df);
                    self.config_dirty = true;
                }
            }
            if !self.remote_connections.is_empty() {
                ui.separator();
                let remotes = self.remote_connections.clone();
                let disconnect_tip = tr(self.lang, "Disconnect");
                for r in remotes {
                    let is_cur = active_remote_id == Some(r.id);
                    let tip = format!("{}@{}:{}", r.user, r.host, r.port);
                    let (clicked, close) = drive_chip_button(
                        ui,
                        &r.label,
                        is_cur,
                        true,
                        Some(disconnect_tip),
                        &tip,
                        &self.palette,
                    );
                    if close {
                        disconnect_id = Some(r.id);
                    } else if clicked {
                        open_remote_id = Some(r.id);
                    }
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(ds) = disk {
                    ui.label(
                        RichText::new(crate::i18n::message(self.lang, "Free space: {0} / {1}", &[&(format_size(ds.free_bytes)).to_string(), &(format_size(ds.total_bytes)).to_string()]))
                        .small()
                        .color(self.palette.muted_fg),
                    );
                }
            });
        });
        ui.add_space(2.0);

        if let Some(id) = disconnect_id {
            self.disconnect_remote(id);
        } else if let Some(id) = open_remote_id {
            let side = self.active_side;
            self.open_remote_in_pane(&ctx, side, id);
        }
    }

    fn render_pane(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, side: PaneSide) {
        let lang = self.lang;
        let t = |key| tr(lang, key);
        let pane_click_rect = ui.available_rect_before_wrap();
        // File panes route Tab and arrow keys themselves. Keep their focus IDs alive
        // outside egui's widget traversal so buttons cannot take over those keys.
        ctx.check_for_id_clash(pane_focus_id(side), pane_click_rect, "file pane");
        let pane_response = ui.interact(
            pane_click_rect,
            egui::Id::new(("pane_click_area", side)),
            Sense {
                focusable: false,
                ..Sense::click()
            },
        );
        if pane_response.clicked() {
            self.focus_file_pane(ctx, side);
        }
        let is_active = self.active_side == side;
        let sh = self.config.show_hidden;
        let df = self.config.dirs_first;
        let font_size = self.config.font_size;
        let newtab_tip = self.shortcut_label(ctx, t("New Tab"), ShortcutAction::NewTab);
        let close_tab_tip = t("Close Tab");
        let back_tip = self.shortcut_label(ctx, t("Back"), ShortcutAction::Back);
        let forward_tip = self.shortcut_label(ctx, t("Forward"), ShortcutAction::Forward);
        let parent_tip = self.shortcut_label(ctx, t("Parent"), ShortcutAction::Parent);
        let hotlist_tip = self.shortcut_label(ctx, t("Directory Hotlist (Bookmarks)..."), ShortcutAction::Hotlist);
        let history_tip = self.shortcut_label(ctx, t("History..."), ShortcutAction::History);
        let thumbnails_tip = self.shortcut_label(ctx, t("Thumbnails View"), ShortcutAction::Thumbnails);
        let detailedlist_tip = self.shortcut_label(ctx, t("Detailed List View"), ShortcutAction::DetailedList);
        let branch_tip = self.shortcut_label(ctx, t("Branch View (All Files)"), ShortcutAction::Branch);
        let pal = self.palette.clone();

        // Check if this pane should render Quick View instead of files
        if self.quick_view && !is_active {
            if let Some(cur) = self.active_pane().tab().current_entry().cloned() {
                if !cur.is_parent {
                    if let Some(arc) = self.active_pane().tab().archive_ctx.clone() {
                        if !cur.is_dir {
                            self.quick_viewer.load_archive_entry(
                                ctx,
                                &arc.archive_path,
                                &cur.path.to_string_lossy(),
                            );
                        }
                    } else {
                        self.quick_viewer.load_path(ctx, &cur.path);
                    }
                }
            }
            egui::Frame::none()
                .fill(pal.panel_bg)
                .stroke(Stroke::new(1.0_f32, pal.border))
                .inner_margin(6.0)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(t("Quick View"))
                                .strong()
                                .color(pal.accent),
                        );
                        if let Some(ref p) = self.quick_viewer.path {
                            ui.label(
                                RichText::new(
                                    p.file_name()
                                        .map(|s| display_filename(&s.to_string_lossy()).into_owned())
                                        .unwrap_or_default(),
                                )
                                .color(pal.muted_fg),
                            );
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if drawer_close_button(ui, &pal, t("Close")).clicked() {
                                self.quick_view = false;
                            }
                        });
                    });
                    ui.separator();
                    self.quick_viewer.render_body(ui, font_size, lang);
                });
            return;
        }

        // Deferred actions from inside pane closure
        let mut trigger_view = false;
        let mut trigger_edit = false;
        let mut trigger_copy = false;
        let mut trigger_move = false;
        let mut trigger_rename = false;
        let mut trigger_delete = false;
        let mut trigger_pack = false;
        let mut trigger_velodrop = false;
        let mut trigger_unpack = false;
        let mut trigger_extract_here = false;
        let mut trigger_extract_subfolder = false;
        let mut trigger_checksum = false;
        let mut permissions_path = None;
        let mut open_hotlist = false;
        let mut open_history = false;
        let mut view_mode_target: Option<PaneViewMode> = None;
        let mut toggle_branch_flag = false;
        let mut remote_nav_req: Option<(u64, String)> = None;

        egui::Frame::none()
            .fill(pal.panel_bg)
            .stroke(Stroke::new(1.0_f32, pal.border))
            .rounding(9.0)
            .inner_margin(4.0)
            .show(ui, |ui| {
                let content_width = ui.available_width();

                // 1. Classic Folder Tab Bar
                let mut switch_tab: Option<usize> = None;
                let mut close_tab_idx: Option<usize> = None;
                let mut add_tab = false;
                let mut activate_this_side = false;
                let mut mark_dirty = false;
                let mut active_tab_rect: Option<(egui::Rect, bool)> = None;

                const TAB_HEIGHT: f32 = 26.0;
                let strip_top = ui.cursor().top();
                let strip_left = ui.cursor().left();
                let strip_baseline_y = strip_top + TAB_HEIGHT;
                let add_button_size = egui::vec2(26.0, TAB_HEIGHT);
                let strip_width = (content_width - add_button_size.x - 2.0).max(0.0);

                let prev_item_spacing = ui.spacing().item_spacing;
                ui.spacing_mut().item_spacing.y = 0.0;

                ui.allocate_ui_with_layout(
                    egui::vec2(content_width, TAB_HEIGHT),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        let pane = self.pane_mut(side);
                        let tab_count = pane.tabs.len();
                        let max_tab_width = (strip_width / (tab_count.max(1) as f32).min(4.0))
                            .clamp(76.0, 176.0);

                        egui::ScrollArea::horizontal()
                            .id_salt(("directory_tabs", side))
                            .max_width(strip_width)
                            .max_height(TAB_HEIGHT)
                            .min_scrolled_width(0.0)
                            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                            .show(ui, |ui| {
                                let selection_id = ui.id().with("active_tab");
                                let active_changed = ui.data_mut(|data| {
                                    let previous = data.get_temp::<usize>(selection_id);
                                    data.insert_temp(selection_id, pane.active_tab);
                                    previous != Some(pane.active_tab)
                                });
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 0.0;
                                    for (index, tab) in pane.tabs.iter().enumerate() {
                                        let selected = index == pane.active_tab;
                                        let next_selected = index + 1 == pane.active_tab;
                                        let show_divider = !selected
                                            && !next_selected
                                            && index + 1 < tab_count;
                                        let close_tip = (tab_count > 1 && !tab.locked)
                                            .then_some(close_tab_tip);
                                        let (rect, select, close) = directory_tab_button(
                                            ui,
                                            &tab.title(lang),
                                            selected,
                                            is_active,
                                            tab.locked,
                                            show_divider,
                                            close_tip,
                                            max_tab_width,
                                            TAB_HEIGHT,
                                            &pal,
                                        );
                                        if selected {
                                            active_tab_rect = Some((rect, tab.locked));
                                            if active_changed {
                                                ui.scroll_to_rect(rect, None);
                                            }
                                        }
                                        if select {
                                            switch_tab = Some(index);
                                            activate_this_side = true;
                                        }
                                        if close {
                                            close_tab_idx = Some(index);
                                        }
                                    }
                                });
                            });

                        // Crisp '+' button aligned to the exact same TAB_HEIGHT & baseline
                        let (add_rect, add_resp) =
                            ui.allocate_exact_size(add_button_size, Sense::click());
                        if ui.is_rect_visible(add_rect) {
                            let p = ui.painter();
                            let icon_rect =
                                egui::Rect::from_center_size(add_rect.center(), egui::vec2(20.0, 20.0));
                            if add_resp.is_pointer_button_down_on() {
                                p.rect_filled(
                                    icon_rect,
                                    4.0,
                                    pal.inactive_header_bg.lerp_to_gamma(pal.file_fg, 0.18),
                                );
                            } else if add_resp.hovered() {
                                p.rect_filled(
                                    icon_rect,
                                    4.0,
                                    pal.inactive_header_bg.lerp_to_gamma(pal.file_fg, 0.10),
                                );
                            }
                            let c = add_rect.center();
                            let fg = if add_resp.hovered() {
                                pal.file_fg
                            } else {
                                pal.muted_fg
                            };
                            let plus_stroke = Stroke::new(1.4_f32, fg);
                            p.line_segment([egui::pos2(c.x - 4.5, c.y), egui::pos2(c.x + 4.5, c.y)], plus_stroke);
                            p.line_segment([egui::pos2(c.x, c.y - 4.5), egui::pos2(c.x, c.y + 4.5)], plus_stroke);
                        }
                        if add_resp.on_hover_text(&newtab_tip).clicked() {
                            add_tab = true;
                            activate_this_side = true;
                        }
                    },
                );

                {
                    let pane = self.pane_mut(side);
                    if let Some(i) = switch_tab {
                        pane.active_tab = i;
                        mark_dirty = true;
                    }
                    if let Some(i) = close_tab_idx {
                        mark_dirty |= pane.close_tab(i);
                    }
                    if add_tab {
                        let dir = pane.tab().current_dir.clone();
                        pane.new_tab(&dir, sh, df);
                        mark_dirty = true;
                    }
                }

                // 2. Path Header Bar (full-width, connects seamlessly under the active tab)
                let hdr_fg = pal.inactive_header_fg;
                let hdr_pad_x = 6.0;
                let hdr_inner_w = (content_width - hdr_pad_x * 2.0 - 2.0).max(0.0);

                let hdr_resp = egui::Frame::none()
                    .fill(pal.inactive_header_bg)
                    .stroke(Stroke::new(1.0_f32, pal.border))
                    .inner_margin(egui::Margin::symmetric(hdr_pad_x, 3.0))
                    .rounding(egui::Rounding {
                        nw: 0.0,
                        ne: 0.0,
                        sw: 6.0,
                        se: 6.0,
                    })
                    .show(ui, |ui| {
                        ui.set_width(hdr_inner_w);
                        ui.spacing_mut().item_spacing.y = prev_item_spacing.y;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            let tab = self.pane_mut(side).tab_mut();
                            if mini_icon_btn(ui, IconKind::Back, hdr_fg, pal.accent, &back_tip).clicked() {
                                tab.go_back(sh, df);
                                activate_this_side = true;
                            }
                            if mini_icon_btn(ui, IconKind::Forward, hdr_fg, pal.accent, &forward_tip).clicked() {
                                tab.go_forward(sh, df);
                                activate_this_side = true;
                            }
                            if mini_icon_btn(ui, IconKind::ParentUp, hdr_fg, pal.accent, &parent_tip).clicked() {
                                if let Some(ref remote) = tab.remote_ctx {
                                    remote_nav_req = Some((remote.connection_id, "..".to_string()));
                                } else {
                                    tab.go_parent(sh, df);
                                    mark_dirty = true;
                                }
                                activate_this_side = true;
                            }
                            if mini_icon_btn(ui, IconKind::Root, hdr_fg, pal.accent, t("Root")).clicked() {
                                tab.navigate_to(PathBuf::from("/"), sh, df);
                                activate_this_side = true;
                                mark_dirty = true;
                            }
                            if mini_icon_btn(ui, IconKind::Home, hdr_fg, pal.accent, t("Home")).clicked() {
                                if let Some(h) = dirs::home_dir() {
                                    tab.navigate_to(h, sh, df);
                                    activate_this_side = true;
                                    mark_dirty = true;
                                }
                            }
                            if mini_icon_btn(ui, IconKind::Hotlist, hdr_fg, pal.accent, &hotlist_tip).clicked() {
                                activate_this_side = true;
                                open_hotlist = true;
                            }
                            if mini_icon_btn(ui, IconKind::History, hdr_fg, pal.accent, &history_tip).clicked() {
                                activate_this_side = true;
                                open_history = true;
                            }
                            ui.separator();
                            if pane_view_icon_btn(
                                ui,
                                IconKind::ViewThumbs,
                                tab.view_mode == PaneViewMode::Thumbnails,
                                pal.accent,
                                hdr_fg,
                                &thumbnails_tip,
                            ).clicked()
                            {
                                view_mode_target = Some(PaneViewMode::Thumbnails);
                                activate_this_side = true;
                            }
                            if pane_view_icon_btn(
                                ui,
                                IconKind::ViewFull,
                                tab.view_mode == PaneViewMode::List,
                                pal.accent,
                                hdr_fg,
                                &detailedlist_tip,
                            ).clicked()
                            {
                                view_mode_target = Some(PaneViewMode::List);
                                activate_this_side = true;
                            }
                            if pane_view_icon_btn(
                                ui,
                                IconKind::BranchView,
                                tab.branch_view,
                                pal.accent,
                                hdr_fg,
                                &branch_tip,
                            ).clicked()
                            {
                                toggle_branch_flag = true;
                                activate_this_side = true;
                            }

                            if tab.path_edit_mode {
                                let path_len = tab.path_edit_buf.chars().count();
                                let resp = focused_text_edit_selected(
                                    ui,
                                    egui::TextEdit::singleline(&mut tab.path_edit_buf)
                                        .desired_width(ui.available_width() - 36.0),
                                    path_len,
                                );
                                if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                                    let typed = tab.path_edit_buf.trim().to_string();
                                    if let Some(ref remote) = tab.remote_ctx {
                                        if !typed.is_empty() {
                                            remote_nav_req = Some((remote.connection_id, typed));
                                        }
                                    } else {
                                        let p = PathBuf::from(&typed);
                                        if p.is_dir() {
                                            tab.navigate_to(p, sh, df);
                                            mark_dirty = true;
                                        }
                                    }
                                    tab.path_edit_mode = false;
                                } else if ui.input(|i| i.key_pressed(Key::Escape)) {
                                    tab.path_edit_mode = false;
                                }
                            } else {
                                let path_str = tab.display_path(lang);
                                let resp = ui.add(
                                    egui::Label::new(
                                        RichText::new(&path_str)
                                            .strong()
                                            .color(hdr_fg)
                                            .size(font_size - 0.5),
                                    )
                                    .truncate()
                                    .sense(Sense::click()),
                                );
                                if resp.clicked() {
                                    activate_this_side = true;
                                }
                                if resp.double_clicked() {
                                    tab.path_edit_buf = if let Some(ref remote) = tab.remote_ctx {
                                        display_filename(&remote.cwd).into_owned()
                                    } else {
                                        display_path(&tab.current_dir)
                                    };
                                    tab.path_edit_mode = true;
                                }
                            }
                        });
                    });

                // Erase the 1px top border seam of the header bar right underneath the active tab.
                let seam_y = hdr_resp.response.rect.top();
                if let Some((tr_rect, active_locked)) = active_tab_rect {
                    let seam_left = (tr_rect.left() + 1.0).max(strip_left + 1.0);
                    let seam_right = (tr_rect.right() - 1.0).min(strip_left + strip_width - 1.0);
                    if seam_right > seam_left {
                        let seam_fill = if active_locked {
                            locked_tab_fill(&pal, true)
                        } else {
                            pal.inactive_header_bg
                        };
                        ui.painter().line_segment(
                            [
                                egui::pos2(seam_left, seam_y),
                                egui::pos2(seam_right, seam_y),
                            ],
                            Stroke::new(2.5_f32, seam_fill),
                        );
                    }
                }
                let _ = strip_baseline_y;
                ui.spacing_mut().item_spacing.y = prev_item_spacing.y;
                ui.add_space(4.0);

                if let Some(mode) = view_mode_target {
                    self.pane_mut(side).tab_mut().set_view_mode(mode);
                    mark_dirty = true;
                }
                if toggle_branch_flag {
                    let tab = self.pane_mut(side).tab_mut();
                    tab.toggle_branch_view(sh, df);
                    mark_dirty = true;
                }

                let list_colors = file_list_palette(&self.config);
                let view_mode = self.pane_mut(side).tab().view_mode;
                let brief = view_mode == PaneViewMode::Brief;
                let thumbnails = view_mode == PaneViewMode::Thumbnails;
                let show_ext = !brief && self.config.column_ext;
                let show_size = !brief && self.config.column_size;
                let show_date = !brief && self.config.column_date;
                let show_attr = !brief && self.config.column_attr;
                let widths = file_column_widths(
                    content_width,
                    self.config.column_name_width,
                    [
                        show_ext.then_some(self.config.column_ext_width),
                        show_size.then_some(self.config.column_size_width),
                        show_date.then_some(self.config.column_date_width),
                        show_attr.then_some(self.config.column_attr_width),
                    ],
                );
                let mut sort_clicked = None;
                if !thumbnails {
                    ui.add_space(4.0);
                    let tab = self.pane_mut(side).tab();
                    let (sort_field, sort_order) = (tab.sort_field, tab.sort_order);
                    let (header, _) = ui.allocate_exact_size(
                        egui::vec2(content_width, (font_size + 13.0).max(26.0)),
                        Sense::hover(),
                    );
                    let painter = ui.painter();
                    painter.rect_filled(
                        header,
                        egui::Rounding {
                            nw: 6.0,
                            ne: 6.0,
                            sw: 0.0,
                            se: 0.0,
                        },
                        list_colors.inactive_header_bg,
                    );
                    let gap = egui::Rect::from_min_max(
                        header.left_bottom(),
                        egui::pos2(header.right(), ui.available_rect_before_wrap().top()),
                    );
                    painter.rect_filled(gap, 0.0, list_colors.panel_bg);
                    painter.hline(
                        header.x_range(),
                        header.bottom(),
                        Stroke::new(1.0_f32, list_colors.border),
                    );
                    let columns = [
                        (
                            "Name",
                            Some(SortField::Name),
                            &mut self.config.column_name_width,
                            110.0,
                            1200.0,
                        ),
                        (
                            "Ext",
                            Some(SortField::Extension),
                            &mut self.config.column_ext_width,
                            40.0,
                            180.0,
                        ),
                        (
                            "Size",
                            Some(SortField::Size),
                            &mut self.config.column_size_width,
                            40.0,
                            180.0,
                        ),
                        (
                            "Date",
                            Some(SortField::Modified),
                            &mut self.config.column_date_width,
                            40.0,
                            180.0,
                        ),
                        (
                            "Attr",
                            None,
                            &mut self.config.column_attr_width,
                            40.0,
                            240.0,
                        ),
                    ];
                    for ((label, field, target, min, max), rect) in
                        columns.into_iter().zip(file_column_rects(header, widths))
                    {
                        if rect.width() <= 0.0 {
                            continue;
                        }
                        let handle_width = 8.0_f32.min(rect.width() * 0.25);
                        let mut label_rect = rect;
                        label_rect.max.x -= handle_width;
                        let sense = if field.is_some() {
                            Sense::click()
                        } else {
                            Sense::hover()
                        };
                        let response =
                            ui.interact(label_rect, ui.id().with(("column", label)), sense);
                        if response.hovered() && field.is_some() {
                            painter.rect_filled(label_rect, 3.0, list_colors.active_header_bg);
                        }
                        if response.clicked() {
                            sort_clicked = field;
                        }
                        let mut text_rect = label_rect.shrink2(egui::vec2(5.0, 0.0));
                        if field == Some(sort_field) && text_rect.width() > 15.0 {
                            let arrow = if sort_order == SortOrder::Ascending {
                                "▲"
                            } else {
                                "▼"
                            };
                            painter.text(
                                text_rect.right_center(),
                                egui::Align2::RIGHT_CENTER,
                                arrow,
                                egui::FontId::proportional(font_size - 2.0),
                                list_colors.accent,
                            );
                            text_rect.max.x -= 14.0;
                        }
                        paint_file_cell(
                            ui,
                            text_rect,
                            t(label).to_owned(),
                            egui::FontId::proportional(font_size - 1.0),
                            list_colors.muted_fg,
                            egui::Align::Min,
                        );
                        let handle = egui::Rect::from_min_max(
                            egui::pos2(label_rect.right(), rect.top()),
                            rect.right_bottom(),
                        );
                        let drag = ui
                            .interact(
                                handle,
                                ui.id().with(("column_resize", label)),
                                Sense::drag(),
                            )
                            .on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
                            .on_hover_text(t("Drag to resize this column"));
                        let color = if drag.hovered() || drag.dragged() {
                            list_colors.accent
                        } else {
                            list_colors.border
                        };
                        painter.vline(
                            handle.center().x,
                            handle.shrink2(egui::vec2(0.0, 7.0)).y_range(),
                            Stroke::new(1.0_f32, color),
                        );
                        if drag.dragged() {
                            let start_width = if *target <= 0.0 {
                                rect.width()
                            } else {
                                *target
                            };
                            *target = (start_width + drag.drag_delta().x).clamp(min, max);
                            mark_dirty = true;
                        }
                    }
                } else {
                    ui.add_space(6.0);
                }

                if let Some(sf) = sort_clicked {
                    self.pane_mut(side).tab_mut().set_sort(sf, df);
                    activate_this_side = true;
                }
                if activate_this_side {
                    self.focus_file_pane(ctx, side);
                }
                if mark_dirty {
                    self.config_dirty = true;
                }

                // 4. Listing status
                if self.pane_mut(side).tab().listing_pending() {
                    ui.painter().rect_filled(
                        ui.available_rect_before_wrap(),
                        0.0,
                        list_colors.panel_bg,
                    );
                    let label = if self.pane_mut(side).tab().archive_ctx.is_some() {
                        "Reading archive…"
                    } else {
                        "Loading folder…"
                    };
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().color(list_colors.muted_fg));
                        ui.colored_label(list_colors.muted_fg, self.t(label));
                    });
                    return;
                }
                let want_filter_focus = self.focus_filter == Some(side);
                render_pane_footer(
                    ui,
                    pane_filter_id(side),
                    self.pane_mut(side).tab_mut(),
                    lang,
                    pal.muted_fg,
                    content_width,
                    want_filter_focus,
                );
                if want_filter_focus {
                    self.focus_filter = None;
                }

                // 5. Virtualized File List
                ui.painter().rect_filled(
                    ui.available_rect_before_wrap(),
                    0.0,
                    list_colors.panel_bg,
                );
                if self.pane_mut(side).tab().size_pending() {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().color(list_colors.muted_fg));
                        ui.colored_label(list_colors.muted_fg, self.t("Calculating folder size…"));
                    });
                }
                if let Some(err) = self.pane_mut(side).tab().last_error.clone() {
                    let error_color = if list_colors.dark {
                        Color32::from_rgb(248, 113, 113)
                    } else {
                        Color32::from_rgb(153, 27, 27)
                    };
                    ui.colored_label(error_color, err);
                }
                if thumbnails {
                    self.render_thumbnail_grid(ctx, ui, side, &list_colors);
                } else {
                let row_h = if brief { font_size + 4.0 } else { (font_size + 6.0).max(20.0) };
                let list_h = ui.available_height().max(0.0);

                let vis = self.pane_mut(side).tab().visible_indices();
                let total_rows = vis.len();
                let tab = self.pane_mut(side).tab_mut();
                let scroll_flag = std::mem::take(&mut tab.scroll_to_cursor);
                let cursor = tab.cursor;
                let is_archive_listing = tab.archive_ctx.is_some();
                let local_listing = !is_archive_listing && tab.remote_ctx.is_none();

                let mut clicked_row = None;
                let mut dragged_row = None;
                let mut ctx_menu_row: Option<usize> = None;

                let salt = ("pane_scroll", side == PaneSide::Left, brief);
                let scroll = egui::ScrollArea::vertical().id_salt(salt)
                    .max_height(list_h).auto_shrink([false, false]);
                scroll_to_visible_row(ui, scroll, salt, scroll_flag.then_some(cursor), row_h, list_h)
                    .show_rows(ui, row_h, total_rows, |ui, row_range| {
                        let w = ui.available_width();
                        for vis_pos in row_range {
                            let entry_idx = vis[vis_pos];
                            let (entry, is_cursor, is_selected) = {
                                let tab = self.pane_mut(side).tab();
                                let e = &tab.entries[entry_idx];
                                (e.clone(), vis_pos == tab.cursor, tab.selected.contains(&e.name))
                            };

                            let fg = if is_selected {
                                list_colors.selected_fg
                            } else if entry.is_parent || entry.is_dir {
                                list_colors.dir_fg
                            } else if entry.is_symlink {
                                list_colors.symlink_fg
                            } else if entry.is_archive {
                                list_colors.archive_fg
                            } else if entry.is_hidden {
                                list_colors.hidden_fg
                            } else {
                                list_colors.file_fg
                            };

                            let (_, rect) = ui.allocate_space(egui::vec2(w, row_h));
                            let resp = ui.interact(
                                rect,
                                ui.id().with(("file_row", &entry.path)),
                                file_row_sense(!entry.is_parent && local_listing),
                            );
                            let bg = if is_cursor && is_active {
                                list_colors.cursor_active_bg
                            } else if is_cursor {
                                list_colors.cursor_inactive_bg
                            } else if is_selected {
                                let tint = if list_colors.dark { 0.18 } else { 0.14 };
                                list_colors
                                    .panel_bg
                                    .lerp_to_gamma(list_colors.selected_fg, tint)
                            } else if vis_pos % 2 == 1 {
                                list_colors.alt_row_bg
                            } else {
                                list_colors.panel_bg
                            };
                            let painter = ui.painter();
                            let row_rect = rect.shrink2(egui::vec2(2.0, 0.5));
                            if bg != list_colors.panel_bg {
                                painter.rect_filled(row_rect, 5.0, bg);
                            }
                            if is_cursor && is_active {
                                let bar_color = if is_selected {
                                    list_colors.selected_fg
                                } else {
                                    list_colors.accent
                                };
                                painter.rect_stroke(
                                    row_rect.shrink(0.5),
                                    5.0,
                                    Stroke::new(1.5_f32, list_colors.accent),
                                );
                                let bar = egui::Rect::from_min_max(
                                    egui::pos2(row_rect.left() + 1.0, row_rect.top() + 2.0),
                                    egui::pos2(row_rect.left() + 4.0, row_rect.bottom() - 2.0),
                                );
                                painter.rect_filled(bar, 1.5, bar_color);
                            } else if is_cursor {
                                painter.rect_stroke(
                                    row_rect.shrink(0.5),
                                    5.0,
                                    Stroke::new(1.0_f32, list_colors.border),
                                );
                                if is_selected {
                                    let bar = egui::Rect::from_min_max(
                                        egui::pos2(row_rect.left() + 1.0, row_rect.top() + 2.0),
                                        egui::pos2(row_rect.left() + 4.0, row_rect.bottom() - 2.0),
                                    );
                                    painter.rect_filled(bar, 1.5, list_colors.selected_fg);
                                }
                            } else if is_selected {
                                painter.rect_stroke(
                                    row_rect.shrink(0.5),
                                    5.0,
                                    Stroke::new(
                                        1.0_f32,
                                        list_colors.selected_fg.gamma_multiply(0.45),
                                    ),
                                );
                                let bar = egui::Rect::from_min_max(
                                    egui::pos2(row_rect.left() + 1.0, row_rect.top() + 2.0),
                                    egui::pos2(row_rect.left() + 4.0, row_rect.bottom() - 2.0),
                                );
                                painter.rect_filled(bar, 1.5, list_colors.selected_fg);
                            }

                            let [mut name_rect, ext_rect, size_rect, date_rect, attr_rect] =
                                file_column_rects(rect, widths);
                            name_rect = name_rect.shrink2(egui::vec2(5.0, 0.0));
                            if self.config.show_file_icons {
                                let icon_size = (row_h - 5.0).min(17.0);
                                let icon = file_icon_kind(
                                    entry.is_parent,
                                    entry.is_dir,
                                    entry.is_symlink,
                                    entry.is_archive,
                                    &entry.extension,
                                );
                                let icon_rect = egui::Rect::from_min_size(
                                    egui::pos2(
                                        name_rect.left(),
                                        name_rect.center().y - icon_size / 2.0,
                                    ),
                                    egui::Vec2::splat(icon_size),
                                );
                                paint_icon(
                                    &painter.with_clip_rect(name_rect),
                                    icon_rect,
                                    icon,
                                    fg,
                                    list_colors.accent,
                                );
                                name_rect.min.x += icon_size + 7.0;
                            }
                            let name = if show_ext { &entry.stem } else { &entry.name };
                            let name =
                                if entry.is_dir && !entry.is_parent && !self.config.show_file_icons
                                {
                                    format!("[{}]", display_filename(name))
                                } else {
                                    display_filename(name).into_owned()
                                };
                            paint_file_cell(
                                ui,
                                name_rect,
                                name,
                                egui::FontId::proportional(font_size),
                                fg,
                                egui::Align::Min,
                            );
                            let detail_fg = if is_selected {
                                list_colors.selected_fg
                            } else if is_cursor && is_active {
                                list_colors
                                    .file_fg
                                    .lerp_to_gamma(list_colors.muted_fg, 0.35)
                            } else {
                                list_colors.muted_fg
                            };
                            let detail = |cell: egui::Rect, text: String, align| {
                                paint_file_cell(
                                    ui,
                                    cell.shrink2(egui::vec2(5.0, 0.0)),
                                    text,
                                    egui::FontId::proportional((font_size - 1.0).max(9.0)),
                                    detail_fg,
                                    align,
                                );
                            };
                            if show_ext {
                                detail(
                                    ext_rect,
                                    display_filename(&entry.extension).into_owned(),
                                    egui::Align::Min,
                                );
                            }
                            if show_size {
                                detail(size_rect, entry.display_size(), egui::Align::Max);
                            }
                            if show_date {
                                detail(date_rect, entry.display_modified(), egui::Align::Min);
                            }
                            if show_attr {
                                detail(attr_rect, entry.permissions_str, egui::Align::Min);
                            }

                            if resp.clicked() {
                                clicked_row = Some((vis_pos, ui.input(|i| i.modifiers), false));
                            }
                            if resp.double_clicked() {
                                clicked_row = Some((vis_pos, egui::Modifiers::NONE, true));
                            }
                            if resp.drag_started_by(egui::PointerButton::Primary) {
                                dragged_row = Some(vis_pos);
                            }
                            resp.context_menu(|ui| {
                                ctx_menu_row = Some(vis_pos);
                                if ui.button(self.shortcut_label(ctx, t("View (Lister)"), ShortcutAction::View)).clicked() {
                                    trigger_view = true;
                                    ui.close_menu();
                                }
                                if ui.button(self.shortcut_label(ctx, t("Edit"), ShortcutAction::Edit)).clicked() {
                                    trigger_edit = true;
                                    ui.close_menu();
                                }
                                ui.separator();
                                if ui.button(self.shortcut_label(ctx, t("Copy"), ShortcutAction::Copy)).clicked() {
                                    trigger_copy = true;
                                    ui.close_menu();
                                }
                                if ui.button(self.shortcut_label(ctx, t("Move"), ShortcutAction::Move)).clicked() {
                                    trigger_move = true;
                                    ui.close_menu();
                                }
                                if ui.button(self.shortcut_label(ctx, t("Rename In-Place..."), ShortcutAction::Rename)).clicked() {
                                    trigger_rename = true;
                                    ui.close_menu();
                                }
                                if ui.button(self.shortcut_label(ctx, t("Delete (Trash)"), ShortcutAction::Delete)).clicked() {
                                    trigger_delete = true;
                                    ui.close_menu();
                                }
                                ui.separator();
                                if ui.button(self.shortcut_label(ctx, t("Pack Archive..."), ShortcutAction::Pack)).clicked() {
                                    trigger_pack = true;
                                    ui.close_menu();
                                }
                                if entry.is_archive && ui.button(self.shortcut_label(ctx, t("Unpack Archive..."), ShortcutAction::Unpack)).clicked() {
                                    trigger_unpack = true;
                                    ui.close_menu();
                                }
                                if entry.is_archive && ui.button(t("Extract Here")).clicked() {
                                    trigger_extract_here = true;
                                    ui.close_menu();
                                }
                                if entry.is_archive && ui.button(t("Extract to Subfolder")).clicked() {
                                    trigger_extract_subfolder = true;
                                    ui.close_menu();
                                }
                                if ui.button(t("Calculate Checksums")).clicked() {
                                    trigger_checksum = true;
                                    ui.close_menu();
                                }
                                if !entry.is_parent && !is_archive_listing
                                    && ui.button(t("Send with VeloDrop...")).clicked()
                                {
                                    trigger_velodrop = true;
                                    ui.close_menu();
                                }
                                if !entry.is_parent && !is_archive_listing
                                    && ui.button(t("Change Permissions...")).clicked()
                                {
                                    permissions_path = Some(entry.path.clone());
                                    ui.close_menu();
                                }
                                ui.separator();
                                if ui.button(t("Reveal in Finder")).clicked() {
                                    macos_bridge::reveal_in_finder(&entry.path);
                                    ui.close_menu();
                                }
                                if ui.button(t("Copy Full Path")).clicked() {
                                    if let Ok(mut cb) = arboard::Clipboard::new() {
                                        let text = if let Some(ref arc) = self.pane_mut(side).tab().archive_ctx {
                                            format!("{}/{}", arc.archive_path.display(), entry.path.display())
                                        } else {
                                            entry.path.to_string_lossy().into_owned()
                                        };
                                        let _ = cb.set_text(text);
                                    }
                                    ui.close_menu();
                                }
                            });
                        }
                    });

                if let Some(pos) = dragged_row {
                    self.queue_file_drag(ctx, side, pos);
                }
                if let Some(pos) = ctx_menu_row {
                    self.focus_file_pane(ctx, side);
                    self.pane_mut(side).tab_mut().cursor = pos;
                }

                if let Some((pos, modifiers, dbl)) = clicked_row {
                    ctx.request_repaint();
                    self.focus_file_pane(ctx, side);
                    let tab = self.pane_mut(side).tab_mut();
                    let previous = tab.cursor;
                    tab.cursor = pos;
                    if modifiers.shift {
                        tab.select_range(previous, pos);
                    } else if modifiers.command {
                        tab.toggle_select_current(ctx, false);
                    } else if dbl {
                        self.activate_entry(ctx, side);
                    }
                }

                }
            });

        if trigger_view {
            self.action_view_lister(ctx);
        }
        if trigger_edit {
            self.action_edit_external(ctx);
        }
        if let Some((conn_id, target)) = remote_nav_req {
            self.remote_navigate(ctx, side, conn_id, target);
        }
        if trigger_copy {
            self.action_open_copy_move(ctx, false);
        }
        if trigger_move {
            self.action_open_copy_move(ctx, true);
        }
        if trigger_rename {
            self.action_open_rename();
        }
        if trigger_delete {
            self.action_open_delete(ctx, false);
        }
        if trigger_pack {
            self.action_open_pack();
        }
        if trigger_unpack {
            self.action_open_unpack();
        }
        if trigger_extract_here {
            self.action_extract_here(ctx, false);
        }
        if trigger_extract_subfolder {
            self.action_extract_here(ctx, true);
        }
        if trigger_checksum {
            self.action_checksums(ctx);
        }
        if trigger_velodrop {
            self.action_open_velodrop();
        }
        if let Some(path) = permissions_path {
            self.open_permissions(ctx, vec![path]);
        }
        if open_hotlist {
            let dir = self.active_pane().tab().current_dir.clone();
            let title = dir
                .file_name()
                .map(|s| display_filename(&s.to_string_lossy()).into_owned())
                .unwrap_or_else(|| "/".to_string());
            self.dialog = Some(ActiveDialog::Hotlist {
                new_title: title,
                new_path: display_path(&dir),
            });
        }
        if open_history {
            self.action_open_history();
        }
    }

    fn render_tree_panel(&mut self, ctx: &egui::Context, side: PaneSide, right_edge: bool) {
        let lang = self.lang;
        let t = |key| tr(lang, key);
        let panel = if right_edge {
            egui::SidePanel::right("dir_tree_right")
        } else {
            egui::SidePanel::left("dir_tree_left")
        };
        panel.resizable(true)
            .default_width(if self.config.separate_trees { 170.0 } else { 226.0 })
            .width_range(130.0..=350.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let name = match (self.config.separate_trees, side) {
                        (true, PaneSide::Left) => "Left Directory Tree",
                        (true, PaneSide::Right) => "Right Directory Tree",
                        (false, _) => "Directory Tree",
                    };
                    ui.label(RichText::new(self.t(name)).strong().small());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("×").on_hover_text(t("Hide tree")).clicked() {
                            self.config.show_tree = false;
                            self.config_dirty = true;
                        }
                        if ui.small_button("⟳").on_hover_text(t("Refresh tree")).clicked() {
                            self.tree_cache.clear();
                        }
                    });
                });
                ui.separator();
                let mut roots = vec![PathBuf::from("/")];
                if let Some(home) = dirs::home_dir() {
                    if home != PathBuf::from("/") {
                        roots.insert(0, home);
                    }
                }
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for root in roots {
                            let label = display_path(&root);
                            self.render_tree_dir(ui, side, &root, &label, 0);
                        }
                    });
            });
    }

    fn tree_children(&mut self, path: &Path) -> Vec<PathBuf> {
        if let Some(children) = self.tree_cache.get(path) {
            return children.clone();
        }
        let mut children = Vec::new();
        if let Ok(read_dir) = fs::read_dir(path) {
            for entry in read_dir.flatten() {
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                if file_type.is_dir() {
                    children.push(entry.path());
                }
            }
        }
        children.sort_by(|a, b| {
            a.file_name()
                .map(|s| s.to_string_lossy().to_lowercase())
                .cmp(&b.file_name().map(|s| s.to_string_lossy().to_lowercase()))
        });
        self.tree_cache.insert(path.to_path_buf(), children.clone());
        children
    }

    fn render_tree_dir(
        &mut self,
        ui: &mut egui::Ui,
        side: PaneSide,
        path: &Path,
        label: &str,
        depth: usize,
    ) {
        let key = (side, path.to_path_buf());
        let expanded = self.tree_expanded.contains(&key);
        let is_current = self.pane_mut(side).tab().current_dir == path;
        let pal = self.palette.clone();
        let font_size = (self.config.font_size - 1.0).max(9.0);
        let mut toggle = false;
        let mut navigate = false;

        ui.horizontal(|ui| {
            ui.add_space(depth as f32 * 11.0);
            let arrow = if expanded { "▾" } else { "▸" };
            if ui
                .add(egui::Button::new(arrow).frame(false).small())
                .on_hover_text(self.t("Expand / collapse"))
                .clicked()
            {
                toggle = true;
            }
            let mut text = RichText::new(display_filename(label).as_ref()).size(font_size);
            text = if is_current {
                text.strong().color(pal.accent)
            } else {
                text.color(pal.file_fg)
            };
            let resp = ui
                .add(
                    egui::Label::new(text)
                        .truncate()
                        .sense(Sense::click()),
                )
                .on_hover_text(display_path(path));
            if resp.clicked() {
                navigate = true;
            }
        });

        if toggle {
            if expanded {
                self.tree_expanded.remove(&key);
            } else {
                self.tree_expanded.insert(key.clone());
            }
        }
        if navigate {
            let sh = self.config.show_hidden;
            let df = self.config.dirs_first;
            self.focus_file_pane(ui.ctx(), side);
            self.pane_mut(side).tab_mut().navigate_to(path.to_path_buf(), sh, df);
            self.tree_expanded.insert(key.clone());
            self.config_dirty = true;
        }

        if self.tree_expanded.contains(&key) {
            let show_hidden = self.config.show_hidden;
            let children = self.tree_children(path);
            for child in children {
                let name = child
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| child.to_string_lossy().into_owned());
                if !show_hidden && name.starts_with('.') {
                    continue;
                }
                self.render_tree_dir(ui, side, &child, &name, depth + 1);
            }
        }
    }

    fn render_transfer_window(&mut self, ctx: &egui::Context) {
        let lang = self.lang;
        let t = |key| tr(lang, key);
        if !self.show_transfers {
            return;
        }
        let pal = self.palette.clone();
        let mut open = true;
        let mut clear_finished = false;
        let mut cancel_job = None;
        let busy = self.transfers.is_busy();

        dialog_window(ctx, t("Background Transfers"))
            .open(&mut open)
            .default_size([760.0, 340.0])
            .resizable(true)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if busy {
                        ui.spinner();
                        ui.label(t("Transferring in background..."));
                    } else {
                        ui.label(
                            RichText::new(t("No active transfers"))
                                .small()
                                .color(pal.muted_fg),
                        );
                    }
                });
                ui.separator();
                let footer_height = ui.spacing().interact_size.y + 3.0 * ui.spacing().item_spacing.y;
                let list_height = (ui.available_height() - footer_height).max(0.0);
                egui::ScrollArea::vertical().max_height(list_height).show(ui, |ui| {
                    if self.transfers.items().is_empty() {
                        ui.label(
                            RichText::new(t("Use \"Run in background\" in the Copy/Move dialog."))
                                .small()
                                .color(pal.muted_fg),
                        );
                    }
                    for (index, item) in self.transfers.items().iter().enumerate() {
                        if index != 0 {
                            ui.separator();
                        }
                        let (state_label, color) = match item.state {
                            TransferState::Queued => {
                                (t("Queued"), pal.muted_fg)
                            }
                            TransferState::Running => {
                                (t("Running"), pal.accent)
                            }
                            TransferState::Cancelling => (t("Cancelling…"), pal.muted_fg),
                            TransferState::Cancelled => (t("Cancelled"), pal.muted_fg),
                            TransferState::Completed => (
                                t("Completed"),
                                self.palette.success_fg(),
                            ),
                            TransferState::Failed => (
                                t("Failed"),
                                ui.visuals().error_fg_color,
                            ),
                        };
                        ui.horizontal(|ui| {
                            ui.strong(t(item.kind.label()));
                            ui.label(item.display_name());
                            ui.label(
                                RichText::new(format!("-> {}", display_path(&item.dest)))
                                    .small()
                                    .color(pal.muted_fg),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if item.state.can_cancel() && ui.small_button(t("Cancel")).clicked() {
                                        cancel_job = Some(item.id);
                                    }
                                    ui.colored_label(color, state_label);
                                },
                            );
                        });
                        match item.state {
                            TransferState::Completed => {
                                if let Some(sum) = &item.summary {
                                    ui.label(
                                        RichText::new(crate::i18n::message(lang, "{0} files, {1} folders, {2} ({3} skipped)", &[&(sum.files_processed).to_string(), &(sum.dirs_processed).to_string(), &(format_size(sum.bytes_processed)).to_string(), &(sum.skipped).to_string()]))
                                        .small()
                                        .color(pal.muted_fg),
                                    );
                                }
                            }
                            TransferState::Failed => {
                                if let Some(err) = &item.error {
                                    ui.colored_label(
                                        ui.visuals().error_fg_color,
                                        format!("    {}", err),
                                    );
                                }
                            }
                            _ => {}
                        }
                    }
                });
                dialog_buttons(ui, |ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        clear_finished = ui.button(t("Clear finished")).clicked();
                    });
                });
            });

        if let Some(id) = cancel_job {
            self.transfers.cancel(id);
        }
        if clear_finished {
            self.transfers.clear_finished();
        }
        if !open {
            self.show_transfers = false;
        }
    }

    fn render_thumbnail_grid(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        side: PaneSide,
        list_colors: &ThemePalette,
    ) {
        let is_active = self.active_side == side;
        let font_size = self.config.font_size;
        let thumb = self.config.thumbnail_size.clamp(48.0, 256.0);
        let cell_w = (thumb + 14.0).max(84.0);
        let cell_h = thumb + 30.0;
        let spacing = 8.0;
        let height = ui.available_height().max(0.0);
        let background = ui.interact(
            ui.available_rect_before_wrap(),
            ui.id().with(("thumbnail_background", side)),
            Sense::click_and_drag(),
        );
        let primary = egui::PointerButton::Primary;
        let (press_origin, pointer, held, modifiers) = ctx.input(|input| {
            (
                input.pointer.press_origin(),
                input.pointer.interact_pos(),
                input.pointer.primary_down(),
                input.modifiers,
            )
        });
        let mut start_marquee = background.drag_started_by(primary);

        let tab = match side {
            PaneSide::Left => self.left.tab_mut(),
            PaneSide::Right => self.right.tab_mut(),
        };
        let visible = tab.visible_indices();
        let cursor_vis = tab.cursor;
        let scroll_flag = std::mem::take(&mut tab.scroll_to_cursor);
        let mut clicked = None;
        let mut double_clicked = None;
        let mut dragged_row = None;
        let mut permissions_target = None;
        let per_row = ((ui.available_width() - 12.0 + spacing) / (cell_w + spacing))
            .floor()
            .max(1.0) as usize;
        tab.thumbnail_columns = per_row;
        let cells = egui::vec2(cell_w, cell_h);
        let stride = cells + egui::Vec2::splat(spacing);
        let salt = ("thumbnail_grid", side == PaneSide::Left);
        ui.spacing_mut().item_spacing = egui::vec2(spacing, spacing);
        let scroll = egui::ScrollArea::vertical()
            .id_salt(salt)
            .max_height(height)
            .drag_to_scroll(false)
            .auto_shrink([false, false]);
        let grid = scroll_to_visible_row(
            ui,
            scroll,
            salt,
            scroll_flag.then_some(cursor_vis / per_row),
            cell_h,
            height,
        )
        .show_rows(ui, cell_h, visible.len().div_ceil(per_row), |ui, rows| {
            let grid_origin =
                ui.next_widget_position() - egui::vec2(0.0, rows.start as f32 * stride.y);
            for row in rows {
                ui.horizontal(|ui| {
                    let start = row * per_row;
                    let end = (start + per_row).min(visible.len());
                    for n in start..end {
                        let entry = &tab.entries[visible[n]];
                        let is_selected = tab.selected.contains(&entry.name);
                        let (_, cell) = ui.allocate_space(cells);
                        let mut ui = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(cell)
                                .layout(egui::Layout::top_down(egui::Align::Center)),
                        );
                        let can_drag_file = cfg!(target_os = "macos")
                            && !entry.is_parent
                            && tab.archive_ctx.is_none()
                            && tab.remote_ctx.is_none();
                        let resp = ui.interact(
                            cell,
                            ui.id().with(("thumbnail_item", &entry.path)),
                            Sense::click_and_drag(),
                        );
                        let (_, rect) = ui.allocate_space(egui::vec2(thumb, thumb));
                        if resp.drag_started_by(primary) {
                            let drag_behind_held = self.config.hide_window_on_drag
                                && self.config.drag_behind_modifiers.matches(modifiers);
                            if can_drag_file && (!modifiers.shift || is_selected || drag_behind_held) {
                                dragged_row = Some(n);
                            } else {
                                start_marquee = true;
                            }
                        }
                        if resp.clicked() {
                            clicked = Some((n, ui.input(|i| i.modifiers)));
                        }
                        if resp.double_clicked() {
                            double_clicked = Some(n);
                        }
                        if !entry.is_parent && tab.archive_ctx.is_none() {
                            resp.context_menu(|ui| {
                                if ui.button(tr(self.lang, "Change Permissions...")).clicked() {
                                    permissions_target = Some((n, entry.path.clone()));
                                    ui.close_menu();
                                }
                            });
                        }
                        let is_cursor = cursor_vis == n;
                        let is_hovered = resp.contains_pointer() && !held;
                        let painter = ui.painter();
                        let cell_bg = if is_cursor {
                            if is_active {
                                list_colors.cursor_active_bg
                            } else {
                                list_colors.cursor_inactive_bg
                            }
                        } else if is_selected {
                            let tint = if list_colors.dark { 0.22 } else { 0.16 };
                            list_colors
                                .panel_bg
                                .lerp_to_gamma(list_colors.selected_fg, tint)
                        } else if is_hovered {
                            list_colors.alt_row_bg
                        } else {
                            Color32::TRANSPARENT
                        };
                        painter.rect_filled(cell, 6.0, cell_bg);
                        if is_cursor {
                            let border = if is_active {
                                list_colors.accent
                            } else {
                                list_colors.muted_fg
                            };
                            painter.rect_stroke(
                                cell.shrink(1.0),
                                6.0,
                                Stroke::new(2.0_f32, border),
                            );
                        } else if is_selected {
                            painter.rect_stroke(
                                cell.shrink(1.0),
                                6.0,
                                Stroke::new(1.5_f32, list_colors.selected_fg),
                            );
                        } else if is_hovered {
                            painter.rect_stroke(
                                cell.shrink(1.0),
                                6.0,
                                Stroke::new(1.0_f32, list_colors.border),
                            );
                        }
                        let painter = ui.painter_at(rect);
                        painter.rect_filled(rect, 6.0, list_colors.alt_row_bg);
                        painter.rect_stroke(rect, 6.0, Stroke::new(1.0_f32, list_colors.border));
                        let inner = rect.shrink(3.0);
                        let texture = if !entry.is_dir
                            && !entry.is_parent
                            && supports_thumbnail(&entry.extension)
                        {
                            self.thumbnails.texture(ctx, &entry.path)
                        } else {
                            None
                        };
                        if let Some(tex) = texture {
                            let size = tex.size_vec2();
                            let scale = (inner.width() / size.x)
                                .min(inner.height() / size.y)
                                .min(1.0);
                            let draw = egui::Rect::from_center_size(
                                inner.center(),
                                size * scale.max(0.05),
                            );
                            painter.image(
                                tex.id(),
                                draw,
                                egui::Rect::from_min_max(
                                    egui::pos2(0.0, 0.0),
                                    egui::pos2(1.0, 1.0),
                                ),
                                Color32::WHITE,
                            );
                        } else if self.config.show_file_icons {
                            let kind = file_icon_kind(
                                entry.is_parent,
                                entry.is_dir,
                                entry.is_symlink,
                                entry.is_archive,
                                &entry.extension,
                            );
                            let icon_rect = egui::Rect::from_center_size(
                                inner.center(),
                                egui::vec2(thumb * 0.55, thumb * 0.55),
                            );
                            paint_icon(
                                &painter,
                                icon_rect,
                                kind,
                                list_colors.file_fg,
                                list_colors.accent,
                            );
                        }
                        if is_selected {
                            let badge_center = egui::pos2(rect.right() - 10.0, rect.top() + 10.0);
                            let check_fg = if list_colors.dark {
                                list_colors.panel_bg
                            } else {
                                Color32::WHITE
                            };
                            painter.circle_filled(badge_center, 7.5, list_colors.selected_fg);
                            let stroke = Stroke::new(1.8_f32, check_fg);
                            painter.line_segment(
                                [
                                    egui::pos2(badge_center.x - 3.2, badge_center.y + 0.2),
                                    egui::pos2(badge_center.x - 0.8, badge_center.y + 2.8),
                                ],
                                stroke,
                            );
                            painter.line_segment(
                                [
                                    egui::pos2(badge_center.x - 0.8, badge_center.y + 2.8),
                                    egui::pos2(badge_center.x + 3.6, badge_center.y - 2.6),
                                ],
                                stroke,
                            );
                        }
                        let name = display_filename(&entry.name);
                        let label = if name.chars().count() > 18 {
                            format!("{}…", name.chars().take(17).collect::<String>())
                        } else {
                            name.to_string()
                        };
                        let color = if is_selected {
                            list_colors.selected_fg
                        } else {
                            list_colors.file_fg
                        };
                        ui.add(
                            egui::Label::new(
                                RichText::new(label)
                                    .size((font_size - 1.5).max(9.0))
                                    .color(color),
                            )
                            .truncate()
                            .selectable(false),
                        )
                        .on_hover_text(name.as_ref());
                    }
                });
            }
            grid_origin
        });

        let mut marquee = self
            .thumbnail_marquee
            .take_if(|marquee| marquee.side == side)
            .filter(|marquee| Rc::ptr_eq(&marquee.visible, &visible));
        if let Some(origin) = press_origin.filter(|_| start_marquee) {
            marquee = Some(ThumbnailMarquee {
                side,
                visible: Rc::clone(&visible),
                // Keep the start anchored to the content if the user scrolls during the drag.
                origin: grid.inner_rect.clamp(origin) - grid.inner,
                initial_selection: if modifiers.shift || modifiers.command {
                    tab.selected.clone()
                } else {
                    HashSet::new()
                },
            });
        }
        if let Some(marquee) = marquee {
            if let Some(pointer) = pointer {
                let region = egui::Rect::from_two_pos(
                    grid.inner + marquee.origin,
                    grid.inner_rect.clamp(pointer),
                );
                let region_in_grid = region.translate(-grid.inner.to_vec2());
                let mut selection = marquee.initial_selection.clone();
                let first_row = (region_in_grid.top() / stride.y).floor().max(0.0) as usize;
                let last_row = (region_in_grid.bottom() / stride.y).floor().max(0.0) as usize;
                let mut first_hit = None;
                for (n, &entry_idx) in visible
                    .iter()
                    .enumerate()
                    .take(((last_row + 1) * per_row).min(visible.len()))
                    .skip(first_row * per_row)
                {
                    let offset = egui::pos2(
                        (n % per_row) as f32 * stride.x,
                        (n / per_row) as f32 * stride.y,
                    );
                    let entry = &tab.entries[entry_idx];
                    if !entry.is_parent
                        && region_in_grid.intersects(egui::Rect::from_min_size(offset, cells))
                    {
                        selection.insert(entry.name.clone());
                        first_hit.get_or_insert(n);
                    }
                }
                if tab.selected != selection {
                    tab.selected = selection;
                    ctx.request_repaint();
                }
                if held {
                    ui.painter().with_clip_rect(grid.inner_rect).rect(
                        region,
                        1.0,
                        list_colors.accent.gamma_multiply(0.18),
                        Stroke::new(1.0_f32, list_colors.accent),
                    );
                } else if let Some(first_hit) = first_hit {
                    if !tab
                        .current_entry()
                        .is_some_and(|entry| tab.selected.contains(&entry.name))
                    {
                        tab.cursor = first_hit;
                        ctx.request_repaint();
                    }
                }
            }
            if held {
                self.thumbnail_marquee = Some(marquee);
            }
        }
        if start_marquee {
            self.focus_file_pane(ctx, side);
            ctx.request_repaint();
        }

        if let Some(pos) = dragged_row {
            self.queue_file_drag(ctx, side, pos);
        }
        if let Some((n, path)) = permissions_target {
            self.focus_file_pane(ctx, side);
            self.pane_mut(side).tab_mut().cursor = n;
            self.open_permissions(ctx, vec![path]);
        }
        if let Some((n, modifiers)) = clicked {
            ctx.request_repaint();
            self.focus_file_pane(ctx, side);
            let tab = self.pane_mut(side).tab_mut();
            let previous = tab.cursor;
            tab.cursor = n;
            if modifiers.shift {
                tab.select_range(previous, n);
            } else if modifiers.command {
                tab.toggle_select_current(ctx, false);
            }
        }
        if let Some(n) = double_clicked {
            self.focus_file_pane(ctx, side);
            self.pane_mut(side).tab_mut().cursor = n;
            if self.pane_mut(side).tab().archive_ctx.is_some() {
                self.activate_entry(ctx, side);
                return;
            }
            let (is_dir, path, is_archive) = {
                let tab = self.pane_mut(side).tab();
                let Some(vis) = tab.visible_indices().get(n).copied() else {
                    return;
                };
                let e = &tab.entries[vis];
                (e.is_dir, e.path.clone(), e.is_archive)
            };
            if is_dir {
                let sh = self.config.show_hidden;
                let df = self.config.dirs_first;
                self.pane_mut(side).tab_mut().navigate_to(path, sh, df);
                self.config_dirty = true;
            } else if is_archive {
                let sh = self.config.show_hidden;
                let df = self.config.dirs_first;
                self.active_pane_mut().new_archive_tab(path, sh, df);
                self.config_dirty = true;
            } else {
                self.lister.path = None;
                self.lister.load_path(ctx, &path);
                self.lister_open = true;
            }
        }
    }

    fn render_bottom_bars(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let lang = self.lang;
        let t = |key| tr(lang, key);
        // Operation Log Drawer
        if self.show_op_log {
            ui.horizontal(|ui| {
                ui.label(RichText::new(t("Operation Log")).strong().small());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if drawer_close_button(ui, &self.palette, t("Close")).clicked() {
                        self.show_op_log = false;
                    }
                    if ui.small_button(t("Clear")).clicked() {
                        self.op_log.clear();
                    }
                });
            });
            egui::ScrollArea::vertical()
                .id_salt("op_log_scroll")
                .max_height(110.0)
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    if self.op_log.is_empty() {
                        ui.label(
                            RichText::new(t("No operations logged yet."))
                                .small()
                                .color(self.palette.muted_fg),
                        );
                    }
                    for line in &self.op_log {
                        ui.add(
                            egui::Label::new(
                                RichText::new(display_filename(line).as_ref())
                                    .monospace()
                                    .small()
                                    .size(self.config.font_size - 1.5),
                            )
                            .selectable(true),
                        );
                    }
                });
            ui.separator();
        }

        // Optional Command Output Drawer
        if self.show_cmd_output {
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(t("Command Output")).strong().small());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if drawer_close_button(ui, &self.palette, t("Close")).clicked() {
                        self.show_cmd_output = false;
                    }
                });
            });
            ui.add_space(2.0);
            let out_w = (ui.available_width() - 18.0).max(120.0);
            egui::Frame::none()
                .fill(self.palette.alt_row_bg)
                .stroke(Stroke::new(1.0_f32, self.palette.border))
                .rounding(4.0)
                .inner_margin(egui::Margin::symmetric(8.0, 6.0))
                .show(ui, |ui| {
                    ui.set_width(out_w);
                    egui::ScrollArea::both()
                        .id_salt("cmd_output_scroll")
                        .max_height(140.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.add(
                                egui::Label::new(
                                    RichText::new(display_filename(&self.cmd_output).as_ref())
                                        .monospace()
                                        .size(self.config.font_size - 1.0),
                                )
                                .extend()
                                .selectable(true),
                            );
                        });
                });
            ui.add_space(2.0);
            ui.separator();
        }

        if self.config.show_command_line {
            // Classic Total Commander Command Line Bar
            ui.add_space(5.0);
            ui.horizontal(|ui| {
                let cwd = display_path(&self.active_pane().tab().current_dir);
                let cwd_chars = cwd.chars().count();
                let prompt = if cwd_chars > 38 {
                    format!("…{}>", cwd.chars().skip(cwd_chars - 35).collect::<String>())
                } else {
                    format!("{}>", cwd)
                };
                ui.label(
                    RichText::new(prompt)
                        .monospace()
                        .small()
                        .color(self.palette.accent),
                );
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut self.cmd_input)
                        .desired_width((ui.available_width() - 135.0).max(160.0))
                        .hint_text(t("Shell command (e.g. git status, ls -la, cd /tmp)...")),
                );
                if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    self.run_command_line(ctx);
                }
                if ui.button(t("Run")).clicked() {
                    self.run_command_line(ctx);
                }
                if ui.button(t("Term")).on_hover_text(t("Open macOS Terminal here")).clicked() {
                    macos_bridge::open_terminal_at(&self.active_pane().tab().current_dir);
                }
            });

            ui.add_space(5.0);
        }

        if self.config.show_function_keys {
            let actions: [(ShortcutAction, &str, fn(&mut Self, &egui::Context)); 6] = [
                (ShortcutAction::View, "F3 View", Self::action_view_lister),
                (ShortcutAction::Edit, "F4 Edit", Self::action_edit_external),
                (ShortcutAction::Copy, "F5 Copy", |app, ctx| app.action_open_copy_move(ctx, false)),
                (ShortcutAction::Move, "F6 Move", |app, ctx| app.action_open_copy_move(ctx, true)),
                (ShortcutAction::NewFolder, "F7 MkDir", |app, _| app.action_open_mkdir()),
                (ShortcutAction::Delete, "F8 Delete", |app, ctx| app.action_open_delete(ctx, false)),
            ];
            ui.horizontal(|ui| {
                let width = ((ui.available_width() - ui.spacing().item_spacing.x * 5.0) / 6.0).max(66.0);
                for (shortcut_action, label, action) in actions {
                    let text = self.t(label);
                    let title = text.split_once(' ').map_or(text, |(_, title)| title);
                    let key = shortcut_action.primary_caption(ctx, &self.config.shortcuts);
                    let mut caption = egui::text::LayoutJob::default();
                    caption.append(&key, 0.0, egui::TextFormat {
                        font_id: egui::FontId::monospace(11.0),
                        color: self.palette.accent,
                        ..Default::default()
                    });
                    caption.append(title, if key.is_empty() { 0.0 } else { 8.0 }, egui::TextFormat {
                        font_id: egui::FontId::proportional(13.0),
                        color: self.palette.file_fg,
                        ..Default::default()
                    });
                    if ui.add_sized([width, 32.0], egui::Button::new(caption)).clicked() {
                        action(self, ctx);
                    }
                }
            });
        }

        // Status line
        ui.horizontal(|ui| {
            let tab = self.active_pane().tab();
            let selected = tab.selected.len();
            let visible = tab.visible_indices().len();
            let cursor = if visible == 0 { 0 } else { tab.cursor + 1 };
            ui.label(
                RichText::new(display_filename(&self.status_message).as_ref())
                    .small()
                    .color(self.palette.muted_fg),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(crate::i18n::message(lang, "{0} / {1} · {2} selected", &[&(cursor).to_string(), &(visible).to_string(), &(selected).to_string()]))
                    .small()
                    .monospace()
                    .color(self.palette.muted_fg));
            });
        });
    }

    fn render_lister_window(&mut self, ctx: &egui::Context) {
        if !self.lister_open {
            return;
        }
        self.release_file_pane_focus(ctx);
        let title = match &self.lister.path {
            Some(p) => format!("{} — {}", self.t("Lister"), display_path(p)),
            None => self.t("Lister").to_string(),
        };
        let mut open = self.lister_open;
        let font_size = self.config.font_size;
        dialog_window(ctx, title)
            .id(egui::Id::new("lister_window"))
            .open(&mut open)
            .default_size([860.0, 580.0])
            .resizable(true)
            .show(ctx, |ui| {
                self.lister.render_body(ui, font_size, self.lang);
            });
        self.lister_open = open;
    }

    fn render_dialogs(&mut self, ctx: &egui::Context) {
        if self.foreground_work.is_some() { return; }
        let lang = self.lang;
        let t = |key| tr(lang, key);
        let Some(mut dlg) = self.dialog.take() else {
            return;
        };
        self.release_file_pane_focus(ctx);
        let mut keep_open = true;
        let mut need_refresh = false;
        let sh = self.config.show_hidden;
        let df = self.config.dirs_first;

        match &mut dlg {
            ActiveDialog::CopyMove {
                is_move,
                sources,
                source_archive,
                dest_dir,
                dest_archive,
                policy,
                background,
            } => {
                let title = if *is_move { t("Move") } else { t("Copy") };
                dialog_window(ctx, title)
                    .collapsible(false)
                    .resizable(false)
                    .show(ctx, |ui| {
                        target_list(ui, sources, lang, &self.palette);
                        ui.add_space(4.0);
                        ui.strong(t("Destination directory"));
                        ui.horizontal(|ui| {
                            let (icon, _) = ui.allocate_exact_size(egui::Vec2::splat(19.0), Sense::hover());
                            paint_icon(ui.painter(), icon, IconKind::Folder, self.palette.dir_fg, self.palette.accent);
                            focused_text_edit(
                                ui,
                                egui::TextEdit::singleline(dest_dir).desired_width(394.0),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.label(t("If target exists:"));
                            ui.radio_value(policy, OverwritePolicy::Overwrite, t("Overwrite"));
                            ui.radio_value(policy, OverwritePolicy::Skip, t("Skip"));
                            ui.radio_value(policy, OverwritePolicy::AutoRename, t("Auto-Rename"));
                        });
                        ui.checkbox(background, t("Run in background (queue)"));
                        dialog_buttons(ui, |ui| {
                            let go = confirm_button(ui, true, if *is_move { t("Move") } else { t("Copy") });
                            if go {
                                let trimmed_dest = dest_dir.trim();
                                let dst = PathBuf::from(trimmed_dest);
                                let effective_dest_archive = dest_archive
                                    .as_ref()
                                    .filter(|(_, initial)| trimmed_dest == initial.trim())
                                    .map(|(loc, _)| loc.clone());
                                let src_arc = source_archive.clone();
                                let paths: Vec<_> = sources.iter().map(|target| target.path.clone()).collect();
                                let kind = if *is_move { TransferKind::Move } else { TransferKind::Copy };
                                let policy = *policy;
                                if *background {
                                    let id = self.transfers.enqueue_with_archives(
                                        kind,
                                        paths,
                                        src_arc,
                                        dst.clone(),
                                        effective_dest_archive,
                                        policy,
                                    );
                                    self.status_message = format!(
                                        "Queued background #{}: {} item(s) -> {}",
                                        id,
                                        sources.len(),
                                        dst.display()
                                    );
                                    self.log_op(self.status_message.clone());
                                    self.show_transfers = true;
                                } else {
                                    let label = if src_arc.is_some() && effective_dest_archive.is_none() {
                                        "Extracting archive…"
                                    } else if effective_dest_archive.is_some() {
                                        "Updating archive…"
                                    } else if *is_move {
                                        "Moving files…"
                                    } else {
                                        "Copying files…"
                                    };
                                    self.run_cancellable_work(ctx, label, move |progress, cancel| {
                                        let mut cb = |update| {
                                            let _ = progress.send(update);
                                        };
                                        run_transfer_with_progress(
                                            kind,
                                            &paths,
                                            src_arc.as_ref(),
                                            &dst,
                                            effective_dest_archive.as_ref(),
                                            policy,
                                            CopyMeter::new(Some(&mut cb), cancel),
                                        )
                                    }, move |app, sum| app.apply_transfer_summary(kind, sum));
                                }
                                keep_open = false;
                            }
                            if ui.button(t("Cancel")).clicked() {
                                keep_open = false;
                            }
                        });
                    });
            }

            ActiveDialog::RenameInPlace { target, archive_path, new_name } => {
                dialog_window(ctx, t("Rename In-Place..."))
                    .collapsible(false)
                    .resizable(false)
                    .show(ctx, |ui| {
                        ui.label(t("New name:"));
                        let select_len = if archive_path.is_none() && target.is_dir() {
                            new_name.chars().count()
                        } else {
                            stem_char_len(new_name)
                        };
                        focused_text_edit_selected(
                            ui,
                            egui::TextEdit::singleline(new_name).desired_width(360.0),
                            select_len,
                        );
                        dialog_buttons(ui, |ui| {
                            let ok = confirm_button(ui, true, t("OK"));
                            if ok {
                                if let Some(remote) = self.active_pane().tab().remote_ctx.clone() {
                                    let side = self.active_side;
                                    let old_name = target.to_string_lossy().into_owned();
                                    self.remote_rename(
                                        ctx,
                                        side,
                                        remote.connection_id,
                                        old_name,
                                        new_name.clone(),
                                    );
                                } else if let Some(arc_path) = archive_path.clone() {
                                    let old_internal = target.to_string_lossy().into_owned();
                                    let updated = new_name.clone();
                                    self.run_work(
                                        ctx,
                                        "Updating archive…",
                                        move |_| archive::rename_archive_entry(&arc_path, &old_internal, &updated).map(|_| updated),
                                        |app, result| {
                                            match result {
                                                Ok(name) => {
                                                    app.status_message = crate::i18n::message(app.lang, "Renamed to {0}", &[&name]);
                                                    app.log_op(app.status_message.clone());
                                                    app.refresh_both();
                                                }
                                                Err(e) => app.status_message = e,
                                            }
                                        },
                                    );
                                } else {
                                    match operations::rename_single(target, new_name) {
                                        Ok(_) => {
                                            self.status_message = crate::i18n::message(self.lang, "Renamed to {0}", &[&(new_name).to_string()]);
                                            self.log_op(self.status_message.clone());
                                            need_refresh = true;
                                        }
                                        Err(e) => self.status_message = e,
                                    }
                                }
                                keep_open = false;
                            }
                            if ui.button(t("Cancel")).clicked() {
                                keep_open = false;
                            }
                        });
                    });
            }

            ActiveDialog::NewFolder { base_dir, name } => {
                dialog_window(ctx, t("New Folder"))
                    .collapsible(false)
                    .resizable(false)
                    .show(ctx, |ui| {
                        ui.label(t("Folder name (supports nested a/b/c or multiple a|b):"));
                        focused_text_edit(
                            ui,
                            egui::TextEdit::singleline(name).desired_width(380.0),
                        );
                        dialog_buttons(ui, |ui| {
                            let ok = confirm_button(ui, true, t("Create"));
                            if ok {
                                if let Some(remote) = self.active_pane().tab().remote_ctx.clone() {
                                    let side = self.active_side;
                                    self.remote_mkdir(ctx, side, remote.connection_id, name.clone());
                                } else {
                                    match operations::create_directories(base_dir, name) {
                                        Ok(v) => {
                                            self.status_message =
                                                format!("Created {} folder(s)", v.len());
                                            self.log_op(self.status_message.clone());
                                            need_refresh = true;
                                        }
                                        Err(e) => self.status_message = e,
                                    }
                                }
                                keep_open = false;
                            }
                            if ui.button(t("Cancel")).clicked() {
                                keep_open = false;
                            }
                        });
                    });
            }

            ActiveDialog::NewFile { base_dir, name } => {
                dialog_window(ctx, t("New File..."))
                    .collapsible(false)
                    .resizable(false)
                    .show(ctx, |ui| {
                        ui.label(t("File name:"));
                        let select_len = stem_char_len(name);
                        focused_text_edit_selected(
                            ui,
                            egui::TextEdit::singleline(name).desired_width(360.0),
                            select_len,
                        );
                        dialog_buttons(ui, |ui| {
                            let ok = confirm_button(ui, true, t("Create & Edit"));
                            if ok {
                                match operations::create_empty_file(base_dir, name) {
                                    Ok(p) => {
                                        macos_bridge::open_in_editor(&p, &self.config.external_editor);
                                        self.status_message = crate::i18n::message(self.lang, "Created {0}", &[&(p.display()).to_string()]);
                                        self.log_op(self.status_message.clone());
                                        need_refresh = true;
                                    }
                                    Err(e) => self.status_message = e,
                                }
                                keep_open = false;
                            }
                            if ui.button(t("Cancel")).clicked() {
                                keep_open = false;
                            }
                        });
                    });
            }

            ActiveDialog::DeleteConfirm { paths, archive_path, permanent } => {
                let in_archive = archive_path.is_some();
                let title = if in_archive {
                    t("Delete from Archive")
                } else if *permanent {
                    t("Delete Permanently")
                } else {
                    t("Delete (Trash)")
                };
                dialog_window(ctx, title)
                    .collapsible(false)
                    .resizable(false)
                    .show(ctx, |ui| {
                        let prompt_key = if in_archive {
                            "Delete {0} selected items from archive?"
                        } else if *permanent {
                            "Permanently delete {0} selected items?"
                        } else {
                            "Move {0} selected items to the Trash?"
                        };
                        ui.label(crate::i18n::message(lang, prompt_key, &[&paths.len().to_string()]));
                        target_list(ui, paths, lang, &self.palette);
                        dialog_buttons(ui, |ui| {
                            let action = if in_archive {
                                RichText::new(t("Delete")).color(ui.visuals().error_fg_color)
                            } else if *permanent {
                                RichText::new(t("Delete Permanently")).color(ui.visuals().error_fg_color)
                            } else {
                                RichText::new(t("Move to Trash"))
                            };
                            if confirm_button(ui, true, action) {
                                if let Some(remote) = self.active_pane().tab().remote_ctx.clone() {
                                    let side = self.active_side;
                                    let entries = &self.active_pane().tab().entries;
                                    let items: Vec<(String, bool)> = paths
                                        .iter()
                                        .map(|t| {
                                            let name = t.path.to_string_lossy().into_owned();
                                            let is_dir = entries
                                                .iter()
                                                .find(|e| e.name == name)
                                                .is_some_and(|e| e.is_dir);
                                            (name, is_dir)
                                        })
                                        .collect();
                                    self.remote_delete(ctx, side, remote.connection_id, items);
                                } else if let Some(arc_path) = archive_path.clone() {
                                    let internal_paths: Vec<String> = paths
                                        .iter()
                                        .map(|target| target.path.to_string_lossy().into_owned())
                                        .collect();
                                    self.run_work(
                                        ctx,
                                        "Updating archive…",
                                        move |_| archive::delete_archive_entries(&arc_path, &internal_paths),
                                        |app, result| {
                                            match result {
                                                Ok(removed) => {
                                                    app.status_message = crate::i18n::message(
                                                        app.lang,
                                                        "Deleted {0} items from archive",
                                                        &[&removed.to_string()],
                                                    );
                                                    app.log_op(app.status_message.clone());
                                                    app.refresh_both();
                                                }
                                                Err(error) => {
                                                    app.status_message = format!("Delete error: {error}");
                                                }
                                            }
                                        },
                                    );
                                } else {
                                    let targets = paths.iter().map(|target| target.path.clone()).collect();
                                    self.run_delete(ctx, targets, *permanent);
                                }
                                keep_open = false;
                            }
                            if ui.button(t("Cancel")).clicked() {
                                keep_open = false;
                            }
                        });
                    });
            }

            ActiveDialog::RepackArchiveFile {
                edit_id,
                archive_path,
                internal_path,
                display_name,
                temp_file,
            } => {
                let arc_name = archive_path
                    .file_name()
                    .map(|s| display_filename(&s.to_string_lossy()).into_owned())
                    .unwrap_or_else(|| display_path(archive_path));
                let disp_name = display_filename(display_name);
                dialog_window(ctx, t("Repack Archive"))
                    .collapsible(false)
                    .resizable(false)
                    .show(ctx, |ui| {
                        ui.label(crate::i18n::message(
                            lang,
                            "The file \"{0}\" was modified. Repack it into \"{1}\"?",
                            &[disp_name.as_ref(), &arc_name],
                        ));
                        dialog_buttons(ui, |ui| {
                            if confirm_button(ui, true, t("Repack")) {
                                self.sync_archive_edit_metadata(*edit_id);
                                let arc_path = archive_path.clone();
                                let internal = internal_path.clone();
                                let src = temp_file.clone();
                                let name = display_name.clone();
                                let arc_label = arc_name.clone();
                                self.run_cancellable_work(
                                    ctx,
                                    "Updating archive…",
                                    move |_, cancel| {
                                        let result = archive::update_archive_entry_with_cancel(&arc_path, &internal, &src, &cancel);
                                        result.map_err(|error| if cancel.is_requested() { CANCELLED.into() } else { error })
                                    },
                                    move |app, result| {
                                        match result {
                                            Ok(()) => {
                                                app.dialog = None;
                                                app.status_message = crate::i18n::message(
                                                    app.lang,
                                                    "Repacked {0} into {1}",
                                                    &[&name, &arc_label],
                                                );
                                                app.log_op(app.status_message.clone());
                                                app.refresh_both();
                                            }
                                            Err(error) if error == CANCELLED => {
                                                app.status_message = app.t(CANCELLED).into();
                                            }
                                            Err(error) => {
                                                app.dialog = None;
                                                app.status_message = error;
                                            }
                                        }
                                    },
                                );
                            }
                            if ui.button(t("Ignore")).clicked() {
                                self.sync_archive_edit_metadata(*edit_id);
                                keep_open = false;
                            }
                        });
                    });
            }

            ActiveDialog::SelectPattern { select, pattern } => {
                let title = if *select {
                    t("Select Group (+)")
                } else {
                    t("Unselect Group (-)")
                };
                dialog_window(ctx, title)
                    .collapsible(false)
                    .resizable(false)
                    .show(ctx, |ui| {
                        ui.label(t("Wildcard pattern (e.g. *.rs;*.toml):"));
                        let pattern_len = pattern.chars().count();
                        focused_text_edit_selected(
                            ui,
                            egui::TextEdit::singleline(pattern).desired_width(300.0),
                            pattern_len,
                        );
                        dialog_buttons(ui, |ui| {
                            let ok = confirm_button(ui, true, t("OK"));
                            if ok {
                                self.active_pane_mut()
                                    .tab_mut()
                                    .select_by_pattern(pattern, *select);
                                keep_open = false;
                            }
                            if ui.button(t("Cancel")).clicked() {
                                keep_open = false;
                            }
                        });
                    });
            }

            ActiveDialog::MultiRename {
                paths,
                config,
                preview,
                preview_error,
                preview_worker,
                preview_dirty,
                last_undo,
                preset_name,
            } => {
                let mut presets = self.config.rename_presets.clone();
                let mut apply_preset: Option<usize> = None;
                let mut save_preset: Option<String> = None;
                let mut delete_preset: Option<String> = None;
                let mut open = true;
                dialog_window(ctx, t("Multi-Rename Tool..."))
                    .open(&mut open)
                    .default_size([780.0, 520.0])
                    .resizable(true)
                    .show(ctx, |ui| {
                        let mut changed = false;
                        egui::Grid::new("mr_grid").num_columns(4).spacing([8.0, 6.0]).show(ui, |ui| {
                            ui.label(t("Rename mask:"));
                            changed |= focused_text_edit(
                                ui,
                                egui::TextEdit::singleline(&mut config.name_mask)
                                    .desired_width(220.0),
                            )
                            .changed();
                            ui.label(t("Extension:"));
                            changed |= ui.add(egui::TextEdit::singleline(&mut config.ext_mask).desired_width(120.0)).changed();
                            ui.end_row();

                            ui.label(t("Search for:"));
                            changed |= ui.add(egui::TextEdit::singleline(&mut config.search_for).desired_width(220.0)).changed();
                            ui.label(t("Replace with:"));
                            changed |= ui.add(egui::TextEdit::singleline(&mut config.replace_with).desired_width(120.0)).changed();
                            ui.end_row();
                        });

                        ui.horizontal(|ui| {
                            changed |= ui.checkbox(&mut config.use_regex, t("Regex")).changed();
                            changed |= ui.checkbox(&mut config.case_sensitive, t("Case sensitive")).changed();
                            ui.separator();
                            ui.label(t("Counter Start:"));
                            changed |= ui.add(egui::DragValue::new(&mut config.counter_start)).changed();
                            ui.label(t("Step:"));
                            changed |= ui.add(egui::DragValue::new(&mut config.counter_step)).changed();
                            ui.label(t("Digits:"));
                            changed |= ui.add(egui::DragValue::new(&mut config.counter_digits).range(1..=8)).changed();
                        });

                        ui.horizontal(|ui| {
                            ui.label(t("Case:"));
                            changed |= ui.selectable_value(&mut config.case_mode, RenameCase::Unchanged, t("Unchanged")).changed();
                            changed |= ui.selectable_value(&mut config.case_mode, RenameCase::Lowercase, t("lower")).changed();
                            changed |= ui.selectable_value(&mut config.case_mode, RenameCase::Uppercase, t("UPPER")).changed();
                            changed |= ui.selectable_value(&mut config.case_mode, RenameCase::TitleCase, t("Title Case")).changed();
                            changed |= ui.selectable_value(&mut config.case_mode, RenameCase::FirstLetter, t("First letter")).changed();
                        });

                        ui.label(
                            RichText::new(t("Tokens: [N] Name, [N1-5] Substring, [E] Ext, [C] Counter, [YMD] Date, [hms] Time, [P] Parent"))
                                .small()
                                .color(self.palette.muted_fg),
                        );

                        ui.horizontal(|ui| {
                            ui.label(t("Presets:"));
                                egui::ComboBox::from_id_salt("mr_presets")
                                .selected_text(t("Apply preset..."))
                                .width(180.0)
                                .show_ui(ui, |ui| {
                                    if presets.is_empty() {
                                        ui.label(RichText::new(t("(no saved presets)")).small());
                                    }
                                    for (idx, preset) in presets.iter().enumerate() {
                                        if ui.selectable_label(false, &preset.name).clicked() {
                                            apply_preset = Some(idx);
                                        }
                                    }
                                });
                            if let Some(idx) = apply_preset {
                                *config = presets[idx].config.clone();
                                *preset_name = presets[idx].name.clone();
                                changed = true;
                            }
                            ui.add(
                                egui::TextEdit::singleline(preset_name)
                                    .desired_width(140.0)
                                    .hint_text(t("Preset name")),
                            );
                        });

                        *preview_dirty |= changed;
                        if let Some(worker) = preview_worker {
                            match worker.try_recv() {
                                Ok(result) => {
                                    *preview_worker = None;
                                    if !*preview_dirty {
                                        match result {
                                            Ok(result) => { *preview = result; *preview_error = None; }
                                            Err(reason) => *preview_error = Some(reason),
                                        }
                                    }
                                }
                                Err(TryRecvError::Disconnected) => {
                                    *preview_worker = None;
                                    *preview_error = Some(t("Operation interrupted.").into());
                                }
                                Err(TryRecvError::Empty) => {}
                            }
                        }
                        if *preview_dirty && preview_worker.is_none() {
                            let (paths, config) = (paths.clone(), config.clone());
                            *preview_worker = Some(startup::background(ctx, "rename preview", move || {
                                multi_rename::build_rename_preview(&paths, &config)
                            }));
                            *preview_dirty = false;
                        }
                        if preview_worker.is_some() {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(t("Preparing rename preview…"));
                            });
                        }

                        if let Some(ref err) = preview_error {
                            ui.colored_label(ui.visuals().error_fg_color, err);
                        }

                        ui.separator();
                        egui::ScrollArea::vertical().max_height(270.0).show(ui, |ui| {
                            egui::Grid::new("mr_preview").striped(true).num_columns(3).show(ui, |ui| {
                                ui.strong(t("Old Name"));
                                ui.strong("→");
                                ui.strong(t("New Name"));
                                ui.end_row();
                                for item in preview.iter() {
                                    ui.label(display_filename(&item.old_name).as_ref());
                                    ui.label("→");
                                    let col = if item.conflict {
                                        ui.visuals().error_fg_color
                                    } else if item.old_name != item.new_name {
                                        self.palette.success_fg()
                                    } else {
                                        self.palette.muted_fg
                                    };
                                    ui.colored_label(col, display_filename(&item.new_name).as_ref());
                                    ui.end_row();
                                }
                            });
                        });

                        dialog_buttons(ui, |ui| {
                            if confirm_button(ui, preview_worker.is_none() && preview_error.is_none(), t("Start Rename")) {
                                let preview = preview.clone();
                                self.run_work(ctx, "Renaming files…", move |_| multi_rename::execute_multi_rename(&preview),
                                    |app, result| {
                                        if let Some(ActiveDialog::MultiRename { last_undo, preview_error, .. }) = &mut app.dialog {
                                            match result {
                                                Ok(log) => {
                                                    app.status_message = format!("Multi-Rename: renamed {} item(s)", log.len());
                                                    *last_undo = log;
                                                    app.log_op(app.status_message.clone());
                                                }
                                                Err(reason) => *preview_error = Some(reason),
                                            }
                                        }
                                        app.refresh_both();
                                    },
                                );
                            }
                            if !last_undo.is_empty() && ui.button(t("Undo Last")).clicked() {
                                let undo = last_undo.clone();
                                self.run_work(ctx, "Undoing file renames…", move |_| multi_rename::undo_multi_rename(&undo),
                                    |app, result| {
                                        if let Some(ActiveDialog::MultiRename { last_undo, preview_error, .. }) = &mut app.dialog {
                                            match result {
                                                Ok(count) => {
                                                    app.status_message = format!("Undid {} rename(s)", count);
                                                    last_undo.clear();
                                                }
                                                Err(reason) => *preview_error = Some(reason),
                                            }
                                        }
                                        app.refresh_both();
                                    },
                                );
                            }
                            if ui.button(t("Close")).clicked() {
                                keep_open = false;
                            }
                            let name = preset_name.trim();
                            if ui.button(t("Save preset")).clicked() && !name.is_empty() {
                                save_preset = Some(name.to_string());
                            }
                            if ui.button(t("Delete preset")).clicked() && !name.is_empty() {
                                delete_preset = Some(name.to_string());
                            }
                        });
                    });
                if let Some(name) = save_preset {
                    if let Some(existing) = presets.iter_mut().find(|p| p.name == name) {
                        existing.config = config.clone();
                    } else {
                        presets.push(RenamePreset {
                            name,
                            config: config.clone(),
                        });
                    }
                    self.config.rename_presets = presets.clone();
                    self.config_dirty = true;
                    self.status_message = self.t("Rename preset saved.").to_string();
                }
                if let Some(name) = delete_preset {
                    presets.retain(|p| p.name != name);
                    self.config.rename_presets = presets.clone();
                    self.config_dirty = true;
                    self.status_message = format!("Rename preset '{}' deleted.", name);
                }
                if !open {
                    keep_open = false;
                }
            }

            ActiveDialog::FindFiles {
                query,
                min_kb,
                max_kb,
                min_date,
                max_date,
                hits,
                results_root,
                searched,
                error,
            } => {
                let mut open = true;
                let mut jump_to = None;
                let mut view_path = None;
                let mut feed_to_panel = false;
                dialog_window(ctx, t("Find Files..."))
                    .open(&mut open)
                    .default_size([780.0, 540.0])
                    .resizable(true)
                    .show(ctx, |ui| {
                        egui::Grid::new("find_grid").num_columns(2).spacing([8.0, 5.0]).show(ui, |ui| {
                            ui.label(t("Search in:"));
                            let mut root_s = display_path(&query.root_dir);
                            if ui.add(egui::TextEdit::singleline(&mut root_s).desired_width(480.0)).changed() {
                                query.root_dir = PathBuf::from(root_s);
                            }
                            ui.end_row();

                            ui.label(t("Search for (wildcards):"));
                            let pat_len = query.name_pattern.chars().count();
                            focused_text_edit_selected(
                                ui,
                                egui::TextEdit::singleline(&mut query.name_pattern)
                                    .desired_width(480.0),
                                pat_len,
                            );
                            ui.end_row();

                            ui.label(t("Find text inside files:"));
                            ui.add(egui::TextEdit::singleline(&mut query.content_query).desired_width(480.0));
                            ui.end_row();
                        });

                        ui.horizontal(|ui| {
                            ui.checkbox(&mut query.include_subdirs, t("Subdirs"));
                            ui.checkbox(&mut query.include_hidden, t("Hidden"));
                            ui.checkbox(&mut query.use_regex_name, t("Name Regex"));
                            ui.checkbox(&mut query.content_case_sensitive, t("Text Case"));
                            ui.checkbox(&mut query.content_regex, t("Text Regex"));
                            ui.separator();
                            ui.label(t("Min KB:"));
                            ui.add(egui::TextEdit::singleline(min_kb).desired_width(50.0));
                            ui.label(t("Max KB:"));
                            ui.add(egui::TextEdit::singleline(max_kb).desired_width(50.0));
                        });

                        ui.horizontal(|ui| {
                            ui.checkbox(&mut query.include_archives, self.t("Search inside ZIP and TAR"));
                            ui.label(t("Modified after:"));
                            ui.add(egui::TextEdit::singleline(min_date).desired_width(90.0).hint_text(t("YYYY-MM-DD")));
                            ui.label(t("before:"));
                            ui.add(egui::TextEdit::singleline(max_date).desired_width(90.0).hint_text(t("YYYY-MM-DD")));
                        });

                        if let Some(ref e) = error {
                            ui.colored_label(ui.visuals().error_fg_color, e);
                        }

                        if !hits.is_empty() {
                            ui.separator();
                        }
                        egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                            for hit in hits.iter() {
                                ui.horizontal(|ui| {
                                    let icon = if hit.is_dir { "📁" } else { "📄" };
                                    if ui.button(t("Go")).clicked() {
                                        jump_to = Some(hit.clone());
                                    }
                                    if !hit.is_dir && ui.small_button(t("View (Lister)")).clicked() {
                                        view_path = Some(hit.clone());
                                    }
                                    let location = if let Some(member) = &hit.archive_member {
                                        format!("{}::/{}", display_path(&hit.path), display_filename(member))
                                    } else {
                                        display_path(&hit.path)
                                    };
                                    ui.label(format!("{} {} ({})", icon, location, format_size(hit.size)));
                                });
                                if let Some(ref line) = hit.preview_line {
                                    ui.label(RichText::new(format!("    {}", line)).small().monospace().color(self.palette.muted_fg));
                                }
                            }
                        });
                        dialog_buttons(ui, |ui| {
                            if confirm_button(ui, true, t("Start Search")) {
                                query.min_size_bytes = min_kb.trim().parse::<u64>().ok().and_then(|k| k.checked_mul(1024));
                                query.max_size_bytes = max_kb.trim().parse::<u64>().ok().and_then(|k| k.checked_mul(1024));
                                query.modified_after = search::parse_date(min_date);
                                query.modified_before = search::parse_date(max_date);
                                let job = query.clone();
                                self.run_cancellable_work(
                                    ctx,
                                    "Searching files…",
                                    move |_, cancel| {
                                        let result = search::find_files_cancellable(&job, &cancel);
                                        (job.root_dir, result)
                                    },
                                    |app, (root, result)| {
                                        if let Some(ActiveDialog::FindFiles { hits, results_root, searched, error, .. }) = &mut app.dialog {
                                            match result {
                                                Ok(found) => {
                                                    *hits = found;
                                                    *results_root = root;
                                                    *searched = true;
                                                }
                                                Err(reason) if reason == CANCELLED => {
                                                    app.status_message = app.t(CANCELLED).into();
                                                }
                                                Err(reason) => *error = Some(reason),
                                            }
                                        }
                                    },
                                );
                                *searched = false;
                                *error = None;
                                hits.clear();
                            }
                            if *searched {
                                ui.label(format!("{} {}", self.t("Search results"), hits.len()));
                                if ui.add_enabled(
                                    hits.iter().any(|hit| hit.archive_member.is_none()),
                                    egui::Button::new(self.t("Open results in a local tab")),
                                ).clicked() {
                                    feed_to_panel = true;
                                }
                            }
                        });
                    });

                if feed_to_panel {
                    let root = results_root.canonicalize().unwrap_or_else(|_| results_root.clone());
                    let paths = hits.iter().filter(|hit| hit.archive_member.is_none())
                        .filter_map(|hit| {
                            let relative = hit.path.strip_prefix(&*results_root).ok()?;
                            Some(root.join(relative))
                        })
                        .collect();
                    self.active_pane_mut().new_search_tab(&root, paths, sh, df);
                    self.config_dirty = true;
                    keep_open = false;
                }
                if let Some(hit) = jump_to {
                    if let Some(member) = hit.archive_member {
                        self.active_pane_mut().new_archive_tab(hit.path, sh, df);
                        let tab = self.active_pane_mut().tab_mut();
                        if let Some((dir, _)) = member.rsplit_once('/') {
                            if let Some(archive) = &mut tab.archive_ctx {
                                archive.inner_dir = dir.to_string();
                            }
                            tab.refresh(sh, df);
                        }
                        tab.focus_by_name(member.rsplit('/').next().unwrap_or(&member));
                    } else {
                        let path = hit.path;
                        let parent = if hit.is_dir {
                            path.clone()
                        } else {
                            path.parent().map(Path::to_path_buf).unwrap_or_else(|| path.clone())
                        };
                        self.active_pane_mut().tab_mut().navigate_to(parent, sh, df);
                        if !hit.is_dir {
                            if let Some(name) = path.file_name() {
                                self.active_pane_mut().tab_mut().focus_by_name(&name.to_string_lossy());
                            }
                        }
                    }
                    self.config_dirty = true;
                    keep_open = false;
                }
                if let Some(hit) = view_path {
                    self.lister.path = None;
                    if let Some(member) = hit.archive_member {
                        self.lister.load_archive_entry(ctx, &hit.path, &member);
                    } else {
                        self.lister.load_path(ctx, &hit.path);
                    }
                    self.lister_open = true;
                }
                if !open {
                    keep_open = false;
                }
            }

            ActiveDialog::NetworkShare { address } => {
                let mut open = true;
                let mut connect = false;
                dialog_window(ctx, self.t("Connect to SMB Server")).open(&mut open).show(ctx, |ui| {
                    focused_text_edit(
                        ui,
                        egui::TextEdit::singleline(address)
                            .desired_width(330.0)
                            .hint_text("smb://server/share"),
                    );
                    connect = dialog_buttons(ui, |ui| confirm_button(ui, true, t("Connect")));
                });
                if connect {
                    match macos_bridge::open_smb_share(address) {
                        Ok(()) => {
                            self.status_message = self.t("Connect in Finder, then refresh the volume bar.").to_string();
                            open = false;
                        }
                        Err(error) => self.status_message = error,
                    }
                }
                keep_open = open;
            }

            ActiveDialog::CompareFiles { result, only_diffs, editor, error } => {
                let mut open = true;
                let window = dialog_window(ctx, t("Compare By Content (Diff)"));
                let window = if editor.is_some() { window } else { window.open(&mut open) };
                window
                    .default_size([860.0, 560.0])
                    .resizable(true)
                    .show(ctx, |ui| {
                        if let Some(message) = error.as_ref() {
                            ui.colored_label(ui.visuals().error_fg_color, message);
                        }
                        if let Some(buffer) = editor {
                            ui.label(display_path(&buffer.path));
                            egui::ScrollArea::both().max_height(390.0).show(ui, |ui| {
                                ui.add(egui::TextEdit::multiline(&mut buffer.text)
                                    .font(egui::TextStyle::Monospace)
                                    .code_editor().desired_rows(20).desired_width(f32::INFINITY));
                            });
                            let mut close_editor = false;
                            dialog_buttons(ui, |ui| {
                                if ui.add_enabled(buffer.changed(), egui::Button::new(self.t("Save and compare again"))).clicked() {
                                    let mut buffer = buffer.clone();
                                    let (left, right) = (result.left_path.clone(), result.right_path.clone());
                                    self.run_work(ctx, "Saving and comparing files…",
                                        move |_| {
                                            let outcome = buffer.save().and_then(|()| diff::compare_files(&left, &right));
                                            (buffer, outcome)
                                        },
                                        |app, (buffer, outcome)| {
                                            if let Some(ActiveDialog::CompareFiles { result, editor, error, .. }) = &mut app.dialog {
                                                match outcome {
                                                    Ok(compared) => {
                                                        *result = compared;
                                                        *editor = None;
                                                        *error = None;
                                                        app.refresh_both();
                                                    }
                                                    Err(reason) => {
                                                        *editor = Some(buffer);
                                                        *error = Some(reason);
                                                    }
                                                }
                                            }
                                        },
                                    );
                                }
                                let label = if buffer.changed() { "Discard edits" } else { "Back to comparison" };
                                if ui.button(self.t(label)).clicked() {
                                    close_editor = true;
                                    *error = None;
                                }
                            });
                            if close_editor {
                                *editor = None;
                            }
                            return;
                        }
                        ui.horizontal(|ui| {
                            ui.label(format!("{} {}", t("Left:"), display_path(&result.left_path)));
                            ui.separator();
                            ui.label(format!("{} {}", t("Right:"), display_path(&result.right_path)));
                        });
                        ui.horizontal(|ui| {
                            if result.identical {
                                ui.colored_label(self.palette.success_fg(), t("Files are identical!"));
                            } else if let Some(offset) = result.first_difference {
                                ui.label(format!("{} {offset:#x}", self.t("First differing byte")));
                            } else {
                                ui.label(crate::i18n::message(lang, "+{0} additions, −{1} deletions", &[&(result.additions).to_string(), &(result.deletions).to_string()]));
                            }
                            if !result.binary {
                                ui.separator();
                                ui.checkbox(only_diffs, t("Show only differences"));
                            }
                        });
                        ui.separator();
                        let footer_height = if result.binary {
                            0.0
                        } else {
                            ui.spacing().interact_size.y + 3.0 * ui.spacing().item_spacing.y
                        };
                        let content_height = (ui.available_height() - footer_height).max(0.0);
                        egui::ScrollArea::both().max_height(content_height).show(ui, |ui| {
                            for line in &result.lines {
                                if *only_diffs && line.tag == DiffTag::Equal {
                                    continue;
                                }
                                let (prefix, col) = match line.tag {
                                    DiffTag::Equal => (" ", self.palette.muted_fg),
                                    DiffTag::Delete => ("-", ui.visuals().error_fg_color),
                                    DiffTag::Insert => ("+", self.palette.success_fg()),
                                };
                                let l = line.left_line.map(|n| format!("{:>5}", n)).unwrap_or_else(|| "     ".into());
                                let r = line.right_line.map(|n| format!("{:>5}", n)).unwrap_or_else(|| "     ".into());
                                ui.label(
                                    RichText::new(format!("{} {} | {} {}", l, r, prefix, line.text))
                                        .monospace()
                                        .color(col)
                                        .size(self.config.font_size - 0.5),
                                );
                            }
                        });
                        if !result.binary {
                            dialog_buttons(ui, |ui| {
                                for (label, path) in [("Edit left file", &result.left_path), ("Edit right file", &result.right_path)] {
                                    if ui.button(self.t(label)).clicked() {
                                        match diff::ComparisonEditor::open(path) {
                                            Ok(buffer) => {
                                                *editor = Some(buffer);
                                                *error = None;
                                            }
                                            Err(message) => *error = Some(message),
                                        }
                                    }
                                }
                            });
                        }
                    });
                if !open {
                    keep_open = false;
                }
            }

            ActiveDialog::SyncDirs {
                left_dir,
                right_dir,
                recursive,
                by_content,
                empty_dirs,
                entries,
                compared,
                show_equal,
                error,
            } => {
                let mut open = true;
                dialog_window(ctx, t("Synchronize Directories"))
                    .open(&mut open)
                    .default_size([840.0, 540.0])
                    .resizable(true)
                    .show(ctx, |ui| {
                        ui.label(format!("{} {}", t("Left:"), display_path(left_dir)));
                        ui.label(format!("{} {}", t("Right:"), display_path(right_dir)));
                        ui.horizontal(|ui| {
                            ui.checkbox(recursive, t("Subdirs"));
                            ui.checkbox(by_content, t("By content"));
                            ui.checkbox(empty_dirs, t("Empty dirs"));
                            ui.checkbox(show_equal, t("Show equal (=)"));
                        });
                        if let Some(ref e) = error {
                            ui.colored_label(ui.visuals().error_fg_color, e);
                        }
                        ui.separator();
                        egui::ScrollArea::vertical().max_height(370.0).show(ui, |ui| {
                            egui::Grid::new("sync_grid").striped(true).num_columns(4).show(ui, |ui| {
                                ui.strong(t("Relative Path"));
                                ui.strong(t("Left Size"));
                                ui.strong(t("Action"));
                                ui.strong(t("Right Size"));
                                ui.end_row();
                                for e in entries.iter_mut() {
                                    if !*show_equal && e.status == SyncStatus::Equal {
                                        continue;
                                    }
                                    ui.label(display_filename(&e.rel_path).as_ref());
                                    ui.label(e.left_size.map(format_size).unwrap_or_else(|| "-".into()));
                                    let btn_txt = match e.action {
                                        SyncAction::None => "  =  ",
                                        SyncAction::CopyLeftToRight => " ==> ",
                                        SyncAction::CopyRightToLeft => " <== ",
                                    };
                                    if ui.small_button(btn_txt).clicked() {
                                        e.action = match e.action {
                                            SyncAction::None => SyncAction::CopyLeftToRight,
                                            SyncAction::CopyLeftToRight => SyncAction::CopyRightToLeft,
                                            SyncAction::CopyRightToLeft => SyncAction::None,
                                        };
                                    }
                                    ui.label(e.right_size.map(format_size).unwrap_or_else(|| "-".into()));
                                    ui.end_row();
                                }
                            });
                        });
                        dialog_buttons(ui, |ui| {
                            let compare = if *compared {
                                ui.button(t("Compare")).clicked()
                            } else {
                                confirm_button(ui, true, t("Compare"))
                            };
                            if compare {
                                let (left, right) = (left_dir.clone(), right_dir.clone());
                                let (recursive, by_content, empty_dirs) = (*recursive, *by_content, *empty_dirs);
                                self.run_work(ctx, "Comparing folders…",
                                    move |_| diff::compare_directories(&left, &right, recursive, by_content, empty_dirs),
                                    |app, result| {
                                        if let Some(ActiveDialog::SyncDirs { entries, compared, error, .. }) = &mut app.dialog {
                                            match result {
                                                Ok(result) => {
                                                    *entries = result;
                                                    *compared = true;
                                                    *error = None;
                                                }
                                                Err(reason) => *error = Some(reason),
                                            }
                                        }
                                    },
                                );
                            }
                            if *compared && confirm_button(ui, true, t("Synchronize Now")) {
                                let (left, right, plan) = (left_dir.clone(), right_dir.clone(), entries.clone());
                                self.run_cancellable_work(ctx, "Synchronizing folders…", move |_, cancel| diff::execute_sync_cancellable(&left, &right, &plan, &cancel),
                                    move |app, result| {
                                        match result {
                                            Ok(count) => {
                                                app.dialog = None;
                                                app.status_message = crate::i18n::message(lang, "Synchronized {0} files", &[&count.to_string()]);
                                            }
                                            Err(reason) if reason == CANCELLED => {
                                                app.status_message = app.t(CANCELLED).into();
                                            }
                                            Err(reason) => {
                                                if let Some(ActiveDialog::SyncDirs { error, .. }) = &mut app.dialog {
                                                    *error = Some(reason);
                                                }
                                            }
                                        }
                                        app.refresh_both();
                                    },
                                );
                            }
                        });
                    });
                if !open {
                    keep_open = false;
                }
            }

            ActiveDialog::PackArchive {
                sources,
                output_path,
                format,
            } => {
                dialog_window(ctx, t("Pack Archive..."))
                    .collapsible(false)
                    .resizable(false)
                    .show(ctx, |ui| {
                        ui.label(crate::i18n::message(lang, "Pack {0} items into an archive:", &[&(sources.len()).to_string()]));
                        focused_text_edit(
                            ui,
                            egui::TextEdit::singleline(output_path).desired_width(440.0),
                        );
                        ui.horizontal(|ui| {
                            for (option, label) in [
                                (ArchiveFormat::Zip, "ZIP (.zip)"),
                                (ArchiveFormat::TarGz, "TAR.GZ (.tar.gz)"),
                                (ArchiveFormat::Tar, "TAR (.tar)"),
                                (ArchiveFormat::SevenZip, "7-Zip (.7z)"),
                            ] {
                                if option == ArchiveFormat::SevenZip && !cfg!(target_os = "macos") {
                                    continue;
                                }
                                if ui.radio_value(format, option, label).changed() {
                                    let base = [".tar.gz", ".zip", ".tar", ".7z"].into_iter()
                                        .find_map(|ext| output_path.strip_suffix(ext)).unwrap_or(output_path);
                                    *output_path = format!("{}{}", base, option.extension());
                                }
                            }
                        });
                        dialog_buttons(ui, |ui| {
                            if confirm_button(ui, true, t("Pack")) {
                                let sources = sources.clone();
                                let output = PathBuf::from(output_path.trim());
                                let format = *format;
                                self.run_file_work(ctx, "Creating archive…", move |progress, cancel| {
                                    let mut report = |update| { let _ = progress.send(update); };
                                    archive::pack_files_with_progress(&sources, &output, format, CopyMeter::new(Some(&mut report), cancel)).map(|count| {
                                        crate::i18n::message(lang, "Packed {0} files → {1}", &[&count.to_string(), &output.display().to_string()])
                                    })
                                });
                                keep_open = false;
                            }
                            if ui.button(t("Cancel")).clicked() {
                                keep_open = false;
                            }
                        });
                    });
            }

            ActiveDialog::UnpackArchive {
                archive_path,
                dest_dir,
                current_dir,
                opposite_dir,
                create_subfolder,
            } => {
                let stem = display_filename(&archive::archive_folder_stem(archive_path)).into_owned();
                dialog_window(ctx, t("Unpack Archive..."))
                    .collapsible(false)
                    .resizable(false)
                    .show(ctx, |ui| {
                        ui.label(format!("{} {}", t("Archive:"), display_path(archive_path)));
                        ui.label(t("Extract to:"));
                        focused_text_edit(
                            ui,
                            egui::TextEdit::singleline(dest_dir).desired_width(440.0),
                        );
                        ui.horizontal(|ui| {
                            if ui.button(t("Current Folder")).clicked() {
                                *dest_dir = display_path(current_dir);
                            }
                            if ui.button(t("Opposite Folder")).clicked() {
                                *dest_dir = display_path(opposite_dir);
                            }
                        });
                        ui.checkbox(
                            create_subfolder,
                            crate::i18n::message(lang, "Extract into subfolder \"{0}\"", &[&stem]),
                        );
                        dialog_buttons(ui, |ui| {
                            if confirm_button(ui, true, t("Extract")) {
                                let archive_path = archive_path.clone();
                                let base = PathBuf::from(dest_dir.trim());
                                let destination = if *create_subfolder {
                                    base.join(&stem)
                                } else {
                                    base
                                };
                                self.run_file_work(ctx, "Extracting archive…", move |progress, cancel| {
                                    let mut report = |update| { let _ = progress.send(update); };
                                    archive::unpack_archive_with_progress(&archive_path, &destination, CopyMeter::new(Some(&mut report), cancel)).map(|count| {
                                        crate::i18n::message(lang, "Extracted {0} items to {1}", &[&count.to_string(), &destination.display().to_string()])
                                    })
                                });
                                keep_open = false;
                            }
                            if ui.button(t("Cancel")).clicked() {
                                keep_open = false;
                            }
                        });
                    });
            }

            ActiveDialog::Checksums {
                results,
                verify_input,
            } => {
                let mut open = true;
                dialog_window(ctx, t("Checksums (CRC32 / MD5 / SHA-256)"))
                    .open(&mut open)
                    .default_size([700.0, 380.0])
                    .resizable(true)
                    .show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(t("Verify hash:"));
                            focused_text_edit(
                                ui,
                                egui::TextEdit::singleline(verify_input).desired_width(460.0),
                            );
                        });
                        let needle = verify_input.trim().to_ascii_lowercase();
                        ui.separator();
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            for c in results.iter() {
                                let matched = !needle.is_empty()
                                    && (c.crc32 == needle || c.md5 == needle || c.sha256 == needle);
                                ui.strong(format!("{} ({})", display_path(&c.path), format_size(c.size)));
                                if matched {
                                    ui.colored_label(self.palette.success_fg(), t("Hash matches"));
                                }
                                ui.label(RichText::new(format!("CRC32 : {}", c.crc32)).monospace().small());
                                ui.label(RichText::new(format!("MD5   : {}", c.md5)).monospace().small());
                                ui.label(RichText::new(format!("SHA256: {}", c.sha256)).monospace().small());
                                if ui.small_button(t("Copy SHA-256")).clicked() {
                                    if let Ok(mut cb) = arboard::Clipboard::new() {
                                        let _ = cb.set_text(c.sha256.clone());
                                    }
                                }
                                ui.separator();
                            }
                        });
                    });
                if !open {
                    keep_open = false;
                }
            }

            ActiveDialog::SplitFile {
                source,
                dest_dir,
                chunk_mb,
            } => {
                dialog_window(ctx, t("Split File"))
                    .collapsible(false)
                    .resizable(false)
                    .show(ctx, |ui| {
                        ui.label(format!("{} {}", t("Source:"), display_path(source)));
                        ui.label(t("Destination directory:"));
                        focused_text_edit(
                            ui,
                            egui::TextEdit::singleline(dest_dir).desired_width(400.0),
                        );
                        ui.horizontal(|ui| {
                            ui.label(t("Chunk size (MB):"));
                            ui.add(egui::TextEdit::singleline(chunk_mb).desired_width(80.0));
                        });
                        dialog_buttons(ui, |ui| {
                            if confirm_button(ui, true, t("Split")) {
                                let mb: f64 = chunk_mb.trim().parse::<f64>().unwrap_or(10.0_f64).max(0.01);
                                let bytes = (mb * 1024.0 * 1024.0) as u64;
                                let source = source.clone();
                                let destination = PathBuf::from(dest_dir.trim());
                                self.run_file_work(ctx, "Splitting file…", move |_, cancel| {
                                    tools::split_file_cancellable(&source, &destination, bytes, &cancel).map(|parts| {
                                        crate::i18n::message(lang, "Split into {0} parts", &[&parts.len().to_string()])
                                    })
                                });
                                keep_open = false;
                            }
                            if ui.button(t("Cancel")).clicked() {
                                keep_open = false;
                            }
                        });
                    });
            }

            ActiveDialog::CombineFiles {
                first_part,
                dest_file,
            } => {
                dialog_window(ctx, t("Combine Files"))
                    .collapsible(false)
                    .resizable(false)
                    .show(ctx, |ui| {
                        ui.label(format!("{} {}", t("Starting from:"), display_path(first_part)));
                        ui.label(t("Output file:"));
                        focused_text_edit(
                            ui,
                            egui::TextEdit::singleline(dest_file).desired_width(420.0),
                        );
                        dialog_buttons(ui, |ui| {
                            if confirm_button(ui, true, t("Combine")) {
                                let first_part = first_part.clone();
                                let destination = PathBuf::from(dest_file.trim());
                                self.run_file_work(ctx, "Combining files…", move |_, cancel| {
                                    tools::combine_files_cancellable(&first_part, &destination, &cancel).map(|bytes| {
                                        crate::i18n::message(lang, "Combined {0} into {1}", &[&format_size(bytes), &destination.display().to_string()])
                                    })
                                });
                                keep_open = false;
                            }
                            if ui.button(t("Cancel")).clicked() {
                                keep_open = false;
                            }
                        });
                    });
            }

            ActiveDialog::DuplicateFiles {
                query,
                min_kb,
                groups,
                searched,
                error,
            } => {
                let mut open = true;
                let mut jump_to: Option<PathBuf> = None;
                let mut select_here: Vec<String> = Vec::new();
                let current_dir = self.active_pane().tab().current_dir.clone();

                dialog_window(ctx, t("Find Duplicate Files..."))
                    .open(&mut open)
                    .default_size([780.0, 540.0])
                    .resizable(true)
                    .show(ctx, |ui| {
                        egui::Grid::new("dup_grid").num_columns(2).spacing([8.0, 5.0]).show(ui, |ui| {
                            ui.label(t("Search in:"));
                            let mut root_s = display_path(&query.root_dir);
                            if ui
                                .add(egui::TextEdit::singleline(&mut root_s).desired_width(480.0))
                                .changed()
                            {
                                query.root_dir = PathBuf::from(root_s);
                            }
                            ui.end_row();

                            ui.label(t("Name mask:"));
                            focused_text_edit(
                                ui,
                                egui::TextEdit::singleline(&mut query.name_pattern)
                                    .desired_width(480.0)
                                    .hint_text(t("e.g. *.jpg;*.png")),
                            );
                            ui.end_row();
                        });

                        ui.horizontal(|ui| {
                            ui.checkbox(&mut query.recursive, t("Subdirs"));
                            ui.checkbox(&mut query.include_hidden, t("Hidden"));
                            ui.separator();
                            ui.label(t("Min KB:"));
                            ui.add(egui::TextEdit::singleline(min_kb).desired_width(60.0));
                        });

                        if let Some(ref e) = error {
                            ui.colored_label(ui.visuals().error_fg_color, e);
                        }

                        if !groups.is_empty() {
                            ui.separator();
                        }
                        egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                            for (gi, group) in groups.iter().enumerate() {
                                ui.horizontal(|ui| {
                                    ui.strong(crate::i18n::message(lang, "Group {0} · {1} × {2}",
                                        &[&(gi + 1).to_string(), &group.files.len().to_string(), &format_size(group.size)]));
                                    ui.label(
                                        RichText::new(&group.sha256[..group.sha256.len().min(16)])
                                            .small()
                                            .monospace()
                                            .color(self.palette.muted_fg),
                                    );
                                });
                                for f in &group.files {
                                    ui.horizontal(|ui| {
                                        if ui.small_button(t("Go")).clicked() {
                                            jump_to = Some(f.clone());
                                        }
                                        let same_dir = f.parent() == Some(current_dir.as_path());
                                        if same_dir
                                            && ui
                                                .small_button(t("Select"))
                                                .on_hover_text(t("Select this duplicate in the active pane"))
                                                .clicked()
                                        {
                                            if let Some(name) = f.file_name() {
                                                select_here
                                                    .push(name.to_string_lossy().into_owned());
                                            }
                                        }
                                        ui.label(
                                            RichText::new(display_path(f))
                                                .small()
                                                .monospace(),
                                        );
                                    });
                                }
                                ui.separator();
                            }
                        });
                        dialog_buttons(ui, |ui| {
                            if confirm_button(ui, true, t("Start Search")) {
                                query.min_size = min_kb
                                    .trim()
                                    .parse::<u64>()
                                    .ok()
                                    .map(|k| k.saturating_mul(1024))
                                    .unwrap_or(1)
                                    .max(1);
                                let query = query.clone();
                                self.run_cancellable_work(ctx, "Finding duplicate files…",
                                    move |_, cancel| duplicates::find_duplicates_cancellable(&query, &cancel),
                                    |app, result| {
                                        if let Some(ActiveDialog::DuplicateFiles { groups, searched, error, .. }) = &mut app.dialog {
                                            match result {
                                                Ok(result) => {
                                                    *groups = result;
                                                    *searched = true;
                                                    *error = None;
                                                }
                                                Err(reason) if reason == CANCELLED => {
                                                    app.status_message = app.t(CANCELLED).into();
                                                }
                                                Err(reason) => *error = Some(reason),
                                            }
                                        }
                                    },
                                );
                            }
                            if *searched {
                                let redundant = duplicates::redundant_bytes(groups);
                                ui.label(format!(
                                    "{} · {}",
                                    crate::i18n::message(lang, "{0} groups", &[&groups.len().to_string()]),
                                    crate::i18n::message(lang, "{0} reclaimable", &[&format_size(redundant)])
                                ));
                            }
                        });
                    });

                if let Some(p) = jump_to {
                    let parent = p
                        .parent()
                        .map(|x| x.to_path_buf())
                        .unwrap_or_else(|| p.clone());
                    let fname = p.file_name().map(|s| s.to_string_lossy().into_owned());
                    self.active_pane_mut().tab_mut().navigate_to(parent, sh, df);
                    if let Some(name) = fname {
                        self.active_pane_mut().tab_mut().focus_by_name(&name);
                    }
                    keep_open = false;
                }
                if !select_here.is_empty() {
                    self.active_pane_mut().tab_mut().select_names(&select_here);
                }
                if !open {
                    keep_open = false;
                }
            }

            ActiveDialog::History { entries } => {
                let mut open = true;
                let mut target: Option<PathBuf> = None;
                dialog_window(ctx, t("History..."))
                    .open(&mut open)
                    .default_size([560.0, 420.0])
                    .resizable(true)
                    .show(ctx, |ui| {
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            if entries.is_empty() {
                                ui.label(RichText::new(t("No history yet")).color(self.palette.muted_fg));
                            }
                            for p in entries.iter() {
                                if ui
                                    .add(
                                        egui::Button::new(display_path(p))
                                            .fill(Color32::TRANSPARENT),
                                    )
                                    .clicked()
                                {
                                    target = Some(p.clone());
                                }
                            }
                        });
                    });
                if let Some(p) = target {
                    self.active_pane_mut().tab_mut().navigate_to(p, sh, df);
                    self.config_dirty = true;
                    keep_open = false;
                }
                if !open {
                    keep_open = false;
                }
            }

            ActiveDialog::Properties { props } => {
                let mut open = true;
                let mut change_permissions = false;
                dialog_window(ctx, t("Properties..."))
                    .open(&mut open)
                    .default_size([560.0, 420.0])
                    .resizable(true)
                    .show(ctx, |ui| {
                        egui::Grid::new("props_grid")
                            .num_columns(2)
                            .spacing([12.0, 5.0])
                            .show(ui, |ui| {
                                ui.strong(t("Path:"));
                                ui.label(display_path(&props.path));
                                ui.end_row();
                                ui.strong(t("Type:"));
                                ui.label(if props.is_symlink {
                                    t("Symbolic link")
                                } else if props.is_dir {
                                    t("Directory")
                                } else {
                                    t("File")
                                });
                                ui.end_row();
                                if let Some(ref t) = props.link_target {
                                    ui.strong(tr(lang, "Target:"));
                                    ui.label(display_path(t));
                                    ui.end_row();
                                }
                                ui.strong(t("Size:"));
                                if props.is_dir {
                                    ui.label(format!(
                                        "{} ({} files, {} dirs)",
                                        format_size(props.size),
                                        props.file_count.unwrap_or(0),
                                        props.dir_count.unwrap_or(0)
                                    ));
                                } else {
                                    ui.label(format!(
                                        "{} ({} bytes)",
                                        format_size(props.size),
                                        props.size
                                    ));
                                }
                                ui.end_row();
                                ui.strong(t("Permissions:"));
                                ui.label(format!(
                                    "{}  ({})",
                                    props.permissions_str,
                                    fs_meta::mode_to_octal(props.mode)
                                ));
                                ui.end_row();
                                if let Some(ref o) = props.owner {
                                    ui.strong(t("Owner:"));
                                    ui.label(format!("{} (uid {})", o, props.uid));
                                    ui.end_row();
                                }
                                if let Some(ref g) = props.group {
                                    ui.strong(t("Group:"));
                                    ui.label(format!("{} (gid {})", g, props.gid));
                                    ui.end_row();
                                }
                                if let Some(t) = props.modified {
                                    ui.strong(tr(lang, "Modified:"));
                                    ui.label(t.format("%Y-%m-%d %H:%M:%S").to_string());
                                    ui.end_row();
                                }
                                if let Some(t) = props.created {
                                    ui.strong(tr(lang, "Created:"));
                                    ui.label(t.format("%Y-%m-%d %H:%M:%S").to_string());
                                    ui.end_row();
                                }
                                if let Some(t) = props.accessed {
                                    ui.strong(tr(lang, "Accessed:"));
                                    ui.label(t.format("%Y-%m-%d %H:%M:%S").to_string());
                                    ui.end_row();
                                }
                            });
                        dialog_buttons(ui, |ui| {
                            if ui.button(t("Change Permissions...")).clicked() {
                                change_permissions = true;
                            }
                            if ui.button(t("Copy Path")).clicked() {
                                if let Ok(mut cb) = arboard::Clipboard::new() {
                                    let _ = cb.set_text(props.path.to_string_lossy().into_owned());
                                }
                            }
                            if ui.button(t("Close")).clicked() {
                                keep_open = false;
                            }
                        });
                    });
                if change_permissions {
                    self.open_permissions(ctx, vec![props.path.clone()]);
                }
                if !open {
                    keep_open = false;
                }
            }

            ActiveDialog::Attributes {
                paths,
                mode,
                mode_text,
                recursive,
            } => {
                let mut open = true;
                let mut apply_mode = None;
                dialog_window(ctx, t("Change Attributes / Permissions"))
                    .open(&mut open)
                    .collapsible(false)
                    .resizable(false)
                    .show(ctx, |ui| {
                        if let [path] = paths.as_slice() {
                            let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
                            ui.strong(display_filename(&name).as_ref())
                                .on_hover_text(display_path(path));
                        } else {
                            ui.label(crate::i18n::message(lang, "{0} items selected", &[&paths.len().to_string()]));
                        }
                        ui.horizontal(|ui| {
                            ui.label(t("Octal mode:"));
                            let mode_len = mode_text.chars().count();
                            if focused_text_edit_selected(
                                ui,
                                egui::TextEdit::singleline(mode_text).desired_width(70.0),
                                mode_len,
                            )
                            .changed()
                            {
                                if let Some(m) = fs_meta::parse_octal(mode_text) {
                                    *mode = m;
                                }
                            }
                            ui.label(RichText::new(fs_meta::mode_to_rwx(*mode, false, false)).monospace());
                        });
                        ui.separator();
                        let mut bits_changed = false;
                        egui::Grid::new("attr_grid")
                            .num_columns(4)
                            .spacing([10.0, 4.0])
                            .show(ui, |ui| {
                                ui.label("");
                                ui.strong(t("Read"));
                                ui.strong(t("Write"));
                                ui.strong(t("Execute"));
                                ui.end_row();
                                for (label, shifts) in [
                                    ("Owner", [0o400, 0o200, 0o100]),
                                    ("Group", [0o040, 0o020, 0o010]),
                                    ("Other", [0o004, 0o002, 0o001]),
                                ] {
                                    ui.label(t(label));
                                    for bit in shifts {
                                        let mut on = *mode & bit != 0;
                                        if ui.checkbox(&mut on, "").changed() {
                                            bits_changed = true;
                                            if on {
                                                *mode |= bit;
                                            } else {
                                                *mode &= !bit;
                                            }
                                        }
                                    }
                                    ui.end_row();
                                }
                            });
                        if bits_changed {
                            *mode_text = fs_meta::mode_to_octal(*mode);
                        }
                        let parsed_mode = fs_meta::parse_octal(mode_text);
                        if parsed_mode.is_none() {
                            ui.label(t("Enter an octal mode from 0000 to 7777."));
                        }
                        ui.add_space(4.0);
                        ui.checkbox(recursive, t("Apply recursively to subdirectories"));
                        dialog_buttons(ui, |ui| {
                            if confirm_button(ui, parsed_mode.is_some(), t("Apply")) {
                                apply_mode = parsed_mode;
                            }
                            if ui.button(t("Cancel")).clicked() {
                                keep_open = false;
                            }
                        });
                    });
                if let Some(mode_to_apply) = apply_mode {
                    let rec = *recursive;
                    let targets = paths.clone();
                    self.run_work(ctx, "Updating permissions…", move |_| fs_meta::apply_mode(&targets, mode_to_apply, rec),
                        move |app, result| {
                            match result {
                                Ok(count) => {
                                    app.dialog = None;
                                    app.status_message = crate::i18n::message(
                                        app.lang,
                                        "Permissions set to {0} on {1} item(s)",
                                        &[&fs_meta::mode_to_octal(mode_to_apply), &count.to_string()],
                                    );
                                    app.log_op(app.status_message.clone());
                                }
                                Err(reason) => app.status_message = reason,
                            }
                            app.refresh_both();
                        },
                    );
                }
                if !open {
                    keep_open = false;
                }
            }

            ActiveDialog::EncodeDecode {
                source,
                dest,
                format,
                decoding,
                error,
            } => {
                let mut open = true;
                dialog_window(ctx, t("Encode / Decode (UUE, Base64)"))
                    .open(&mut open)
                    .collapsible(false)
                    .resizable(false)
                    .show(ctx, |ui| {
                        ui.label(format!("{} {}", t("Source:"), display_path(source)));
                        ui.horizontal(|ui| {
                            ui.radio_value(decoding, false, t("Encode"));
                            ui.radio_value(decoding, true, t("Decode"));
                        });
                        ui.horizontal(|ui| {
                            ui.radio_value(format, EncodeFormat::Uuencode, t("UUE (uuencode)"));
                            ui.radio_value(format, EncodeFormat::Base64, t("MIME Base64"));
                        });
                        ui.label(t("Destination file:"));
                        focused_text_edit(
                            ui,
                            egui::TextEdit::singleline(dest).desired_width(440.0),
                        );
                        if let Some(ref e) = error {
                            ui.colored_label(ui.visuals().error_fg_color, e);
                        }
                        dialog_buttons(ui, |ui| {
                            if confirm_button(ui, true, if *decoding { t("Decode") } else { t("Encode") }) {
                                let source = source.clone();
                                let destination = PathBuf::from(dest.trim());
                                let (decoding, format) = (*decoding, *format);
                                let label = if decoding { "Decoding file…" } else { "Encoding file…" };
                                self.run_work(ctx, label, move |_| {
                                    let result = if decoding {
                                        encode::decode_file(&source, &destination, format)
                                    } else {
                                        encode::encode_file(&source, &destination, format)
                                    };
                                    result.map(|bytes| format!("Wrote {} ({})", destination.display(), format_size(bytes)))
                                }, |app, result| {
                                    match result {
                                        Ok(message) => {
                                            app.dialog = None;
                                            app.status_message = message;
                                            app.log_op(app.status_message.clone());
                                            app.refresh_both();
                                        }
                                        Err(reason) => {
                                            if let Some(ActiveDialog::EncodeDecode { error, .. }) = &mut app.dialog {
                                                *error = Some(reason);
                                            }
                                        }
                                    }
                                });
                            }
                            if ui.button(t("Cancel")).clicked() {
                                keep_open = false;
                            }
                        });
                    });
                if !open {
                    keep_open = false;
                }
            }

            ActiveDialog::UserCommands {
                new_title,
                new_command,
            } => {
                let mut open = true;
                let mut run_cmd: Option<String> = None;
                let mut remove_idx: Option<usize> = None;
                dialog_window(ctx, t("User Commands"))
                    .open(&mut open)
                    .default_size([600.0, 420.0])
                    .resizable(true)
                    .show(ctx, |ui| {
                        ui.label(
                            RichText::new(
                                t("Commands run in the active directory. Use $PWD or relative paths."),
                            )
                            .small()
                            .color(self.palette.muted_fg),
                        );
                        egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                            for (idx, cmd) in self.config.user_commands.iter().enumerate() {
                                ui.horizontal(|ui| {
                                    if ui.button("▶").on_hover_text(t("Run")).clicked() {
                                        run_cmd = Some(cmd.command.clone());
                                    }
                                    ui.strong(&cmd.title);
                                    ui.label(
                                        RichText::new(&cmd.command)
                                            .small()
                                            .monospace()
                                            .color(self.palette.muted_fg),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if ui.small_button("×").clicked() {
                                                remove_idx = Some(idx);
                                            }
                                        },
                                    );
                                });
                            }
                        });
                        ui.label(t("Add user command:"));
                        ui.horizontal(|ui| {
                            focused_text_edit(
                                ui,
                                egui::TextEdit::singleline(new_title)
                                    .desired_width(150.0)
                                    .hint_text(t("Title")),
                            );
                            ui.add(
                                egui::TextEdit::singleline(new_command)
                                    .desired_width(360.0)
                                    .hint_text(t("Command")),
                            );
                        });
                        dialog_buttons(ui, |ui| {
                            if ui.button(t("Add")).clicked() && !new_command.trim().is_empty() {
                                self.config.user_commands.push(UserCommand {
                                    title: if new_title.trim().is_empty() {
                                        new_command.trim().to_string()
                                    } else {
                                        new_title.trim().to_string()
                                    },
                                    command: new_command.trim().to_string(),
                                });
                                new_title.clear();
                                new_command.clear();
                                self.config_dirty = true;
                            }
                        });
                    });
                if let Some(i) = remove_idx {
                    self.config.user_commands.remove(i);
                    self.config_dirty = true;
                }
                if let Some(cmd) = run_cmd {
                    self.run_user_command(ctx, &cmd);
                }
                if !open {
                    keep_open = false;
                }
            }

            ActiveDialog::FileList {
                dir,
                entries,
                text,
                dest,
                csv,
                detail,
                full_paths,
                include_files,
                include_dirs,
                copied,
            } => {
                let mut open = true;
                let mut refresh_preview = false;
                dialog_window(ctx, t("Print / Export File List"))
                    .open(&mut open)
                    .collapsible(false)
                    .default_size([760.0, 560.0])
                    .resizable(true)
                    .show(ctx, |ui| {
                        ui.label(RichText::new(display_path(dir)).small().color(self.palette.muted_fg));
                        ui.horizontal_wrapped(|ui| {
                            refresh_preview |= ui.checkbox(csv, t("Tab separated")).changed();
                            refresh_preview |= ui.checkbox(detail, t("Include details")).changed();
                            refresh_preview |= ui.checkbox(full_paths, t("Full paths")).changed();
                            refresh_preview |= ui.checkbox(include_files, t("Files")).changed();
                            refresh_preview |= ui.checkbox(include_dirs, t("Folders")).changed();
                        });
                        ui.separator();
                        ui.add(egui::TextEdit::multiline(text)
                            .font(egui::TextStyle::Monospace)
                            .desired_width(f32::INFINITY)
                            .desired_rows(18)
                            .interactive(false));
                        ui.horizontal(|ui| {
                            ui.label(t("Save to:"));
                            ui.add(egui::TextEdit::singleline(dest).desired_width(360.0));
                        });
                        dialog_buttons(ui, |ui| {
                            if ui.button(t("Copy to Clipboard")).clicked() {
                                macos_bridge::copy_text(text);
                                *copied = true;
                                self.status_message = self.t("File list copied to clipboard.").to_string();
                            }
                            if confirm_button(ui, true, t("Save File")) {
                                let destination = dest.trim().to_string();
                                let contents = text.clone();
                                self.run_work(ctx, "Saving file list…", move |_| {
                                    let result = fs::write(&destination, contents);
                                    (result, destination)
                                }, |app, (result, destination)| match result {
                                    Ok(()) => {
                                        app.status_message = crate::i18n::message(app.lang, "File list saved to {0}", &[&destination]);
                                        app.log_op(app.status_message.clone());
                                        app.dialog = None;
                                    }
                                    Err(error) => app.status_message = crate::i18n::message(app.lang, "Could not save file list: {0}", &[&error.to_string()]),
                                });
                            }
                            if *copied {
                                ui.label(RichText::new(t("Copied")).small().color(self.palette.accent));
                            }
                            if ui.button(t("Close")).clicked() { keep_open = false; }
                        });
                    });
                if refresh_preview {
                    *text = file_list::build_file_list(dir, entries, FileListOptions {
                        csv: *csv,
                        detail: *detail,
                        full_paths: *full_paths,
                        include_files: *include_files,
                        include_dirs: *include_dirs,
                    });
                    *copied = false;
                }
                if !open { keep_open = false; }
            }

            ActiveDialog::Comment { dir, name, text, error } => {
                let mut open = true;
                dialog_window(ctx, format!("{} — {}", t("File Comment"), display_filename(name)))
                    .id(egui::Id::new("file_comment"))
                    .open(&mut open)
                    .collapsible(false)
                    .resizable(false)
                    .show(ctx, |ui| {
                        ui.label(t("Description (stored in descript.ion):"));
                        focused_text_edit(
                            ui,
                            egui::TextEdit::multiline(text)
                                .desired_width(420.0)
                                .desired_rows(4),
                        );
                        if let Some(message) = error {
                            ui.label(RichText::new(message.as_str()).color(ui.visuals().error_fg_color));
                        }
                        dialog_buttons(ui, |ui| {
                            if ui.button(t("Save")).clicked() {
                                match comments::set_comment(dir, name, text) {
                                    Ok(()) => {
                                        self.status_message = crate::i18n::message(self.lang, "Comment saved for {0}", &[&(name).to_string()]);
                                        self.log_op(self.status_message.clone());
                                        keep_open = false;
                                    }
                                    Err(e) => *error = Some(e),
                                }
                            }
                            if ui.button(t("Remove")).clicked() {
                                match comments::set_comment(dir, name, "") {
                                    Ok(()) => {
                                        self.status_message = crate::i18n::message(self.lang, "Comment removed for {0}", &[&(name).to_string()]);
                                        self.log_op(self.status_message.clone());
                                        keep_open = false;
                                    }
                                    Err(e) => *error = Some(e),
                                }
                            }
                            if ui.button(t("Cancel")).clicked() { keep_open = false; }
                        });
                    });
                if !open { keep_open = false; }
            }

            ActiveDialog::SelectionFile { save, path } => {
                let mut open = true;
                dialog_window(ctx, if *save {
                    t("Save Selection to File")
                } else {
                    t("Load Selection from File")
                })
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.label(t("Selection file (one file name per line):"));
                    focused_text_edit(
                        ui,
                        egui::TextEdit::singleline(path).desired_width(460.0),
                    );
                    dialog_buttons(ui, |ui| {
                        if confirm_button(ui, true, if *save { t("Save") } else { t("Load") }) {
                            let p = PathBuf::from(path.trim());
                            let result = if *save {
                                self.active_pane()
                                    .tab()
                                    .save_selection_to(&p)
                                    .map(|n| format!("Saved {} name(s) to {}", n, p.display()))
                            } else {
                                self.active_pane_mut()
                                    .tab_mut()
                                    .load_selection_from(&p)
                                    .map(|n| format!("Loaded {} selected item(s)", n))
                            };
                            match result {
                                Ok(msg) => {
                                    self.status_message = msg.clone();
                                    self.log_op(msg);
                                    keep_open = false;
                                }
                                Err(e) => self.status_message = e,
                            }
                        }
                        if ui.button(t("Cancel")).clicked() {
                            keep_open = false;
                        }
                    });
                });
                if !open {
                    keep_open = false;
                }
            }

            ActiveDialog::RemoteBrowser(browser) => {
                let title = t("FTP / FTPS / SFTP Connection...");
                let (open, connected) = browser.show(
                    ctx,
                    &title,
                    crate::ui::remote::RemoteView {
                        profiles: &mut self.config.remote_profiles,
                        config_dirty: &mut self.config_dirty,
                        lang: self.lang,
                    },
                );
                keep_open = open;
                if let Some(conn) = connected {
                    self.mount_connected_remote(conn);
                    keep_open = false;
                }
            }

            ActiveDialog::VeloDrop(dlg) => {
                keep_open = dlg.show(ctx, lang);
                let target = dlg.effective_target();
                if !target.is_empty() && target != self.config.velodrop_last_target {
                    self.config.velodrop_last_target = target;
                    self.config_dirty = true;
                }
            }

            ActiveDialog::WebDev(dlg) => {
                let result = dlg.show(
                    ctx,
                    lang,
                    crate::ui::webdev::WebDevView {
                        static_server: &mut self.webdev_static,
                        command: &mut self.webdev_command,
                        log: &mut self.webdev_log,
                        detected_url: &mut self.webdev_detected_url,
                    },
                );
                keep_open = result.open;
                if let Some(status) = result.status {
                    self.status_message = status.clone();
                    self.log_op(status);
                }
                let port = dlg.port_text.trim().parse::<u16>().unwrap_or(0);
                if port != self.config.webdev_port {
                    self.config.webdev_port = port;
                    self.config_dirty = true;
                }
                if dlg.auto_open_browser != self.config.webdev_open_browser {
                    self.config.webdev_open_browser = dlg.auto_open_browser;
                    self.config_dirty = true;
                }
            }

            ActiveDialog::Hotlist {
                new_title,
                new_path,
            } => {
                let mut open = true;
                let mut navigate_target: Option<PathBuf> = None;
                let mut remove_idx: Option<usize> = None;

                dialog_window(ctx, t("Directory Hotlist (Bookmarks)..."))
                    .open(&mut open)
                    .default_size([520.0, 380.0])
                    .resizable(true)
                    .show(ctx, |ui| {
                        egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                            for (idx, bm) in self.config.hotlist.iter().enumerate() {
                                ui.horizontal(|ui| {
                                    if ui.button(display_filename(&bm.title).as_ref()).clicked() {
                                        navigate_target = Some(bm.path.clone());
                                    }
                                    ui.label(RichText::new(display_path(&bm.path)).small().color(self.palette.muted_fg));
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if ui.small_button("×").clicked() {
                                            remove_idx = Some(idx);
                                        }
                                    });
                                });
                            }
                        });
                        ui.label(t("Add bookmark:"));
                        ui.horizontal(|ui| {
                            focused_text_edit(
                                ui,
                                egui::TextEdit::singleline(new_title)
                                    .desired_width(120.0)
                                    .hint_text(t("Title")),
                            );
                            ui.add(egui::TextEdit::singleline(new_path).desired_width(280.0).hint_text(t("Path")));
                        });
                        dialog_buttons(ui, |ui| {
                            if ui.button(t("Add")).clicked() && !new_path.trim().is_empty() {
                                self.config.hotlist.push(BookmarkEntry {
                                    title: if new_title.trim().is_empty() {
                                        new_path.clone()
                                    } else {
                                        new_title.trim().to_string()
                                    },
                                    path: PathBuf::from(new_path.trim()),
                                });
                                self.config_dirty = true;
                            }
                        });
                    });

                if let Some(i) = remove_idx {
                    self.config.hotlist.remove(i);
                    self.config_dirty = true;
                }
                if let Some(p) = navigate_target {
                    self.active_pane_mut().tab_mut().navigate_to(p, sh, df);
                    self.config_dirty = true;
                    keep_open = false;
                }
                if !open {
                    keep_open = false;
                }
            }

            ActiveDialog::Preferences(window) => {
                let font = self.config.font_family.clone();
                let language = self.config.language.clone();
                let result = window.show(ctx, &mut self.config, self.lang, &self.palette);
                keep_open = !result.close;
                need_refresh = result.refresh_listing;
                if result.changed {
                    self.config_dirty = true;
                    ctx.request_repaint();
                    let palette = interface_palette(&self.config, &self.config.theme);
                    if palette != self.palette {
                        self.palette = palette;
                        apply_theme(ctx, &self.palette);
                    }
                    if self.config.language != language {
                        self.lang = Lang::resolve(&self.config.language);
                    }
                    if self.config.font_family != font || self.config.language != language {
                        self.reload_fonts(ctx);
                    }
                }
            }

            ActiveDialog::About => {
                match super::about::show(ctx, lang, &self.palette, &self.config.shortcuts) {
                    super::about::Action::KeepOpen => {}
                    super::about::Action::Close => keep_open = false,
                    super::about::Action::CheckForUpdates => {
                        self.updates.start(ctx, &self.config.update_proxy, false);
                        dlg = ActiveDialog::Updates;
                    }
                }
            }

            ActiveDialog::Updates => {
                match self.updates.show(
                    ctx,
                    lang,
                    &self.config.update_proxy,
                    self.transfers.is_busy(),
                ) {
                    super::updates::DialogAction::KeepOpen => {}
                    super::updates::DialogAction::Close => keep_open = false,
                    super::updates::DialogAction::Skip(version) => {
                        self.config.skipped_update_version = Some(version.to_string());
                        self.config_dirty = true;
                        keep_open = false;
                    }
                }
            }
        }

        if keep_open {
            self.dialog = Some(dlg);
        }
        if need_refresh {
            self.refresh_both();
        }
    }
}

fn locked_tab_accent(palette: &ThemePalette) -> Color32 {
    if palette.dark {
        Color32::from_rgb(245, 180, 56)
    } else {
        Color32::from_rgb(217, 119, 6)
    }
}

fn locked_tab_fill(palette: &ThemePalette, selected: bool) -> Color32 {
    let tint = locked_tab_accent(palette);
    if selected {
        palette
            .inactive_header_bg
            .lerp_to_gamma(tint, if palette.dark { 0.22 } else { 0.18 })
    } else {
        palette
            .panel_bg
            .lerp_to_gamma(tint, if palette.dark { 0.14 } else { 0.12 })
    }
}

fn directory_tab_button(
    ui: &mut egui::Ui,
    title: &str,
    selected: bool,
    pane_active: bool,
    locked: bool,
    show_divider: bool,
    close_tip: Option<&str>,
    max_width: f32,
    height: f32,
    palette: &ThemePalette,
) -> (egui::Rect, bool, bool) {
    let font_id = egui::FontId::proportional(12.0);
    let left_pad = 10.0;
    let right_pad = if close_tip.is_some() { 6.0 } else { 10.0 };
    let close_size = 16.0;
    let close_gap = if close_tip.is_some() { 6.0 } else { 0.0 };
    let close_reserve = if close_tip.is_some() {
        close_size + close_gap
    } else {
        0.0
    };

    let text_max_w = (max_width - left_pad - right_pad - close_reserve).max(24.0);

    let measured = ui.fonts(|f| {
        f.layout_no_wrap(title.to_owned(), font_id.clone(), Color32::WHITE)
            .size()
            .x
    });
    let tab_w = (left_pad + measured.min(text_max_w) + close_reserve + right_pad)
        .clamp(60.0, max_width);
    let avail_text_w = (tab_w - left_pad - right_pad - close_reserve).max(16.0);

    let (rect, response) = ui.allocate_exact_size(egui::vec2(tab_w, height), Sense::click());

    let close_rect = close_tip.map(|_| {
        egui::Rect::from_center_size(
            egui::pos2(rect.right() - right_pad - close_size * 0.5, rect.center().y),
            egui::vec2(close_size, close_size),
        )
    });

    let pointer_pos = ui.input(|i| i.pointer.hover_pos());
    let close_hovered = close_rect.is_some_and(|cr| pointer_pos.is_some_and(|p| cr.contains(p)));
    let tab_hovered = response.hovered();

    let close_clicked = if let Some(cr) = close_rect {
        let clicked_inside = response.clicked()
            && ui.input(|i| {
                i.pointer
                    .interact_pos()
                    .is_some_and(|p| cr.contains(p))
            });
        clicked_inside || response.middle_clicked()
    } else {
        false
    };
    let select_clicked = response.clicked() && !close_clicked;

    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let rounding = egui::Rounding {
            nw: 5.0,
            ne: 5.0,
            sw: 0.0,
            se: 0.0,
        };

        let fill = if locked {
            let base = locked_tab_fill(palette, selected);
            if !selected && tab_hovered {
                base.lerp_to_gamma(locked_tab_accent(palette), 0.12)
            } else {
                base
            }
        } else if selected {
            palette.inactive_header_bg
        } else if tab_hovered {
            palette.panel_bg.lerp_to_gamma(palette.inactive_header_bg, 0.55)
        } else {
            palette.panel_bg
        };

        let fg = if locked {
            let tint = locked_tab_accent(palette);
            if selected {
                palette.file_fg.lerp_to_gamma(tint, if palette.dark { 0.30 } else { 0.45 })
            } else {
                palette.inactive_header_fg.lerp_to_gamma(tint, if palette.dark { 0.42 } else { 0.55 })
            }
        } else if selected {
            if pane_active {
                palette.file_fg
            } else {
                palette.inactive_header_fg.lerp_to_gamma(palette.file_fg, 0.65)
            }
        } else if tab_hovered {
            palette.inactive_header_fg.lerp_to_gamma(palette.file_fg, 0.45)
        } else {
            palette.muted_fg
        };

        let draw_rect = egui::Rect::from_min_max(
            egui::pos2(rect.left() + 0.5, rect.top() + 0.5),
            egui::pos2(rect.right() - 0.5, rect.bottom()),
        );

        // Background fill
        p.rect_filled(draw_rect, rounding, fill);

        if selected {
            // Crisp raised classic tab border (left, top, right)
            p.rect_stroke(draw_rect, rounding, Stroke::new(1.0_f32, palette.border));
            // Open bottom edge so active tab merges into the full-width path bar below
            p.line_segment(
                [
                    egui::pos2(draw_rect.left() + 1.0, draw_rect.bottom()),
                    egui::pos2(draw_rect.right() - 1.0, draw_rect.bottom()),
                ],
                Stroke::new(2.0_f32, fill),
            );
            // Clean 2px top accent indicator (amber-gold for locked tabs, theme accent otherwise)
            let accent_col = if locked {
                locked_tab_accent(palette)
            } else if pane_active {
                palette.accent
            } else {
                palette.accent.lerp_to_gamma(palette.border, 0.55)
            };
            p.line_segment(
                [
                    egui::pos2(draw_rect.left() + 3.0, draw_rect.top() + 1.0),
                    egui::pos2(draw_rect.right() - 3.0, draw_rect.top() + 1.0),
                ],
                Stroke::new(2.0_f32, accent_col),
            );
        } else {
            if locked {
                // Subtle amber-gold top indicator so locked tabs stand out even when inactive
                let tint = locked_tab_accent(palette);
                p.line_segment(
                    [
                        egui::pos2(draw_rect.left() + 4.0, draw_rect.top() + 1.0),
                        egui::pos2(draw_rect.right() - 4.0, draw_rect.top() + 1.0),
                    ],
                    Stroke::new(
                        1.5_f32,
                        Color32::from_rgba_unmultiplied(tint.r(), tint.g(), tint.b(), 175),
                    ),
                );
            }
            if show_divider {
                // Subtle vertical divider between inactive tabs (Chrome/Safari/VS Code style)
                let div_col = Color32::from_rgba_unmultiplied(
                    palette.border.r(),
                    palette.border.g(),
                    palette.border.b(),
                    120,
                );
                p.line_segment(
                    [
                        egui::pos2(rect.right() - 0.5, rect.top() + 6.0),
                        egui::pos2(rect.right() - 0.5, rect.bottom() - 6.0),
                    ],
                    Stroke::new(1.0_f32, div_col),
                );
            }
        }

        // Vertically centered truncated title
        let mut job = egui::text::LayoutJob::single_section(
            title.to_owned(),
            egui::TextFormat {
                font_id,
                color: fg,
                ..Default::default()
            },
        );
        job.wrap = egui::text::TextWrapping {
            max_width: avail_text_w,
            max_rows: 1,
            break_anywhere: true,
            overflow_character: Some('…'),
        };
        let galley = ui.fonts(|f| f.layout_job(job));
        let text_pos = egui::pos2(
            rect.left() + left_pad,
            rect.center().y - galley.size().y * 0.5,
        );
        p.galley(text_pos, galley, fg);

        // Vertically centered crisp vector '×' close button
        if let Some(cr) = close_rect {
            if close_hovered {
                p.circle_filled(
                    cr.center(),
                    7.5,
                    fill.lerp_to_gamma(palette.file_fg, 0.16),
                );
            }
            let x_col = if close_hovered {
                palette.file_fg
            } else {
                fg.lerp_to_gamma(fill, 0.25)
            };
            p.text(
                cr.center(),
                egui::Align2::CENTER_CENTER,
                "×",
                egui::FontId::proportional(13.0),
                x_col,
            );
        }
    }

    if let Some(tip) = close_tip.filter(|_| close_hovered) {
        response.on_hover_text(tip);
    } else {
        response.on_hover_text(title);
    }

    (rect, select_clicked, close_clicked)
}

fn menu_bar_button(
    ui: &mut egui::Ui,
    title: &str,
    (keyboard_target, menu_key, shortcut): (Option<bool>, Option<&str>, String),
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    use egui::menu::{BarState, MenuResponse, MenuRoot};

    let bar_id = ui.id();
    let mut state = BarState::load(ui.ctx(), bar_id);
    let was_open = state.as_ref().is_some_and(|root| root.id == ui.next_auto_id());
    let display_title = match menu_key {
        Some(key) if !key.is_empty() => format!("{title}({key})"),
        _ => title.to_owned(),
    };
    let mut button = egui::Button::new(display_title).wrap_mode(egui::TextWrapMode::Extend);
    if keyboard_target.map_or(was_open, |target| target && !was_open) {
        let visuals = &ui.visuals().widgets.open;
        button = button.fill(visuals.weak_bg_fill).stroke(visuals.bg_stroke);
    }
    let response = ui.add(button);
    let response = if shortcut.is_empty() {
        response
    } else {
        response.on_hover_text(shortcut)
    };

    match keyboard_target {
        Some(true) => {
            let change = if was_open {
                MenuResponse::Close
            } else {
                let style = ui.ctx().style();
                let mut position = response.rect.left_bottom();
                position.x -= egui::Frame::menu(&style).total_margin().left;
                position.y += style.spacing.menu_spacing;
                MenuResponse::Create(position, response.id)
            };
            MenuRoot::handle_menu_response(&mut state, change);
            state.show(&response, add_contents);
        }
        Some(false) => {}
        // A resting pointer should not switch away from a menu opened by the keyboard.
        None if was_open
            || state.is_none()
            || response.clicked()
            || ui.input(|input| input.pointer.delta() != egui::Vec2::ZERO) =>
        {
            state.bar_menu(&response, add_contents);
        }
        None => {}
    }
    state.store(ui.ctx(), bar_id);
}

fn drive_chip_button(
    ui: &mut egui::Ui,
    label: &str,
    selected: bool,
    is_remote: bool,
    close_tip: Option<&str>,
    tooltip: &str,
    palette: &ThemePalette,
) -> (bool, bool) {
    let font_id = egui::FontId::proportional(11.5);
    let height = 22.0;
    let pad_l = if is_remote { 8.0 } else { 8.0 };
    let dot_space = if is_remote { 11.0 } else { 0.0 };
    let close_size = 15.0;
    let close_space = if close_tip.is_some() {
        close_size + 5.0
    } else {
        0.0
    };
    let pad_r = if close_tip.is_some() { 5.0 } else { 8.0 };

    let galley = ui.fonts(|f| f.layout_no_wrap(label.to_owned(), font_id, Color32::PLACEHOLDER));
    let width = pad_l + dot_space + galley.size().x + close_space + pad_r;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), Sense::click());

    let close_rect = close_tip.map(|_| {
        egui::Rect::from_center_size(
            egui::pos2(rect.right() - pad_r - close_size * 0.5, rect.center().y),
            egui::vec2(close_size, close_size),
        )
    });

    let hover_pos = ui.input(|i| i.pointer.hover_pos());
    let close_hovered = close_rect.is_some_and(|cr| hover_pos.is_some_and(|p| cr.contains(p)));
    let close_clicked = close_rect.is_some_and(|cr| {
        response.clicked()
            && ui.input(|i| i.pointer.interact_pos().is_some_and(|p| cr.contains(p)))
    });
    let main_clicked = response.clicked() && !close_clicked;

    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let rounding = 4.0;
        let hovered = response.hovered();

        let (bg, border) = if selected {
            let bg = Color32::from_rgba_unmultiplied(
                palette.accent.r(),
                palette.accent.g(),
                palette.accent.b(),
                if palette.dark { 42 } else { 30 },
            );
            let bd = Color32::from_rgba_unmultiplied(
                palette.accent.r(),
                palette.accent.g(),
                palette.accent.b(),
                if palette.dark { 150 } else { 130 },
            );
            (bg, Some(Stroke::new(1.0_f32, bd)))
        } else if hovered {
            let bg = palette
                .panel_bg
                .lerp_to_gamma(palette.inactive_header_bg, 0.8);
            (bg, Some(Stroke::new(1.0_f32, palette.border)))
        } else if is_remote {
            let bg = palette
                .panel_bg
                .lerp_to_gamma(palette.inactive_header_bg, 0.45);
            (
                bg,
                Some(Stroke::new(
                    1.0_f32,
                    Color32::from_rgba_unmultiplied(
                        palette.border.r(),
                        palette.border.g(),
                        palette.border.b(),
                        150,
                    ),
                )),
            )
        } else {
            (Color32::TRANSPARENT, None)
        };

        if bg != Color32::TRANSPARENT {
            p.rect_filled(rect, rounding, bg);
        }
        if let Some(stroke) = border {
            p.rect_stroke(rect.shrink(0.5), rounding, stroke);
        }
        if selected {
            // Subtle crisp 2px bottom indicator
            p.line_segment(
                [
                    egui::pos2(rect.left() + 4.0, rect.bottom() - 1.5),
                    egui::pos2(rect.right() - 4.0, rect.bottom() - 1.5),
                ],
                Stroke::new(1.8_f32, palette.accent),
            );
        }

        if is_remote {
            let dot_col = if palette.dark {
                Color32::from_rgb(52, 211, 153)
            } else {
                Color32::from_rgb(16, 155, 108)
            };
            p.circle_filled(egui::pos2(rect.left() + pad_l + 3.0, rect.center().y), 3.0, dot_col);
        }

        let fg = if !palette.dark {
            palette.file_fg
        } else if selected || hovered || is_remote {
            palette.file_fg
        } else {
            palette.file_fg.lerp_to_gamma(palette.muted_fg, 0.25)
        };

        let text_pos = egui::pos2(
            rect.left() + pad_l + dot_space,
            rect.center().y - galley.size().y * 0.5,
        );
        p.galley(text_pos, galley, fg);

        if let Some(cr) = close_rect {
            if close_hovered {
                p.circle_filled(
                    cr.center(),
                    7.0,
                    palette.inactive_header_bg.lerp_to_gamma(palette.file_fg, 0.18),
                );
            }
            let x_col = if close_hovered {
                palette.file_fg
            } else {
                palette.muted_fg
            };
            let c = cr.center();
            let r = 3.0;
            let xs = Stroke::new(1.3_f32, x_col);
            p.line_segment([egui::pos2(c.x - r, c.y - r), egui::pos2(c.x + r, c.y + r)], xs);
            p.line_segment([egui::pos2(c.x + r, c.y - r), egui::pos2(c.x - r, c.y + r)], xs);
        }
    }

    if let Some(tip) = close_tip.filter(|_| close_hovered) {
        response.on_hover_text(tip);
    } else {
        response.on_hover_text(tooltip);
    }

    (main_clicked, close_clicked)
}

fn drawer_close_button(
    ui: &mut egui::Ui,
    palette: &ThemePalette,
    tooltip: &str,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        if response.is_pointer_button_down_on() {
            p.rect_filled(
                rect,
                4.0,
                palette.inactive_header_bg.lerp_to_gamma(palette.file_fg, 0.24),
            );
        } else if response.hovered() {
            p.rect_filled(
                rect,
                4.0,
                palette.inactive_header_bg.lerp_to_gamma(palette.file_fg, 0.14),
            );
        }
        let fg = if response.hovered() || response.is_pointer_button_down_on() {
            palette.file_fg
        } else {
            palette.muted_fg
        };
        let c = rect.center();
        let r = 4.2;
        let stroke = Stroke::new(1.5_f32, fg);
        p.line_segment([egui::pos2(c.x - r, c.y - r), egui::pos2(c.x + r, c.y + r)], stroke);
        p.line_segment([egui::pos2(c.x + r, c.y - r), egui::pos2(c.x - r, c.y + r)], stroke);
    }
    response.on_hover_text(tooltip)
}

fn pane_focus_id(side: PaneSide) -> egui::Id {
    egui::Id::new(("file_pane_focus", side))
}

fn pane_filter_id(side: PaneSide) -> egui::Id {
    egui::Id::new(("file_pane_filter", side))
}

fn file_row_sense(local_item: bool) -> Sense {
    if cfg!(target_os = "macos") && local_item {
        Sense::click_and_drag()
    } else {
        Sense::click()
    }
}

fn file_column_widths(width: f32, requested_name: f32, details: [Option<f32>; 4]) -> [f32; 5] {
    let inner_width = (width - 16.0).max(0.0);
    let min_name = inner_width.min(110.0);
    let details = details.map(|width| width.unwrap_or_default().max(0.0));
    let detail_width = details.iter().sum::<f32>();
    let scale = ((inner_width - min_name) / detail_width.max(1.0)).min(1.0);
    let [ext, size, date, attr] = details.map(|width| width * scale);
    let remaining = (inner_width - (ext + size + date + attr)).max(min_name);
    let name = if requested_name > 0.0 {
        requested_name.clamp(min_name, remaining)
    } else {
        remaining
    };
    [name, ext, size, date, attr]
}

fn file_column_rects(row: egui::Rect, widths: [f32; 5]) -> [egui::Rect; 5] {
    let mut x = row.left() + 8.0;
    widths.map(|width| {
        let rect =
            egui::Rect::from_min_size(egui::pos2(x, row.top()), egui::vec2(width, row.height()));
        x += width;
        rect
    })
}

fn paint_file_cell(
    ui: &egui::Ui,
    rect: egui::Rect,
    text: String,
    font: egui::FontId,
    color: Color32,
    align: egui::Align,
) {
    if text.is_empty() || rect.width() <= 0.0 {
        return;
    }
    let mut job = egui::text::LayoutJob::simple_singleline(text, font, color);
    job.wrap.max_width = rect.width();
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = ui.fonts(|fonts| fonts.layout_job(job));
    let x = align
        .align_size_within_range(galley.size().x, rect.x_range())
        .min;
    let pos = egui::pos2(x, rect.center().y - galley.size().y / 2.0);
    if galley.elided {
        ui.interact(
            rect,
            ui.next_auto_id()
                .with(rect.min.x.to_bits())
                .with(rect.min.y.to_bits()),
            Sense::hover(),
        )
        .on_hover_text(&galley.job.text);
    }
    ui.painter().with_clip_rect(rect).galley(pos, galley, color);
}

fn render_pane_footer(
    ui: &mut egui::Ui,
    filter_id: egui::Id,
    tab: &mut TabState,
    lang: Lang,
    color: Color32,
    content_width: f32,
    focus_filter: bool,
) {
    let (dirs, files, total_bytes, selected, selected_bytes) = tab.stats();
    let dirs = dirs.to_string();
    let files = files.to_string();
    let total_size = format_size(total_bytes);
    let summary = if selected > 0 {
        crate::i18n::message(
            lang,
            "Selected: {0} ({1}) · {2} folders, {3} files ({4})",
            &[
                &selected.to_string(),
                &format_size(selected_bytes),
                &dirs,
                &files,
                &total_size,
            ],
        )
    } else {
        crate::i18n::message(
            lang,
            "{0} folders, {1} files ({2})",
            &[&dirs, &files, &total_size],
        )
    };
    let side_margin = 4.0;
    let inner_width = (content_width - side_margin * 2.0).max(0.0);
    let summary = egui::WidgetText::from(RichText::new(summary).small().color(color)).into_galley(
        ui,
        Some(egui::TextWrapMode::Wrap),
        inner_width,
        egui::TextStyle::Small,
    );
    let top_padding = 4.0;
    let bottom_padding = 2.0;
    let filter_height = ui
        .spacing()
        .interact_size
        .y
        .max(ui.text_style_height(&egui::TextStyle::Body) + 4.0);
    let height = top_padding
        + filter_height
        + ui.spacing().item_spacing.y
        + summary.size().y
        + bottom_padding
        + 2.0;

    egui::TopBottomPanel::bottom(ui.id().with("pane_footer"))
        .frame(egui::Frame::none().inner_margin(egui::Margin {
            left: side_margin,
            right: side_margin,
            top: 0.0,
            bottom: bottom_padding,
        }))
        .exact_height(height)
        .show_inside(ui, |ui| {
            ui.add_space(top_padding);
            ui.horizontal(|ui| {
                let filter = ui.add(
                    egui::TextEdit::singleline(&mut tab.filter_text)
                        .id(filter_id)
                        .desired_width(110.0)
                        .hint_text(tr(lang, "Filter...")),
                );
                if focus_filter {
                    filter.request_focus();
                }
                let clear = !tab.filter_text.is_empty() && ui.small_button("×").clicked();
                if clear {
                    tab.filter_text.clear();
                }
                if clear || filter.changed() {
                    tab.update_filter_cursor();
                }
            });
            ui.add(egui::Label::new(summary).selectable(false));
        });
}

fn split_panes(
    ui: &mut egui::Ui,
    fraction: &mut f32,
    palette: &ThemePalette,
) -> ([egui::Rect; 2], bool) {
    let (_, bounds) = ui.allocate_space(ui.available_size_before_wrap());
    let divider_width = 8.0_f32.min(bounds.width());
    let pane_width = bounds.width() - divider_width;
    let min_width = 200.0_f32.min(pane_width / 2.0);
    let clamp_left = |width: f32| width.clamp(min_width, pane_width - min_width);
    let mut left_width = clamp_left(pane_width * *fraction);
    let divider_rect = |left_width| {
        egui::Rect::from_min_size(
            egui::pos2(bounds.left() + left_width, bounds.top()),
            egui::vec2(divider_width, bounds.height()),
        )
    };
    let divider = ui
        .interact(
            divider_rect(left_width),
            ui.id().with("pane_divider"),
            Sense::drag(),
        )
        .on_hover_and_drag_cursor(egui::CursorIcon::ResizeHorizontal);
    let released = divider.drag_stopped_by(egui::PointerButton::Primary);
    if pane_width > 0.0 && (divider.dragged_by(egui::PointerButton::Primary) || released) {
        if let Some(pointer) = divider.interact_pointer_pos() {
            left_width = clamp_left(pointer.x - bounds.left() - divider_width / 2.0);
            *fraction = left_width / pane_width;
        }
    }

    let handle = divider_rect(left_width);
    let color = if divider.hovered() || divider.dragged() {
        palette.accent
    } else {
        palette.border
    };
    ui.painter().vline(
        handle.center().x,
        handle.y_range(),
        Stroke::new(2.0_f32, color),
    );
    let left = egui::Rect::from_min_max(bounds.min, egui::pos2(handle.left(), bounds.bottom()));
    let right = egui::Rect::from_min_max(egui::pos2(handle.right(), bounds.top()), bounds.max);
    ([left, right], released)
}

fn scroll_to_visible_row(
    ui: &egui::Ui,
    scroll: egui::ScrollArea,
    salt: impl std::hash::Hash,
    row: Option<usize>,
    row_height: f32,
    height: f32,
) -> egui::ScrollArea {
    let Some(row) = row else { return scroll };
    let offset = egui::scroll_area::State::load(ui.ctx(), ui.make_persistent_id(egui::Id::new(salt)))
        .map_or(0.0, |state| state.offset.y);
    let top = row as f32 * (row_height + ui.spacing().item_spacing.y);
    if top < offset || top + row_height > offset + height {
        scroll.vertical_scroll_offset((top - (height - row_height) / 2.0).max(0.0))
    } else {
        scroll
    }
}

impl eframe::App for VeloCommandApp {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.poll_work();
        if macos_bridge::take_external_drag_start() {
            self.cancel_file_drag();
        }
        self.poll_archive_edits(ctx);
        if !self.delegate_attached {
            macos_bridge::attach_delegate_open_methods();
            self.delegate_attached = true;
        }

        if self.first_frame_started.is_none() {
            if let Some(worker) = &self.font_load {
                if let Ok(fonts) = worker.try_recv() {
                    self.font_load = None;
                    ctx.set_fonts(fonts);
                }
            }
        }
        if let Some(worker) = &self.volume_load {
            if let Ok(volumes) = worker.try_recv() {
                self.volumes = volumes;
                self.volume_load = None;
            }
        }
        self.left.poll_active(ctx, self.config.show_hidden, self.config.dirs_first);
        self.right.poll_active(ctx, self.config.show_hidden, self.config.dirs_first);
        self.thumbnails.pump(ctx, 3);

        // Finder paths can live on a slow or sleeping volume.
        for path in macos_bridge::drain_pending_open_paths() {
            self.active_pane_mut().tab_mut().defer_open_path(path);
            ctx.request_repaint();
        }

        // Handle drag-and-drop folders onto the window
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if let Some(first) = dropped.first() {
            let target = if first.is_dir() {
                first.clone()
            } else {
                first.parent().map(|x| x.to_path_buf()).unwrap_or_else(|| first.clone())
            };
            if target.is_dir() {
                let sh = self.config.show_hidden;
                let df = self.config.dirs_first;
                self.active_pane_mut().tab_mut().navigate_to(target, sh, df);
                self.config_dirty = true;
            }
        }

        let was_transferring = self.transfers.is_busy();
        if self.transfers.poll() {
            ctx.request_repaint();
        } else if was_transferring {
            self.status_message = self.t("Background transfer finished").to_string();
            self.log_op("Background transfer queue finished".to_string());
            self.refresh_both();
        }

        if let Some(version) = self.updates.poll() {
            let version = version.to_string();
            self.update_notice_pending =
                self.config.skipped_update_version.as_deref() != Some(version.as_str());
        }

        self.handle_shortcuts(ctx);

        // Top panel: Menu bar + Toolbar + Drive bar
        egui::TopBottomPanel::top("top_panel")
            .frame(
                egui::Frame::none()
                    .fill(self.palette.inactive_header_bg)
                    .inner_margin(egui::Margin::symmetric(9.0, 4.0)),
            )
            .show(ctx, |ui| {
                self.render_menu_bar(ctx, ui);
                self.render_toolbar(ui);
                ui.add_space(3.0);
                egui::ScrollArea::horizontal()
                    .id_salt("volume_toolbar")
                    .auto_shrink([false, true])
                    .show(ui, |ui| self.render_drive_bar(ui));
            });

        // Bottom panel: Command line + F3..F8 Function Key Bar + Status
        egui::TopBottomPanel::bottom("bottom_panel").show(ctx, |ui| {
            self.render_bottom_bars(ctx, ui);
        });

        if self.config.show_tree {
            if self.config.separate_trees {
                self.render_tree_panel(ctx, PaneSide::Left, false);
                self.render_tree_panel(ctx, PaneSide::Right, true);
            } else {
                self.render_tree_panel(ctx, self.active_side, false);
            }
        }

        let (panes, pane_layer) = self.render_file_panes(ctx);

        self.render_lister_window(ctx);
        self.render_transfer_window(ctx);
        if self.update_notice_pending {
            if !self.config.auto_check_updates || matches!(self.dialog, Some(ActiveDialog::Updates)) {
                self.update_notice_pending = false;
            } else if self.dialog.is_none() {
                self.dialog = Some(ActiveDialog::Updates);
                self.update_notice_pending = false;
            }
        }
        self.render_dialogs(ctx);
        self.render_work(ctx);

        if (self.foreground_work.is_some() || self.updates.is_installing())
            && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        } else if self.updates.restart_pending().is_some()
            && self.foreground_work.is_none()
            && !self.transfers.is_busy()
            && matches!(self.dialog, None | Some(ActiveDialog::Updates))
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        if self.config_dirty {
            self.persist_config();
        }
        if let Some(started) = self.first_frame_started.take() {
            startup::trace("first UI frame prepared", started);
            ctx.request_repaint();
        }
        self.update_file_drag(ctx, panes, pane_layer);
        self.arm_external_file_drag(frame);
        if !ctx.input(|input| input.pointer.primary_down()) {
            self.thumbnail_marquee = None;
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.persist_config();
        if let Some(bundle) = self.updates.restart_pending() {
            if let Err(error) = Command::new("/usr/bin/open")
                .args(["-n", "-a"])
                .arg(bundle)
                .spawn()
            {
                eprintln!("Could not restart VeloCommand: {error}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::palette_by_name;

    #[test]
    fn toolbar_keeps_its_actions_on_one_row() {
        let ctx = egui::Context::default();
        let config = AppConfig {
            auto_check_updates: false,
            ..Default::default()
        };
        let mut app = VeloCommandApp::with_config(&ctx, config, Vec::new());
        for width in [840.0, 480.0] {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 300.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let top = ui.next_widget_position().y;
                        app.render_toolbar(ui);
                        assert!(ui.next_widget_position().y - top < 44.0);
                    });
                },
            );
            if width == 840.0 {
                assert!(output.shapes.iter().any(|clipped| {
                    matches!(&clipped.shape, egui::Shape::Text(text)
                        if text.galley.job.text == "⋯"
                            && clipped.clip_rect.contains_rect(text.galley.rect.translate(text.pos.to_vec2())))
                }));
            }
        }
    }

    #[test]
    fn directory_tabs_contain_their_close_buttons_and_keep_the_selected_tab() {
        let fixture = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut config = AppConfig {
            auto_check_updates: false,
            left_active_tab: 1,
            ..Default::default()
        };
        let saved_tab = config.left_tabs[0].clone();
        config.left_tabs = ["first", "current", "locked"]
            .map(|name| {
                let path = fixture.path().join(name);
                fs::create_dir(&path).unwrap();
                crate::storage::config::SavedTab {
                    path,
                    locked: name == "locked",
                    ..saved_tab.clone()
                }
            })
            .to_vec();
        let mut app = VeloCommandApp::with_config(&ctx, config, Vec::new());
        let inactive_fill = app.palette.panel_bg;
        let active_fill = app.palette.inactive_header_bg;
        let frame = |app: &mut VeloCommandApp, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(520.0, 400.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        app.render_pane(ctx, ui, PaneSide::Left);
                    });
                },
            )
        };
        let output = frame(&mut app, vec![]);
        let centers = |label| {
            output.shapes.iter().filter_map(move |shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text == label => {
                    Some(text.galley.rect.translate(text.pos.to_vec2()).center())
                }
                _ => None,
            })
        };
        let close_buttons: Vec<_> = centers("×").collect();
        assert_eq!(close_buttons.len(), 2);
        for (title, fill, close) in [
            ("first", inactive_fill, close_buttons[0]),
            ("current", active_fill, close_buttons[1]),
        ] {
            let label = centers(title).next().unwrap();
            assert!((label.y - close.y).abs() <= 2.0);
            assert!(output.shapes.iter().any(|shape| matches!(
                &shape.shape, egui::Shape::Rect(rect)
                    if rect.fill == fill && rect.rect.contains(label) && rect.rect.contains(close)
            )));
        }

        let close = close_buttons[0];
        let pointer_button = |pressed| egui::Event::PointerButton {
            pos: close,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = frame(&mut app, vec![egui::Event::PointerMoved(close), pointer_button(true)]);
        let _ = frame(&mut app, vec![pointer_button(false)]);
        assert_eq!(app.left.tabs.len(), 2);
        assert_eq!(app.left.active_tab, 0);
        assert_eq!(app.left.tab().current_dir, fixture.path().join("current"));
        assert!(app.left.tabs[1].locked);
    }

    #[test]
    fn menu_shortcuts_open_switch_and_close_the_top_level_menus() {
        let ctx = egui::Context::default();
        let config = AppConfig {
            auto_check_updates: false,
            language: "en".into(),
            ..Default::default()
        };
        let mut app = VeloCommandApp::with_config(&ctx, config, Vec::new());
        let mut frame = |events| {
            ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                app.handle_shortcuts(ctx);
                egui::TopBottomPanel::top("menu_test").show(ctx, |ui| {
                    app.render_menu_bar(ctx, ui);
                });
            })
        };
        let key_event = |key, pressed, modifiers| egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers,
        };
        let contains = |output: &egui::FullOutput, label: &str| {
            output.shapes.iter().any(|shape| matches!(
                &shape.shape,
                egui::Shape::Text(text) if text.galley.job.text.starts_with(label)
            ))
        };
        let menus = [
            (Key::F, "View (Lister)"),
            (Key::M, "Select group"),
            (Key::C, "Find Files..."),
            (Key::S, "Thumbnails View"),
            (Key::O, "Preferences..."),
            (Key::H, "About VeloCommand"),
        ];
        let mut events = Vec::new();
        for (key, label) in menus {
            events.push(key_event(key, true, egui::Modifiers::ALT));
            let _ = frame(std::mem::take(&mut events));
            let output = frame(vec![]);
            for (_, menu_label) in menus {
                assert_eq!(contains(&output, menu_label), label == menu_label, "{menu_label}");
            }
            events.push(key_event(key, false, egui::Modifiers::ALT));
        }
        let _ = frame(events);
        let _ = frame(vec![key_event(Key::H, true, egui::Modifiers::ALT)]);
        assert!(!contains(&frame(vec![]), "About VeloCommand"));

        let _ = frame(vec![key_event(Key::F, true, egui::Modifiers::ALT)]);
        assert!(contains(&frame(vec![]), "View (Lister)"));
        let _ = frame(vec![key_event(Key::Escape, true, egui::Modifiers::NONE)]);
        assert!(!contains(&frame(vec![]), "View (Lister)"));
    }

    #[test]
    fn find_dialog_places_the_search_button_below_results_and_a_divider() {
        let ctx = egui::Context::default();
        let config = AppConfig {
            auto_check_updates: false,
            language: "en".into(),
            ..Default::default()
        };
        let mut app = VeloCommandApp::with_config(&ctx, config, Vec::new());
        app.action_open_find_files();
        let Some(ActiveDialog::FindFiles { hits, searched, .. }) = &mut app.dialog else {
            panic!("the find dialog should open");
        };
        hits.push(crate::core::search::SearchHit {
            path: PathBuf::from("/example.txt"),
            is_dir: false,
            size: 0,
            preview_line: None,
            archive_member: None,
        });
        *searched = true;

        let frame = |app: &mut VeloCommandApp| {
            ctx.run(egui::RawInput::default(), |ctx| app.render_dialogs(ctx))
        };
        let _ = frame(&mut app);
        let output = frame(&mut app);
        let label_y = |label: &str| {
            output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text.contains(label) => Some(text.pos.y),
                _ => None,
            }).unwrap()
        };
        let result_y = label_y("/example.txt");
        let button_y = label_y("Start Search");
        assert!(output.shapes.iter().any(|shape| matches!(
            &shape.shape,
            egui::Shape::LineSegment { points, .. }
                if points[0].y == points[1].y && result_y < points[0].y && points[0].y < button_y
        )));
    }

    #[test]
    fn packing_creates_the_archive_in_the_active_pane() {
        let fixture = tempfile::tempdir().unwrap();
        let source = fixture.path().join("source");
        let other = fixture.path().join("other");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&other).unwrap();
        let file = source.join("sample.txt");
        fs::write(&file, b"sample").unwrap();
        let existing = source.join("sample.txt.zip");
        fs::write(&existing, b"existing").unwrap();

        let ctx = egui::Context::default();
        let mut config = AppConfig::default();
        config.auto_check_updates = false;
        let mut app = VeloCommandApp::with_config(&ctx, config, Vec::new());
        app.left.tab_mut().navigate_to(other.clone(), false, true);
        app.right.tab_mut().navigate_to(source.clone(), false, true);
        app.right.tab_mut().focus_by_name("sample.txt");
        app.active_side = PaneSide::Right;
        app.action_open_pack();
        let Some(ActiveDialog::PackArchive { output_path, .. }) = &app.dialog else {
            panic!("the pack dialog should open");
        };
        let output = source.join("sample.txt (1).zip");
        assert_eq!(Path::new(output_path), output);

        let render = |app: &mut VeloCommandApp, events| {
            ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| app.render_dialogs(ctx),
            )
        };
        render(&mut app, vec![]);
        render(&mut app, vec![]);
        render(
            &mut app,
            vec![egui::Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        let work = app
            .foreground_work
            .take()
            .expect("Pack should start foreground work");
        work.result.recv_timeout(Duration::from_secs(5)).unwrap()(&mut app);
        assert_eq!(
            archive::read_archive_entry(&output, "sample.txt", 20).unwrap(),
            b"sample"
        );
        assert_eq!(fs::read(existing).unwrap(), b"existing");
        assert!(fs::read_dir(other).unwrap().next().is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn dragging_files_uses_the_item_under_the_pointer_or_its_selection() {
        let fixture = tempfile::tempdir().unwrap();
        for name in ["first.txt", "second.txt", "third.txt"] {
            fs::write(fixture.path().join(name), b"sample").unwrap();
        }
        let shift = egui::Modifiers::SHIFT;
        for (mode, name, modifiers, expected) in [
            (
                PaneViewMode::List,
                "first.txt",
                egui::Modifiers::NONE,
                vec!["first.txt", "second.txt"],
            ),
            (PaneViewMode::Brief, "third.txt", egui::Modifiers::NONE, vec!["third.txt"]),
            (PaneViewMode::Thumbnails, "third.txt", egui::Modifiers::NONE, vec!["third.txt"]),
            (PaneViewMode::Thumbnails, "first.txt", shift, vec!["first.txt", "second.txt"]),
            (PaneViewMode::List, "..", egui::Modifiers::NONE, Vec::new()),
        ] {
            let ctx = egui::Context::default();
            let mut config = AppConfig::default();
            config.column_ext = false;
            config.auto_check_updates = false;
            let mut app = VeloCommandApp::with_config(&ctx, config, Vec::new());
            let tab = app.left.tab_mut();
            tab.navigate_to(fixture.path().to_path_buf(), false, true);
            tab.select_names(&["first.txt".into(), "second.txt".into()]);
            tab.set_view_mode(mode);
            let render = |app: &mut VeloCommandApp, events| {
                ctx.run(
                    egui::RawInput {
                        events,
                        modifiers,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default()
                            .show(ctx, |ui| app.render_pane(ctx, ui, PaneSide::Left));
                    },
                )
            };
            render(&mut app, vec![]);
            let output = render(&mut app, vec![]);
            let origin = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.job.text == name => {
                        Some(text.galley.rect.translate(text.pos.to_vec2()).center())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {name} in {mode:?}"));
            render(
                &mut app,
                vec![
                    egui::Event::PointerMoved(origin),
                    egui::Event::PointerButton {
                        pos: origin,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers,
                    },
                ],
            );
            assert!(app.file_drag.is_none());
            render(
                &mut app,
                vec![egui::Event::PointerMoved(origin + egui::vec2(25.0, 0.0))],
            );
            assert_eq!(
                app.file_drag.take().map_or_else(Vec::new, |drag| {
                    assert_eq!(drag.side, PaneSide::Left);
                    drag.paths
                }),
                expected
                    .into_iter()
                    .map(|name| fixture.path().join(name))
                    .collect::<Vec<_>>(),
                "{mode:?} {name}"
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn file_row_drags_transfer_between_the_displayed_panes_on_release() {
        for (side, kind, escape) in [
            (PaneSide::Left, Some(TransferKind::Copy), false),
            (PaneSide::Right, Some(TransferKind::Move), false),
            (PaneSide::Left, None, false),
            (PaneSide::Left, None, true),
        ] {
            let fixture = tempfile::tempdir().unwrap();
            let left = fixture.path().join("left");
            let right = fixture.path().join("right");
            let (source, destination) = match side {
                PaneSide::Left => (&left, &right),
                PaneSide::Right => (&right, &left),
            };
            let folder = source.join("Payload");
            fs::create_dir_all(&folder).unwrap();
            fs::create_dir(destination).unwrap();
            let file = source.join("example.zip");
            fs::write(&file, b"source").unwrap();
            fs::write(folder.join("nested.txt"), b"nested").unwrap();
            let existing = destination.join("example.zip");
            fs::write(&existing, b"existing").unwrap();
            let renamed = operations::unique_dest_path(&existing);

            let ctx = egui::Context::default();
            let config = AppConfig {
                auto_check_updates: false,
                column_ext: true,
                left_pane_fraction: 0.4,
                ..Default::default()
            };
            let mut app = VeloCommandApp::with_config(&ctx, config, Vec::new());
            app.left.tab_mut().navigate_to(left.clone(), false, true);
            app.right.tab_mut().navigate_to(right.clone(), false, true);
            app.pane_mut(side)
                .tab_mut()
                .select_names(&["Payload".into(), "example.zip".into()]);

            let render = |app: &mut VeloCommandApp, modifiers, events| {
                ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(950.0, 600.0),
                        )),
                        modifiers,
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        app.handle_shortcuts(ctx);
                        egui::TopBottomPanel::top("test_toolbar")
                            .exact_height(70.0)
                            .show(ctx, |_| {});
                        let (panes, layer) = app.render_file_panes(ctx);
                        app.update_file_drag(ctx, panes, layer);
                    },
                )
            };
            let neutral = egui::Modifiers::NONE;
            render(&mut app, neutral, vec![]);
            let output = render(&mut app, neutral, vec![]);
            let origin = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.job.text == "example" => {
                        Some(text.galley.rect.translate(text.pos.to_vec2()).center())
                    }
                    _ => None,
                })
                .find(|pos| match side {
                    PaneSide::Left => pos.x < 380.0,
                    PaneSide::Right => pos.x > 380.0,
                })
                .expect("source pane should show the selected archive");
            let button = |pos, pressed, modifiers| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers,
            };
            render(&mut app, neutral, vec![
                egui::Event::PointerMoved(origin),
                button(origin, true, neutral),
            ]);

            let opposite = egui::pos2(if side == PaneSide::Left { 700.0 } else { 150.0 }, 450.0);
            let target = if kind.is_some() || escape {
                opposite
            } else {
                egui::pos2(origin.x, 450.0)
            };
            let dragging = render(&mut app, neutral, vec![egui::Event::PointerMoved(target)]);
            assert!(app.file_drag.is_some());
            assert!(app.foreground_work.is_none());
            if kind.is_some() || escape {
                assert_eq!(dragging.platform_output.cursor_icon, egui::CursorIcon::Copy);
            }
            if escape {
                render(&mut app, neutral, vec![egui::Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: neutral,
                }]);
            }
            let release_modifiers = if kind == Some(TransferKind::Move) {
                egui::Modifiers::SHIFT
            } else {
                neutral
            };
            render(&mut app, release_modifiers, vec![button(target, false, release_modifiers)]);
            assert!(app.file_drag.is_none());

            if kind.is_some() {
                let work = app.foreground_work.take().expect("drop should start a transfer");
                work.result.recv_timeout(Duration::from_secs(5)).unwrap()(&mut app);
                assert_eq!(fs::read(renamed).unwrap(), b"source");
                assert_eq!(fs::read(destination.join("Payload/nested.txt")).unwrap(), b"nested");
            } else {
                assert!(app.foreground_work.is_none());
                assert!(!renamed.exists() && !destination.join("Payload").exists());
            }
            assert_eq!(fs::read(existing).unwrap(), b"existing");
            let source_survives = kind != Some(TransferKind::Move);
            assert_eq!(file.exists(), source_survives);
            assert_eq!(folder.exists(), source_survives);
            assert_eq!(
                app.pane_mut(side).tab().entries.iter().any(|entry| entry.path == file),
                source_survives
            );
        }
    }

    #[test]
    fn thumbnail_marquee_selects_tiles_and_keeps_the_cursor_visible() {
        let fixture = tempfile::tempdir().unwrap();
        for name in ["first.txt", "second.txt", "third.txt"] {
            fs::write(fixture.path().join(name), b"sample").unwrap();
        }
        let ctx = egui::Context::default();
        let mut config = AppConfig::default();
        config.auto_check_updates = false;
        let mut app = VeloCommandApp::with_config(&ctx, config, Vec::new());
        let tab = app.left.tab_mut();
        tab.navigate_to(fixture.path().to_path_buf(), false, true);
        tab.set_view_mode(PaneViewMode::Thumbnails);
        tab.focus_by_name("third.txt");
        tab.select_names(&["third.txt".into()]);
        let palette = file_list_palette(&app.config);

        let render = |app: &mut VeloCommandApp, modifiers, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(390.0, 550.0),
                    )),
                    modifiers,
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .show(ctx, |ui| app.render_pane(ctx, ui, PaneSide::Left));
                },
            )
        };
        let neutral = egui::Modifiers::NONE;
        render(&mut app, neutral, vec![]);
        let output = render(&mut app, neutral, vec![]);
        let label_center = |output: &egui::FullOutput, name: &str| {
            output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.job.text == name => {
                        Some(text.galley.rect.translate(text.pos.to_vec2()).center())
                    }
                    _ => None,
                })
                .unwrap()
        };
        let first = label_center(&output, "first.txt");
        let second = label_center(&output, "second.txt");
        let parent = label_center(&output, "..");
        let start = egui::pos2((first.x + parent.x) * 0.5, first.y - 20.0);
        let finish = second;
        let button = |pos, pressed, modifiers| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers,
        };
        render(
            &mut app,
            neutral,
            vec![
                egui::Event::PointerMoved(start),
                button(start, true, neutral),
            ],
        );
        let dragging = render(&mut app, neutral, vec![egui::Event::PointerMoved(finish)]);
        assert_eq!(
            app.left.tab().selected,
            HashSet::from(["first.txt".into(), "second.txt".into()])
        );
        assert!(dragging.shapes.iter().any(|shape| matches!(
            &shape.shape, egui::Shape::Rect(rect) if rect.fill == palette.accent.gamma_multiply(0.18)
        )));
        assert!(app.file_drag.is_none());
        render(&mut app, neutral, vec![button(finish, false, neutral)]);
        assert_eq!(app.left.tab().current_entry().unwrap().name, "first.txt");
        let current = render(&mut app, neutral, vec![]);
        assert!(current.shapes.iter().any(|shape| matches!(
            &shape.shape, egui::Shape::Rect(rect) if rect.stroke == Stroke::new(2.0_f32, palette.accent)
                && rect.rect.contains(first) && !rect.rect.contains(second)
        )));

        let third = label_center(&current, "third.txt");
        let additive = egui::Modifiers {
            shift: true,
            ..neutral
        };
        let end = third + egui::vec2(24.0, -20.0);
        render(
            &mut app,
            additive,
            vec![
                egui::Event::PointerMoved(third),
                button(third, true, additive),
            ],
        );
        render(&mut app, additive, vec![egui::Event::PointerMoved(end)]);
        render(&mut app, additive, vec![button(end, false, additive)]);
        assert_eq!(
            app.left.tab().selected,
            HashSet::from(["first.txt".into(), "second.txt".into(), "third.txt".into()])
        );
        assert!(app.file_drag.is_none());
    }

    #[test]
    fn progress_window_cancel_button_and_escape_signal_the_worker() {
        let ctx = egui::Context::default();
        let mut config = AppConfig::default();
        config.auto_check_updates = false;
        config.language = "en".into();
        let mut app = VeloCommandApp::with_config(&ctx, config, Vec::new());

        for use_button in [true, false] {
            let (release, ready) = mpsc::channel();
            app.run_cancellable_work(
                &ctx,
                "Copying files…",
                move |_, cancel| {
                    ready.recv_timeout(Duration::from_secs(5)).unwrap();
                    cancel.is_requested()
                },
                |app, cancelled| {
                    assert!(cancelled);
                    app.status_message = app.t(CANCELLED).into();
                },
            );
            if use_button {
                app.foreground_work.as_mut().unwrap().latest = Some(operations::CopyProgress {
                    total_items: 2,
                    processed_items: 1,
                    ..Default::default()
                });
            }
            let mut frame = |events| {
                ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                    app.handle_shortcuts(ctx);
                    app.render_work(ctx);
                })
            };
            if use_button {
                frame(vec![]);
                let output = frame(vec![]);
                let text_center = |label| {
                    output.shapes.iter().find_map(|shape| match &shape.shape {
                        egui::Shape::Text(text) if text.galley.job.text == label => {
                            Some(text.galley.rect.translate(text.pos.to_vec2()).center())
                        }
                        _ => None,
                    })
                };
                let button = text_center("Cancel").expect("progress window should show Cancel");
                let progress = text_center("1 / 2").expect("progress window should show the item count");
                assert!(button.y > progress.y && button.x > ctx.screen_rect().center().x);
                let mouse = |pressed| egui::Event::PointerButton {
                    pos: button,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                frame(vec![egui::Event::PointerMoved(button), mouse(true)]);
                frame(vec![mouse(false)]);
            } else {
                frame(vec![egui::Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }]);
            }

            release.send(()).unwrap();
            let work = app.foreground_work.take().unwrap();
            work.result.recv_timeout(Duration::from_secs(5)).unwrap()(&mut app);
            assert_eq!(app.status_message, CANCELLED);
        }
    }

    #[test]
    fn backspace_navigates_to_parent_with_a_file_focused_or_selected() {
        let fixture = tempfile::tempdir().unwrap();
        let child = fixture.path().join("child");
        fs::create_dir(&child).unwrap();
        let file = child.join("file.txt");
        fs::write(&file, b"sample").unwrap();
        let ctx = egui::Context::default();
        let mut config = AppConfig::default();
        config.auto_check_updates = false;
        let mut app = VeloCommandApp::with_config(&ctx, config, Vec::new());

        for selected in [false, true] {
            let tab = app.left.tab_mut();
            tab.navigate_to(child.clone(), false, true);
            tab.focus_by_name("file.txt");
            if selected {
                tab.select_names(&["file.txt".into()]);
            }
            let input = egui::RawInput {
                events: [true, false]
                    .map(|pressed| egui::Event::Key {
                        key: Key::Backspace,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    })
                    .to_vec(),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| app.handle_shortcuts(ctx));

            assert_eq!(app.left.tab().current_dir, fixture.path());
            assert!(app.dialog.is_none());
            assert!(file.is_file());
        }
    }

    #[test]
    fn shift_arrows_select_or_unselect_a_range_and_restore_it_on_reversal() {
        let fixture = tempfile::tempdir().unwrap();
        for name in ["a", "b", "c", "d"] {
            fs::write(fixture.path().join(name), b"sample").unwrap();
        }
        let ctx = egui::Context::default();
        let mut config = AppConfig::default();
        config.auto_check_updates = false;
        let mut app = VeloCommandApp::with_config(&ctx, config, Vec::new());
        let tab = app.left.tab_mut();
        tab.navigate_to(fixture.path().to_path_buf(), false, true);
        tab.focus_by_name("a");
        tab.select_names(&["d".into()]);
        let press = |app: &mut VeloCommandApp, key, modifiers, repeat| {
            let events = vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat,
                modifiers,
            }];
            let _ = ctx.run(
                egui::RawInput {
                    modifiers,
                    events,
                    ..Default::default()
                },
                |ctx| app.handle_shortcuts(ctx),
            );
        };
        let shift = egui::Modifiers::SHIFT;
        press(&mut app, Key::ArrowDown, shift, false);
        press(&mut app, Key::ArrowDown, shift, true);
        assert_eq!(app.left.tab().current_entry().unwrap().name, "c");
        assert_eq!(app.left.tab().selected.len(), 4);
        press(&mut app, Key::ArrowUp, shift, false);
        assert_eq!(
            app.left.tab().selected,
            HashSet::from(["a".into(), "b".into(), "d".into()])
        );
        press(&mut app, Key::ArrowUp, shift, true);
        assert_eq!(app.left.tab().selected, HashSet::from(["d".into()]));
        press(&mut app, Key::End, egui::Modifiers::NONE, false);
        press(&mut app, Key::ArrowUp, shift, false);
        assert!(app.left.tab().selected.is_empty());
        press(&mut app, Key::ArrowDown, shift, false);
        assert_eq!(app.left.tab().selected, HashSet::from(["d".into()]));
    }

    #[test]
    fn thumbnail_cursor_moves_in_four_directions_and_remapped_keys_take_effect() {
        use crate::storage::shortcuts::ShortcutBinding;

        let fixture = tempfile::tempdir().unwrap();
        for name in ["a", "b", "c", "d", "e", "f"] {
            fs::write(fixture.path().join(name), b"sample").unwrap();
        }
        let ctx = egui::Context::default();
        let mut config = AppConfig::default();
        config.auto_check_updates = false;
        config.shortcuts.insert(
            ShortcutAction::SelectAll,
            Some(ShortcutBinding::new(Key::K, egui::Modifiers::COMMAND)),
        );
        let mut app = VeloCommandApp::with_config(&ctx, config, Vec::new());
        let tab = app.left.tab_mut();
        tab.navigate_to(fixture.path().to_path_buf(), false, true);
        tab.set_view_mode(PaneViewMode::Thumbnails);
        tab.focus_by_name("a");

        let render = |app: &mut VeloCommandApp, key, modifiers| {
            let events = [true, false]
                .map(|pressed| egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers,
                })
                .to_vec();
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(390.0, 550.0),
                    )),
                    modifiers,
                    events,
                    ..Default::default()
                },
                |ctx| {
                    app.handle_shortcuts(ctx);
                    egui::CentralPanel::default()
                        .show(ctx, |ui| app.render_pane(ctx, ui, PaneSide::Left));
                },
            );
        };
        render(&mut app, Key::A, egui::Modifiers::COMMAND);
        assert!(app.left.tab().selected.is_empty());
        let columns = app.left.tab().thumbnail_columns;
        assert_eq!(columns, 3);
        for (key, name) in [
            (Key::ArrowRight, "b"),
            (Key::ArrowLeft, "a"),
            (Key::ArrowDown, "d"),
            (Key::ArrowUp, "a"),
        ] {
            render(&mut app, key, egui::Modifiers::NONE);
            assert_eq!(app.left.tab().current_entry().unwrap().name, name);
        }
        render(&mut app, Key::K, egui::Modifiers::COMMAND);
        assert_eq!(app.left.tab().selected.len(), 6);
    }

    #[test]
    fn file_views_keep_names_readable_with_light_and_dark_themes() {
        let fixture = tempfile::tempdir().unwrap();
        for name in ["plain.txt", "selected.txt"] {
            fs::write(fixture.path().join(name), b"sample").unwrap();
        }
        let ctx = egui::Context::default();
        let mut config: AppConfig = serde_json::from_str("{}").unwrap();
        config.column_ext = false;
        let mut app = VeloCommandApp::with_config(&ctx, config, Vec::new());
        let tab = app.left.tab_mut();
        tab.navigate_to(fixture.path().to_path_buf(), false, true);
        tab.focus_by_name("selected.txt");
        tab.select_names(&["selected.txt".to_string()]);

        let luminance = |color: Color32| {
            let linear = egui::Rgba::from(color);
            0.2126 * linear.r() + 0.7152 * linear.g() + 0.0722 * linear.b()
        };
        for &theme in THEME_NAMES {
            app.config.theme = theme.to_string();
            app.palette = interface_palette(&app.config, theme);
            apply_theme(&ctx, &app.palette);
            let list_colors = file_list_palette(&app.config);
            if app.palette.dark {
                assert!(
                    luminance(list_colors.panel_bg) < 0.2,
                    "{theme} list should be dark"
                );
            } else {
                assert_eq!(list_colors.panel_bg, Color32::from_rgb(248, 250, 252));
            }
            for mode in [
                PaneViewMode::List,
                PaneViewMode::Brief,
                PaneViewMode::Thumbnails,
            ] {
                app.left.tab_mut().set_view_mode(mode);
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(800.0, 600.0),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            app.render_pane(ctx, ui, PaneSide::Left);
                        });
                    },
                );

                assert!(
                    output.shapes.iter().any(|shape| matches!(
                        &shape.shape,
                        egui::Shape::Rect(rect) if rect.fill == list_colors.panel_bg
                            && rect.rect.contains(egui::pos2(400.0, 450.0))
                    )),
                    "{mode:?} should show the theme background below the file entries"
                );

                for filename in ["plain.txt", "selected.txt"] {
                    let (index, text) = output
                        .shapes
                        .iter()
                        .enumerate()
                        .find_map(|(index, shape)| match &shape.shape {
                            egui::Shape::Text(text) if text.galley.job.text == filename => {
                                Some((index, text))
                            }
                            _ => None,
                        })
                        .unwrap_or_else(|| panic!("{mode:?} should display {filename}"));
                    let fg = text.galley.job.sections[0].format.color;
                    let center = text.galley.rect.translate(text.pos.to_vec2()).center();
                    let bg = output.shapes[..index]
                        .iter()
                        .rev()
                        .find_map(|shape| match &shape.shape {
                            egui::Shape::Rect(rect)
                                if rect.fill.is_opaque()
                                    && rect.rect.contains(center)
                                    && shape.clip_rect.contains(center) =>
                            {
                                Some(rect.fill)
                            }
                            _ => None,
                        })
                        .expect("file name should be drawn over a solid background");
                    let (bg, fg) = (luminance(bg), luminance(fg));
                    let contrast = (bg.max(fg) + 0.05) / (bg.min(fg) + 0.05);
                    assert!(
                        contrast >= 4.5,
                        "{mode:?} {filename} contrast was {contrast}"
                    );
                }
            }
        }
    }

    #[test]
    fn narrow_file_pane_aligns_details_with_their_headers() {
        let fixture = tempfile::tempdir().unwrap();
        let path = fixture.path().join("sample.txt");
        fs::write(&path, b"sample").unwrap();
        let entry = crate::core::fs_entry::FileEntry::from_path(&path).unwrap();
        let ctx = egui::Context::default();
        let mut config = AppConfig::default();
        config.language = "en".to_string();
        config.column_name_width = 550.0;
        let mut app = VeloCommandApp::with_config(&ctx, config, Vec::new());
        app.left
            .tab_mut()
            .navigate_to(fixture.path().to_path_buf(), false, true);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(390.0, 520.0));
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    app.render_pane(ctx, ui, PaneSide::Left);
                });
            },
        );

        let text_position = |label: &str| {
            let (clip, text) = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.job.text == label => {
                        Some((shape.clip_rect, text))
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {label}"));
            assert!(clip.right() < screen.right());
            text.pos
        };
        for (header, value) in [
            ("Ext", "txt".to_owned()),
            ("Date", entry.display_modified()),
            ("Attr", entry.permissions_str),
        ] {
            let header_pos = text_position(header);
            let cell_pos = text_position(&value);
            assert!(
                (header_pos.x - cell_pos.x).abs() <= 1.0,
                "{header} is misaligned"
            );
            assert!(header_pos.y < cell_pos.y);
        }
    }

    #[cfg(unix)]
    #[test]
    fn properties_opens_permissions_editor_and_only_accepts_valid_modes() {
        let fixture = tempfile::tempdir().unwrap();
        let path = fixture.path().join("sample.sh");
        fs::write(&path, b"sample").unwrap();
        fs_meta::apply_mode(std::slice::from_ref(&path), 0o644, false).unwrap();

        let ctx = egui::Context::default();
        let mut config: AppConfig = serde_json::from_str("{}").unwrap();
        config.language = "en".to_string();
        let mut app = VeloCommandApp::with_config(&ctx, config, Vec::new());
        app.dialog = Some(ActiveDialog::Properties {
            props: fs_meta::read_properties(&path).unwrap(),
        });
        let render = |app: &mut VeloCommandApp, events| {
            ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                app.render_dialogs(ctx);
            })
        };
        let finish_work = |app: &mut VeloCommandApp| {
            let work = app.foreground_work.take().unwrap();
            let apply = work.result.recv_timeout(Duration::from_secs(5)).unwrap();
            apply(app);
        };
        render(&mut app, vec![]);
        let output = render(&mut app, vec![]);
        let button_pos = output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.job.text == "Change Permissions..." => {
                Some(text.galley.rect.translate(text.pos.to_vec2()).center())
            }
            _ => None,
        }).expect("Properties should show the permission editor button");
        let mouse = |pressed| egui::Event::PointerButton {
            pos: button_pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        render(&mut app, vec![egui::Event::PointerMoved(button_pos), mouse(true)]);
        render(&mut app, vec![mouse(false)]);
        finish_work(&mut app);

        let Some(ActiveDialog::Attributes { paths, mode_text, .. }) = &mut app.dialog else {
            panic!("the permission editor should open");
        };
        assert_eq!(paths, std::slice::from_ref(&path));
        assert_eq!(mode_text, "0644");
        *mode_text = "10000".to_string();

        let enter = || [true, false].map(|pressed| egui::Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }).to_vec();
        render(&mut app, vec![]);
        render(&mut app, vec![]);
        render(&mut app, enter());
        assert!(app.foreground_work.is_none());
        assert_eq!(fs_meta::read_mode(&path).unwrap() & 0o7777, 0o644);

        let Some(ActiveDialog::Attributes { mode_text, .. }) = &mut app.dialog else {
            panic!("invalid input should leave the editor open");
        };
        *mode_text = "0751".to_string();
        render(&mut app, vec![]);
        render(&mut app, enter());
        finish_work(&mut app);
        assert!(app.dialog.is_none());
        assert_eq!(fs_meta::read_mode(&path).unwrap() & 0o7777, 0o751);
    }

    #[test]
    fn tab_gives_the_other_file_pane_keyboard_navigation() {
        let fixture = tempfile::tempdir().unwrap();
        let left = fixture.path().join("left");
        let right = fixture.path().join("right");
        for path in [&left, &right] {
            fs::create_dir_all(path.join("alpha")).unwrap();
            fs::create_dir(path.join("beta")).unwrap();
        }

        let ctx = egui::Context::default();
        let mut config: AppConfig = serde_json::from_str("{}").unwrap();
        config.auto_check_updates = false;
        let mut app = VeloCommandApp::with_config(&ctx, config, Vec::new());
        for (side, path) in [(PaneSide::Left, &left), (PaneSide::Right, &right)] {
            let tab = app.pane_mut(side).tab_mut();
            tab.navigate_to(path.clone(), false, true);
            tab.focus_by_name("alpha");
        }

        let render = |app: &mut VeloCommandApp, key: Option<Key>| {
            let events = key
                .into_iter()
                .flat_map(|key| {
                    [true, false].map(|pressed| egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    })
                })
                .collect();
            let _ = ctx.run(
                egui::RawInput { events, ..Default::default() },
                |ctx| {
                    app.handle_shortcuts(ctx);
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let ([left_rect, right_rect], _) = split_panes(ui, &mut 0.5, &app.palette);
                        for (side, rect) in [(PaneSide::Left, left_rect), (PaneSide::Right, right_rect)] {
                            let mut pane =
                                ui.new_child(egui::UiBuilder::new().id_salt(side).max_rect(rect));
                            pane.set_clip_rect(rect);
                            app.render_pane(ctx, &mut pane, side);
                        }
                    });
                },
            );
        };

        render(&mut app, Some(Key::Tab));
        assert_eq!(app.active_side, PaneSide::Right);
        assert!(ctx.memory(|memory| memory.has_focus(pane_focus_id(PaneSide::Right))));

        render(&mut app, Some(Key::ArrowDown));
        assert!(ctx.memory(|memory| memory.has_focus(pane_focus_id(PaneSide::Right))));
        assert_eq!(app.right.tab().current_entry().unwrap().name, "beta");
        assert_eq!(app.left.tab().current_entry().unwrap().name, "alpha");
        render(&mut app, Some(Key::Enter));
        assert_eq!(app.right.tab().current_dir, right.join("beta"));

        ctx.memory_mut(|memory| memory.request_focus(pane_filter_id(PaneSide::Right)));
        render(&mut app, None);
        render(&mut app, Some(Key::Tab));
        assert_eq!(app.active_side, PaneSide::Left);
        assert!(ctx.memory(|memory| memory.has_focus(pane_focus_id(PaneSide::Left))));
        render(&mut app, Some(Key::ArrowDown));
        assert_eq!(app.left.tab().current_entry().unwrap().name, "beta");
    }

    #[test]
    fn narrow_pane_footer_keeps_localized_counts_inside_the_pane() {
        let fixture = tempfile::tempdir().unwrap();
        for index in 0..11 {
            fs::create_dir(fixture.path().join(format!("folder-{index}"))).unwrap();
        }
        fs::write(fixture.path().join("sample.txt"), b"sample").unwrap();
        let mut tab = TabState::new(
            fixture.path().to_path_buf(),
            SortField::Name,
            SortOrder::Ascending,
            false,
            false,
            true,
        );
        tab.select_names(&["sample.txt".to_string()]);

        let ctx = egui::Context::default();
        ctx.set_fonts(load_fonts(None, Lang::Ko));
        let pane_rect =
            egui::Rect::from_min_size(egui::pos2(30.0, 20.0), egui::vec2(190.0, 300.0));
        let mut list_bottom = 0.0;
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut pane = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(pane_rect)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                pane.set_clip_rect(pane_rect);
                render_pane_footer(
                    &mut pane,
                    pane_filter_id(PaneSide::Right),
                    &mut tab,
                    Lang::Ko,
                    Color32::WHITE,
                    pane_rect.width(),
                    false,
                );
                list_bottom = pane.available_rect_before_wrap().bottom();
            });
        });
        let (clip, summary) = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text.contains("폴더 11개, 파일 1개") => {
                    Some((shape.clip_rect, text))
                }
                _ => None,
            })
            .expect("the footer should render the complete Korean summary");
        let summary_rect = summary.galley.rect.translate(summary.pos.to_vec2());
        assert!(summary.pos.y >= list_bottom);
        assert!(pane_rect.contains_rect(summary_rect));
        assert!(clip.contains_rect(summary_rect));
        assert!(!summary.galley.elided);
    }

    #[test]
    fn center_divider_resizes_panes_and_saves_the_ratio() {
        let ctx = egui::Context::default();
        let palette = palette_by_name("Commander Dark");
        let mut config: AppConfig = serde_json::from_str("{}").unwrap();
        let mut render = |events| {
            let mut result = None;
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1000.0, 700.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        result = Some(split_panes(ui, &mut config.left_pane_fraction, &palette));
                    });
                },
            );
            result.unwrap()
        };
        let ([left, right], _) = render(vec![]);
        assert_eq!(left.width(), right.width());
        let center = egui::pos2((left.right() + right.left()) / 2.0, left.center().y);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        render(vec![egui::Event::PointerMoved(center), button(center, true)]);
        let moved = center + egui::vec2(120.0, 0.0);
        let ([wider, narrower], released) = render(vec![egui::Event::PointerMoved(moved)]);
        assert!(!released);
        assert_eq!(wider.width(), left.width() + 120.0);
        assert_eq!(narrower.width(), right.width() - 120.0);
        let edge = egui::pos2(right.right(), center.y);
        let ([_, narrowest], _) = render(vec![egui::Event::PointerMoved(edge)]);
        assert_eq!(narrowest.width(), 200.0);
        let ([final_left, final_right], released) = render(vec![button(edge, false)]);
        assert!(released);
        assert!(final_left.right() < final_right.left());
        let serialized = serde_json::to_string(&config).unwrap();
        let restored: AppConfig = serde_json::from_str(&serialized).unwrap();
        assert_eq!(restored.left_pane_fraction, config.left_pane_fraction);
        assert!(restored.left_pane_fraction > 0.5);
    }

    #[test]
    fn copying_from_inside_an_archive_with_f5_extracts_to_opposite_pane() {
        let fixture = tempfile::tempdir().unwrap();
        let src_dir = fixture.path().join("src");
        let work_dir = fixture.path().join("work");
        let dest_dir = fixture.path().join("dest");
        fs::create_dir(&src_dir).unwrap();
        fs::create_dir(&work_dir).unwrap();
        fs::create_dir(&dest_dir).unwrap();
        fs::write(src_dir.join("hello.txt"), b"copied from inside archive").unwrap();

        let zip_path = work_dir.join("bundle.zip");
        archive::pack_files(&[src_dir], &zip_path, ArchiveFormat::Zip).unwrap();

        let ctx = egui::Context::default();
        let mut config = AppConfig::default();
        config.auto_check_updates = false;
        let mut app = VeloCommandApp::with_config(&ctx, config, Vec::new());
        app.left.tab_mut().navigate_to(work_dir.clone(), false, true);
        app.right.tab_mut().navigate_to(dest_dir.clone(), false, true);
        app.active_side = PaneSide::Left;

        // Enter bundle.zip -> enter src/ -> focus hello.txt
        let wait_listing = |app: &mut VeloCommandApp| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while app.left.tab().listing_pending() && Instant::now() < deadline {
                app.left.poll_active(&ctx, false, true);
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(!app.left.tab().listing_pending());
        };
        app.left.tab_mut().focus_by_name("bundle.zip");
        app.activate_entry(&ctx, PaneSide::Left);
        wait_listing(&mut app);
        app.left.tab_mut().focus_by_name("src");
        app.activate_entry(&ctx, PaneSide::Left);
        wait_listing(&mut app);
        app.left.tab_mut().focus_by_name("hello.txt");

        // Trigger F5 Copy inside archive
        app.action_open_copy_move(&ctx, false);
        let Some(ActiveDialog::CopyMove {
            sources,
            source_archive,
            dest_dir: dlg_dest,
            ..
        }) = &app.dialog
        else {
            panic!("CopyMove dialog should open when pressing F5 inside an archive");
        };
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].path, PathBuf::from("src/hello.txt"));
        assert!(source_archive.is_some());
        assert_eq!(Path::new(dlg_dest), dest_dir);

        let render = |app: &mut VeloCommandApp, events| {
            ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| app.render_dialogs(ctx),
            )
        };
        render(&mut app, vec![]);
        render(&mut app, vec![]);
        render(
            &mut app,
            vec![egui::Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.foreground_work.is_some() && Instant::now() < deadline {
            app.poll_work();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(app.foreground_work.is_none());
        assert_eq!(
            fs::read_to_string(dest_dir.join("hello.txt")).unwrap(),
            "copied from inside archive"
        );
    }

    #[test]
    fn extract_here_and_extract_to_subfolder_unpack_into_current_folder() {
        let fixture = tempfile::tempdir().unwrap();
        let src_dir = fixture.path().join("payload");
        let current_dir = fixture.path().join("current");
        let opposite_dir = fixture.path().join("opposite");
        fs::create_dir(&src_dir).unwrap();
        fs::create_dir(&current_dir).unwrap();
        fs::create_dir(&opposite_dir).unwrap();
        fs::write(src_dir.join("data.txt"), b"tar gz content").unwrap();

        let archive_path = current_dir.join("release.tar.gz");
        archive::pack_files(&[src_dir], &archive_path, ArchiveFormat::TarGz).unwrap();
        assert_eq!(archive::archive_folder_stem(&archive_path), "release");

        let ctx = egui::Context::default();
        let mut config = AppConfig::default();
        config.auto_check_updates = false;
        let mut app = VeloCommandApp::with_config(&ctx, config, Vec::new());
        app.left.tab_mut().navigate_to(current_dir.clone(), false, true);
        app.right.tab_mut().navigate_to(opposite_dir.clone(), false, true);
        app.active_side = PaneSide::Left;
        app.left.tab_mut().focus_by_name("release.tar.gz");

        // Extract directly into current folder
        app.action_extract_here(&ctx, false);
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.foreground_work.is_some() && Instant::now() < deadline {
            app.poll_work();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            fs::read_to_string(current_dir.join("payload/data.txt")).unwrap(),
            "tar gz content"
        );
        assert!(!opposite_dir.join("payload/data.txt").exists());

        // Extract into subfolder named after archive stem ("release")
        app.left.tab_mut().focus_by_name("release.tar.gz");
        app.action_extract_here(&ctx, true);
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.foreground_work.is_some() && Instant::now() < deadline {
            app.poll_work();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            fs::read_to_string(current_dir.join("release/payload/data.txt")).unwrap(),
            "tar gz content"
        );
    }
}
