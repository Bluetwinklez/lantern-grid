// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::Duration;

/// One native job. Dropping the receiver discards its result; the worker never owns UI state.
pub(crate) struct Background<T>(Receiver<T>);

impl<T: Send + 'static> Background<T> {
    pub(crate) fn start(name: &str, work: impl FnOnce() -> T + Send + 'static) -> std::io::Result<Self> {
        let (tx, rx) = channel();
        std::thread::Builder::new().name(name.into()).spawn(move || {
            let _ = tx.send(work());
        })?;
        Ok(Self(rx))
    }

    /// Polls without blocking, including on logic-only frames.
    pub(crate) fn poll(&self, ctx: &egui::Context) -> Option<Result<T, &'static str>> {
        match self.0.try_recv() {
            Ok(result) => Some(Ok(result)),
            Err(TryRecvError::Disconnected) => Some(Err("The background worker stopped.")),
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(50));
                None
            }
        }
    }
}
