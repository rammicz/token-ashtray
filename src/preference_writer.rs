//! Writes preference saves off the thread that accepts them.
use crate::config::{ConfigStore, Preferences};
use std::sync::mpsc;

/// Writes preference saves on its own thread, so a held `config.toml` cannot
/// stall the tray loop (#19) or the standalone board (#22) while the atomic
/// replace retries. Each save carries the full preferences, so only the
/// newest queued one is written. Dropping the writer waits for the queued
/// save, so an accepted save is written or logged before its owner returns.
pub(crate) struct PreferenceWriter {
    /// The job sender and the thread draining it; taken together on join.
    worker: Option<(mpsc::Sender<Preferences>, std::thread::JoinHandle<()>)>,
    failures: mpsc::Receiver<std::io::Error>,
}

impl PreferenceWriter {
    pub(crate) fn start(store: ConfigStore) -> Self {
        Self::start_waking(store, || {})
    }

    /// Like `start`, and calls `wake` once each failure can be read from
    /// `failures`, so a board shows it without waiting for input.
    pub(crate) fn start_waking(mut store: ConfigStore, wake: impl Fn() + Send + 'static) -> Self {
        Self::spawn(
            move |next| {
                *store.preferences_mut() = next;
                store.save()
            },
            wake,
        )
    }

    #[cfg(test)]
    pub(crate) fn start_with(
        save: impl FnMut(Preferences) -> std::io::Result<()> + Send + 'static,
    ) -> Self {
        Self::spawn(save, || {})
    }

    fn spawn(
        mut save: impl FnMut(Preferences) -> std::io::Result<()> + Send + 'static,
        wake: impl Fn() + Send + 'static,
    ) -> Self {
        let (jobs, queued) = mpsc::channel::<Preferences>();
        let (failed, failures) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("token-ashtray-preferences".into())
            .spawn(move || {
                while let Ok(next) = queued.recv() {
                    let newest = queued.try_iter().last().unwrap_or(next);
                    if let Err(error) = save(newest) {
                        let _ = failed.send(error);
                        wake();
                    }
                }
            })
            .expect("spawn the preference writer thread");
        Self {
            worker: Some((jobs, thread)),
            failures,
        }
    }

    pub(crate) fn submit(&self, next: Preferences) {
        if let Some((jobs, _)) = &self.worker
            && jobs.send(next).is_err()
        {
            eprintln!("Token Ashtray: the preference writer stopped; preferences were not saved");
        }
    }

    /// Failed writes not yet reported, for the owner to show.
    pub(crate) fn failures(&self) -> mpsc::TryIter<'_, std::io::Error> {
        self.failures.try_iter()
    }

    /// Waits for the queued save and returns the failures not yet reported.
    #[cfg(test)]
    pub(crate) fn finish(mut self) -> Vec<std::io::Error> {
        self.join();
        self.failures().collect()
    }

    fn join(&mut self) {
        if let Some((jobs, thread)) = self.worker.take() {
            drop(jobs);
            if thread.join().is_err() {
                eprintln!(
                    "Token Ashtray: the preference writer panicked; preferences were not saved"
                );
            }
        }
    }
}

impl Drop for PreferenceWriter {
    fn drop(&mut self) {
        self.join();
        for error in self.failures.try_iter() {
            eprintln!("Token Ashtray: could not save preferences: {error}");
        }
    }
}
