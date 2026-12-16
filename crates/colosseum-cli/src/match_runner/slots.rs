//! The CPU slots games run on, the engines each slot keeps, and the one loop every driver runs its units through.

use super::*;

/// Which CPU slot a game ran on, and when it held it.
///
/// The span runs from before the game's first engine was spawned to after both
/// of its engine processes had exited, in microseconds since the Unix epoch.
/// Two games on one slot never overlap; a run's journal is the record of that.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotOccupancy {
    /// The slot, counting from zero, as the execution plan numbers it.
    pub index: usize,
    pub started_unix_us: u64,
    pub ended_unix_us: u64,
    /// The highest share of the slot's covered CPUs' time that went to work
    /// outside the run, over the 500 ms intervals that overlapped the game
    /// and had closed when it ended. Absent where the host is not measured,
    /// and for a game shorter than what remained of one interval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outside_share_max: Option<LoadShare>,
}

/// The slots of a run's execution plan that no unit holds.
///
/// A unit — a game, or a colour-reversed pair — takes a slot before its first
/// engine is spawned and gives it back only after the engine processes of its
/// last game have exited. Choosing a slot by arithmetic on the game number
/// placed a new game on a slot still playing while a finished one idled: two
/// games on one pinned CPU, whose searches then alternate in scheduler quanta.
/// Taking a free slot cannot do that, and a run keeps exactly as many units
/// live as it has slots.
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

    /// Take the lowest-numbered free slot, or `None` when every slot is held.
    pub fn take(&mut self) -> Option<usize> {
        let position = self.held.iter().position(|held| !held)?;
        self.held[position] = true;
        Some(position)
    }

    /// Give a slot back. Its unit's engines have exited.
    pub fn give_back(&mut self, position: usize) {
        debug_assert!(
            self.held.get(position).copied().unwrap_or(false),
            "slot {position} given back while free"
        );
        if let Some(held) = self.held.get_mut(position) {
            *held = false;
        }
    }

    /// Slots currently held: the number of live units.
    #[must_use]
    pub fn held(&self) -> usize {
        self.held.iter().filter(|held| **held).count()
    }
}

/// How a slot loop ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SlotsEnded {
    /// Nothing was left to launch, and every launched unit was handled.
    Drained,
    /// The cancellation's grace ran out and the units in flight were aborted.
    Abandoned,
}

/// Where a slot loop runs its units.
pub(crate) struct Slots<'a> {
    pub(crate) pool: SlotPool,
    pub(crate) concurrency: usize,
    /// Abandon the units in flight when this cancellation says to.
    pub(crate) abandon: &'a Cancellation,
}

/// Run units on slots: the one loop every driver shares.
///
/// `next` is asked for a unit only when a slot is free; `None` means nothing
/// is to be launched now (the run is stopping, its schedule is spent, or its
/// own rule says so). `launch` turns the unit into its work on the slot it
/// holds, the lowest-numbered free one. A finished unit gives its slot back
/// — its engines have exited, or are kept ready for the slot's next unit —
/// and is handed to `done` on the loop task, in the order units are joined.
/// The loop ends when nothing is in flight and nothing is to be launched,
/// or when the cancellation abandons the units in flight: one cancellation
/// path, which gives them their bounded grace before aborting them. Whether a
/// stop still launches units is `next`'s to say. An error from `next`, from
/// `done` or from a worker ends it too. However it ends, no unit's work
/// outlives the call: the units still in flight are aborted and waited for,
/// so their engine processes have been ended when it returns.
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

/// Abort the units in flight and wait until each is gone. A unit's future is
/// dropped when it is aborted, and with it the engine processes it holds,
/// which are killed on drop; waiting for the aborts means that has happened
/// before the loop returns, not at some later point of the runtime's choosing.
async fn end_in_flight<T: 'static>(workers: &mut tokio::task::JoinSet<T>) {
    workers.abort_all();
    while workers.join_next().await.is_some() {}
}

/// Microseconds since the Unix epoch, anchored once per process to the wall
/// clock and advanced by the monotonic clock. The journal's slot spans read
/// as a timeline, and a wall-clock step during a run (a time sync) cannot
/// make two spans on one slot appear to overlap.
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

/// The engines each slot keeps between its games, one per side: index 0 is
/// engine A, 1 is engine B, whichever colour they play. A slot has one live
/// game at a time, so a slot's engines are never shared between two games.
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
    /// A store for `mode`: `None` when every game starts its own engines.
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

    /// Quit every kept engine. A run calls this when it ends; engines it
    /// never reaches are killed with their handles.
    pub async fn shutdown(&self) {
        for slot in &self.slots {
            let engines = std::mem::take(&mut *slot.lock().await);
            for engine in engines.into_iter().flatten() {
                engine.quit().await;
            }
        }
    }
}
