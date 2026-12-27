//! Hash and validate the live handle on the index thread, then hand off
//! just the already-read, bounded buffer. Nothing here enters the ledger.
use super::{Entry, Result};
use crate::local::Basis;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};

type Answer = Result<Basis>;
pub(super) type Pending = mpsc::Receiver<Answer>;

struct Input {
    format: &'static str,
    bytes: Vec<u8>,
    key: [u8; 32],
    reply: mpsc::Sender<Answer>,
}

#[derive(Default)]
pub(crate) struct Analysis {
    sender: Option<mpsc::SyncSender<Input>>,
    worker: Option<std::thread::JoinHandle<()>>,
    stop: Arc<AtomicBool>,
    #[cfg(windows)]
    adjusted: bool,
}

impl Analysis {
    /// `adjusted` is that of the thread that records the changes. Comparing
    /// them must not wait longer for the processor than reading them does.
    #[cfg(windows)]
    pub(crate) fn for_host(adjusted: bool) -> Self {
        let mut analysis = Self::default();
        analysis.adjusted = adjusted;
        analysis
    }
    pub(crate) const CAPACITY: usize = 8;
    pub(super) fn submit(
        &mut self,
        format: &'static str,
        bytes: Vec<u8>,
        key: [u8; 32],
    ) -> Result<Pending> {
        if self.sender.is_none() {
            let (tx, rx) = mpsc::sync_channel::<Input>(Self::CAPACITY);
            let stop = self.stop.clone();
            #[cfg(windows)]
            let adjusted = self.adjusted;
            let worker = std::thread::Builder::new()
                .name("hhh-index-detail".into())
                .spawn(move || {
                    #[cfg(windows)]
                    crate::watch::dispatch::reader(adjusted);
                    while let Ok(input) = rx.recv() {
                        if stop.load(Ordering::Acquire) {
                            break;
                        }
                        let result = crate::reader::with_cancellation(&stop, || {
                            let _running = crate::reader::Execution::decode(&stop, true)?;
                            crate::local::analyze(input.format, &input.bytes, &input.key)
                        });
                        let _ = input.reply.send(result);
                    }
                })
                .map_err(|_| "unavailable")?;
            self.worker = Some(worker);
            self.sender = Some(tx);
        }
        let (reply, answer) = mpsc::channel();
        self.sender
            .as_ref()
            .unwrap()
            .try_send(Input {
                format,
                bytes,
                key,
                reply,
            })
            .map_err(|_| "unavailable")?;
        Ok(answer)
    }
}

impl Drop for Analysis {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.sender.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Entry {
    pub(crate) fn ready(&mut self) -> bool {
        if let Some(rx) = &self.pending {
            self.local = Some(match rx.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => return false,
                Err(mpsc::TryRecvError::Disconnected) => Err("unavailable"),
            });
            self.pending = None;
        }
        true
    }
}
