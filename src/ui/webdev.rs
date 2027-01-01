//! Web Development dialog: project detection for the active folder,
//! package.json script / install execution with a live output log, and a
//! loopback static preview server. The running server and command session
//! live in the app (not in this dialog) so they keep working after the
//! dialog is closed; reopening the dialog shows their current state.

use crate::core::webdev::{
    detect_project, git_branch, spawn_install, spawn_script, CommandSession, ProjectInfo,
    StaticServer,
};
use crate::i18n::{message, tr, Lang};
use crate::platform::macos_bridge;
use crate::ui::dialogs::{dialog_buttons, dialog_window};
use egui::{Context, RichText};
use std::path::PathBuf;

/// Live webdev resources owned by the app, lent to the dialog per frame.
pub struct WebDevView<'a> {
    pub static_server: &'a mut Option<StaticServer>,
    pub command: &'a mut Option<CommandSession>,
    pub log: &'a mut Vec<String>,
    pub detected_url: &'a mut Option<String>,
}

pub struct WebDevDialog {
    dir: PathBuf,
    project: ProjectInfo,
    pub port_text: String,
    pub auto_open_browser: bool,
    auto_opened: bool,
    exit_reported: bool,
}

pub struct WebDevShowResult {
    pub open: bool,
    pub status: Option<String>,
}

impl WebDevDialog {
    pub fn new(dir: PathBuf, port: u16, auto_open_browser: bool) -> Self {
        let project = detect_project(&dir);
        Self {
            dir,
            project,
            port_text: if port == 0 {
                String::new()
            } else {
                port.to_string()
            },
            auto_open_browser,
            auto_opened: false,
            exit_reported: false,
        }
    }

    pub fn show(&mut self, ctx: &Context, lang: Lang, view: WebDevView<'_>) -> WebDevShowResult {
        let t = |key| tr(lang, key);
        let WebDevView {
            static_server,
            command,
            log,
            detected_url,
        } = view;
        let mut status: Option<String> = None;

        // Poll the running command: drain output, track its URL/exit.
        let mut fresh_url: Option<String> = None;
        if let Some(session) = command.as_mut() {
            session.drain_lines(log, 500);
            if let Some(url) = session.detected_url.clone() {
                if detected_url.as_deref() != Some(url.as_str()) {
                    *detected_url = Some(url.clone());
                    fresh_url = Some(url);
                }
            }
            if let Some(code) = session.is_finished() {
                if !self.exit_reported {
                    self.exit_reported = true;
                    log.push(format!("— exited ({code}) —"));
                    status = Some(message(
                        lang,
                        "Command exited with {0}",
                        &[&code.to_string()],
                    ));
                }
            }
        }
        if command.is_some() {
            ctx.request_repaint();
        }
        if self.auto_open_browser && !self.auto_opened {
            if let Some(url) = fresh_url.as_deref().or(detected_url.as_deref()) {
                macos_bridge::open_url(url);
                self.auto_opened = true;
            }
        }

        // Locals so the egui closure captures disjointly.
        let project = self.project.clone();
        let dir = self.dir.clone();
        let mut port_text = std::mem::take(&mut self.port_text);
        let mut auto_open = self.auto_open_browser;
        let mut start_static = false;
        let mut stop_static = false;
        let mut run_script: Option<String> = None;
        let mut run_install = false;
        let mut stop_command = false;
        let mut refresh_project = false;
        let mut clear_log = false;
        let mut close_requested = false;

        let command_running = command
            .as_ref()
            .is_some_and(|s| s.finished_code().is_none());

        let mut open = true;
        dialog_window(ctx, t("Web Development..."))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size([640.0, 560.0])
            .show(ctx, |ui| {
                ui.set_min_width(560.0);
                ui.label(RichText::new(dir.display().to_string()).small().weak());
                if project.root != dir {
                    ui.label(
                        RichText::new(format!(
                            "{} {}",
                            t("Project root:"),
                            project.root.display()
                        ))
                        .small()
                        .weak(),
                    );
                }
                ui.horizontal(|ui| {
                    ui.label(format!("{} {}", t("Type:"), project.kind.label()));
                    ui.label(format!(
                        "{} {}",
                        t("Package manager:"),
                        project.package_manager.label()
                    ));
                    if let Some(branch) = git_branch(&project.root) {
                        ui.label(format!("{} {branch}", t("Branch:")));
                    }
                });
                if !project.is_node() && !project.has_index_html {
                    ui.label(
                        RichText::new(
                            t("No web project detected in this folder. Static preview still works for HTML files."),
                        )
                        .small()
                        .weak(),
                    );
                }
                ui.separator();

                // --- static preview -------------------------------------
                ui.strong(t("Static preview"));
                ui.horizontal(|ui| {
                    if let Some(server) = static_server.as_ref() {
                        ui.label(RichText::new(server.url()).monospace());
                        if ui.button(t("Open in Browser")).clicked() {
                            macos_bridge::open_url(&server.url());
                        }
                        if ui.button(t("Copy URL")).clicked() {
                            macos_bridge::copy_text(&server.url());
                        }
                        if ui.button(t("Stop preview server")).clicked() {
                            stop_static = true;
                        }
                    } else {
                        ui.label(t("Port (0 = auto)"));
                        ui.add(
                            egui::TextEdit::singleline(&mut port_text)
                                .desired_width(70.0)
                                .hint_text("0"),
                        );
                        if ui.button(t("Start preview server")).clicked() {
                            start_static = true;
                        }
                    }
                });
                ui.label(
                    RichText::new(t("Serving on 127.0.0.1 only."))
                        .small()
                        .weak(),
                );
                ui.checkbox(
                    &mut auto_open,
                    t("Open browser when a dev server URL is detected"),
                );
                ui.separator();

                // --- scripts --------------------------------------------
                ui.horizontal(|ui| {
                    ui.strong(t("Scripts"));
                    if let Some(session) = command.as_ref() {
                        let state = if session.finished_code().is_some() {
                            t("Finished")
                        } else {
                            t("Running")
                        };
                        ui.label(RichText::new(format!("{}: {}", state, session.label())).small());
                    }
                });
                if command_running {
                    ui.horizontal(|ui| {
                        if ui.button(t("Stop")).clicked() {
                            stop_command = true;
                        }
                        if let Some(url) = detected_url.as_deref() {
                            ui.label(RichText::new(url).monospace().small());
                            if ui.button(t("Open in Browser")).clicked() {
                                macos_bridge::open_url(url);
                            }
                        }
                    });
                } else if project.scripts.is_empty() {
                    ui.label(RichText::new(t("No package.json scripts found.")).weak());
                } else {
                    for script in &project.scripts {
                        ui.horizontal(|ui| {
                            if ui.button(t("Run")).clicked() {
                                run_script = Some(script.name.clone());
                            }
                            ui.strong(&script.name);
                            ui.label(RichText::new(&script.command).monospace().small().weak());
                        });
                    }
                    if project.is_node() {
                        ui.horizontal(|ui| {
                            if ui.button(t("Install dependencies")).clicked() {
                                run_install = true;
                            }
                            ui.label(
                                RichText::new(format!(
                                    "{} install",
                                    project.package_manager.label()
                                ))
                                .monospace()
                                .small()
                                .weak(),
                            );
                        });
                    }
                }

                // --- log --------------------------------------------------
                ui.separator();
                ui.horizontal(|ui| {
                    ui.strong(t("Output"));
                    if ui.button(t("Clear log")).clicked() {
                        clear_log = true;
                    }
                });
                egui::ScrollArea::vertical()
                    .id_salt("webdev_log")
                    .max_height(170.0)
                    .auto_shrink([false, true])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        for line in log.iter() {
                            ui.label(RichText::new(line).monospace().small());
                        }
                    });

                dialog_buttons(ui, |ui| {
                    if ui.button(t("Open Terminal Here")).clicked() {
                        macos_bridge::open_terminal_at(&dir);
                    }
                    if ui.button(t("Refresh")).clicked() {
                        refresh_project = true;
                    }
                    if ui.button(t("Close")).clicked() {
                        close_requested = true;
                    }
                });
            });

        self.port_text = port_text;
        self.auto_open_browser = auto_open;

        if refresh_project {
            self.project = detect_project(&self.dir);
        }
        if clear_log {
            log.clear();
        }
        if stop_static {
            if let Some(mut server) = static_server.take() {
                server.stop();
            }
        }
        if start_static {
            let parsed: Result<u16, _> = port_text_parse(&self.port_text);
            match parsed {
                Ok(port) => match StaticServer::start(&project.root, port) {
                    Ok(server) => {
                        let url = server.url();
                        *static_server = Some(server);
                        status = Some(message(lang, "Preview server running at {0}", &[&url]));
                        log.push(format!(
                            "$ static preview {url} ({})",
                            project.root.display()
                        ));
                    }
                    Err(error) => {
                        status = Some(format!("{error}"));
                    }
                },
                Err(_) => {
                    status = Some(t("Enter a port from 0 to 65535.").to_string());
                }
            }
        }
        if stop_command {
            if let Some(mut session) = command.take() {
                session.stop();
            }
        }
        let script_to_run = if run_install {
            Some("__install__".to_string())
        } else {
            run_script
        };
        if let Some(script) = script_to_run {
            let can_run = command.as_ref().is_none_or(|s| s.finished_code().is_some());
            if can_run {
                let spawned = if script == "__install__" {
                    spawn_install(&project.root, project.package_manager)
                } else {
                    spawn_script(&project.root, project.package_manager, &script)
                };
                match spawned {
                    Ok(session) => {
                        log.push(format!(
                            "$ {} (in {})",
                            session.label(),
                            project.root.display()
                        ));
                        status = Some(session.label().to_string());
                        *command = Some(session);
                        *detected_url = None;
                        self.auto_opened = false;
                        self.exit_reported = false;
                    }
                    Err(error) => {
                        status = Some(format!("{error}"));
                    }
                }
            }
        }

        WebDevShowResult {
            open: open && !close_requested,
            status,
        }
    }
}

fn port_text_parse(text: &str) -> Result<u16, std::num::ParseIntError> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        Ok(0)
    } else {
        trimmed.parse::<u16>()
    }
}
