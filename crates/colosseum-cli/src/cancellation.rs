//! Cancellation shared by every durable driver. The first interrupt launches no
//! more units and gives those in flight a grace period; the second abandons
//! them. Either way the driver writes its checkpoint, so the run can resume.

use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// Seconds a game in flight has to finish once a stop is requested.
pub const DEFAULT_STOP_GRACE_SECONDS: u64 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CancelStage {
    Running,
    /// Launch nothing new; in-flight units may still finish.
    Stopping,
    /// Abandon in-flight units immediately.
    Abandon,
}

/// Handle to one run's stop state; clones share it.
#[derive(Debug, Clone)]
pub struct Cancellation {
    stage: Arc<watch::Sender<CancelStage>>,
    grace: Duration,
    /// When the stop was first requested. The grace period is measured from
    /// here, on Tokio's clock, which its timer uses.
    stopped_at: Arc<OnceLock<Instant>>,
    remaining_units: Option<Arc<AtomicU64>>,
}

impl Cancellation {
    #[must_use]
    pub fn new(grace: Duration) -> Self {
        Self {
            stage: Arc::new(watch::channel(CancelStage::Running).0),
            grace,
            stopped_at: Arc::new(OnceLock::new()),
            remaining_units: None,
        }
    }

    /// Unit budget: request a clean stop once this many units are committed. It
    /// takes the same path as an interrupt, so tests can reach that path
    /// without one.
    #[must_use]
    pub fn with_unit_budget(mut self, units: u64) -> Self {
        self.remaining_units = Some(Arc::new(AtomicU64::new(units)));
        if units == 0 {
            self.request_stop();
        }
        self
    }

    /// Count one committed unit against any budget.
    pub fn record_committed_unit(&self) {
        let Some(remaining) = &self.remaining_units else {
            return;
        };
        // Saturating decrement; `left` is the value before it.
        let mut left = remaining.load(Ordering::Acquire);
        while let Err(actual) = remaining.compare_exchange_weak(
            left,
            left.saturating_sub(1),
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            left = actual;
        }
        if left <= 1 {
            self.request_stop();
        }
    }

    /// A handle that is never triggered, for callers with no interrupt source.
    #[must_use]
    pub fn inactive() -> Self {
        Self::new(Duration::from_secs(DEFAULT_STOP_GRACE_SECONDS))
    }

    #[must_use]
    pub fn stage(&self) -> CancelStage {
        *self.stage.borrow()
    }

    /// True once new units must not be launched.
    #[must_use]
    pub fn stopping(&self) -> bool {
        self.stage() >= CancelStage::Stopping
    }

    /// Ask for a clean stop. Repeating it does not escalate.
    pub fn request_stop(&self) {
        // Only the first request starts the grace period.
        let _ = self.stopped_at.set(Instant::now());
        self.stage.send_if_modified(|stage| {
            if *stage == CancelStage::Running {
                *stage = CancelStage::Stopping;
                true
            } else {
                false
            }
        });
    }

    /// Abandon the units in flight now.
    pub fn request_abandon(&self) {
        let _ = self.stopped_at.set(Instant::now());
        self.stage.send_if_modified(|stage| {
            if *stage == CancelStage::Abandon {
                false
            } else {
                *stage = CancelStage::Abandon;
                true
            }
        });
    }

    /// Resolves when units in flight must be abandoned: the grace period ended
    /// or a second interrupt came. The deadline is absolute, because drivers
    /// rebuild this future on every completed unit and a relative delay would
    /// restart each time.
    pub async fn abandon(&self) {
        let mut stage = self.stage.subscribe();
        while *stage.borrow_and_update() == CancelStage::Running {
            if stage.changed().await.is_err() {
                // The sender outlives every driver, so a closed channel means
                // no stop will arrive.
                return std::future::pending().await;
            }
        }
        if *stage.borrow() == CancelStage::Abandon {
            return;
        }
        let deadline = self.stopped_at.get().copied().unwrap_or_else(Instant::now) + self.grace;
        let grace = tokio::time::sleep_until(deadline);
        tokio::pin!(grace);
        loop {
            tokio::select! {
                () = &mut grace => return,
                changed = stage.changed() => {
                    if changed.is_err() {
                        return std::future::pending().await;
                    }
                    if *stage.borrow_and_update() == CancelStage::Abandon {
                        return;
                    }
                }
            }
        }
    }

    /// Listen for interrupts (Ctrl+C on Windows, `SIGINT` on Unix) while the
    /// returned task lives. The first requests a clean stop, later ones abandon
    /// the work in flight.
    #[must_use]
    pub fn listen_for_interrupts(&self) -> InterruptListener {
        let cancellation = self.clone();
        let grace = self.grace;
        InterruptListener(tokio::spawn(async move {
            loop {
                if tokio::signal::ctrl_c().await.is_err() {
                    return;
                }
                if cancellation.stage() == CancelStage::Running {
                    cancellation.request_stop();
                    eprintln!(
                        "stopping: no new work will be launched; games in flight have {} seconds to finish (interrupt again to abandon them)",
                        grace.as_secs()
                    );
                } else {
                    cancellation.request_abandon();
                    eprintln!("abandoning games in flight; the run directory can be resumed");
                }
            }
        }))
    }
}

/// Stops listening when dropped.
#[derive(Debug)]
pub struct InterruptListener(JoinHandle<()>);

impl Drop for InterruptListener {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The tests that wait run on a paused clock, so each wait is exact and
    // takes no real time.

    #[tokio::test(start_paused = true)]
    async fn a_healthy_run_never_reaches_the_abandon_point() {
        let cancellation = Cancellation::new(Duration::from_millis(10));
        assert!(!cancellation.stopping());
        assert!(
            tokio::time::timeout(Duration::from_secs(3_600), cancellation.abandon())
                .await
                .is_err()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_clean_stop_abandons_only_after_the_grace_period() {
        let grace = Duration::from_secs(30);
        let cancellation = Cancellation::new(grace);
        cancellation.request_stop();
        let requested = Instant::now();
        assert!(cancellation.stopping());
        assert_eq!(cancellation.stage(), CancelStage::Stopping);
        assert!(
            tokio::time::timeout(grace - Duration::from_millis(1), cancellation.abandon())
                .await
                .is_err(),
            "in-flight work was abandoned before its grace period"
        );
        tokio::time::timeout(Duration::from_millis(2), cancellation.abandon())
            .await
            .expect("the bounded grace period must expire");
        assert!(requested.elapsed() >= grace);
    }

    #[tokio::test(start_paused = true)]
    async fn a_second_interrupt_abandons_without_waiting() {
        let grace = Duration::from_secs(3_600);
        let cancellation = Cancellation::new(grace);
        cancellation.request_stop();
        let requested = Instant::now();
        let escalate = cancellation.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            escalate.request_abandon();
        });
        cancellation.abandon().await;
        assert_eq!(cancellation.stage(), CancelStage::Abandon);
        assert!(
            requested.elapsed() < grace,
            "a second interrupt must not wait for the grace period"
        );
    }

    /// Drivers rebuild the abandon future on every completed unit, so a grace
    /// period measured from each rebuild would never expire.
    #[tokio::test(start_paused = true)]
    async fn the_grace_period_runs_once_from_the_interrupt() {
        let grace = Duration::from_millis(150);
        let cancellation = Cancellation::new(grace);
        cancellation.request_stop();
        let requested = Instant::now();

        let mut abandoned = false;
        for _ in 0..12 {
            // Each pass is one completed unit re-entering the select.
            if tokio::time::timeout(Duration::from_millis(30), cancellation.abandon())
                .await
                .is_ok()
            {
                abandoned = true;
                break;
            }
        }
        assert!(
            abandoned,
            "the grace period restarted on every commit instead of running once"
        );
        assert!(
            requested.elapsed() >= grace,
            "in-flight work was abandoned before its grace period elapsed"
        );
    }

    #[tokio::test]
    async fn an_exhausted_unit_budget_requests_the_same_clean_stop() {
        let cancellation = Cancellation::new(Duration::from_millis(50)).with_unit_budget(2);
        cancellation.record_committed_unit();
        assert!(!cancellation.stopping(), "stopped one unit early");
        cancellation.record_committed_unit();
        assert_eq!(cancellation.stage(), CancelStage::Stopping);
        // Units past the budget do not escalate to abandonment.
        cancellation.record_committed_unit();
        assert_eq!(cancellation.stage(), CancelStage::Stopping);
    }

    #[tokio::test]
    async fn a_run_without_a_budget_is_never_stopped_by_committing_units() {
        let cancellation = Cancellation::new(Duration::from_millis(50));
        for _ in 0..100 {
            cancellation.record_committed_unit();
        }
        assert!(!cancellation.stopping());
    }

    #[tokio::test]
    async fn repeating_a_stop_does_not_escalate_it() {
        let cancellation = Cancellation::new(Duration::from_millis(200));
        cancellation.request_stop();
        cancellation.request_stop();
        assert_eq!(cancellation.stage(), CancelStage::Stopping);
    }
}
