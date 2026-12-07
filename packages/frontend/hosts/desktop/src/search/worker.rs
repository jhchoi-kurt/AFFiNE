//! The thread that owns the block index of one workspace database.

use std::{
    path::PathBuf,
    pin::pin,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    },
    thread::JoinHandle,
    time::Duration,
};

use affine_client::{
    ClientResult,
    block_search::{BlockIndexOptions, WorkspaceBlockIndex, remove_sidecar, sidecar_path},
    search::BlockSearchHit,
};
use affine_store::sqlite::SqliteDocStorage;
use futures::{
    channel::oneshot,
    future::{Either, select},
};
use tokio::runtime::Handle;

/// The searches that wait for the worker. A search over this gets no answer.
const QUEUE: usize = 64;

/// What the worker does with its index file when it ends.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum ExitMode {
    /// Write the index file.
    Persist,
    /// Leave the index file as it is.
    SkipPersist,
    /// Delete the index file.
    DeleteSidecar,
}

pub(super) struct Search {
    pub(super) query: String,
    pub(super) reply: oneshot::Sender<ClientResult<Vec<BlockSearchHit>>>,
}

pub(super) struct Worker {
    searches: Option<SyncSender<Search>>,
    /// Sending on it stops the database read that runs.
    cancel: Option<oneshot::Sender<()>>,
    exit: Arc<AtomicU8>,
    /// It closes when the thread closed the database and finished its index file.
    done: Receiver<()>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    /// Start the worker of database `db`. It first waits for `previous`, the worker of the
    /// same database that still writes its index file.
    pub(super) fn start(
        db: PathBuf,
        workspace_id: String,
        runtime: Handle,
        previous: Option<Worker>,
    ) -> Self {
        let (searches, received) = mpsc::sync_channel(QUEUE);
        let (cancel, cancelled) = oneshot::channel();
        let (finished, done) = mpsc::channel();
        let exit = Arc::new(AtomicU8::new(ExitMode::Persist as u8));
        let thread = std::thread::Builder::new()
            .name("affine-block-search".into())
            .spawn({
                let exit = exit.clone();
                move || {
                    if let Some(previous) = previous {
                        previous.join();
                    }
                    run(db, &workspace_id, &runtime, &received, cancelled, &exit);
                    drop(finished);
                }
            })
            .map_err(|error| eprintln!("AFFiNE could not start block search: {error}"))
            .ok();
        Self {
            searches: Some(searches),
            cancel: Some(cancel),
            exit,
            done,
            thread,
        }
    }

    /// Queue `search` unless the queue is full. It never waits.
    pub(super) fn send(&self, search: Search) {
        if let Some(searches) = &self.searches {
            let _ = searches.try_send(search);
        }
    }

    /// Let the worker answer its queued searches, write its index file, and end.
    pub(super) fn stop(mut self) -> Self {
        self.searches = None;
        self
    }

    pub(super) fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Wait at most `budget` until the worker closed its database and finished its index
    /// file.
    pub(super) fn wait(&self, budget: Duration) -> bool {
        matches!(
            self.done.recv_timeout(budget),
            Err(RecvTimeoutError::Disconnected)
        )
    }

    /// Wait until the thread of the stopped worker ended.
    pub(super) fn join(self) {
        if let Some(thread) = self.stop().thread {
            let _ = thread.join();
        }
    }

    fn cancel(&mut self) {
        self.searches = None;
        if let Some(cancel) = self.cancel.take() {
            let _ = cancel.send(());
        }
    }

    /// End the worker and delete its index file. Wait for it.
    pub(super) fn delete(mut self) {
        self.exit
            .store(ExitMode::DeleteSidecar as u8, Ordering::Release);
        self.cancel();
        self.join();
    }

    /// End the worker without a write of its index file, and do not wait for it. A worker
    /// that deletes its index file still deletes it.
    pub(super) fn abandon(mut self) {
        let _ = self.exit.compare_exchange(
            ExitMode::Persist as u8,
            ExitMode::SkipPersist as u8,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        self.cancel();
    }
}

fn run(
    db: PathBuf,
    workspace_id: &str,
    runtime: &Handle,
    searches: &Receiver<Search>,
    mut cancelled: oneshot::Receiver<()>,
    exit: &AtomicU8,
) {
    let persists = || exit.load(Ordering::Acquire) == ExitMode::Persist as u8;
    let sidecar = sidecar_path(&db);
    if !persists() {
        // The worker was ended before it started.
        if exit.load(Ordering::Acquire) == ExitMode::DeleteSidecar as u8 {
            let _ = remove_sidecar(&sidecar);
        }
        return;
    }
    let Ok(mut index) =
        WorkspaceBlockIndex::open(Some(sidecar.clone()), BlockIndexOptions::default())
    else {
        return;
    };
    // The connection pool of the database starts its tasks on the runtime.
    let _runtime = runtime.enter();
    // The window sessions write the database. This connection only reads it.
    let storage = SqliteDocStorage::open_read_only(db.to_string_lossy());
    while let Ok(Search { query, reply }) = searches.recv() {
        // Make the index equal to the database. A failed read keeps the index as it is.
        let ended = {
            let read = pin!(index.reconcile(&storage, workspace_id));
            matches!(
                runtime.block_on(select(read, &mut cancelled)),
                Either::Right(_)
            )
        };
        if ended {
            break;
        }
        let _ = reply.send(index.search(&query));
    }
    runtime.block_on(storage.close());
    match exit.load(Ordering::Acquire) {
        mode if mode == ExitMode::Persist as u8 => {
            if let Err(error) = index.persist() {
                eprintln!("AFFiNE could not write a search index: {error}");
            }
        }
        mode if mode == ExitMode::DeleteSidecar as u8 => {
            let _ = remove_sidecar(&sidecar);
        }
        _ => {}
    }
}
