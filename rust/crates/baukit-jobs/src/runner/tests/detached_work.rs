use super::*;

struct Spawned(Mutex<Option<JobCancellation>>, fn() -> JobError);

impl JobHandler for Spawned {
    fn job_types(&self) -> &'static [&'static str] {
        &["test.job"]
    }

    async fn handle(
        &self,
        _job: &ClaimedJob,
        cancellation: JobCancellation,
    ) -> Result<(), JobError> {
        assert!(!cancellation.is_cancelled());
        *self.0.lock().expect("no panic under the lock") = Some(cancellation);
        Err(self.1())
    }
}

#[tokio::test]
async fn work_that_outlives_its_handler_is_told_to_stop_when_the_attempt_ends() {
    let errors: [fn() -> JobError; 3] = [
        || JobError::deferred("circuit open", Duration::from_secs(5)),
        || JobError::retryable("provider down"),
        || JobError::permanent("rejected"),
    ];
    for error in errors {
        let store = Arc::new(FakeStore::with_jobs(1));
        let handler = Arc::new(Spawned(Mutex::new(None), error));
        let shutdown = ShutdownToken::new(Duration::from_secs(1));
        let runner = WorkerRunner::new(
            Arc::<FakeStore>::clone(&store),
            Arc::<Spawned>::clone(&handler),
            test_config(),
        )
        .expect("valid runner");
        let task = tokio::spawn(runner.run(shutdown.clone()));
        tokio::time::timeout(Duration::from_secs(1), store.transition.notified())
            .await
            .expect("the attempt was recorded");

        let kept = handler.0.lock().expect("no panic under the lock").take();
        assert!(kept.expect("the handler ran").is_cancelled());
        shutdown.trigger();
        task.await.expect("runner task").expect("clean shutdown");
    }
}
