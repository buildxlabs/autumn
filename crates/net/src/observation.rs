//! Opt-in metrics for one guarded HTTP request and its response body.

use std::{
    future::Future,
    sync::{Arc, Mutex, PoisonError},
};

use crate::{BlockReason, Error};

tokio::task_local! {
    static CURRENT: RequestObservation;
}

/// Observer for one guarded request. Use a fresh observer for each request.
#[derive(Debug, Clone, Default)]
pub struct RequestObservation(Arc<Mutex<RequestMetrics>>);

/// HTTP transport progress, including progress retained after cancellation.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct RequestMetrics {
    /// Response status, if headers arrived.
    pub status: Option<u16>,
    /// Response body bytes read so far.
    pub response_bytes: usize,
    /// Redirect hops seen, including a hop refused by the guard.
    pub redirect_hops: usize,
    /// The guard rule that blocked the request, if any.
    pub block_reason: Option<BlockReason>,
    /// The request or response read error, if any.
    pub error: Option<String>,
}

impl RequestObservation {
    /// Collects progress while polling a guarded send and response body read.
    pub async fn observe<F: Future>(&self, future: F) -> F::Output {
        CURRENT.scope(self.clone(), future).await
    }

    /// Copies the progress collected so far.
    #[must_use]
    pub fn metrics(&self) -> RequestMetrics {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

pub(crate) fn active() -> bool {
    CURRENT.try_with(|_| ()).is_ok()
}

pub(crate) fn record(update: impl FnOnce(&mut RequestMetrics)) {
    let _ = CURRENT.try_with(|observer| {
        update(&mut observer.0.lock().unwrap_or_else(PoisonError::into_inner));
    });
}

pub(crate) fn record_error(error: &Error) {
    record(|metrics| {
        metrics.error = Some(error.to_string());
        if let Error::Blocked { reason, .. } = error {
            metrics.block_reason = Some(*reason);
        }
    });
}
