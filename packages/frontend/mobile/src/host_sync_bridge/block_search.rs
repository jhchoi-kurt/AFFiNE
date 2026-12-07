//! Block search of the mounted workspace.
//!
//! A mount reads nothing for search. The first block search of the mount starts one thread that
//! owns the block index and a read-only connection to the workspace database, so a search and
//! the writes of the bridge never wait for each other, and the UI thread never decodes a page.
//! Before each search the thread makes the index equal to the database
//! (`WorkspaceBlockIndex::reconcile`): it reads only the pages whose clock changed, one page at
//! a time, and an unload or a switch stops it between two reads. Of the searches that wait, it
//! answers only the last one.
//!
//! The index file `<id>.memidx` lies beside `<id>.db`. The thread writes it after it answered a
//! search that found changed pages. A switch to another workspace and a memory warning end the
//! thread and free the index. The next search starts a thread again, which loads the file and
//! reads only the pages that changed since.

use std::{
    cell::RefCell,
    path::PathBuf,
    rc::Rc,
    sync::mpsc::{self, Receiver, SyncSender, TrySendError},
    thread::JoinHandle,
};

use affine_client::{
    ClientError, ClientResult,
    block_search::{BlockIndexOptions, WorkspaceBlockIndex, sidecar_path},
    search::BlockSearchHit,
};
use affine_store::sqlite::SqliteDocStorage;
use tokio::{runtime::Handle, sync::oneshot};

use crate::state::{BlockSearch, BlockSearchFuture};

/// Recall of the mobile index. Pinyin readings of every Han term would grow the index of a
/// Chinese workspace several times, so the mobile index matches written text, with prefixes and
/// typos.
pub(crate) const MOBILE_INDEX_OPTIONS: BlockIndexOptions = BlockIndexOptions {
    pinyin: false,
    prefix: true,
    fuzzy: true,
};

/// The searches that wait for the thread. A search over this gets no answer.
const QUEUE: usize = 8;

type Reply = oneshot::Sender<ClientResult<Vec<BlockSearchHit>>>;

struct Search {
    query: String,
    reply: Reply,
}

/// The database of the mount and the runtime of its connection pool.
#[derive(Clone)]
struct Target {
    db: PathBuf,
    workspace_id: String,
    runtime: Handle,
}

#[derive(Default)]
struct Searcher {
    target: Option<Target>,
    worker: Option<Worker>,
    /// The thread that ended last and can still write its index file. The next thread waits for
    /// it.
    ending: Option<JoinHandle<()>>,
}

impl Searcher {
    fn search(
        &mut self,
        query: String,
    ) -> Option<oneshot::Receiver<ClientResult<Vec<BlockSearchHit>>>> {
        let target = self.target.clone()?;
        // A thread that ended on its own answers nothing. Start another one.
        if self.worker.as_ref().is_some_and(Worker::has_ended) {
            self.end_worker();
        }
        let ending = &mut self.ending;
        let worker = self
            .worker
            .get_or_insert_with(|| Worker::start(target, ending.take()));
        let (reply, answer) = oneshot::channel();
        // A search that the thread does not take drops its reply, so its answer is an error.
        if let Err(TrySendError::Disconnected(_)) =
            worker.searches.try_send(Search { query, reply })
        {
            self.end_worker();
        }
        Some(answer)
    }

    /// End the thread and free its index. It stops at the next page read.
    fn end_worker(&mut self) {
        if let Some(worker) = self.worker.take() {
            self.ending = worker.thread;
        }
    }
}

/// The block search of the mounts of one [`super::HostSyncBridge`].
#[derive(Default)]
pub(super) struct MountSearch {
    searcher: Rc<RefCell<Searcher>>,
}

impl MountSearch {
    /// The source of the mount of database `db`. Nothing is read before its first search.
    pub(super) fn attach(&self, db: PathBuf, workspace_id: &str, runtime: Handle) -> BlockSearch {
        let mut searcher = self.searcher.borrow_mut();
        searcher.end_worker();
        searcher.target = Some(Target {
            db,
            workspace_id: workspace_id.to_owned(),
            runtime,
        });
        let searcher = Rc::downgrade(&self.searcher);
        Rc::new(move |query| -> BlockSearchFuture {
            let answer = searcher
                .upgrade()
                .and_then(|searcher| searcher.borrow_mut().search(query));
            Box::pin(async move {
                match answer {
                    Some(answer) => answer
                        .await
                        .unwrap_or_else(|_| Err(ClientError::Store("block search ended".into()))),
                    None => Ok(Vec::new()),
                }
            })
        })
    }

    /// The mount left: its thread ends.
    pub(super) fn release(&self) {
        let mut searcher = self.searcher.borrow_mut();
        searcher.end_worker();
        searcher.target = None;
    }

    /// Free the index of the mount. The next search loads it again.
    pub(super) fn unload(&self) {
        self.searcher.borrow_mut().end_worker();
    }

    /// Whether a thread holds an index.
    pub(super) fn is_loaded(&self) -> bool {
        self.searcher.borrow().worker.is_some()
    }
}

impl Drop for MountSearch {
    fn drop(&mut self) {
        self.release();
    }
}

/// A worker without its channels ends: the database read that runs stops at the next page.
struct Worker {
    searches: SyncSender<Search>,
    _cancel: oneshot::Sender<()>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    /// Start the thread of `target`. It first waits for `previous`, which can still write the
    /// index file of the same database.
    fn start(target: Target, previous: Option<JoinHandle<()>>) -> Self {
        let (searches, received) = mpsc::sync_channel(QUEUE);
        let (cancel, cancelled) = oneshot::channel();
        let thread = std::thread::Builder::new()
            .name("affine-block-search".into())
            .spawn(move || {
                if let Some(previous) = previous {
                    let _ = previous.join();
                }
                run(&target, &received, cancelled);
            })
            .map_err(|error| eprintln!("AFFiNE could not start block search: {error}"))
            .ok();
        Self {
            searches,
            _cancel: cancel,
            thread,
        }
    }

    /// Whether the thread ended or did not start.
    fn has_ended(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }
}

fn run(target: &Target, searches: &Receiver<Search>, mut cancelled: oneshot::Receiver<()>) {
    let Ok(mut index) =
        WorkspaceBlockIndex::open(Some(sidecar_path(&target.db)), MOBILE_INDEX_OPTIONS)
    else {
        return;
    };
    // The connection pool of the database starts its tasks on the runtime.
    let _runtime = target.runtime.enter();
    // The bridge writes the database. This connection only reads it.
    let storage = SqliteDocStorage::open_read_only(target.db.to_string_lossy());
    while let Ok(mut search) = searches.recv() {
        while let Ok(later) = searches.try_recv() {
            search = later;
        }
        // Make the index equal to the database. A failed read keeps the index as it is.
        let ended = target.runtime.block_on(async {
            tokio::select! {
                _ = index.reconcile(&storage, &target.workspace_id) => false,
                _ = &mut cancelled => true,
            }
        });
        if ended {
            break;
        }
        let _ = search.reply.send(index.search(&search.query));
        // Mobile systems end a hidden app without notice, so the file follows each change.
        if let Err(error) = index.persist() {
            eprintln!("AFFiNE could not write a search index: {error}");
        }
    }
    target.runtime.block_on(storage.close());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_replaces_a_thread_that_ended_on_its_own() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let dir = std::env::temp_dir().join(format!("mobile-search-ended-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (searches, received) = mpsc::sync_channel(QUEUE);
        drop(received);
        // One worker whose thread ended, and one whose thread did not start.
        let ended = std::thread::spawn(|| ());
        while !ended.is_finished() {
            std::thread::yield_now();
        }
        for thread in [Some(ended), None] {
            let mut searcher = Searcher {
                target: Some(Target {
                    db: dir.join("absent.db"),
                    workspace_id: "ws".into(),
                    runtime: runtime.handle().clone(),
                }),
                worker: Some(Worker {
                    searches: searches.clone(),
                    _cancel: oneshot::channel().0,
                    thread,
                }),
                ending: None,
            };
            let answer = searcher.search("quasar".into()).unwrap();
            let hits = answer.blocking_recv().expect("a live thread answers");
            assert!(hits.unwrap().is_empty());
            searcher.end_worker();
            searcher.ending.take().unwrap().join().unwrap();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
