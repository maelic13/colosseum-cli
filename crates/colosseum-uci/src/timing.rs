//! Stamps of one search's round trip, from `go` through the engine to the game
//! task holding its `bestmove`. The clock charges one interval for all of it;
//! the stamps show where any time beyond the engine's own went. Each is taken
//! by the thread that does the step: the game task, the pipe's writer or its
//! reader.

use std::time::{Duration, Instant};

use crate::cpu_time::ProcessSample;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchTiming {
    /// Just before the game task sends `go`, `stop` or `ponderhit`. The charged
    /// interval starts here.
    pub go_stamped: Instant,
    /// When the command's write completed, by the writer thread's stamp. Until
    /// the answer arrives it is when the command was queued.
    pub write_returned: Instant,
    /// The charged interval may not end after this.
    pub deadline: Instant,
    /// First `info` line, stamped by the reader thread.
    pub first_info: Option<Instant>,
    /// Last `info` line, stamped by the reader thread.
    pub last_info: Option<Instant>,
    /// The `time` field of that last `info`, when it had one.
    pub last_info_time_ms: Option<u64>,
    /// The last `time` any `info` gave: the engine's own account of its search.
    pub engine_time_ms: Option<u64>,
    /// The `bestmove`, stamped by the reader thread. The charged interval ends
    /// here.
    pub bestmove_arrived: Option<Instant>,
    /// When the game task took the `bestmove`.
    pub consumed: Option<Instant>,
    /// The `bestmove` came after the deadline.
    pub late: bool,
    /// The engine's clock started before the charge did, at `go ponder` before
    /// `ponderhit` or at `go` before `stop`. Its reported times then cannot be
    /// set against the charged interval.
    pub earlier_origin: bool,
    /// From the write of `go ponder` to the write of `ponderhit`. `None` for
    /// any other search, and for a ponder search that had already answered.
    pub ponder_gap: Option<Duration>,
    /// The process's counters just before `go_stamped`, where the platform has
    /// them.
    pub process_at_go: Option<ProcessSample>,
    /// The same when the game task took the `bestmove`.
    pub process_at_answer: Option<ProcessSample>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoundTripPhase {
    /// `go` stamped to its write completed: the harness writing.
    GoWrite,
    /// Write completed to first `info`: the engine starting to search, and its
    /// report crossing the pipe.
    ToFirstInfo,
    /// First to last `info`: the engine searching.
    BetweenInfo,
    /// Last `info` to `bestmove` arrived: the engine finishing, and its answer
    /// crossing the pipe.
    LastInfoToBestmove,
    /// `bestmove` arrived to the game task taking it. Not charged, but it shows
    /// a slow harness.
    BestmoveToConsumed,
}

impl SearchTiming {
    #[must_use]
    pub fn new(go_stamped: Instant, write_returned: Instant, deadline: Instant) -> Self {
        Self {
            go_stamped,
            write_returned,
            deadline,
            first_info: None,
            last_info: None,
            last_info_time_ms: None,
            engine_time_ms: None,
            bestmove_arrived: None,
            consumed: None,
            late: false,
            earlier_origin: false,
            ponder_gap: None,
            process_at_go: None,
            process_at_answer: None,
        }
    }

    pub fn info(&mut self, arrived: Instant, time_ms: Option<u64>) {
        self.first_info.get_or_insert(arrived);
        self.last_info = Some(arrived);
        self.last_info_time_ms = time_ms;
        if time_ms.is_some() {
            self.engine_time_ms = time_ms;
        }
    }

    /// `None` unless both ends of the phase were seen.
    #[must_use]
    pub fn phase(&self, phase: RoundTripPhase) -> Option<Duration> {
        let (from, to) = match phase {
            RoundTripPhase::GoWrite => (Some(self.go_stamped), Some(self.write_returned)),
            RoundTripPhase::ToFirstInfo => (Some(self.write_returned), self.first_info),
            RoundTripPhase::BetweenInfo => (self.first_info, self.last_info),
            RoundTripPhase::LastInfoToBestmove => (self.last_info, self.bestmove_arrived),
            RoundTripPhase::BestmoveToConsumed => (self.bestmove_arrived, self.consumed),
        };
        Some(to?.saturating_duration_since(from?))
    }

    #[must_use]
    pub fn since_go(&self, instant: Instant) -> Duration {
        instant.saturating_duration_since(self.go_stamped)
    }

    /// `go` stamped to `bestmove` arrived.
    #[must_use]
    pub fn charged(&self) -> Option<Duration> {
        self.bestmove_arrived.map(|arrived| self.since_go(arrived))
    }

    /// Charged time minus the engine's reported time: the cost of the round
    /// trip. Rounding in the engine's report can make it negative.
    #[must_use]
    pub fn overhead_ns(&self) -> Option<i64> {
        if self.earlier_origin {
            return None;
        }
        let charged = self.charged()?;
        let engine = self.engine_time_ms?;
        Some(signed_ns(charged) - i64::try_from(engine).ok()?.saturating_mul(1_000_000))
    }

    /// Arrival of the last `info` minus the time it reports: the engine's delay
    /// in starting after `go`, plus the pipe's.
    #[must_use]
    pub fn last_info_lag_ns(&self) -> Option<i64> {
        if self.earlier_origin {
            return None;
        }
        let arrived = self.since_go(self.last_info?);
        let reported = self.last_info_time_ms?;
        Some(signed_ns(arrived) - i64::try_from(reported).ok()?.saturating_mul(1_000_000))
    }
}

impl SearchTiming {
    /// Charged time minus the process's CPU time: how long the engine was not
    /// running while its clock ran. With several threads the CPU time exceeds
    /// the wall time, and the negative value says nothing.
    #[must_use]
    pub fn held_ns(&self) -> Option<i64> {
        let charged = self.charged()?;
        let consumed = self
            .process_at_answer?
            .cpu_ns
            .checked_sub(self.process_at_go?.cpu_ns)?;
        Some(signed_ns(charged) - i64::try_from(consumed).ok()?)
    }

    /// Kernel CPU time over the search, in steps of 10 or 15.6 ms: enough to
    /// find a burst of tens of milliseconds.
    #[must_use]
    pub fn kernel_ns(&self) -> Option<u64> {
        self.process_at_answer?
            .kernel_ns
            .checked_sub(self.process_at_go?.kernel_ns)
    }

    #[must_use]
    pub fn page_faults(&self) -> Option<u64> {
        self.process_at_answer?
            .page_faults
            .checked_sub(self.process_at_go?.page_faults)
    }
}

fn signed_ns(duration: Duration) -> i64 {
    i64::try_from(duration.as_nanos()).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    #[test]
    fn each_phase_runs_from_one_stamp_to_the_next() {
        let go = Instant::now();
        let mut timing = SearchTiming::new(go, go + ms(1), go + ms(1_000));
        timing.info(go + ms(5), Some(2));
        timing.info(go + ms(40), Some(35));
        timing.info(go + ms(41), None);
        timing.bestmove_arrived = Some(go + ms(60));
        timing.consumed = Some(go + ms(75));
        assert_eq!(timing.phase(RoundTripPhase::GoWrite), Some(ms(1)));
        assert_eq!(timing.phase(RoundTripPhase::ToFirstInfo), Some(ms(4)));
        assert_eq!(timing.phase(RoundTripPhase::BetweenInfo), Some(ms(36)));
        assert_eq!(
            timing.phase(RoundTripPhase::LastInfoToBestmove),
            Some(ms(19))
        );
        assert_eq!(
            timing.phase(RoundTripPhase::BestmoveToConsumed),
            Some(ms(15))
        );
        assert_eq!(timing.charged(), Some(ms(60)));
        // The last `time` reported is 35 ms; the `info` after it carried none.
        assert_eq!(timing.engine_time_ms, Some(35));
        assert_eq!(timing.overhead_ns(), Some(25_000_000));
        assert_eq!(timing.last_info_lag_ns(), None);
    }

    #[test]
    fn a_search_with_no_answer_has_no_charged_time_or_overhead() {
        let go = Instant::now();
        let mut timing = SearchTiming::new(go, go, go + ms(50));
        timing.info(go + ms(30), Some(10));
        assert_eq!(timing.charged(), None);
        assert_eq!(timing.overhead_ns(), None);
        assert_eq!(timing.phase(RoundTripPhase::LastInfoToBestmove), None);
        assert_eq!(timing.last_info_lag_ns(), Some(20_000_000));
    }

    #[test]
    fn a_search_timed_from_ponderhit_has_no_overhead_against_a_clock_started_at_go_ponder() {
        let go = Instant::now();
        let mut timing = SearchTiming::new(go, go, go + ms(500));
        // The engine has pondered for 400 ms and counts them.
        timing.info(go + ms(10), Some(410));
        timing.bestmove_arrived = Some(go + ms(12));
        timing.earlier_origin = true;
        assert_eq!(timing.charged(), Some(ms(12)));
        assert_eq!(timing.overhead_ns(), None);
        assert_eq!(timing.last_info_lag_ns(), None);
    }

    fn sample(cpu_ms: u64, kernel_ms: u64, page_faults: u64) -> ProcessSample {
        ProcessSample {
            cpu_ns: cpu_ms * 1_000_000,
            kernel_ns: kernel_ms * 1_000_000,
            page_faults,
            efficiency_ns: None,
        }
    }

    /// Held time is charged time without CPU: nearly all of an 80 ms sleep,
    /// none of a busy search, and negative with two threads.
    #[test]
    fn a_sleeping_engine_is_held_and_a_spinning_one_is_not() {
        let go = Instant::now();
        let searched = |cpu_ms: u64| {
            let mut timing = SearchTiming::new(go, go, go + ms(1_000));
            timing.bestmove_arrived = Some(go + ms(80));
            timing.process_at_go = Some(sample(500, 100, 1_000));
            timing.process_at_answer = Some(sample(500 + cpu_ms, 116, 1_025));
            timing
        };
        let sleeping = searched(1);
        assert_eq!(sleeping.held_ns(), Some(79_000_000));
        assert_eq!(sleeping.kernel_ns(), Some(16_000_000));
        assert_eq!(sleeping.page_faults(), Some(25));
        assert_eq!(searched(80).held_ns(), Some(0));
        assert_eq!(searched(160).held_ns(), Some(-80_000_000));

        // Nothing is claimed without both readings and an answer.
        let mut unread = searched(1);
        unread.process_at_answer = None;
        assert_eq!(unread.held_ns(), None);
        assert_eq!(unread.kernel_ns(), None);
        let mut unanswered = searched(1);
        unanswered.bestmove_arrived = None;
        assert_eq!(unanswered.held_ns(), None);
        // A counter that went backwards is no reading.
        let mut reset = searched(1);
        reset.process_at_answer = Some(sample(0, 0, 0));
        assert_eq!(reset.held_ns(), None);
        assert_eq!(reset.page_faults(), None);
    }

    #[test]
    fn an_engine_reporting_more_than_it_was_charged_has_negative_overhead() {
        let go = Instant::now();
        let mut timing = SearchTiming::new(go, go, go + ms(50));
        timing.info(go + ms(10), Some(12));
        timing.bestmove_arrived = Some(go + ms(11));
        assert_eq!(timing.overhead_ns(), Some(-1_000_000));
    }
}
