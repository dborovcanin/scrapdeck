//! One background writer, so library changes stay ordered and off the UI thread.

use super::Workspace;
use crate::store::Store;
use anyhow::Result;
use gpui::{AppContext as _, Context, Window};

type Job = Box<dyn FnOnce(&Store) -> Result<()> + Send>;

pub(super) struct Writer {
    jobs: async_channel::Sender<Job>,
}

impl Writer {
    /// A failed write is reported and the canvases are reloaded, dropping the optimistic change.
    pub(super) fn new(store: Store, window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let (jobs, queue) = async_channel::unbounded::<Job>();
        let (failed, failures) = async_channel::unbounded::<String>();
        cx.background_spawn(async move {
            while let Ok(job) = queue.recv().await {
                if let Err(error) = job(&store) {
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
        Self { jobs }
    }

    pub(super) fn write(&self, job: impl FnOnce(&Store) -> Result<()> + Send + 'static) {
        let _ = self.jobs.try_send(Box::new(job));
    }
}
