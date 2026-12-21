// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, Mutex, OnceLock};

/// One native job. Dropping the receiver discards its result; the worker never owns UI state.
pub(crate) struct Background<T> {
    receiver: Receiver<T>,
    wake: Arc<OnceLock<(egui::Context, egui::ViewportId)>>,
    /// The message of a panic that stopped the job, set before the worker exits.
    panic: Arc<Mutex<Option<String>>>,
}

/// The text of a panic payload.
fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "an unknown error".to_string())
}

struct WakeOnExit(Arc<OnceLock<(egui::Context, egui::ViewportId)>>);

impl Drop for WakeOnExit {
    fn drop(&mut self) {
        if let Some((ctx, viewport)) = self.0.get() {
            ctx.request_repaint_of(*viewport);
        }
    }
}

impl<T: Send + 'static> Background<T> {
    pub(crate) fn start(name: &str, work: impl FnOnce() -> T + Send + 'static) -> std::io::Result<Self> {
        let (tx, rx) = channel();
        let wake = Arc::new(OnceLock::new());
        let worker_wake = Arc::clone(&wake);
        let panic = Arc::new(Mutex::new(None));
        let worker_panic = Arc::clone(&panic);
        std::thread::Builder::new().name(name.into()).spawn(move || {
            let _wake_on_exit = WakeOnExit(worker_wake);
            // Drop the sender before waking the UI, including on unwind.
            let sender = tx;
            // A reader or writer that panics stops only this job; its message is kept for
            // `failure` before the sender goes, so the UI sees it with the disconnection.
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)) {
                Ok(result) => {
                    let _ = sender.send(result);
                }
                Err(payload) => {
                    let text = panic_text(payload.as_ref());
                    if let Ok(mut slot) = worker_panic.lock() {
                        *slot = Some(text);
                    }
                    drop(sender);
                }
            }
        })?;
        Ok(Self { receiver: rx, wake, panic })
    }

    /// Why the job stopped without a result: the panic that stopped it, when there was one.
    pub(crate) fn failure(&self) -> String {
        match self.panic.lock().ok().and_then(|p| p.clone()) {
            Some(why) => format!("The background worker stopped: {why}"),
            None => "The background worker stopped.".to_string(),
        }
    }

    /// Blocks until the worker sends its result (or stops).
    pub(crate) fn wait(&self) -> Result<T, &'static str> {
        self.receiver.recv().map_err(|_| "The background worker stopped.")
    }

    /// Polls without blocking, including on logic-only frames.
    pub(crate) fn poll(&self, ctx: &egui::Context) -> Option<Result<T, &'static str>> {
        // Register before checking the channel. If the worker already exited without a
        // registered viewport, its result or disconnection is already visible here.
        self.wake.get_or_init(|| (ctx.clone(), ctx.viewport_id()));
        match self.receiver.try_recv() {
            Ok(result) => Some(Ok(result)),
            Err(TryRecvError::Disconnected) => Some(Err("The background worker stopped.")),
            Err(TryRecvError::Empty) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn pending_worker_wakes_the_viewport_after_sending_its_result() {
        let ctx = egui::Context::default();
        let (repaint, repaints) = channel();
        ctx.set_request_repaint_callback(move |info| {
            let _ = repaint.send(info.viewport_id);
        });
        let (release, released) = channel();
        let job = Background::start("background-test", move || {
            released.recv().unwrap();
            42
        })
        .unwrap();

        assert_eq!(job.poll(&ctx), None);
        assert!(matches!(repaints.try_recv(), Err(TryRecvError::Empty)));
        release.send(()).unwrap();
        assert_eq!(repaints.recv_timeout(Duration::from_secs(5)).unwrap(), egui::ViewportId::ROOT);
        assert_eq!(job.poll(&ctx), Some(Ok(42)));
    }

    #[test]
    fn a_job_that_panics_reports_why() {
        let ctx = egui::Context::default();
        let job: Background<u32> = Background::start("background-panic-test", || -> u32 { panic!("the reader gave up") }).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            match job.poll(&ctx) {
                Some(result) => {
                    assert!(result.is_err());
                    break;
                }
                None => {
                    assert!(std::time::Instant::now() < deadline, "the job did not stop");
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
        }
        assert!(job.failure().contains("the reader gave up"), "{}", job.failure());
    }
}
