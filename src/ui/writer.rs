//! One background writer, so library changes stay ordered and off the UI thread.

use super::Workspace;
use crate::store::Store;
use anyhow::Result;
use gpui::{AppContext as _, Context, Window};
use std::{
    cell::Cell,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

type Job = Box<dyn FnOnce(&Store) -> Result<()> + Send>;

pub(super) struct Writer {
    jobs: async_channel::Sender<Job>,
    submitted: Cell<u64>,
    completed: Arc<AtomicU64>,
}

impl Writer {
    /// A failed write is reported and the canvases are reloaded, dropping the optimistic change.
    pub(super) fn new(store: Store, window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let (jobs, queue) = async_channel::unbounded::<Job>();
        let (failed, failures) = async_channel::unbounded::<String>();
        let completed = Arc::new(AtomicU64::new(0));
        let finished = completed.clone();
        cx.background_spawn(async move {
            while let Ok(job) = queue.recv().await {
                let result = job(&store);
                finished.fetch_add(1, Ordering::Release);
                if let Err(error) = result {
                    let _ = failed.send(format!("{error:#}")).await;
                }
            }
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(message) = failures.recv().await {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.report(true, message, cx);
                    this.reload(window, cx);
                });
            }
        })
        .detach();
        Self {
            jobs,
            submitted: Cell::default(),
            completed,
        }
    }

    pub(super) fn write(&self, job: impl FnOnce(&Store) -> Result<()> + Send + 'static) {
        if self.jobs.try_send(Box::new(job)).is_ok() {
            self.submitted.set(self.submitted.get() + 1);
        }
    }

    pub(super) fn submit<T: Send + 'static>(
        &self,
        job: impl FnOnce(&Store) -> Result<T> + Send + 'static,
    ) -> async_channel::Receiver<Result<T>> {
        let (sender, result) = async_channel::bounded(1);
        self.write(move |store| {
            let _ = sender.try_send(job(store));
            Ok(())
        });
        result
    }

    pub(super) fn revision(&self) -> u64 {
        self.submitted.get()
    }

    pub(super) fn is_pending(&self) -> bool {
        self.completed.load(Ordering::Acquire) != self.revision()
    }
}
