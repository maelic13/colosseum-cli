//! Faults as they are counted, and the policy that says when a run is void.

use super::*;

/// When engine faults make a run invalid.
///
/// A fixed-size run has fixed limits. A sequential run cannot know its length,
/// so a limit it was not given explicitly grows with the games it has played:
/// at every commit it is the larger of the floor and a rate of those games. A
/// rare forfeit — an operating system holding a process for tens of
/// milliseconds — is then scored as the loss it is and the test goes on, while
/// an engine that keeps faulting still voids it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct FaultPolicy {
    /// Engine faults tolerated, or the floor of the growing limit.
    pub max_engine_faults: u32,
    /// Time losses tolerated, or the floor of the growing limit. A time loss
    /// is also an engine fault.
    pub max_time_losses: u32,
    /// Which limits grow with the games played, and at what rate.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate: Option<FaultRate>,
}

/// A fault limit that rises with the games played.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct FaultRate {
    /// Faults tolerated per thousand games played.
    pub per_mille: u32,
    /// The engine-fault limit grows.
    pub engine_faults: bool,
    /// The time-loss limit grows.
    pub time_losses: bool,
}

/// The fewest engine faults a sequential run tolerates by default.
pub const SEQUENTIAL_FAULT_FLOOR: u32 = 3;

/// Engine faults a sequential run tolerates per thousand games played: 0.5%.
pub const SEQUENTIAL_FAULT_PER_MILLE: u32 = 5;

impl FaultPolicy {
    /// A sequential run's policy from its two flags. An omitted engine-fault
    /// limit grows from [`SEQUENTIAL_FAULT_FLOOR`] at
    /// [`SEQUENTIAL_FAULT_PER_MILLE`]; an omitted time-loss limit follows it,
    /// since a time loss is an engine fault. A limit given explicitly stays
    /// fixed, so `0` invalidates on the first fault of its kind.
    #[must_use]
    pub fn sequential(max_engine_faults: Option<u32>, max_time_losses: Option<u32>) -> Self {
        let engine_grows = max_engine_faults.is_none();
        let time_grows = max_time_losses.is_none() && engine_grows;
        let max_engine_faults = max_engine_faults.unwrap_or(SEQUENTIAL_FAULT_FLOOR);
        Self {
            max_engine_faults,
            max_time_losses: max_time_losses.unwrap_or(max_engine_faults),
            rate: (engine_grows || time_grows).then_some(FaultRate {
                per_mille: SEQUENTIAL_FAULT_PER_MILLE,
                engine_faults: engine_grows,
                time_losses: time_grows,
            }),
        }
    }

    /// Engine faults tolerated after `games` games.
    #[must_use]
    pub fn engine_limit(&self, games: u64) -> u64 {
        grown(
            self.max_engine_faults,
            self.rate.filter(|rate| rate.engine_faults),
            games,
        )
    }

    /// Time losses tolerated after `games` games.
    #[must_use]
    pub fn time_limit(&self, games: u64) -> u64 {
        grown(
            self.max_time_losses,
            self.rate.filter(|rate| rate.time_losses),
            games,
        )
    }

    /// Whether `faults` over `games` games make the run invalid.
    #[must_use]
    pub fn exceeded(&self, faults: MatchFaultCounts, games: u64) -> bool {
        u64::from(faults.engine_total()) > self.engine_limit(games)
            || u64::from(faults.time_total()) > self.time_limit(games)
    }
}

pub(super) fn grown(floor: u32, rate: Option<FaultRate>, games: u64) -> u64 {
    let floor = u64::from(floor);
    rate.map_or(floor, |rate| {
        floor.max(games.saturating_mul(u64::from(rate.per_mille)) / 1000)
    })
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatchFaultCounts {
    pub engine_a: u32,
    pub engine_b: u32,
    pub time_losses_a: u32,
    pub time_losses_b: u32,
    pub infrastructure: u32,
}

impl MatchFaultCounts {
    /// Add another count to this one.
    pub(crate) fn absorb(&mut self, other: Self) {
        self.engine_a += other.engine_a;
        self.engine_b += other.engine_b;
        self.time_losses_a += other.time_losses_a;
        self.time_losses_b += other.time_losses_b;
        self.infrastructure += other.infrastructure;
    }

    pub(crate) fn engine_total(self) -> u32 {
        self.engine_a + self.engine_b
    }

    pub(crate) fn time_total(self) -> u32 {
        self.time_losses_a + self.time_losses_b
    }
}

pub(crate) fn record_fault(
    counts: &mut MatchFaultCounts,
    white: MatchSide,
    fault: Option<&GameFault>,
) {
    match fault {
        Some(GameFault::Engine { side, kind, .. }) => {
            let named_side = match side {
                GameSide::White => white,
                GameSide::Black => white.other(),
            };
            let (engine, time) = match named_side {
                MatchSide::A => (&mut counts.engine_a, &mut counts.time_losses_a),
                MatchSide::B => (&mut counts.engine_b, &mut counts.time_losses_b),
            };
            *engine += 1;
            if matches!(kind, EngineFaultKind::Timeout) {
                *time += 1;
            }
        }
        Some(GameFault::Infrastructure { .. }) => counts.infrastructure += 1,
        None => {}
    }
}
