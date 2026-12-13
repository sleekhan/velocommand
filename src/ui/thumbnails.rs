use egui::{ColorImage, Context, TextureHandle, TextureOptions};
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, SyncSender};

const DECODE_SIZE: u32 = 192;
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_CACHED: usize = 512;
const MAX_PENDING: usize = 64;

type Job = (PathBuf, Context);
type Decoded = (PathBuf, Option<ColorImage>);

#[derive(Default)]
pub struct ThumbnailCache {
    entries: HashMap<PathBuf, Option<TextureHandle>>,
    order: VecDeque<PathBuf>,
    worker: Option<(SyncSender<Job>, Receiver<Decoded>)>,
}

pub fn supports_thumbnail(extension: &str) -> bool {
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp"
    )
}

impl ThumbnailCache {
    pub fn texture(&mut self, ctx: &Context, path: &Path) -> Option<TextureHandle> {
        if let Some(texture) = self.entries.get(path) {
            return texture.clone();
        }
        let (sender, _) = self.worker.get_or_insert_with(spawn_worker);
        let path = path.to_path_buf();
        if sender.try_send((path.clone(), ctx.clone())).is_ok() {
            if self.entries.len() == MAX_CACHED {
                if let Some(oldest) = self.order.pop_front() {
                    self.entries.remove(&oldest);
                }
            }
            self.entries.insert(path.clone(), None);
            self.order.push_back(path);
        }
        None
    }

    /// Upload decoded pixels on the UI thread.
    pub fn pump(&mut self, ctx: &Context, budget: usize) {
        let Some((_, results)) = &self.worker else {
            return;
        };
        for _ in 0..budget {
            let Ok((path, image)) = results.try_recv() else {
                return;
            };
            if let Some(entry) = self.entries.get_mut(&path) {
                *entry = image.map(|image| {
                    ctx.load_texture(
                        format!("velocommand_thumb_{}", path.display()),
                        image,
                        TextureOptions::LINEAR,
                    )
                });
            }
        }
        ctx.request_repaint();
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

fn spawn_worker() -> (SyncSender<Job>, Receiver<Decoded>) {
    let (jobs, pending) = mpsc::sync_channel::<Job>(MAX_PENDING);
    let (ready, results) = mpsc::sync_channel(MAX_PENDING);
    std::thread::spawn(move || {
        while let Ok((path, ctx)) = pending.recv() {
            let image = load_thumbnail(&path);
            if ready.send((path, image)).is_err() {
                break;
            }
            ctx.request_repaint();
        }
    });
    (jobs, results)
}

fn load_thumbnail(path: &Path) -> Option<ColorImage> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
        return None;
    }
    let img = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?;
    let mut img = img;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(128 * 1024 * 1024);
    img.limits(limits);
    let rgba = img
        .decode()
        .ok()?
        .thumbnail(DECODE_SIZE, DECODE_SIZE)
        .into_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Some(ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()))
}
