use std::sync::mpsc::{self, Receiver};
use std::time::Instant;

/// Run startup I/O without holding up the UI and wake egui on completion.
pub fn background<T: Send + 'static>(
    ctx: &egui::Context,
    label: &'static str,
    job: impl FnOnce() -> T + Send + 'static,
) -> Receiver<T> {
    let (sender, receiver) = mpsc::channel();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let started = Instant::now();
        let result = job();
        trace(label, started);
        let _ = sender.send(result);
        ctx.request_repaint();
    });
    receiver
}

pub fn trace(stage: &str, started: Instant) {
    if std::env::var_os("VELOCOMMAND_STARTUP_TRACE").is_some() {
        eprintln!(
            "[VeloCommand startup] {stage}: {:.1} ms",
            started.elapsed().as_secs_f64() * 1000.0
        );
    }
}
