//! Fault counts, and the policy that says when they void a run.

use super::*;

/// When engine faults void a run. A fixed-size run has fixed limits. A limit
/// not given to a sequential run is the larger of a floor and a rate of the
/// games played, so a rare forfeit is scored as a loss while a faulting engine
/// still voids the run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct FaultPolicy {
    /// The fixed limit, or the floor of a growing one.
    pub max_engine_faults: u32,
    /// The same for time losses, which are engine faults too.
    pub max_time_losses: u32,
    /// Set when a limit grows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate: Option<FaultRate>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct FaultRate {
    pub per_mille: u32,
    /// Whether the engine-fault limit grows.
    pub engine_faults: bool,
    /// Whether the time-loss limit grows.
    pub time_losses: bool,
}

pub const SEQUENTIAL_FAULT_FLOOR: u32 = 3;

/// 0.5% of the games played.
pub const SEQUENTIAL_FAULT_PER_MILLE: u32 = 5;

impl FaultPolicy {
    /// The policy from a sequential run's two flags. An omitted engine-fault
    /// limit grows and an omitted time-loss limit follows it. A given limit is
    /// fixed, so `0` voids the run on the first fault of its kind.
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

    #[must_use]
    pub fn engine_limit(&self, games: u64) -> u64 {
        grown(
            self.max_engine_faults,
            self.rate.filter(|rate| rate.engine_faults),
            games,
        )
    }

    #[must_use]
    pub fn time_limit(&self, games: u64) -> u64 {
        grown(
            self.max_time_losses,
            self.rate.filter(|rate| rate.time_losses),
            games,
        )
    }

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
