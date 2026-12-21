// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, OnceLock};

/// One native job. Dropping the receiver discards its result; the worker never owns UI state.
pub(crate) struct Background<T> {
    receiver: Receiver<T>,
    wake: Arc<OnceLock<(egui::Context, egui::ViewportId)>>,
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
        std::thread::Builder::new().name(name.into()).spawn(move || {
            let _wake_on_exit = WakeOnExit(worker_wake);
            // Drop the sender before waking the UI, including on unwind.
            let sender = tx;
            let _ = sender.send(work());
        })?;
        Ok(Self { receiver: rx, wake })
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
}
