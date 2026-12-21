//! CPU slots, the engines each slot keeps, and the loop every driver runs its
//! games through.

use super::*;

/// The slot a game held, and when. The span runs from before its first engine
/// was spawned until both were released, so spans on one slot never overlap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotOccupancy {
    /// Zero-based.
    pub index: usize,
    pub started_unix_us: u64,
    pub ended_unix_us: u64,
    /// The highest share of the slot's CPU time that went to work outside the
    /// run in any 500 ms interval overlapping the game. Absent when the host is
    /// not measured or no interval closed during the game.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outside_share_max: Option<LoadShare>,
}

/// Free-slot pool. A unit (a game or a colour-reversed pair) holds its slot
/// until its engines have exited or are ready for the next unit. A slot picked
/// by game number could still be busy, and two games would then share pinned
/// CPUs.
#[derive(Debug)]
pub struct SlotPool {
    held: Vec<bool>,
}

impl SlotPool {
    pub(super) fn new(slots: usize) -> Self {
        Self {
            held: vec![false; slots],
        }
    }

    /// Take the lowest-numbered free slot.
    pub fn take(&mut self) -> Option<usize> {
        let position = self.held.iter().position(|held| !held)?;
        self.held[position] = true;
        Some(position)
    }

    /// The unit's engines must have exited or be ready for the next unit.
    pub fn give_back(&mut self, position: usize) {
        debug_assert!(
            self.held.get(position).copied().unwrap_or(false),
            "slot {position} given back while free"
        );
        if let Some(held) = self.held.get_mut(position) {
            *held = false;
        }
    }

    #[must_use]
    pub fn held(&self) -> usize {
        self.held.iter().filter(|held| **held).count()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SlotsEnded {
    Drained,
    /// The cancellation's grace ran out and the units in flight were aborted.
    Abandoned,
}

pub(crate) struct Slots<'a> {
    pub(crate) pool: SlotPool,
    pub(crate) concurrency: usize,
    /// Its abandon signal aborts the units in flight.
    pub(crate) abandon: &'a Cancellation,
}

/// Slot loop. While a slot is free it asks `next` for a unit (`None`: nothing
/// to launch now) and spawns `launch`'s future; `done` gets each result on the
/// loop task, in the order units finish. It ends when nothing is in flight or
/// to be launched, on abandon, or on any error. Units still in flight are then
/// aborted and awaited, so no engine process outlives the call.
pub(crate) async fn run_on_slots<S, U, O, E, F>(
    state: &mut S,
    slots: Slots<'_>,
    mut next: impl FnMut(&mut S) -> Result<Option<U>, E>,
    mut launch: impl FnMut(&mut S, U, usize) -> F,
    mut done: impl FnMut(&mut S, O) -> Result<(), E>,
    worker_failed: impl Fn(tokio::task::JoinError) -> E,
) -> Result<SlotsEnded, E>
where
    F: std::future::Future<Output = O> + Send + 'static,
    O: Send + 'static,
{
    let Slots {
        mut pool,
        concurrency,
        abandon,
    } = slots;
    let mut workers = tokio::task::JoinSet::new();
    loop {
        while workers.len() < concurrency {
            let unit = match next(state) {
                Ok(Some(unit)) => unit,
                Ok(None) => break,
                Err(error) => {
                    end_in_flight(&mut workers).await;
                    return Err(error);
                }
            };
            let position = pool
                .take()
                .expect("a run keeps no more units live than it has slots");
            debug_assert_eq!(pool.held(), workers.len() + 1);
            let work = launch(state, unit, position);
            workers.spawn(async move { (position, work.await) });
        }
        if workers.is_empty() {
            return Ok(SlotsEnded::Drained);
        }
        let joined = tokio::select! {
            joined = workers.join_next() => joined,
            () = abandon.abandon() => {
                end_in_flight(&mut workers).await;
                return Ok(SlotsEnded::Abandoned);
            }
        };
        let Some(joined) = joined else {
            return Ok(SlotsEnded::Drained);
        };
        let (position, output) = match joined {
            Ok(joined) => joined,
            Err(error) => {
                end_in_flight(&mut workers).await;
                return Err(worker_failed(error));
            }
        };
        pool.give_back(position);
        if let Err(error) = done(state, output) {
            end_in_flight(&mut workers).await;
            return Err(error);
        }
    }
}

/// Abort the units in flight and wait for them. Dropping a unit's future kills
/// its engines, and the wait ensures that has happened on return.
async fn end_in_flight<T: 'static>(workers: &mut tokio::task::JoinSet<T>) {
    workers.abort_all();
    while workers.join_next().await.is_some() {}
}

/// Microseconds since the Unix epoch: the wall clock read once per process,
/// advanced by the monotonic clock. A time sync during a run thus cannot make
/// two spans on one slot overlap.
pub(super) fn unix_us() -> u64 {
    static ANCHOR: std::sync::OnceLock<(u64, std::time::Instant)> = std::sync::OnceLock::new();
    let (wall_us, started) = ANCHOR.get_or_init(|| {
        let wall = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| {
                u64::try_from(since.as_micros()).unwrap_or(u64::MAX)
            });
        (wall, std::time::Instant::now())
    });
    let elapsed = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
    wall_us.saturating_add(elapsed)
}

/// Whether a slot's engines live for one game or for the whole run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum EngineProcesses {
    /// Each slot keeps its two engine processes from game to game, restarting
    /// one after a fault or when its launch or option names change, as a
    /// runner that keeps engines for a whole tournament does. An engine's
    /// one-time work is paid once per run, not inside a game's search.
    #[default]
    PerSlot,
    /// Two fresh processes per game, ended with it.
    PerGame,
}

/// Each slot's kept engines, engine A at index 0 and B at 1, whichever colour
/// they play.
pub struct SlotEngines {
    slots: Vec<tokio::sync::Mutex<[Option<KeptEngine>; 2]>>,
}

impl std::fmt::Debug for SlotEngines {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SlotEngines")
            .field("slots", &self.slots.len())
            .finish()
    }
}

impl SlotEngines {
    /// `None` when every game starts its own engines.
    #[must_use]
    pub fn for_mode(mode: EngineProcesses, slots: usize) -> Option<Arc<Self>> {
        (mode == EngineProcesses::PerSlot).then(|| {
            Arc::new(Self {
                slots: (0..slots)
                    .map(|_| tokio::sync::Mutex::new([None, None]))
                    .collect(),
            })
        })
    }

    pub(crate) async fn take(&self, slot: usize) -> [Option<KeptEngine>; 2] {
        match self.slots.get(slot) {
            Some(engines) => std::mem::take(&mut *engines.lock().await),
            None => [None, None],
        }
    }

    pub(crate) async fn put(&self, slot: usize, engines: [Option<KeptEngine>; 2]) {
        if let Some(stored) = self.slots.get(slot) {
            *stored.lock().await = engines;
        }
    }

    /// Quit every kept engine at the end of a run. Any it does not reach is
    /// killed when its handle drops.
    pub async fn shutdown(&self) {
        for slot in &self.slots {
            let engines = std::mem::take(&mut *slot.lock().await);
            for engine in engines.into_iter().flatten() {
                engine.quit().await;
            }
        }
    }
}
