use crate::core::archive;
use crate::core::fs_entry::{
    disk_space, display_filename, display_path, is_supported_archive_path, list_directory,
    list_directory_branch, sort_entries, split_stem_ext, DiskSpace, FileEntry, PaneViewMode,
    SortField, SortOrder,
};
use crate::core::ftp::FtpEntry;
use crate::core::operations::calculate_dir_size;
use crate::core::search::NamePattern;
use crate::storage::config::SavedTab;
use notify::{RecursiveMode, Watcher};
use std::cell::RefCell;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PaneSide {
    Left,
    Right,
}

impl PaneSide {
    pub fn opposite(self) -> Self {
        match self {
            PaneSide::Left => PaneSide::Right,
            PaneSide::Right => PaneSide::Left,
        }
    }
}

/// Optional virtual archive browsing context (when user presses Enter on a .zip / .tar.gz).
#[derive(Debug, Clone)]
pub struct ArchiveContext {
    pub archive_path: PathBuf,
    pub inner_dir: String,
}

/// Active FTP/FTPS/SFTP connection context shown inside a main file pane.
#[derive(Debug, Clone)]
pub struct RemoteContext {
    pub connection_id: u64,
    pub label: String,
    pub cwd: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActivatedEntry {
    LocalFile(PathBuf),
    ArchiveFile {
        archive_path: PathBuf,
        internal_path: String,
        name: String,
    },
    RemoteDir {
        connection_id: u64,
        target: String,
    },
    RemoteFile {
        connection_id: u64,
        name: String,
    },
}

#[derive(Debug, Clone)]
struct FileFilter {
    pattern: String,
    indices: Rc<[usize]>,
}

#[derive(Debug)]
enum InitialListing {
    Unloaded,
    Loading(Receiver<LoadedDirectory>),
    Refreshing(Receiver<LoadedDirectory>),
    Ready,
}

#[derive(Debug)]
struct LoadedDirectory {
    path: PathBuf,
    entries: Result<Vec<FileEntry>, String>,
    disk: Option<DiskSpace>,
    field: SortField,
    order: SortOrder,
}

#[derive(Debug)]
pub struct TabState {
    pub current_dir: PathBuf,
    pub archive_ctx: Option<ArchiveContext>,
    pub remote_ctx: Option<RemoteContext>,
    pub entries: Vec<FileEntry>,
    pub cursor: usize,
    pub selected: HashSet<String>,
    pub sort_field: SortField,
    pub sort_order: SortOrder,
    pub locked: bool,
    pub locked_root: PathBuf,
    pub filter_text: String,
    visible: RefCell<Option<FileFilter>>,
    totals: (usize, usize, u64),
    pub history_back: Vec<PathBuf>,
    pub history_forward: Vec<PathBuf>,
    pub disk_space: Option<DiskSpace>,
    pub last_error: Option<String>,
    pub path_edit_mode: bool,
    pub path_edit_buf: String,
    pub scroll_to_cursor: bool,
    pub view_mode: PaneViewMode,
    pub(super) thumbnail_columns: usize,
    pub branch_view: bool,
    search_results: Option<Vec<PathBuf>>,
    branch_roots: Vec<PathBuf>,
    initial_listing: InitialListing,
    listing_focus: Option<String>,
    open_path: Option<PathBuf>,
    pending_sizes: Vec<(PathBuf, Receiver<u64>)>,
    /// Selection captured before the last destructive file operation (TC `Num /`).
    pub last_selection_snapshot: Option<HashSet<String>>,
}

impl TabState {
    pub fn new(
        dir: PathBuf,
        sort_field: SortField,
        sort_order: SortOrder,
        locked: bool,
        show_hidden: bool,
        dirs_first: bool,
    ) -> Self {
        let valid_dir = if dir.is_dir() {
            dir
        } else {
            dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"))
        };
        let mut tab = Self::unloaded(valid_dir, sort_field, sort_order, locked);
        tab.refresh(show_hidden, dirs_first);
        tab
    }

    fn unloaded(dir: PathBuf, sort_field: SortField, sort_order: SortOrder, locked: bool) -> Self {
        Self {
            locked_root: dir.clone(),
            current_dir: dir,
            archive_ctx: None,
            remote_ctx: None,
            entries: Vec::new(),
            cursor: 0,
            selected: HashSet::new(),
            sort_field,
            sort_order,
            locked,
            filter_text: String::new(),
            visible: RefCell::new(None),
            totals: (0, 0, 0),
            history_back: Vec::new(),
            history_forward: Vec::new(),
            disk_space: None,
            last_error: None,
            path_edit_mode: false,
            path_edit_buf: String::new(),
            scroll_to_cursor: false,
            view_mode: PaneViewMode::List,
            thumbnail_columns: 1,
            branch_view: false,
            search_results: None,
            branch_roots: Vec::new(),
            initial_listing: InitialListing::Unloaded,
            listing_focus: None,
            open_path: None,
            pending_sizes: Vec::new(),
            last_selection_snapshot: None,
        }
    }

    pub fn defer_open_path(&mut self, path: PathBuf) {
        self.open_path = Some(if path.is_absolute() {
            path
        } else {
            std::env::current_dir().map_or(path.clone(), |dir| dir.join(&path))
        });
        self.initial_listing = InitialListing::Unloaded;
        self.listing_focus = None;
        self.archive_ctx = None;
        self.branch_view = false;
        self.branch_roots.clear();
        self.search_results = None;
        self.entries.clear();
        self.selected.clear();
        self.filter_text.clear();
        self.cursor = 0;
        self.last_error = None;
        self.disk_space = None;
        self.update_listing_state();
    }

    pub fn start_listing(&mut self, ctx: &egui::Context, show_hidden: bool, dirs_first: bool) {
        if !matches!(self.initial_listing, InitialListing::Unloaded) {
            return;
        }
        self.load_listing(ctx, show_hidden, dirs_first, false);
    }

    fn load_listing(
        &mut self,
        ctx: &egui::Context,
        show_hidden: bool,
        dirs_first: bool,
        refreshing: bool,
    ) {
        let path = self.current_dir.clone();
        let open_path = self.open_path.clone();
        let archive = self.archive_ctx.clone();
        let branch_roots = self.branch_roots.clone();
        let (field, order, branch) = (self.sort_field, self.sort_order, self.branch_view);
        let worker = super::startup::background(ctx, "directory", move || {
            if let Some(archive) = archive {
                let entries =
                    archive::list_archive_entries(&archive.archive_path, &archive.inner_dir)
                        .map(|mut entries| {
                            sort_entries(&mut entries, field, order, dirs_first);
                            entries
                        });
                    return LoadedDirectory {
                        path,
                        entries,
                        disk: None,
                        field,
                        order,
                    };
                }
                let path = open_path
                    .as_deref()
                    .and_then(|target| {
                        if target.is_dir() {
                            Some(target.to_path_buf())
                        } else {
                            target
                                .parent()
                                .filter(|parent| parent.is_dir())
                                .map(Path::to_path_buf)
                        }
                    })
                    .unwrap_or(path);
                let path = if refreshing || path.is_dir() {
                    path
                } else {
                    dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"))
                };
                let entries = if branch {
                    list_directory_branch(
                        &path,
                        &branch_roots,
                        show_hidden,
                        field,
                        order,
                        dirs_first,
                    )
                } else {
                    list_directory(&path, show_hidden, field, order, dirs_first)
                };
                let disk = entries.as_ref().ok().and_then(|_| disk_space(&path));
                LoadedDirectory {
                    path,
                    entries,
                    disk,
                    field,
                    order,
                }
        });
        self.initial_listing = if refreshing {
            InitialListing::Refreshing(worker)
        } else {
            InitialListing::Loading(worker)
        };
    }

    pub fn listing_pending(&self) -> bool {
        matches!(
            self.initial_listing,
            InitialListing::Unloaded | InitialListing::Loading(_)
        )
    }

    pub fn poll_listing(&mut self, dirs_first: bool) {
        let (worker, refreshing) = match &self.initial_listing {
            InitialListing::Loading(worker) => (worker, false),
            InitialListing::Refreshing(worker) => (worker, true),
            _ => return,
        };
        let mut loaded = match worker.try_recv() {
            Ok(loaded) => loaded,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                self.initial_listing = InitialListing::Ready;
                self.last_error = Some("Directory loading stopped unexpectedly.".into());
                return;
            }
        };
        let cursor_name = if refreshing {
            self.current_entry().map(|entry| entry.name.clone())
        } else {
            None
        };
        self.initial_listing = InitialListing::Ready;
        if self.current_dir != loaded.path {
            if self.open_path.is_some() {
                self.history_back.push(self.current_dir.clone());
                self.history_forward.clear();
            } else {
                self.locked_root.clone_from(&loaded.path);
            }
            self.current_dir = loaded.path;
        }
        self.open_path = None;
        if loaded.entries.is_err() {
            self.archive_ctx = None;
        }
        if (loaded.field, loaded.order) != (self.sort_field, self.sort_order) {
            if let Ok(entries) = &mut loaded.entries {
                sort_entries(entries, self.sort_field, self.sort_order, dirs_first);
            }
        }
        self.apply_listing(loaded.entries, loaded.disk);
        self.update_listing_state();
        if let Some(name) = self.listing_focus.take() {
            self.focus_by_name(&name);
        } else if let Some(name) = cursor_name {
            let scroll = self.scroll_to_cursor;
            self.focus_by_name(&name);
            self.scroll_to_cursor = scroll;
        }
    }

    pub fn title(&self, lang: crate::i18n::Lang) -> String {
        if let Some(ref remote) = self.remote_ctx {
            return display_filename(&remote.label).into_owned();
        }
        if self.archive_ctx.is_none() && self.search_results.is_some() {
            return crate::i18n::tr(lang, "Search results").to_string();
        }
        if let Some(ref arc) = self.archive_ctx {
            let name = arc
                .archive_path
                .file_name()
                .map(|s| display_filename(&s.to_string_lossy()).into_owned())
                .unwrap_or_else(|| "archive".to_string());
            return format!("[{}]", name);
        }
        self.current_dir
            .file_name()
            .map(|s| display_filename(&s.to_string_lossy()).into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "/".to_string())
    }

    pub fn display_path(&self, lang: crate::i18n::Lang) -> String {
        if let Some(ref remote) = self.remote_ctx {
            return display_filename(&format!("{} :: {}", remote.label, remote.cwd)).into_owned();
        }
        if self.archive_ctx.is_none() && self.search_results.is_some() {
            return format!(
                "{} [{}]",
                display_path(&self.current_dir),
                crate::i18n::tr(lang, "Search results")
            );
        }
        if let Some(ref arc) = self.archive_ctx {
            if arc.inner_dir.is_empty() {
                format!("{}::/", display_path(&arc.archive_path))
            } else {
                format!(
                    "{}::/{}",
                    display_path(&arc.archive_path),
                    display_filename(&arc.inner_dir)
                )
            }
        } else {
            display_path(&self.current_dir)
        }
    }

    pub fn set_remote_listing(
        &mut self,
        ctx: RemoteContext,
        remote_entries: Vec<FtpEntry>,
        dirs_first: bool,
    ) {
        self.open_path = None;
        self.listing_focus = None;
        self.last_error = None;
        self.archive_ctx = None;
        self.search_results = None;
        self.branch_view = false;
        self.branch_roots.clear();
        self.initial_listing = InitialListing::Ready;
        self.disk_space = None;

        let mut list = Vec::with_capacity(remote_entries.len() + 1);
        if ctx.cwd != "/" {
            list.push(FileEntry::parent_entry(PathBuf::from("..")));
        }
        let mut items: Vec<FileEntry> = remote_entries
            .into_iter()
            .map(|e| {
                let (stem, extension) = if e.is_dir {
                    (e.name.clone(), String::new())
                } else {
                    split_stem_ext(&e.name)
                };
                let is_archive = !e.is_dir && is_supported_archive_path(Path::new(&e.name));
                FileEntry {
                    path: PathBuf::from(&e.name),
                    name: e.name,
                    stem,
                    extension,
                    is_dir: e.is_dir,
                    is_parent: false,
                    is_symlink: false,
                    is_hidden: false,
                    is_archive,
                    size: e.size,
                    calculated_dir_size: None,
                    modified: None,
                    permissions_str: if e.is_dir {
                        "drwxr-xr-x".to_string()
                    } else {
                        "-rw-r--r--".to_string()
                    },
                }
            })
            .collect();
        sort_entries(&mut items, self.sort_field, self.sort_order, dirs_first);
        list.extend(items);

        self.remote_ctx = Some(ctx);
        self.entries = list;
        self.selected.clear();
        self.filter_text.clear();
        self.cursor = 0;
        self.scroll_to_cursor = true;
        self.update_listing_state();
    }

    pub fn exit_remote(&mut self, show_hidden: bool, dirs_first: bool) {
        if self.remote_ctx.take().is_some() {
            self.selected.clear();
            self.filter_text.clear();
            self.cursor = 0;
            self.refresh(show_hidden, dirs_first);
        }
    }

    pub fn refresh(&mut self, show_hidden: bool, dirs_first: bool) {
        self.open_path = None;
        self.listing_focus = None;
        self.last_error = None;
        if self.remote_ctx.is_some() {
            return;
        }
        if self.archive_ctx.is_some() || self.branch_view {
            self.initial_listing = InitialListing::Unloaded;
            return;
        }
        self.initial_listing = InitialListing::Ready;
        let listing = if let Some(paths) = &self.search_results {
            let mut entries = vec![FileEntry::parent_entry(self.current_dir.clone())];
            for path in paths {
                if let Some(mut entry) = FileEntry::from_path(path) {
                    if let Ok(relative) = path.strip_prefix(&self.current_dir) {
                        let name = relative.to_string_lossy().into_owned();
                        entry.stem = if entry.extension.is_empty() {
                            name.clone()
                        } else {
                            name[..name.len() - entry.extension.len() - 1].to_string()
                        };
                        entry.name = name;
                    }
                    entries.push(entry);
                }
            }
            sort_entries(&mut entries, self.sort_field, self.sort_order, dirs_first);
            Ok(entries)
        } else {
            list_directory(
                &self.current_dir,
                show_hidden,
                self.sort_field,
                self.sort_order,
                dirs_first,
            )
        };
        let disk = listing
            .as_ref()
            .ok()
            .and_then(|_| disk_space(&self.current_dir));
        self.apply_listing(listing, disk);
        self.update_listing_state();
    }

    fn apply_listing(&mut self, listing: Result<Vec<FileEntry>, String>, disk: Option<DiskSpace>) {
        self.disk_space = disk;
        match listing {
            Ok(entries) => {
                self.entries = entries;
                self.last_error = None;
            }
            Err(error) => {
                self.entries.clear();
                self.last_error = Some(error);
            }
        }
    }

    fn update_listing_state(&mut self) {
        self.totals = self.entries.iter().filter(|entry| !entry.is_parent).fold(
            (0usize, 0usize, 0u64),
            |(dirs, files, bytes), entry| {
                if entry.is_dir {
                    (dirs + 1, files, bytes)
                } else {
                    (dirs, files + 1, bytes.saturating_add(entry.size))
                }
            },
        );
        self.visible.get_mut().take();

        // Retain only selections that still exist
        if !self.selected.is_empty() {
            let valid_names: HashSet<&str> = self.entries.iter().map(|e| e.name.as_str()).collect();
            self.selected.retain(|n| valid_names.contains(n.as_str()));
        }

        let vis_len = self.visible_indices().len();
        if vis_len == 0 {
            self.cursor = 0;
        } else if self.cursor >= vis_len {
            self.cursor = vis_len - 1;
        }
    }

    pub fn visible_indices(&self) -> Rc<[usize]> {
        let pattern = self.filter_text.trim();
        let mut cache = self.visible.borrow_mut();
        let filter = cache.get_or_insert_with(|| self.filter_indices(pattern));
        if filter.pattern != pattern {
            *filter = self.filter_indices(pattern);
        }
        Rc::clone(&filter.indices)
    }

    fn filter_indices(&self, pattern: &str) -> FileFilter {
        let matcher = NamePattern::new(pattern);
        let indices = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.is_parent || matcher.matches(&entry.name))
            .map(|(index, _)| index)
            .collect();
        FileFilter {
            pattern: pattern.to_string(),
            indices,
        }
    }

    pub fn update_filter_cursor(&mut self) {
        self.cursor = self
            .cursor
            .min(self.visible_indices().len().saturating_sub(1));
        self.scroll_to_cursor = true;
    }

    pub fn select_range(&mut self, from: usize, to: usize) {
        self.set_range_selection(from, to, true);
    }

    pub(super) fn set_range_selection(&mut self, from: usize, to: usize, selected: bool) {
        let visible = self.visible_indices();
        for entry in visible
            .iter()
            .take(from.max(to).saturating_add(1))
            .skip(from.min(to))
        {
            let entry = &self.entries[*entry];
            if !entry.is_parent {
                if selected {
                    self.selected.insert(entry.name.clone());
                } else {
                    self.selected.remove(&entry.name);
                }
            }
        }
    }

    pub fn current_entry(&self) -> Option<&FileEntry> {
        if self.listing_pending() {
            return None;
        }
        let vis = self.visible_indices();
        let idx = *vis.get(self.cursor)?;
        self.entries.get(idx)
    }

    /// Return selected local paths (or the entry under cursor if nothing is explicitly selected).
    /// Returns empty when browsing a virtual archive or remote session.
    pub fn target_paths(&self) -> Vec<PathBuf> {
        if self.archive_ctx.is_some() || self.remote_ctx.is_some() {
            return Vec::new();
        }
        self.target_entries()
            .into_iter()
            .map(|entry| entry.path.clone())
            .collect()
    }

    pub(super) fn drag_paths(&self, row: usize) -> Vec<PathBuf> {
        if self.archive_ctx.is_some() || self.remote_ctx.is_some() || self.listing_pending() {
            return Vec::new();
        }
        let visible = self.visible_indices();
        let Some(entry) = visible.get(row).and_then(|index| self.entries.get(*index)) else {
            return Vec::new();
        };
        if entry.is_parent {
            Vec::new()
        } else if self.selected.contains(&entry.name) {
            self.target_paths()
        } else {
            vec![entry.path.clone()]
        }
    }

    pub(super) fn local_drop_dir(&self) -> Option<&Path> {
        (self.archive_ctx.is_none()
            && self.remote_ctx.is_none()
            && self.search_results.is_none()
            && !self.listing_pending())
        .then_some(self.current_dir.as_path())
    }

    pub(super) fn target_entries(&self) -> Vec<&FileEntry> {
        if self.listing_pending() {
            return Vec::new();
        }
        if !self.selected.is_empty() {
            let selected: Vec<_> = self
                .entries
                .iter()
                .filter(|entry| !entry.is_parent && self.selected.contains(&entry.name))
                .collect();
            if self.search_results.is_some() {
                let dirs: HashSet<_> = selected
                    .iter()
                    .filter(|entry| entry.is_dir && !entry.is_symlink)
                    .map(|entry| entry.path.as_path())
                    .collect();
                return selected
                    .into_iter()
                    .filter(|entry| {
                        !entry
                            .path
                            .ancestors()
                            .skip(1)
                            .any(|ancestor| dirs.contains(ancestor))
                    })
                    .collect();
            }
            return selected;
        }
        if let Some(e) = self.current_entry() {
            if !e.is_parent {
                return vec![e];
            }
        }
        Vec::new()
    }

    pub fn navigate_to(&mut self, dir: PathBuf, show_hidden: bool, dirs_first: bool) {
        if !dir.is_dir() {
            return;
        }
        if self.archive_ctx.is_none() && self.current_dir != dir {
            self.history_back.push(self.current_dir.clone());
            self.history_forward.clear();
        }
        self.archive_ctx = None;
        self.remote_ctx = None;
        self.search_results = None;
        if self.current_dir != dir && !self.branch_roots.is_empty() {
            self.branch_roots.clear();
            self.branch_view = false;
        }
        self.current_dir = dir;
        self.selected.clear();
        self.filter_text.clear();
        self.cursor = 0;
        self.scroll_to_cursor = true;
        self.refresh(show_hidden, dirs_first);
    }

    pub fn go_parent(&mut self, show_hidden: bool, dirs_first: bool) {
        if self.archive_ctx.is_none()
            && (self.search_results.is_some() || !self.branch_roots.is_empty())
        {
            self.search_results = None;
            self.branch_roots.clear();
            self.branch_view = false;
            self.selected.clear();
            self.cursor = 0;
            self.refresh(show_hidden, dirs_first);
            return;
        }
        if let Some(ref mut arc) = self.archive_ctx {
            if arc.inner_dir.is_empty() {
                let arc_name = arc
                    .archive_path
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned());
                self.archive_ctx = None;
                self.refresh(show_hidden, dirs_first);
                if let Some(name) = arc_name {
                    self.focus_by_name(&name);
                }
            } else {
                let prev = arc.inner_dir.clone();
                if let Some(slash) = arc.inner_dir.rfind('/') {
                    arc.inner_dir = arc.inner_dir[..slash].to_string();
                } else {
                    arc.inner_dir.clear();
                }
                self.refresh(show_hidden, dirs_first);
                if let Some(last) = prev.rsplit('/').next() {
                    self.focus_by_name(last);
                }
            }
            return;
        }

        let prev_name = self
            .current_dir
            .file_name()
            .map(|s| s.to_string_lossy().into_owned());
        if let Some(parent) = self.current_dir.parent().map(|p| p.to_path_buf()) {
            self.navigate_to(parent, show_hidden, dirs_first);
            if let Some(name) = prev_name {
                self.focus_by_name(&name);
            }
        }
    }

    pub fn go_back(&mut self, show_hidden: bool, dirs_first: bool) {
        if let Some(prev) = self.history_back.pop() {
            self.history_forward.push(self.current_dir.clone());
            self.archive_ctx = None;
            self.search_results = None;
            if !self.branch_roots.is_empty() {
                self.branch_roots.clear();
                self.branch_view = false;
            }
            self.current_dir = prev;
            self.selected.clear();
            self.cursor = 0;
            self.refresh(show_hidden, dirs_first);
        }
    }

    pub fn go_forward(&mut self, show_hidden: bool, dirs_first: bool) {
        if let Some(next) = self.history_forward.pop() {
            self.history_back.push(self.current_dir.clone());
            self.archive_ctx = None;
            self.search_results = None;
            if !self.branch_roots.is_empty() {
                self.branch_roots.clear();
                self.branch_view = false;
            }
            self.current_dir = next;
            self.selected.clear();
            self.cursor = 0;
            self.refresh(show_hidden, dirs_first);
        }
    }

    /// Enter directory, archive, or return file path / archive member to open externally.
    pub fn activate_current(&mut self, show_hidden: bool, dirs_first: bool) -> Option<ActivatedEntry> {
        let entry = self.current_entry()?.clone();
        if let Some(ref remote) = self.remote_ctx {
            if entry.is_parent {
                return Some(ActivatedEntry::RemoteDir {
                    connection_id: remote.connection_id,
                    target: "..".to_string(),
                });
            }
            if entry.is_dir {
                return Some(ActivatedEntry::RemoteDir {
                    connection_id: remote.connection_id,
                    target: entry.name,
                });
            }
            return Some(ActivatedEntry::RemoteFile {
                connection_id: remote.connection_id,
                name: entry.name,
            });
        }
        if entry.is_parent {
            self.go_parent(show_hidden, dirs_first);
            return None;
        }
        if let Some(ref mut arc) = self.archive_ctx {
            if entry.is_dir {
                arc.inner_dir = entry.path.to_string_lossy().into_owned();
                self.cursor = 0;
                self.refresh(show_hidden, dirs_first);
                return None;
            }
            return Some(ActivatedEntry::ArchiveFile {
                archive_path: arc.archive_path.clone(),
                internal_path: entry.path.to_string_lossy().into_owned(),
                name: entry.name,
            });
        }
        if entry.is_dir {
            self.navigate_to(entry.path, show_hidden, dirs_first);
            return None;
        }
        if is_supported_archive_path(&entry.path) {
            self.branch_view = false;
            self.archive_ctx = Some(ArchiveContext {
                archive_path: entry.path,
                inner_dir: String::new(),
            });
            self.selected.clear();
            self.cursor = 0;
            self.refresh(show_hidden, dirs_first);
            return None;
        }
        Some(ActivatedEntry::LocalFile(entry.path))
    }

    pub fn focus_by_name(&mut self, name: &str) {
        if self.listing_pending() {
            self.listing_focus = Some(name.to_string());
            return;
        }
        let vis = self.visible_indices();
        for (vis_pos, &entry_idx) in vis.iter().enumerate() {
            if self.entries[entry_idx].name == name {
                self.cursor = vis_pos;
                self.scroll_to_cursor = true;
                break;
            }
        }
    }

    /// Total Commander Space/Insert behavior: toggle selection, calculate dir size, and advance cursor.
    pub fn toggle_select_current(&mut self, ctx: &egui::Context, advance: bool) {
        let vis = self.visible_indices();
        let Some(&entry_idx) = vis.get(self.cursor) else {
            return;
        };
        let is_parent = self.entries[entry_idx].is_parent;
        if !is_parent {
            let name = self.entries[entry_idx].name.clone();
            if self.selected.contains(&name) {
                self.selected.remove(&name);
            } else {
                self.selected.insert(name);
                if self.entries[entry_idx].is_dir
                    && self.archive_ctx.is_none()
                    && self.entries[entry_idx].calculated_dir_size.is_none()
                {
                    self.queue_dir_size(ctx, self.entries[entry_idx].path.clone());
                }
            }
        }
        if advance && self.cursor + 1 < vis.len() {
            self.cursor += 1;
            self.scroll_to_cursor = true;
        }
    }

    pub fn select_all(&mut self) {
        self.selected.clear();
        for &idx in self.visible_indices().iter() {
            let e = &self.entries[idx];
            if !e.is_parent {
                self.selected.insert(e.name.clone());
            }
        }
    }

    pub fn unselect_all(&mut self) {
        self.selected.clear();
    }

    pub fn invert_selection(&mut self) {
        for &idx in self.visible_indices().iter() {
            let e = &self.entries[idx];
            if e.is_parent {
                continue;
            }
            if self.selected.contains(&e.name) {
                self.selected.remove(&e.name);
            } else {
                self.selected.insert(e.name.clone());
            }
        }
    }

    pub fn select_by_pattern(&mut self, pattern: &str, select: bool) {
        let matcher = NamePattern::new(pattern);
        for &idx in self.visible_indices().iter() {
            let e = &self.entries[idx];
            if e.is_parent {
                continue;
            }
            if matcher.matches(&e.name) {
                if select {
                    self.selected.insert(e.name.clone());
                } else {
                    self.selected.remove(&e.name);
                }
            }
        }
    }

    pub fn set_sort(&mut self, field: SortField, dirs_first: bool) {
        if self.sort_field == field {
            self.sort_order = self.sort_order.toggle();
        } else {
            self.sort_field = field;
            self.sort_order = SortOrder::Ascending;
        }
        let focused = self.current_entry().map(|entry| entry.name.clone());
        sort_entries(
            &mut self.entries,
            self.sort_field,
            self.sort_order,
            dirs_first,
        );
        self.visible.get_mut().take();
        if let Some(name) = focused {
            self.focus_by_name(&name);
        }
    }

    pub fn calc_current_dir_size(&mut self, ctx: &egui::Context) {
        let vis = self.visible_indices();
        if let Some(&idx) = vis.get(self.cursor) {
            if self.entries[idx].is_dir
                && !self.entries[idx].is_parent
                && self.archive_ctx.is_none()
            {
                self.queue_dir_size(ctx, self.entries[idx].path.clone());
            }
        }
    }

    fn queue_dir_size(&mut self, ctx: &egui::Context, path: PathBuf) {
        if self
            .pending_sizes
            .iter()
            .any(|(pending, _)| *pending == path)
        {
            return;
        }
        let directory = path.clone();
        let worker = super::startup::background(ctx, "folder size", move || {
            calculate_dir_size(&directory).0
        });
        self.pending_sizes.push((path, worker));
    }

    pub(super) fn size_pending(&self) -> bool {
        !self.pending_sizes.is_empty()
    }

    fn poll_dir_sizes(&mut self) {
        self.pending_sizes
            .retain(|(path, worker)| match worker.try_recv() {
                Ok(bytes) => {
                    if let Some(entry) = self.entries.iter_mut().find(|entry| entry.path == *path) {
                        entry.calculated_dir_size = Some(bytes);
                    }
                    false
                }
                Err(TryRecvError::Disconnected) => false,
                Err(TryRecvError::Empty) => true,
            });
    }

    pub fn set_view_mode(&mut self, mode: PaneViewMode) {
        self.view_mode = mode;
    }

    pub fn show_partial_branch(&mut self, show_hidden: bool, dirs_first: bool) -> bool {
        let roots: Vec<_> = self
            .target_paths()
            .into_iter()
            .filter(|path| path.is_dir() && !path.is_symlink())
            .collect();
        if roots.is_empty() {
            return false;
        }
        self.branch_roots = roots;
        self.search_results = None;
        self.branch_view = true;
        self.selected.clear();
        self.cursor = 0;
        self.scroll_to_cursor = true;
        self.refresh(show_hidden, dirs_first);
        true
    }

    /// Toggle Total Commander's flat branch view (all files in subdirectories).
    pub fn toggle_branch_view(&mut self, show_hidden: bool, dirs_first: bool) {
        self.branch_roots.clear();
        self.search_results = None;
        if self.archive_ctx.is_some() {
            self.branch_view = false;
        } else {
            self.branch_view = !self.branch_view;
        }
        self.cursor = 0;
        self.scroll_to_cursor = true;
        self.refresh(show_hidden, dirs_first);
    }

    /// Remember the current selection before a destructive operation.
    pub fn snapshot_selection(&mut self) {
        self.last_selection_snapshot = Some(self.selected.clone());
    }

    /// Restore the selection captured before the last destructive operation (TC `Num /`).
    pub fn restore_selection(&mut self) -> usize {
        let Some(snapshot) = self.last_selection_snapshot.take() else {
            return 0;
        };
        let valid: HashSet<String> = self
            .entries
            .iter()
            .filter(|e| !e.is_parent)
            .map(|e| e.name.clone())
            .collect();
        let restored: HashSet<String> =
            snapshot.into_iter().filter(|n| valid.contains(n)).collect();
        let count = restored.len();
        self.selected = restored;
        count
    }

    /// Select a set of entry names (used by duplicate finder and selection files).
    pub fn select_names(&mut self, names: &[String]) -> usize {
        let valid: HashSet<&str> = self
            .entries
            .iter()
            .filter(|e| !e.is_parent)
            .map(|e| e.name.as_str())
            .collect();
        let mut count = 0usize;
        for name in names {
            if valid.contains(name.as_str()) && self.selected.insert(name.clone()) {
                count += 1;
            }
        }
        count
    }

    pub fn save_selection_to(&self, path: &Path) -> Result<usize, String> {
        let mut names: Vec<&String> = self.selected.iter().collect();
        names.sort();
        let mut text = String::new();
        for name in &names {
            text.push_str(name);
            text.push('\n');
        }
        fs::write(path, text).map_err(|e| format!("Write {}: {}", path.display(), e))?;
        Ok(names.len())
    }

    pub fn load_selection_from(&mut self, path: &Path) -> Result<usize, String> {
        let text =
            fs::read_to_string(path).map_err(|e| format!("Read {}: {}", path.display(), e))?;
        let valid: HashSet<String> = self
            .entries
            .iter()
            .filter(|e| !e.is_parent)
            .map(|e| e.name.clone())
            .collect();
        let mut selected = HashSet::new();
        for line in text.lines() {
            let name = line.trim();
            if !name.is_empty() && valid.contains(name) {
                selected.insert(name.to_string());
            }
        }
        let count = selected.len();
        self.selected = selected;
        Ok(count)
    }

    pub fn stats(&self) -> (usize, usize, u64, usize, u64) {
        let (dirs, files, bytes) = self.totals;
        if self.selected.is_empty() {
            return (dirs, files, bytes, 0, 0);
        }
        let (selected, selected_bytes) = self
            .entries
            .iter()
            .filter(|entry| !entry.is_parent && self.selected.contains(&entry.name))
            .fold((0, 0u64), |(count, size), entry| {
                (
                    count + 1,
                    size.saturating_add(entry.calculated_dir_size.unwrap_or(entry.size)),
                )
            });
        (dirs, files, bytes, selected, selected_bytes)
    }

    pub fn to_saved(&self) -> SavedTab {
        SavedTab {
            path: if self.locked {
                self.locked_root.clone()
            } else {
                self.current_dir.clone()
            },
            locked: self.locked,
            sort_field: self.sort_field,
            sort_order: self.sort_order,
            view_mode: self.view_mode,
            branch_view: self.branch_view && self.branch_roots.is_empty(),
        }
    }
}

#[derive(Debug)]
enum WatchRegistration {
    Opening(Receiver<Option<notify::RecommendedWatcher>>),
    Watching { _watcher: notify::RecommendedWatcher },
    Polling { next: Instant },
}

#[derive(Debug)]
struct DirectoryWatch {
    tab: usize,
    path: PathBuf,
    mode: RecursiveMode,
    changed: Arc<AtomicBool>,
    registration: WatchRegistration,
}

impl DirectoryWatch {
    fn new(ctx: &egui::Context, tab: usize, path: PathBuf, mode: RecursiveMode) -> Self {
        let changed = Arc::new(AtomicBool::new(true));
        let on_change = changed.clone();
        let repaint = ctx.clone();
        let watch_path = path.clone();
        let worker = super::startup::background(ctx, "folder watch", move || {
            notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
                if result.is_err()
                    || result.is_ok_and(|event| !event.kind.is_access() || event.need_rescan())
                {
                    on_change.store(true, Ordering::Relaxed);
                    repaint.request_repaint();
                }
            })
            .and_then(|mut watcher| {
                watcher.watch(&watch_path, mode)?;
                Ok(watcher)
            })
            .ok()
        });
        Self {
            tab,
            path,
            mode,
            changed,
            registration: WatchRegistration::Opening(worker),
        }
    }

    fn take_change(&mut self, ctx: &egui::Context) -> bool {
        if let WatchRegistration::Opening(worker) = &self.registration {
            self.registration = match worker.try_recv() {
                Ok(Some(watcher)) => WatchRegistration::Watching { _watcher: watcher },
                Err(TryRecvError::Empty) => return false,
                _ => WatchRegistration::Polling { next: Instant::now() },
            };
        }
        if let WatchRegistration::Polling { next } = &mut self.registration {
            // Some filesystems cannot register native watches. Keep their listings current too.
            let now = Instant::now();
            let due = now >= *next;
            if due {
                *next = now + Duration::from_secs(2);
            }
            ctx.request_repaint_after(next.saturating_duration_since(now));
            return due;
        }
        self.changed.swap(false, Ordering::Relaxed)
    }
}

#[derive(Debug)]
pub struct PaneState {
    pub tabs: Vec<TabState>,
    pub active_tab: usize,
    watch: Option<DirectoryWatch>,
}

impl PaneState {
    pub fn from_saved(saved: &[SavedTab], active: usize) -> Self {
        let mut tabs: Vec<_> = saved
            .iter()
            .map(|saved| {
                let mut tab = TabState::unloaded(
                    saved.path.clone(),
                    saved.sort_field,
                    saved.sort_order,
                    saved.locked,
                );
                tab.view_mode = saved.view_mode;
                tab.branch_view = saved.branch_view;
                tab
            })
            .collect();
        if tabs.is_empty() {
            tabs.push(TabState::unloaded(
                dirs::home_dir().unwrap_or_else(|| PathBuf::from("/")),
                SortField::Name,
                SortOrder::Ascending,
                false,
            ));
        }
        Self {
            active_tab: active.min(tabs.len() - 1),
            tabs,
            watch: None,
        }
    }

    pub fn poll_active(&mut self, ctx: &egui::Context, show_hidden: bool, dirs_first: bool) {
        let tab = self.tab_mut();
        tab.start_listing(ctx, show_hidden, dirs_first);
        tab.poll_listing(dirs_first);
        tab.poll_dir_sizes();

        let index = self.active_tab;
        let tab = &mut self.tabs[index];
        if tab.remote_ctx.is_some()
            || tab.archive_ctx.is_some()
            || tab.search_results.is_some()
            || tab.open_path.is_some()
        {
            self.watch = None;
            return;
        }
        if !matches!(tab.initial_listing, InitialListing::Ready) {
            return;
        }
        let mode = if tab.branch_view {
            RecursiveMode::Recursive
        } else {
            RecursiveMode::NonRecursive
        };
        if self.watch.as_ref().is_none_or(|watch| {
            watch.tab != index || watch.path != tab.current_dir || watch.mode != mode
        }) {
            self.watch = Some(DirectoryWatch::new(ctx, index, tab.current_dir.clone(), mode));
        }
        if self
            .watch
            .as_mut()
            .is_some_and(|watch| watch.take_change(ctx))
        {
            tab.load_listing(ctx, show_hidden, dirs_first, true);
        }
    }

    pub fn tab(&self) -> &TabState {
        &self.tabs[self.active_tab]
    }

    pub fn tab_mut(&mut self) -> &mut TabState {
        &mut self.tabs[self.active_tab]
    }

    pub fn new_tab(&mut self, dir: &Path, show_hidden: bool, dirs_first: bool) {
        let sf = self.tab().sort_field;
        let so = self.tab().sort_order;
        let vm = self.tab().view_mode;
        let mut t = TabState::new(dir.to_path_buf(), sf, so, false, show_hidden, dirs_first);
        t.view_mode = vm;
        self.tabs.push(t);
        self.active_tab = self.tabs.len() - 1;
    }

    pub fn new_search_tab(
        &mut self,
        root: &Path,
        paths: Vec<PathBuf>,
        show_hidden: bool,
        dirs_first: bool,
    ) {
        let mut tab = TabState::new(
            root.to_path_buf(),
            SortField::Name,
            SortOrder::Ascending,
            false,
            show_hidden,
            dirs_first,
        );
        tab.search_results = Some(paths);
        tab.refresh(show_hidden, dirs_first);
        self.tabs.push(tab);
        self.active_tab = self.tabs.len() - 1;
    }

    /// Open a new tab that directly browses the contents of an archive.
    pub fn new_archive_tab(&mut self, archive_path: PathBuf, show_hidden: bool, dirs_first: bool) {
        let sf = self.tab().sort_field;
        let so = self.tab().sort_order;
        let parent = archive_path
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("/"));
        let mut t = TabState::unloaded(parent, sf, so, false);
        t.view_mode = PaneViewMode::List;
        t.branch_view = false;
        t.archive_ctx = Some(ArchiveContext {
            archive_path,
            inner_dir: String::new(),
        });
        t.cursor = 0;
        t.refresh(show_hidden, dirs_first);
        self.tabs.push(t);
        self.active_tab = self.tabs.len() - 1;
    }

    pub fn close_active_tab(&mut self) {
        self.close_tab(self.active_tab);
    }

    pub fn close_tab(&mut self, index: usize) -> bool {
        if self.tabs.len() <= 1 || self.tabs.get(index).is_none_or(|tab| tab.locked) {
            return false;
        }
        if index == self.active_tab {
            self.watch = None;
        }
        self.tabs.remove(index);
        if index < self.active_tab {
            self.active_tab -= 1;
        }
        self.active_tab = self.active_tab.min(self.tabs.len() - 1);
        true
    }

    pub fn refresh_all(&mut self, show_hidden: bool, dirs_first: bool) {
        for tab in &mut self.tabs {
            if tab.listing_pending() {
                tab.initial_listing = InitialListing::Unloaded;
            } else {
                tab.refresh(show_hidden, dirs_first);
            }
        }
    }
}

#[cfg(test)]
mod startup_tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn restores_only_the_active_saved_tab_until_another_is_opened() {
        let fixture = tempfile::tempdir().unwrap();
        let mut saved = Vec::new();
        for tab in 0..8 {
            let dir = fixture.path().join(tab.to_string());
            let nested = dir.join("nested");
            fs::create_dir_all(&nested).unwrap();
            for file in 0..150 {
                fs::write(nested.join(format!("{file}.txt")), b"x").unwrap();
            }
            saved.push(SavedTab {
                path: dir,
                locked: tab == 1,
                sort_field: SortField::Name,
                sort_order: SortOrder::Ascending,
                view_mode: PaneViewMode::List,
                branch_view: true,
            });
        }
        // Compare against the former eager startup, which listed every tab
        // and then listed branch tabs a second time with recursion.
        let start = Instant::now();
        for saved in &saved {
            let tab = TabState::new(
                saved.path.clone(),
                saved.sort_field,
                saved.sort_order,
                saved.locked,
                false,
                true,
            );
            let _ = list_directory_branch(
                &tab.current_dir,
                &[],
                false,
                tab.sort_field,
                tab.sort_order,
                true,
            );
        }
        let eager = start.elapsed();

        let start = Instant::now();
        let mut pane = PaneState::from_saved(&saved, 1);
        let deferred = start.elapsed();
        eprintln!("8 saved branch tabs: eager scan {eager:?}, deferred restore {deferred:?}");
        assert!(pane.tabs.iter().all(|tab| tab.entries.is_empty()));

        let ctx = egui::Context::default();
        wait_for_active(&mut pane, &ctx);
        assert_eq!(pane.tab().entries.len(), 151); // Includes the parent row.
        assert_eq!(pane.tab().locked_root, saved[1].path);
        assert!(pane.tabs[2].entries.is_empty());

        pane.active_tab = 2;
        wait_for_active(&mut pane, &ctx);
        assert_eq!(pane.tab().entries.len(), 151);
    }

    fn wait_for_active(pane: &mut PaneState, ctx: &egui::Context) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while pane.tab().listing_pending() {
            assert!(
                Instant::now() < deadline,
                "background listing did not finish"
            );
            pane.poll_active(ctx, false, true);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn native_folder_changes_refresh_entries_and_keep_the_cursor_on_its_file() {
        let fixture = tempfile::tempdir().unwrap();
        let file = fixture.path().join("b.txt");
        fs::write(&file, b"b").unwrap();
        let mut pane = PaneState::from_saved(&[], 0);
        pane.tab_mut().navigate_to(fixture.path().into(), false, true);
        let ctx = egui::Context::default();
        let wait = |pane: &mut PaneState, condition: &dyn Fn(&TabState) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                pane.poll_active(&ctx, false, true);
                let watching = pane.watch.as_ref().is_some_and(|watch| {
                    matches!(watch.registration, WatchRegistration::Watching { .. })
                });
                if watching && matches!(pane.tab().initial_listing, InitialListing::Ready)
                    && condition(pane.tab())
                {
                    break;
                }
                assert!(Instant::now() < deadline, "folder changes did not reach the listing");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        wait(&mut pane, &|_| true);
        pane.tab_mut().focus_by_name("b.txt");
        pane.tab_mut().selected.insert("b.txt".into());

        let new_file = fixture.path().join("a.txt");
        fs::write(&new_file, b"a").unwrap();
        wait(&mut pane, &|tab| tab.entries.iter().any(|entry| entry.path == new_file));
        assert_eq!(pane.tab().current_entry().unwrap().path, file);
        assert!(pane.tab().selected.contains("b.txt"));

        fs::write(&file, b"longer").unwrap();
        wait(&mut pane, &|tab| tab.current_entry().is_some_and(|entry| entry.size == 6));
        let renamed = fixture.path().join("c.txt");
        fs::rename(&new_file, &renamed).unwrap();
        wait(&mut pane, &|tab| tab.entries.iter().any(|entry| entry.path == renamed)
            && tab.entries.iter().all(|entry| entry.path != new_file));
        fs::remove_file(&file).unwrap();
        wait(&mut pane, &|tab| !tab.selected.contains("b.txt"));
        assert!(pane.tab().entries.iter().all(|entry| entry.path != file));
    }

    #[test]
    fn archive_listing_restores_requested_focus_after_loading() {
        let fixture = tempfile::tempdir().unwrap();
        let source = fixture.path().join("sample.txt");
        let archive_path = fixture.path().join("sample.zip");
        fs::write(&source, b"archive entry").unwrap();
        archive::pack_files(&[source], &archive_path, archive::ArchiveFormat::Zip).unwrap();

        let mut pane = PaneState::from_saved(&[], 0);
        pane.new_archive_tab(archive_path, false, true);
        pane.tab_mut().focus_by_name("sample.txt");
        assert!(pane.tab().listing_pending());
        assert!(pane.tab().current_entry().is_none());

        wait_for_active(&mut pane, &egui::Context::default());
        assert_eq!(pane.tab().current_entry().unwrap().name, "sample.txt");
    }

    #[test]
    fn tab_title_and_display_path_compose_decomposed_hangul() {
        let nfd_folder = "\u{1111}\u{1169}\u{11af}\u{1103}\u{1165}"; // "폴더" in NFD
        let nfd_archive = "\u{110b}\u{1161}\u{11b8}\u{110e}\u{116e}\u{11a8}.zip"; // "압축.zip" in NFD
        let nfd_inner = "\u{1102}\u{1162}\u{1107}\u{116e}"; // "내부" in NFD

        let mut tab = TabState::unloaded(
            PathBuf::from(format!("/tmp/{}", nfd_folder)),
            SortField::Name,
            SortOrder::Ascending,
            false,
        );
        assert_eq!(tab.title(crate::i18n::Lang::Ko), "폴더");
        assert_eq!(tab.display_path(crate::i18n::Lang::Ko), "/tmp/폴더");

        tab.archive_ctx = Some(ArchiveContext {
            archive_path: PathBuf::from(format!("/tmp/{}/{}", nfd_folder, nfd_archive)),
            inner_dir: nfd_inner.to_string(),
        });
        assert_eq!(tab.title(crate::i18n::Lang::Ko), "[압축.zip]");
        assert_eq!(
            tab.display_path(crate::i18n::Lang::Ko),
            "/tmp/폴더/압축.zip::/내부"
        );
    }
}
