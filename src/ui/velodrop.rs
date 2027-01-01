//! "Send with VeloDrop" dialog: nearby-device sending on top of the
//! VeloDrop daemon's file IPC (`~/.velodrop/`), plus approval of incoming
//! transfers. Actual sends and daemon control go through the `velodrop`
//! CLI on background threads so the dialog never freezes.

use crate::core::fs_entry::format_size;
use crate::core::velodrop::{
    daemon_action, daemon_status, find_cli, now_secs, peer_is_fresh, read_config, read_peers,
    read_pending, received_dir, send_files, velodrop_home, write_decision, DaemonStatus, PeerInfo,
    PendingRequest,
};
use crate::i18n::{message, tr, Lang};
use crate::platform::macos_bridge;
use crate::ui::dialogs::dialog_window;
use egui::{Context, RichText};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

pub struct VeloDropDialog {
    files: Vec<PathBuf>,
    home: PathBuf,
    downloads: PathBuf,
    device_name: String,
    cli: Option<PathBuf>,
    peers: Vec<PeerInfo>,
    pending: Vec<PendingRequest>,
    daemon: DaemonStatus,
    manual_target: String,
    status: String,
    error: Option<String>,
    busy: Option<Receiver<Result<String, String>>>,
    refreshed_at: Instant,
}

impl VeloDropDialog {
    pub fn new(files: Vec<PathBuf>, cli_path: &str, last_target: &str) -> Self {
        let home = velodrop_home();
        let config = read_config(&home);
        let downloads = received_dir(&home, &config);
        let daemon = daemon_status(&home);
        let mut dialog = Self {
            files,
            home,
            downloads,
            device_name: config.device_name.clone(),
            cli: find_cli(cli_path),
            peers: Vec::new(),
            pending: Vec::new(),
            daemon,
            manual_target: last_target.to_string(),
            status: String::new(),
            error: None,
            busy: None,
            refreshed_at: Instant::now(),
        };
        dialog.refresh();
        dialog
    }

    /// The recipient that a Send would use right now: the typed target, or
    /// the selected peer name mirrored into the text field on click.
    pub fn effective_target(&self) -> String {
        self.manual_target.trim().to_string()
    }

    fn refresh(&mut self) {
        self.peers = read_peers(&self.home);
        self.pending = read_pending(&self.home);
        self.daemon = daemon_status(&self.home);
        if self.daemon.device_name.is_empty() {
            self.device_name = read_config(&self.home).device_name;
        } else {
            self.device_name = self.daemon.device_name.clone();
        }
        self.refreshed_at = Instant::now();
    }

    fn start_op(
        &mut self,
        ctx: &Context,
        working: String,
        op: impl FnOnce() -> Result<String, String> + Send + 'static,
    ) {
        let (sender, receiver) = mpsc::channel();
        self.busy = Some(receiver);
        self.error = None;
        self.status = working;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = sender.send(op());
            ctx.request_repaint();
        });
    }

    fn poll_busy(&mut self, ctx: &Context, lang: Lang) {
        let Some(receiver) = &self.busy else {
            return;
        };
        match receiver.try_recv() {
            Ok(Ok(text)) => {
                self.busy = None;
                self.error = None;
                self.status = if text.is_empty() {
                    tr(lang, "Done").to_string()
                } else {
                    text
                };
                self.refresh();
            }
            Ok(Err(error)) => {
                self.busy = None;
                self.error = Some(error);
                self.refresh();
            }
            Err(TryRecvError::Empty) => ctx.request_repaint(),
            Err(TryRecvError::Disconnected) => self.busy = None,
        }
    }

    fn decide(&mut self, id: &str, accept: bool, lang: Lang) {
        match write_decision(&self.home, id, accept) {
            Ok(_) => {
                self.error = None;
                self.status = message(
                    lang,
                    if accept {
                        "Accepted transfer {0}"
                    } else {
                        "Rejected transfer {0}"
                    },
                    &[id],
                );
            }
            Err(error) => self.error = Some(format!("{error}")),
        }
        self.refresh();
    }

    /// Returns `false` when the dialog was closed.
    pub fn show(&mut self, ctx: &Context, lang: Lang) -> bool {
        let t = |key| tr(lang, key);
        self.poll_busy(ctx, lang);
        if self.busy.is_none() && self.refreshed_at.elapsed() > Duration::from_secs(3) {
            self.refresh();
        }

        let mut open = true;
        let mut close_requested = false;
        dialog_window(ctx, t("Send with VeloDrop..."))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size([580.0, 520.0])
            .show(ctx, |ui| {
                ui.set_min_width(520.0);

                // --- daemon status / control -------------------------------
                ui.horizontal(|ui| {
                    ui.strong(t("VeloDrop daemon"));
                    let daemon_text = if self.daemon.running {
                        format!(
                            "{} (pid {}, port {})",
                            t("Running"),
                            self.daemon.pid.unwrap_or_default(),
                            self.daemon.port
                        )
                    } else if self.daemon.stale {
                        t("Stale daemon info").to_string()
                    } else {
                        t("Not running").to_string()
                    };
                    ui.label(daemon_text);
                    if !self.device_name.is_empty() {
                        ui.label(
                            RichText::new(format!("· {}", self.device_name))
                                .weak(),
                        );
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let cli_ok = self.cli.is_some() && self.busy.is_none();
                        if ui
                            .add_enabled(cli_ok && self.daemon.running, egui::Button::new(t("Stop daemon")))
                            .clicked()
                        {
                            if let Some(cli) = self.cli.clone() {
                                self.start_op(ctx, t("Working…").to_string(), move || {
                                    daemon_action(&cli, false)
                                });
                            }
                        }
                        if ui
                            .add_enabled(cli_ok && !self.daemon.running, egui::Button::new(t("Start daemon")))
                            .clicked()
                        {
                            if let Some(cli) = self.cli.clone() {
                                self.start_op(ctx, t("Working…").to_string(), move || {
                                    daemon_action(&cli, true)
                                });
                            }
                        }
                    });
                });
                match &self.cli {
                    Some(cli) => {
                        ui.label(
                            RichText::new(format!("CLI: {}", cli.display()))
                                .small()
                                .weak(),
                        );
                    }
                    None => {
                        ui.colored_label(
                            ui.visuals().error_fg_color,
                            t("VeloDrop CLI not found. Install VeloDrop, or set its path in Preferences > Connections."),
                        );
                    }
                }
                ui.separator();

                // --- files to send -----------------------------------------
                ui.strong(format!("{} ({})", t("Files to send"), self.files.len()));
                if self.files.is_empty() {
                    ui.label(RichText::new(t("No files selected.")).weak());
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt("velodrop_files")
                        .max_height(90.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            for path in &self.files {
                                let name = path
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| path.display().to_string());
                                ui.label(RichText::new(name).monospace().small())
                                    .on_hover_text(path.display().to_string());
                            }
                        });
                }

                // --- nearby devices ----------------------------------------
                ui.horizontal(|ui| {
                    ui.strong(t("Nearby devices"));
                    if ui.button(t("Refresh")).clicked() {
                        self.refresh();
                    }
                });
                if self.peers.is_empty() {
                    ui.label(
                        RichText::new(
                            t("No nearby VeloDrop devices found. Start VeloDrop on the other device (same network), then Refresh."),
                        )
                        .weak()
                        .small(),
                    );
                } else {
                    let now = now_secs();
                    let target_now = self.manual_target.trim().to_string();
                    let mut chosen: Option<String> = None;
                    for peer in &self.peers {
                        let addr = peer
                            .addrs
                            .first()
                            .cloned()
                            .unwrap_or_else(|| peer.host.clone());
                        let label = format!(
                            "{} · {} · {}:{}",
                            peer.name, peer.os, addr, peer.port
                        );
                        let selected = target_now.eq_ignore_ascii_case(&peer.name);
                        let fresh = peer_is_fresh(peer, now);
                        let text = if fresh {
                            label
                        } else {
                            format!("{label} ({})", t("last seen earlier"))
                        };
                        if ui.selectable_label(selected, text).clicked() {
                            chosen = Some(peer.name.clone());
                        }
                    }
                    if let Some(name) = chosen {
                        self.manual_target = name;
                    }
                }

                ui.horizontal(|ui| {
                    ui.label(t("Recipient"));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.manual_target)
                            .desired_width(250.0)
                            .hint_text(t("device name or ip:port")),
                    );
                    let can_send = self.cli.is_some()
                        && self.busy.is_none()
                        && !self.files.is_empty()
                        && !self.effective_target().is_empty();
                    if ui
                        .add_enabled(can_send, egui::Button::new(t("Send")))
                        .clicked()
                    {
                        if let (Some(cli), files) = (self.cli.clone(), self.files.clone()) {
                            let target = self.effective_target();
                            self.start_op(ctx, format!("{}…", t("Sending")), move || {
                                send_files(&cli, &target, &files)
                            });
                        }
                    }
                    if self.busy.is_some() {
                        ui.spinner();
                    }
                });
                ui.separator();

                // --- incoming transfers -------------------------------------
                ui.strong(t("Pending incoming transfers"));
                if self.pending.is_empty() {
                    ui.label(RichText::new(t("No transfers waiting for approval.")).weak());
                } else {
                    let mut decision: Option<(String, bool)> = None;
                    for req in &self.pending {
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label(format!(
                                    "{} · {} · {} file(s), {}",
                                    req.from_name,
                                    req.from_addr,
                                    req.files.len(),
                                    format_size(req.total_bytes)
                                ));
                                let names: Vec<String> =
                                    req.files.iter().map(|f| f.rel_path.clone()).collect();
                                ui.label(
                                    RichText::new(names.join(", ")).small().weak(),
                                );
                            });
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.button(t("Reject")).clicked() {
                                        decision = Some((req.id.clone(), false));
                                    }
                                    if ui.button(t("Approve")).clicked() {
                                        decision = Some((req.id.clone(), true));
                                    }
                                },
                            );
                        });
                    }
                    if let Some((id, accept)) = decision {
                        self.decide(&id, accept, lang);
                    }
                }

                // --- received files ------------------------------------------
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(t("Received files folder"));
                    ui.label(
                        RichText::new(self.downloads.display().to_string())
                            .small()
                            .weak(),
                    );
                    if ui.button(t("Open")).clicked() {
                        let _ = std::fs::create_dir_all(&self.downloads);
                        macos_bridge::open_with_default_app(&self.downloads);
                    }
                });

                if let Some(error) = &self.error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                } else if !self.status.is_empty() {
                    ui.label(RichText::new(&self.status).small());
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(t("Close")).clicked() {
                        close_requested = true;
                    }
                });
            });
        open && !close_requested
    }
}
