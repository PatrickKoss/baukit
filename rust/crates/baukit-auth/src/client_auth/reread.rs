use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use tokio::sync::Mutex;

/// Lets callers that were refused at the same time share one reread of the secret files.
#[derive(Default)]
pub(super) struct SharedReread {
    started: AtomicU64,
    running: Arc<Mutex<()>>,
}

impl SharedReread {
    /// Number of rereads that have started. Take it after the refusal.
    pub(super) fn started(&self) -> u64 {
        self.started.load(Ordering::SeqCst)
    }

    /// Runs `reread` on a blocking thread, or waits for one that started after `seen` was taken.
    ///
    /// The blocking thread holds the lock, so a cancelled caller does not release it early.
    pub(super) async fn run_unless_started_since(
        &self,
        seen: u64,
        reread: impl FnOnce() + Send + 'static,
    ) {
        let running = Arc::clone(&self.running).lock_owned().await;
        if self.started() != seen {
            return;
        }
        self.started.fetch_add(1, Ordering::SeqCst);
        let done = tokio::task::spawn_blocking(move || {
            reread();
            drop(running);
        })
        .await;
        if let Err(error) = done {
            tracing::error!(%error, "rereading the secret files did not finish");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{atomic::AtomicUsize, mpsc};

    use super::*;

    const CALLERS: usize = 20;

    #[tokio::test]
    async fn callers_refused_before_a_reread_share_it_and_later_ones_share_the_next() {
        let shared = Arc::new(SharedReread::default());
        let rereads = Arc::new(AtomicUsize::new(0));
        let (release, released) = mpsc::channel::<()>();
        let (entered, reading) = tokio::sync::oneshot::channel();

        let refused_before = shared.started();
        let first = tokio::spawn({
            let shared = Arc::clone(&shared);
            let rereads = Arc::clone(&rereads);
            async move {
                shared
                    .run_unless_started_since(refused_before, move || {
                        rereads.fetch_add(1, Ordering::SeqCst);
                        entered.send(()).expect("the test waits");
                        released.recv().expect("the test releases");
                    })
                    .await;
            }
        });
        reading.await.expect("the first reread runs");
        let refused_during = shared.started();

        let waiting: Vec<_> = [refused_before, refused_during]
            .into_iter()
            .flat_map(|seen| std::iter::repeat_n(seen, CALLERS))
            .map(|seen| {
                let shared = Arc::clone(&shared);
                let rereads = Arc::clone(&rereads);
                tokio::spawn(async move {
                    shared
                        .run_unless_started_since(seen, move || {
                            rereads.fetch_add(1, Ordering::SeqCst);
                        })
                        .await;
                })
            })
            .collect();
        tokio::task::yield_now().await;
        first.abort();
        assert!(first.await.is_err_and(|error| error.is_cancelled()));
        assert_eq!(rereads.load(Ordering::SeqCst), 1);

        release.send(()).expect("the first reread still runs");
        for caller in waiting {
            caller.await.expect("a caller finishes");
        }
        assert_eq!(rereads.load(Ordering::SeqCst), 2);
    }
}
