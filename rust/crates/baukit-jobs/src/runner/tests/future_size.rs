use super::*;

const BUFFER_BYTES: usize = 64 * 1024;
const OVERHEAD_BYTES: usize = 16 * 1024;

/// Holds a large buffer across an await, like a product handler that reads a
/// file into a stack array.
struct LargeFutureHandler;

impl JobHandler for LargeFutureHandler {
    fn job_types(&self) -> &'static [&'static str] {
        &["test.job"]
    }

    async fn handle(
        &self,
        _job: &ClaimedJob,
        _cancellation: JobCancellation,
    ) -> Result<(), JobError> {
        let buffer = [0_u8; BUFFER_BYTES];
        tokio::task::yield_now().await;
        std::hint::black_box(&buffer);
        Ok(())
    }
}

#[test]
fn claimed_job_future_holds_one_copy_of_the_handler_future() {
    let context = attempt_context(
        Arc::new(FakeStore::with_jobs(0)),
        Arc::new(LargeFutureHandler),
        test_config(),
    );
    let job = fake_job(0);
    let cancellation = JobCancellation::new(
        JobLease::of(&job, context.config.worker_id.as_str()),
        &context.drain,
    );
    let handler_bytes = size_of_val(&context.handler.handle(&job, cancellation));
    let claimed_bytes = size_of_val(&process_claimed_job(Arc::clone(&context), job));

    assert!(
        handler_bytes >= BUFFER_BYTES,
        "handler future is {handler_bytes} B"
    );
    assert!(
        claimed_bytes <= handler_bytes + OVERHEAD_BYTES,
        "process_claimed_job future is {claimed_bytes} B for a {handler_bytes} B handler future"
    );
}
