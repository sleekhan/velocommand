use crate::core::archive;
use crate::core::cancel::Cancellation;
use crate::core::fs_entry::display_filename;
use crate::core::operations::{self, CopyMeter, OpSummary, OverwritePolicy};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferKind {
    Copy,
    Move,
}

impl TransferKind {
    pub fn label(self) -> &'static str {
        match self {
            TransferKind::Copy => "Copy",
            TransferKind::Move => "Move",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferState {
    Queued,
    Running,
    Cancelling,
    Cancelled,
    Completed,
    Failed,
}

impl TransferState {
    pub(crate) fn can_cancel(self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }

    fn is_busy(self) -> bool {
        self.can_cancel() || self == Self::Cancelling
    }
}

#[derive(Debug, Clone)]
pub struct ArchiveLocation {
    pub archive_path: PathBuf,
    pub inner_dir: String,
}

#[derive(Debug, Clone)]
pub struct TransferItem {
    pub id: u64,
    pub kind: TransferKind,
    pub sources: Vec<PathBuf>,
    pub source_archive: Option<ArchiveLocation>,
    pub dest: PathBuf,
    pub dest_archive: Option<ArchiveLocation>,
    pub policy: OverwritePolicy,
    pub state: TransferState,
    pub summary: Option<OpSummary>,
    pub error: Option<String>,
    cancel: Cancellation,
}

impl TransferItem {
    pub fn display_name(&self) -> String {
        let first = self
            .sources
            .first()
            .and_then(|p| p.file_name())
            .map(|s| display_filename(&s.to_string_lossy()).into_owned())
            .unwrap_or_else(|| "-".to_string());
        if self.sources.len() > 1 {
            format!("{} (+{} more)", first, self.sources.len() - 1)
        } else {
            first
        }
    }
}

enum TransferEvent {
    Started(u64),
    Finished {
        id: u64,
        summary: OpSummary,
        error: Option<String>,
    },
}

/// Background copy/move queue processed sequentially by a single worker thread.
///
/// The UI polls [`TransferQueue::poll`] once per frame and can keep working while
/// large transfers continue in the background.
pub struct TransferQueue {
    items: Vec<TransferItem>,
    job_tx: Sender<TransferItem>,
    event_rx: Receiver<TransferEvent>,
    next_id: u64,
}

impl Default for TransferQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl TransferQueue {
    pub fn new() -> Self {
        let (job_tx, job_rx) = mpsc::channel::<TransferItem>();
        let (event_tx, event_rx) = mpsc::channel::<TransferEvent>();

        thread::spawn(move || {
            while let Ok(job) = job_rx.recv() {
                let _ = event_tx.send(TransferEvent::Started(job.id));
                let summary = run_transfer_job(&job);
                let error = summary.errors.first().cloned();
                let _ = event_tx.send(TransferEvent::Finished {
                    id: job.id,
                    summary,
                    error,
                });
            }
        });

        Self {
            items: Vec::new(),
            job_tx,
            event_rx,
            next_id: 1,
        }
    }

    pub fn enqueue(
        &mut self,
        kind: TransferKind,
        sources: Vec<PathBuf>,
        dest: PathBuf,
        policy: OverwritePolicy,
    ) -> u64 {
        self.enqueue_with_archives(kind, sources, None, dest, None, policy)
    }

    pub fn enqueue_with_archives(
        &mut self,
        kind: TransferKind,
        sources: Vec<PathBuf>,
        source_archive: Option<ArchiveLocation>,
        dest: PathBuf,
        dest_archive: Option<ArchiveLocation>,
        policy: OverwritePolicy,
    ) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let item = TransferItem {
            id,
            kind,
            sources,
            source_archive,
            dest,
            dest_archive,
            policy,
            state: TransferState::Queued,
            summary: None,
            error: None,
            cancel: Cancellation::new(),
        };
        self.items.push(item.clone());
        let _ = self.job_tx.send(item);
        id
    }

    /// Apply worker-thread events. Returns true while any job is still pending/running.
    pub fn poll(&mut self) -> bool {
        while let Ok(ev) = self.event_rx.try_recv() {
            match ev {
                TransferEvent::Started(id) => {
                    if let Some(item) = self.items.iter_mut().find(|i| i.id == id) {
                        if item.state == TransferState::Queued {
                            item.state = TransferState::Running;
                        }
                    }
                }
                TransferEvent::Finished { id, summary, error } => {
                    if let Some(item) = self.items.iter_mut().find(|i| i.id == id) {
                        item.error = error;
                        item.state = if summary.cancelled {
                            TransferState::Cancelled
                        } else if item.error.is_some() {
                            TransferState::Failed
                        } else {
                            TransferState::Completed
                        };
                        item.summary = Some(summary);
                    }
                }
            }
        }
        self.is_busy()
    }

    pub fn is_busy(&self) -> bool {
        self.items
            .iter()
            .any(|i| i.state.is_busy())
    }

    pub fn items(&self) -> &[TransferItem] {
        &self.items
    }

    pub fn cancel(&mut self, id: u64) {
        if let Some(item) = self.items.iter_mut().find(|item| item.id == id && item.state.can_cancel()) {
            item.cancel.request();
            item.state = TransferState::Cancelling;
        }
    }

    pub fn clear_finished(&mut self) {
        self.items
            .retain(|i| i.state.is_busy());
    }
}

pub(crate) fn run_transfer_with_progress(
    kind: TransferKind,
    sources: &[PathBuf],
    source_archive: Option<&ArchiveLocation>,
    dest: &std::path::Path,
    dest_archive: Option<&ArchiveLocation>,
    policy: OverwritePolicy,
    meter: CopyMeter<'_>,
) -> OpSummary {
    let cancel = meter.cancel.clone();
    if cancel.is_requested() {
        return OpSummary { cancelled: true, ..OpSummary::default() };
    }
    match (source_archive, dest_archive) {
        (None, None) => match kind {
            TransferKind::Move => operations::move_paths_with_progress(sources, dest, policy, meter),
            TransferKind::Copy => operations::copy_paths_with_progress(sources, dest, policy, meter),
        },
        (Some(src_arc), None) => {
            let internal_paths: Vec<String> = sources
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
            let mut summary = archive::extract_archive_entries_with_progress(
                &src_arc.archive_path,
                &src_arc.inner_dir,
                &internal_paths,
                dest,
                policy,
                meter,
            );
            if kind == TransferKind::Move && !summary.cancelled && summary.errors.is_empty() && summary.skipped == 0 {
                if let Err(e) =
                    archive::delete_archive_entries_with_cancel(&src_arc.archive_path, &internal_paths, &cancel)
                {
                    if cancel.is_requested() {
                        summary.cancelled = true;
                    } else {
                        summary.errors.push(e);
                    }
                }
            }
            summary
        }
        (None, Some(dst_arc)) => {
            let mut summary = archive::add_paths_to_archive_with_progress(
                &dst_arc.archive_path,
                &dst_arc.inner_dir,
                sources,
                policy,
                meter,
            );
            if kind == TransferKind::Move && !summary.cancelled && summary.errors.is_empty() && summary.skipped == 0 {
                for source in sources {
                    if cancel.is_requested() {
                        summary.cancelled = true;
                        break;
                    }
                    let deleted = operations::delete_paths(std::slice::from_ref(source), true);
                    summary.errors.extend(deleted.errors);
                }
            }
            summary
        }
        (Some(src_arc), Some(dst_arc)) => {
            let staging = match tempfile::Builder::new().prefix("velocommand-xarc-").tempdir() {
                Ok(d) => d,
                Err(e) => {
                    let mut s = OpSummary::default();
                    s.errors.push(format!("Create temp dir: {}", e));
                    return s;
                }
            };
            let internal_paths: Vec<String> = sources
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
            let extract_sum = archive::extract_archive_entries_with_progress(
                &src_arc.archive_path,
                &src_arc.inner_dir,
                &internal_paths,
                staging.path(),
                OverwritePolicy::Overwrite,
                CopyMeter::new(None, cancel.clone()),
            );
            if extract_sum.cancelled || !extract_sum.errors.is_empty() {
                return extract_sum;
            }
            let staged: Vec<PathBuf> = std::fs::read_dir(staging.path())
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .collect();
            let mut summary = archive::add_paths_to_archive_with_progress(
                &dst_arc.archive_path,
                &dst_arc.inner_dir,
                &staged,
                policy,
                meter,
            );
            if kind == TransferKind::Move && !summary.cancelled && summary.errors.is_empty() && summary.skipped == 0 {
                if let Err(e) =
                    archive::delete_archive_entries_with_cancel(&src_arc.archive_path, &internal_paths, &cancel)
                {
                    if cancel.is_requested() {
                        summary.cancelled = true;
                    } else {
                        summary.errors.push(e);
                    }
                }
            }
            summary
        }
    }
}

fn run_transfer_job(job: &TransferItem) -> OpSummary {
    run_transfer_with_progress(
        job.kind,
        &job.sources,
        job.source_archive.as_ref(),
        &job.dest,
        job.dest_archive.as_ref(),
        job.policy,
        CopyMeter::new(None, job.cancel.clone()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn cancelled_queued_move_leaves_source_and_destination_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.txt");
        let destination = dir.path().join("destination");
        fs::write(&source, b"keep me").unwrap();
        let (job_tx, jobs) = mpsc::channel();
        let (events, event_rx) = mpsc::channel();
        let mut queue = TransferQueue { items: Vec::new(), job_tx, event_rx, next_id: 1 };
        let id = queue.enqueue(TransferKind::Move, vec![source.clone()], destination.clone(), OverwritePolicy::Overwrite);
        queue.cancel(id);
        assert_eq!(queue.items()[0].state, TransferState::Cancelling);

        let job = jobs.try_recv().unwrap();
        let summary = run_transfer_job(&job);
        events.send(TransferEvent::Finished { id, summary, error: None }).unwrap();
        assert!(!queue.poll());
        assert_eq!(queue.items()[0].state, TransferState::Cancelled);
        assert_eq!(fs::read(source).unwrap(), b"keep me");
        assert!(!destination.exists());
    }

    #[test]
    fn queued_copy_runs_and_completes() {
        let base =
            std::env::temp_dir().join(format!("velocommand_queue_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let src = base.join("src");
        let dst = base.join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("a.txt"), b"queued copy").unwrap();

        let mut queue = TransferQueue::new();
        let id = queue.enqueue(
            TransferKind::Copy,
            vec![src.join("a.txt")],
            dst.clone(),
            OverwritePolicy::Overwrite,
        );
        assert_eq!(id, 1);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut busy = true;
        while busy && std::time::Instant::now() < deadline {
            busy = queue.poll();
            if busy {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
        assert!(!busy, "transfer did not finish before timeout");
        let item = &queue.items()[0];
        assert_eq!(item.state, TransferState::Completed);
        assert_eq!(fs::read(dst.join("a.txt")).unwrap(), b"queued copy");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn queued_archive_extract_move_and_add_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("one.txt"), b"from archive").unwrap();
        fs::write(src.join("two.txt"), b"stays in archive").unwrap();

        let arc = dir.path().join("bundle.zip");
        archive::pack_files(&[src.clone()], &arc, archive::ArchiveFormat::Zip).unwrap();

        let mut queue = TransferQueue::new();
        // Move one.txt out of archive into dst
        queue.enqueue_with_archives(
            TransferKind::Move,
            vec![PathBuf::from("src/one.txt")],
            Some(ArchiveLocation {
                archive_path: arc.clone(),
                inner_dir: "src".to_string(),
            }),
            dst.clone(),
            None,
            OverwritePolicy::Overwrite,
        );
        // Copy a local file into archive/src
        let added = dir.path().join("extra.txt");
        fs::write(&added, b"added via queue").unwrap();
        queue.enqueue_with_archives(
            TransferKind::Copy,
            vec![added],
            None,
            arc.clone(),
            Some(ArchiveLocation {
                archive_path: arc.clone(),
                inner_dir: "src".to_string(),
            }),
            OverwritePolicy::Overwrite,
        );

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while queue.poll() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(!queue.is_busy());
        assert_eq!(queue.items()[0].state, TransferState::Completed);
        assert_eq!(queue.items()[1].state, TransferState::Completed);

        assert_eq!(fs::read_to_string(dst.join("one.txt")).unwrap(), "from archive");
        assert!(archive::read_archive_entry(&arc, "src/one.txt", 1024).is_err());
        assert_eq!(
            archive::read_archive_entry(&arc, "src/two.txt", 1024).unwrap(),
            b"stays in archive"
        );
        assert_eq!(
            archive::read_archive_entry(&arc, "src/extra.txt", 1024).unwrap(),
            b"added via queue"
        );
    }
}
