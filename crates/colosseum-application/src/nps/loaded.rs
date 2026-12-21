//! A loaded read: many one-thread engines search at once, each on a core of its
//! own, so both arms meet the memory traffic and shared cache of a full gate.
//! Waiting for a busy memory system counts as CPU time and being off the
//! processor does not, so each engine is timed by its process's CPU time.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::task::Poll;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::{
    ApplicationError, CpuAllocation, EngineSession, EngineSessionFactory, LogicalCpuId,
    ProcessCpuTime, SearchLimit, SearchRequest,
};

use super::run::{NpsProgress, measure, open_all, shutdown_all};
use super::schedule::{arms, loaded_schedule};
use super::summary::rate;
use super::{
    NpsError, NpsExperimentDesign, NpsExperimentParticipant, NpsMeasuredSample, NpsScheduleEntry,
    domain_error, efficiency_core_share,
};

/// How long an engine has to answer the `stop` that ends its uncounted search.
const STOP_DEADLINE_MS: u64 = 10_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NpsLoad {
    /// One engine per entry, on these logical CPUs of one physical core; empty
    /// entries when the engines are not pinned.
    pub cores: Vec<Vec<LogicalCpuId>>,
    /// False where the system cannot pin a process. The engines then run where
    /// it puts them, and the arms exchange no real core.
    #[serde(default = "super::yes", skip_serializing_if = "super::is_true")]
    pub pinned: bool,
    /// How many positions of the file count, from its start. An engine that has
    /// searched them goes on with the next ones as load for the others.
    pub counted_positions: usize,
}

/// One engine in one cycle, timed as a whole: from just before its first
/// counted `go` to just after its last counted `bestmove`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NpsEngineCycle {
    pub cycle: u32,
    /// The engine's place in [`NpsLoad::cores`].
    pub engine: u32,
    pub cpus: Vec<LogicalCpuId>,
    pub participant_index: usize,
    pub arm: String,
    pub build: String,
    pub searches: u64,
    /// The requested nodes of those searches.
    pub nodes: u64,
    /// CPU time of the engine's process.
    pub cpu_ns: u64,
    /// The part of `cpu_ns` spent on efficiency cores, where the system tells.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub efficiency_cpu_ns: Option<u64>,
    /// Wall time, the gaps between searches included.
    pub wall_ns: u64,
}

impl NpsEngineCycle {
    #[must_use]
    pub fn figures(&self) -> NpsEngineFigures {
        NpsEngineFigures {
            cpu_rate_nps: rate(self.nodes, self.cpu_ns),
            span_wall_rate_nps: rate(self.nodes, self.wall_ns),
            cpu_over_wall: self.cpu_ns as f64 / self.wall_ns.max(1) as f64,
            efficiency_core_share: efficiency_core_share([Some(ProcessCpuTime {
                total_ns: self.cpu_ns,
                efficiency_ns: self.efficiency_cpu_ns,
            })]),
            engine: self.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpsEngineFigures {
    #[serde(flatten)]
    pub engine: NpsEngineCycle,
    /// Requested nodes over the CPU time.
    pub cpu_rate_nps: f64,
    /// Requested nodes over the wall time of the same span. Other reads divide
    /// by the searches' own times, which leave out the gaps between them.
    pub span_wall_rate_nps: f64,
    /// Below one by the time the engine was off its processor or between
    /// searches.
    pub cpu_over_wall: f64,
    /// Of the CPU time, where the system tells.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub efficiency_core_share: Option<f64>,
}

/// Which participant each engine of a cycle runs. The cores form neighbouring
/// pairs with one core per arm, and the arms exchange them every cycle. Pair
/// `k` holds build `(k + cycle / 2) mod n` of each arm, so two cycles are an
/// exact exchange and the builds move on after them.
pub(super) fn seats(
    participants: &[NpsExperimentParticipant],
    load: &NpsLoad,
    cycle: u32,
) -> Result<Vec<usize>, NpsError> {
    let arms = arms(participants)?;
    let turn = cycle as usize / 2;
    let build = |arm: usize, pair: usize| {
        let members = &arms[arm].1;
        members[(pair + turn) % members.len()]
    };
    Ok((0..load.cores.len())
        .map(|engine| build((engine + cycle as usize) % 2, engine / 2))
        .collect())
}

pub(super) fn validate_load(
    participants: &[NpsExperimentParticipant],
    design: &NpsExperimentDesign,
    load: &NpsLoad,
) -> Result<(), NpsError> {
    if load.cores.is_empty() || !load.cores.len().is_multiple_of(2) {
        return Err(NpsError::LoadedEngines(load.cores.len()));
    }
    if load.counted_positions == 0 || load.counted_positions > design.positions.len() {
        return Err(NpsError::LoadedPositions {
            counted: load.counted_positions,
            positions: design.positions.len(),
        });
    }
    let places = load.cores.len() / 2;
    for (arm, builds) in arms(participants)? {
        if builds.len() > places {
            return Err(NpsError::LoadedBuilds {
                arm,
                builds: builds.len(),
                places,
            });
        }
    }
    Ok(())
}

/// What the engines of one cycle share. They run on one task and are polled
/// together, so a plain flag reaches all of them.
struct Cycle<'a> {
    design: &'a NpsExperimentDesign,
    load: &'a NpsLoad,
    progress: &'a dyn NpsProgress,
    /// Engines with counted searches left.
    counting: AtomicUsize,
    /// Set by a stop or a fault: no engine starts another search.
    halted: AtomicBool,
}

impl Cycle<'_> {
    fn halted(&self) -> bool {
        if self.progress.stop_requested() {
            self.halt();
        }
        self.halted.load(Ordering::Relaxed)
    }

    fn halt(&self) {
        self.halted.store(true, Ordering::Relaxed);
    }

    /// Every engine has finished counting, so nobody needs the load.
    fn over(&self) -> bool {
        self.counting.load(Ordering::Relaxed) == 0
    }
}

struct Engine<'a> {
    session: &'a mut dyn EngineSession,
    entries: Vec<NpsScheduleEntry>,
    figures: NpsEngineCycle,
    /// The process's CPU time before its first `go`.
    cpu_before: ProcessCpuTime,
}

/// One cycle of a loaded read; `None` when a stop cut it short. Every process
/// is started pinned to its core, and all are ready before the first `go`.
pub(super) async fn run_loaded_pass(
    sessions: &dyn EngineSessionFactory,
    participants: &[NpsExperimentParticipant],
    design: &NpsExperimentDesign,
    load: &NpsLoad,
    (warmup, cycle): (bool, u32),
    progress: &dyn NpsProgress,
) -> Result<Option<Vec<NpsEngineCycle>>, ApplicationError> {
    let seats = seats(participants, load, cycle).map_err(domain_error)?;
    let schedule =
        loaded_schedule(participants, design, load, warmup, cycle).map_err(domain_error)?;
    let seated = seats
        .iter()
        .zip(&load.cores)
        .map(|(&index, cpus)| {
            let mut seated = participants[index].clone();
            seated.participant.launch.allocated_cpus = if load.pinned {
                CpuAllocation::Enforced(cpus.clone())
            } else {
                CpuAllocation::Unrestricted
            };
            seated
        })
        .collect::<Vec<_>>();
    let mut open = open_all(sessions, &seated, true).await?;
    let shared = Cycle {
        design,
        load,
        progress,
        counting: AtomicUsize::new(open.len()),
        halted: AtomicBool::new(false),
    };
    let result = run_engines(&mut open, &seats, participants, &schedule, cycle, &shared).await;
    let shutdown = shutdown_all(&mut open).await;
    match (result, shutdown) {
        (Err(error), _) | (Ok(_), Some(error)) => Err(error),
        (Ok(figures), None) => Ok(figures),
    }
}

async fn run_engines(
    open: &mut [Box<dyn EngineSession>],
    seats: &[usize],
    participants: &[NpsExperimentParticipant],
    schedule: &[NpsScheduleEntry],
    cycle: u32,
    shared: &Cycle<'_>,
) -> Result<Option<Vec<NpsEngineCycle>>, ApplicationError> {
    // All readings come before the first `go`, so that nothing stands between
    // one engine's `go` and the next one's. An engine that waits uses no CPU
    // time.
    let mut engines = Vec::new();
    for (engine, (session, &participant_index)) in open.iter_mut().zip(seats).enumerate() {
        let cpu_before = cpu_time(session.as_mut())?;
        let participant = &participants[participant_index];
        engines.push(Engine {
            session: session.as_mut(),
            entries: schedule
                .iter()
                .filter(|entry| entry.engine == Some(engine as u32))
                .cloned()
                .collect(),
            figures: NpsEngineCycle {
                cycle,
                engine: engine as u32,
                cpus: shared.load.cores[engine].clone(),
                participant_index,
                arm: participant.arm.clone(),
                build: participant.build.clone(),
                searches: 0,
                nodes: 0,
                cpu_ns: 0,
                efficiency_cpu_ns: None,
                wall_ns: 0,
            },
            cpu_before,
        });
    }
    let results = join_all(
        engines
            .into_iter()
            .map(|engine| {
                Box::pin(drive(engine, shared)) as Pin<Box<dyn Future<Output = _> + Send>>
            })
            .collect(),
    )
    .await;
    let mut figures = Vec::new();
    for result in results {
        figures.push(result?);
    }
    Ok(figures.into_iter().collect())
}

fn cpu_time(session: &mut dyn EngineSession) -> Result<ProcessCpuTime, ApplicationError> {
    session
        .cpu_time()
        .ok_or_else(|| ApplicationError::InfrastructureFault {
            operation: "engine-cpu-time".into(),
            message: "the engine process's CPU time cannot be read".into(),
        })
}

/// One engine's cycle: its counted searches, then load until the last engine
/// has finished its own. A fault stops the others as well.
async fn drive(
    mut engine: Engine<'_>,
    shared: &Cycle<'_>,
) -> Result<Option<NpsEngineCycle>, ApplicationError> {
    let counted = count(&mut engine, shared).await;
    if counted.is_err() {
        shared.halt();
    }
    shared.counting.fetch_sub(1, Ordering::Relaxed);
    if shared.over() {
        // The others are waiting on their engines; have them polled once more.
        std::future::poll_fn(|context| {
            context.waker().wake_by_ref();
            Poll::Ready(())
        })
        .await;
    }
    let complete = counted?;
    let loaded = keep_loaded(engine.session, shared).await;
    if loaded.is_err() {
        shared.halt();
    }
    loaded?;
    Ok(complete.then_some(engine.figures))
}

/// The counted searches; `false` when they were cut short.
async fn count(engine: &mut Engine<'_>, shared: &Cycle<'_>) -> Result<bool, ApplicationError> {
    let mut started = None;
    let last = engine.entries.len() - 1;
    for (index, entry) in engine.entries.iter().enumerate() {
        if shared.halted() {
            return Ok(false);
        }
        // Every engine is ready already, so the first `go` waits for nothing.
        if index > 0 {
            engine.session.is_ready().await?;
        }
        let started = *started.get_or_insert_with(Instant::now);
        let measurement = measure(engine.session, shared.design, entry).await?;
        engine.figures.searches += 1;
        engine.figures.nodes += measurement.requested_nodes;
        if index == last {
            // Both clocks stop before the search is written down.
            engine.figures.wall_ns =
                u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
            let used = cpu_time(engine.session)?.since(engine.cpu_before);
            engine.figures.cpu_ns = used.total_ns;
            engine.figures.efficiency_cpu_ns = used.efficiency_ns;
        }
        shared
            .progress
            .search_completed(&NpsMeasuredSample {
                schedule: entry.clone(),
                measurement,
            })
            .await?;
    }
    Ok(true)
}

/// Searches the positions after the counted ones, and the file again from its
/// start, until every engine has finished counting. The search it is then in is
/// stopped.
async fn keep_loaded(
    session: &mut dyn EngineSession,
    shared: &Cycle<'_>,
) -> Result<(), ApplicationError> {
    let positions = &shared.design.positions;
    let next = positions.iter().cycle().skip(shared.load.counted_positions);
    for position in next {
        if shared.over() || shared.halted() {
            break;
        }
        session.is_ready().await?;
        let mut search = session.search(SearchRequest {
            position: position.clone(),
            moves: Vec::new(),
            limit: SearchLimit::Nodes(shared.design.nodes),
            deadline_ms: shared.design.deadline_ms,
        });
        let answered = std::future::poll_fn(|context| match search.as_mut().poll(context) {
            Poll::Ready(result) => Poll::Ready(Some(result)),
            Poll::Pending if shared.over() => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        })
        .await;
        drop(search);
        match answered {
            Some(result) => {
                result?;
            }
            None => {
                session.stop(STOP_DEADLINE_MS).await?;
                break;
            }
        }
    }
    Ok(())
}

/// Polls all futures on every wake until each has finished. There are as many
/// as engines, so this costs less than a task for each.
async fn join_all<T>(mut futures: Vec<Pin<Box<dyn Future<Output = T> + Send + '_>>>) -> Vec<T> {
    let mut results = futures.iter().map(|_| None).collect::<Vec<Option<T>>>();
    std::future::poll_fn(|context| {
        for (future, result) in futures.iter_mut().zip(&mut results) {
            if result.is_none()
                && let Poll::Ready(value) = future.as_mut().poll(context)
            {
                *result = Some(value);
            }
        }
        if results.iter().all(Option::is_some) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
    results.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Waker};

    use super::super::summary::tests::{design, participants};
    use super::*;
    use crate::nps::{NPS_LOADED_SCHEDULE_VERSION, NpsStatePolicy, RunNps, nps_pass_schedule};
    use crate::{
        EngineInspection, PortFuture, RuntimeParticipant, SearchObservation, summarize_nps,
    };

    fn block_on<T>(future: impl Future<Output = T>) -> T {
        let mut future = std::pin::pin!(future);
        let mut context = Context::from_waker(Waker::noop());
        for _ in 0..10_000 {
            if let Poll::Ready(value) = future.as_mut().poll(&mut context) {
                return value;
            }
        }
        panic!("the read never ended");
    }

    fn loaded_design(engines: u32, positions: usize, counted: usize) -> NpsExperimentDesign {
        NpsExperimentDesign {
            state_policy: NpsStatePolicy::Session,
            schedule: NPS_LOADED_SCHEDULE_VERSION.into(),
            loaded: Some(NpsLoad {
                cores: (0..engines).map(|cpu| vec![(2 * cpu).into()]).collect(),
                pinned: true,
                counted_positions: counted,
            }),
            ..design(positions)
        }
    }

    /// One event of a scripted engine: its CPU and what it was told.
    type Log = Arc<Mutex<Vec<(u32, String)>>>;

    /// The engine on CPU `c` answers a search after `polls[c / 2]` polls and
    /// uses `100 * (c / 2 + 1)` ns for each.
    struct Factory {
        log: Log,
        polls: Vec<u32>,
        /// The CPU whose engine fails its second search.
        faulty: Option<u32>,
    }

    struct Scripted {
        cpu: u32,
        log: Log,
        polls: u32,
        faulty: bool,
        searches: u32,
        cpu_ns: u64,
    }

    impl EngineSessionFactory for Factory {
        fn open(
            &self,
            participant: &RuntimeParticipant,
        ) -> PortFuture<'_, Result<Box<dyn EngineSession>, ApplicationError>> {
            let CpuAllocation::Enforced(cpus) = &participant.launch.allocated_cpus else {
                panic!("an engine of a loaded read is pinned");
            };
            let cpu = cpus[0].number;
            let session = Scripted {
                cpu,
                log: Arc::clone(&self.log),
                polls: self.polls[cpu as usize / 2],
                faulty: self.faulty == Some(cpu),
                searches: 0,
                cpu_ns: 5_000,
            };
            Box::pin(async move { Ok(Box::new(session) as Box<dyn EngineSession>) })
        }
    }

    impl Scripted {
        fn log(&self, event: &str) {
            self.log.lock().unwrap().push((self.cpu, event.to_owned()));
        }
    }

    fn observation() -> SearchObservation {
        SearchObservation {
            best_move: "e2e4".into(),
            ponder: None,
            reported_nodes: Some(1_000),
            reported_depth: None,
            reported_time_ms: None,
            reported_nps: None,
            harness_elapsed_ns: 1_000,
            diagnostics: Vec::new(),
            cpu_time: None,
        }
    }

    impl EngineSession for Scripted {
        fn inspect(&mut self) -> PortFuture<'_, Result<EngineInspection, ApplicationError>> {
            Box::pin(async { Ok(EngineInspection::default()) })
        }
        fn is_ready(&mut self) -> PortFuture<'_, Result<(), ApplicationError>> {
            Box::pin(async { Ok(()) })
        }
        fn set_option(
            &mut self,
            _: &str,
            _: Option<&str>,
        ) -> PortFuture<'_, Result<(), ApplicationError>> {
            Box::pin(async { Ok(()) })
        }
        fn new_game(&mut self) -> PortFuture<'_, Result<(), ApplicationError>> {
            self.log("new game");
            Box::pin(async { Ok(()) })
        }
        fn search(
            &mut self,
            request: SearchRequest,
        ) -> PortFuture<'_, Result<SearchObservation, ApplicationError>> {
            Box::pin(async move {
                self.log(&request.position);
                self.searches += 1;
                let mut left = self.polls;
                std::future::poll_fn(|_| {
                    left = left.saturating_sub(1);
                    if left == 0 {
                        Poll::Ready(())
                    } else {
                        Poll::Pending
                    }
                })
                .await;
                if self.faulty && self.searches == 2 {
                    return Err(ApplicationError::ConfigurationFault("a fault".into()));
                }
                self.cpu_ns += 100 * u64::from(self.cpu / 2 + 1);
                Ok(observation())
            })
        }
        fn start_search(
            &mut self,
            _: SearchRequest,
        ) -> PortFuture<'_, Result<(), ApplicationError>> {
            unreachable!("a loaded read awaits its searches")
        }
        fn stop(&mut self, _: u64) -> PortFuture<'_, Result<SearchObservation, ApplicationError>> {
            self.log("stop");
            Box::pin(async { Ok(observation()) })
        }
        fn shutdown(&mut self) -> PortFuture<'_, Result<(), ApplicationError>> {
            self.log("quit");
            Box::pin(async { Ok(()) })
        }
        fn cpu_time(&mut self) -> Option<ProcessCpuTime> {
            Some(ProcessCpuTime {
                total_ns: self.cpu_ns,
                efficiency_ns: None,
            })
        }
    }

    #[derive(Default)]
    struct Kept {
        samples: Mutex<Vec<NpsMeasuredSample>>,
        engines: Mutex<Vec<NpsEngineCycle>>,
        /// Stop once this many searches are in.
        stop_after: Option<usize>,
    }

    impl NpsProgress for Kept {
        fn pass_started(&self, _: bool, _: u32) -> PortFuture<'_, Result<(), ApplicationError>> {
            Box::pin(async { Ok(()) })
        }
        fn search_completed(
            &self,
            sample: &NpsMeasuredSample,
        ) -> PortFuture<'_, Result<(), ApplicationError>> {
            self.samples.lock().unwrap().push(sample.clone());
            Box::pin(async { Ok(()) })
        }
        fn pass_completed(
            &self,
            _: bool,
            _: u32,
            engines: &[NpsEngineCycle],
        ) -> PortFuture<'_, Result<(), ApplicationError>> {
            self.engines.lock().unwrap().extend_from_slice(engines);
            Box::pin(async { Ok(()) })
        }
        fn stop_requested(&self) -> bool {
            self.stop_after
                .is_some_and(|count| self.samples.lock().unwrap().len() >= count)
        }
    }

    fn told(log: &Log, cpu: u32) -> Vec<String> {
        log.lock()
            .unwrap()
            .iter()
            .filter(|(from, _)| *from == cpu)
            .map(|(_, event)| event.clone())
            .collect()
    }

    /// Fourteen engines and four builds an arm: two cycles are an exact
    /// exchange, and after eight every build has stood once on every core.
    #[test]
    fn the_arms_exchange_cores_and_the_builds_move_on_after_two_cycles() {
        let participants = participants(&[("A", 4), ("B", 4)]);
        let design = loaded_design(14, 1, 1);
        let load = design.loaded.as_ref().unwrap();
        let names = |cycle| {
            seats(&participants, load, cycle)
                .unwrap()
                .into_iter()
                .map(|index| participants[index].build.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        };
        assert_eq!(names(0), "A1 B1 A2 B2 A3 B3 A4 B4 A1 B1 A2 B2 A3 B3");
        assert_eq!(names(1), "B1 A1 B2 A2 B3 A3 B4 A4 B1 A1 B2 A2 B3 A3");
        assert_eq!(names(2), "A2 B2 A3 B3 A4 B4 A1 B1 A2 B2 A3 B3 A4 B4");
        let mut stood = BTreeMap::<(usize, usize), u32>::new();
        for cycle in 0..8 {
            let seats = seats(&participants, load, cycle).unwrap();
            assert_eq!(seats.iter().collect::<BTreeSet<_>>().len(), 8);
            for (core, build) in seats.into_iter().enumerate() {
                *stood.entry((core, build)).or_default() += 1;
            }
        }
        assert_eq!(stood.len(), 14 * 8);
        assert!(stood.values().all(|&times| times == 1));
    }

    #[test]
    fn an_unequal_pool_runs_every_build_in_every_cycle() {
        let participants = participants(&[("A", 1), ("B", 3)]);
        let design = loaded_design(6, 2, 2);
        for cycle in 0..6 {
            let schedule = nps_pass_schedule(&participants, &design, false, cycle).unwrap();
            assert_eq!(schedule.len(), 6 * 2);
            let arm = |name: &str| schedule.iter().filter(|entry| entry.arm == name).count();
            assert_eq!((arm("A"), arm("B")), (6, 6));
            let builds = schedule
                .iter()
                .map(|entry| entry.build.as_str())
                .collect::<BTreeSet<_>>();
            assert_eq!(builds.len(), 4);
        }
    }

    /// Engine 0 finishes long before engine 1 and goes on with the third
    /// position, then the file's start, until engine 1 has counted its two.
    #[test]
    fn all_engines_start_together_and_stay_loaded_until_the_last_has_counted() {
        let participants = participants(&[("A", 1), ("B", 1)]);
        let design = loaded_design(2, 3, 2);
        let factory = Factory {
            log: Log::default(),
            polls: vec![5, 14],
            faulty: None,
        };
        let kept = Kept::default();
        let outcome = block_on(RunNps::execute(
            &factory,
            &participants,
            &design,
            0..1,
            &kept,
        ))
        .unwrap();
        assert_eq!(outcome.completed_cycles, [0]);
        let log = factory.log.lock().unwrap().clone();
        // Both are ready before either is told to search, and then both are.
        let first = log
            .iter()
            .take(4)
            .map(|(cpu, event)| (*cpu, event.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            first,
            [(0, "new game"), (2, "new game"), (0, "fen 0"), (2, "fen 0")]
        );
        let fast = told(&factory.log, 0);
        assert_eq!(fast[1..6], ["fen 0", "fen 1", "fen 2", "fen 0", "fen 1"]);
        assert_eq!(fast[fast.len() - 2..], ["stop", "quit"]);
        assert_eq!(
            told(&factory.log, 2),
            ["new game", "fen 0", "fen 1", "quit"]
        );

        // Only the first two positions count, in the samples and in the CPU
        // time: 100 ns and 200 ns a search.
        assert_eq!(kept.samples.lock().unwrap().len(), 4);
        let engines = kept.engines.lock().unwrap();
        let counted = engines
            .iter()
            .map(|engine| {
                (
                    engine.build.as_str(),
                    engine.searches,
                    engine.nodes,
                    engine.cpu_ns,
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(counted, [("A1", 2, 2_000, 200), ("B1", 2, 2_000, 400)]);
    }

    #[test]
    fn a_fault_or_a_stop_ends_the_cycle_for_every_engine() {
        let participants = participants(&[("A", 1), ("B", 1)]);
        let design = loaded_design(2, 9, 9);
        let factory = |faulty| Factory {
            log: Log::default(),
            polls: vec![2, 3],
            faulty,
        };
        let searches = |log: &Log, cpu| {
            told(log, cpu)
                .iter()
                .filter(|event| event.starts_with("fen"))
                .count()
        };

        let faulty = factory(Some(2));
        let kept = Kept::default();
        let result = block_on(RunNps::execute(
            &faulty,
            &participants,
            &design,
            0..2,
            &kept,
        ));
        assert_eq!(
            result.unwrap_err(),
            ApplicationError::ConfigurationFault("a fault".into())
        );
        assert!(kept.engines.lock().unwrap().is_empty());
        for cpu in [0, 2] {
            assert!(searches(&faulty.log, cpu) < 9, "{:?}", faulty.log);
            assert_eq!(told(&faulty.log, cpu).last().unwrap(), "quit");
        }

        let stopped = factory(None);
        let kept = Kept {
            stop_after: Some(5),
            ..Kept::default()
        };
        let outcome = block_on(RunNps::execute(
            &stopped,
            &participants,
            &design,
            0..2,
            &kept,
        ))
        .unwrap();
        assert!(outcome.stopped && outcome.completed_cycles.is_empty());
        assert!(kept.engines.lock().unwrap().is_empty());
        for cpu in [0, 2] {
            assert!(searches(&stopped.log, cpu) < 9);
            assert_eq!(told(&stopped.log, cpu).last().unwrap(), "quit");
        }
    }

    /// Four engines, one build of A and two of B, over two cycles. A build's
    /// rate is its engines' nodes over their summed CPU time.
    #[test]
    fn the_figures_of_a_loaded_read_come_from_the_cpu_time() {
        let participants = participants(&[("A", 1), ("B", 2)]);
        let design = loaded_design(4, 2, 2);
        let factory = Factory {
            log: Log::default(),
            polls: vec![2; 4],
            faulty: None,
        };
        let kept = Kept::default();
        block_on(RunNps::execute(
            &factory,
            &participants,
            &design,
            0..2,
            &kept,
        ))
        .unwrap();
        let mut engines = kept.engines.into_inner().unwrap();
        for engine in &mut engines {
            engine.wall_ns = 2 * engine.cpu_ns;
        }
        let samples = kept.samples.into_inner().unwrap();
        let report = summarize_nps(&design, &participants, &samples, &engines, 10).unwrap();

        // A search costs 100, 200, 300 and 400 ns on cores 0 to 3. Cycle 1 has
        // A on cores 0 and 2, and B1 and B2 on 1 and 3; cycle 2 exchanges them.
        let per_second = |nodes: f64, ns: f64| nodes * 1e9 / ns;
        let rates = |cycle: usize| {
            report.cycle_table[cycle]
                .builds
                .iter()
                .map(|build| (build.build.as_str(), build.rate_nps))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            rates(0),
            [
                ("A1", per_second(4_000.0, 800.0)),
                ("B1", per_second(2_000.0, 400.0)),
                ("B2", per_second(2_000.0, 800.0)),
            ]
        );
        assert_eq!(
            rates(1),
            [
                ("A1", per_second(4_000.0, 1_200.0)),
                ("B1", per_second(2_000.0, 200.0)),
                ("B2", per_second(2_000.0, 600.0)),
            ]
        );
        let close = |left: f64, right: f64| assert!((left / right - 1.0).abs() < 1e-12);
        let level_a = (rates(0)[0].1 + rates(1)[0].1) / 2.0;
        let b1 = (rates(0)[1].1 + rates(1)[1].1) / 2.0;
        let b2 = (rates(0)[2].1 + rates(1)[2].1) / 2.0;
        close(report.arms[0].level_nps, level_a);
        close(report.arms[1].level_nps, (b1 + b2) / 2.0);
        close(
            report.contrasts[0].estimate.difference_percent,
            100.0 * ((b1 + b2) / 2.0 / level_a - 1.0),
        );
        // The pooled medians are over the engines' cycles: four for A.
        assert_eq!(report.arms[0].samples, 4);
        let first = &report.engines[0];
        close(first.cpu_rate_nps, per_second(2_000.0, 200.0));
        close(first.span_wall_rate_nps, per_second(2_000.0, 400.0));
        close(first.cpu_over_wall, 0.5);

        assert_eq!(
            summarize_nps(&design, &participants, &samples, &engines[..4], 10),
            Err(NpsError::LoadedWithoutCpuTime(2))
        );
    }

    /// Engines the system places itself: none is given CPUs, and each cycle
    /// tells how much of the CPU time efficiency cores gave.
    #[test]
    fn unpinned_engines_get_no_cpus_and_show_their_efficiency_cores() {
        /// The n-th engine opened has 1,000 ns more behind it than the one
        /// before, a quarter of each search's 400 ns on an efficiency core.
        struct Free(AtomicUsize);
        struct Session(u64);
        impl EngineSessionFactory for Free {
            fn open(
                &self,
                participant: &RuntimeParticipant,
            ) -> PortFuture<'_, Result<Box<dyn EngineSession>, ApplicationError>> {
                assert_eq!(
                    participant.launch.allocated_cpus,
                    CpuAllocation::Unrestricted
                );
                let opened = self.0.fetch_add(1, Ordering::Relaxed) as u64;
                Box::pin(async move { Ok(Box::new(Session(opened)) as Box<dyn EngineSession>) })
            }
        }
        impl EngineSession for Session {
            fn inspect(&mut self) -> PortFuture<'_, Result<EngineInspection, ApplicationError>> {
                Box::pin(async { Ok(EngineInspection::default()) })
            }
            fn is_ready(&mut self) -> PortFuture<'_, Result<(), ApplicationError>> {
                Box::pin(async { Ok(()) })
            }
            fn set_option(
                &mut self,
                _: &str,
                _: Option<&str>,
            ) -> PortFuture<'_, Result<(), ApplicationError>> {
                Box::pin(async { Ok(()) })
            }
            fn new_game(&mut self) -> PortFuture<'_, Result<(), ApplicationError>> {
                Box::pin(async { Ok(()) })
            }
            fn search(
                &mut self,
                _: SearchRequest,
            ) -> PortFuture<'_, Result<SearchObservation, ApplicationError>> {
                self.0 += 1_000;
                let mut asked = false;
                Box::pin(std::future::poll_fn(move |_| {
                    // The other engines get their turn before the answer.
                    if std::mem::replace(&mut asked, true) {
                        Poll::Ready(Ok(observation()))
                    } else {
                        Poll::Pending
                    }
                }))
            }
            fn start_search(
                &mut self,
                _: SearchRequest,
            ) -> PortFuture<'_, Result<(), ApplicationError>> {
                unreachable!("a loaded read awaits its searches")
            }
            fn stop(
                &mut self,
                _: u64,
            ) -> PortFuture<'_, Result<SearchObservation, ApplicationError>> {
                Box::pin(async { Ok(observation()) })
            }
            fn shutdown(&mut self) -> PortFuture<'_, Result<(), ApplicationError>> {
                Box::pin(async { Ok(()) })
            }
            fn cpu_time(&mut self) -> Option<ProcessCpuTime> {
                let (engine, searches) = (self.0 % 1_000, self.0 / 1_000);
                Some(ProcessCpuTime {
                    total_ns: 1_000 * engine + 400 * searches,
                    efficiency_ns: Some(1_000 * engine + 100 * searches),
                })
            }
        }

        let participants = participants(&[("A", 1), ("B", 1)]);
        let mut design = loaded_design(2, 2, 2);
        design.loaded = Some(NpsLoad {
            cores: vec![Vec::new(); 2],
            pinned: false,
            counted_positions: 2,
        });
        let kept = Kept::default();
        let free = Free(AtomicUsize::new(0));
        block_on(RunNps::execute(&free, &participants, &design, 0..1, &kept)).unwrap();
        let engines = kept.engines.into_inner().unwrap();
        let samples = kept.samples.into_inner().unwrap();
        let report = summarize_nps(&design, &participants, &samples, &engines, 10).unwrap();
        assert_eq!(report.engines.len(), 2);
        for engine in &report.engines {
            assert!(engine.engine.cpus.is_empty());
            assert_eq!(engine.engine.cpu_ns, 800);
            assert_eq!(engine.efficiency_core_share, Some(0.25));
        }
    }

    #[test]
    fn a_load_that_cannot_be_laid_out_is_refused() {
        let pools = participants(&[("A", 1), ("B", 3)]);
        let refused = |design: &NpsExperimentDesign, pools: &[NpsExperimentParticipant]| {
            nps_pass_schedule(pools, design, false, 0).unwrap_err()
        };
        assert_eq!(
            refused(&loaded_design(7, 2, 2), &pools),
            NpsError::LoadedEngines(7)
        );
        assert!(matches!(
            refused(&loaded_design(4, 2, 2), &pools),
            NpsError::LoadedBuilds {
                builds: 3,
                places: 2,
                ..
            }
        ));
        for counted in [0, 3] {
            assert!(matches!(
                refused(&loaded_design(6, 2, counted), &pools),
                NpsError::LoadedPositions { positions: 2, .. }
            ));
        }
        let mut warm = loaded_design(6, 2, 2);
        warm.state_policy = NpsStatePolicy::Warm;
        assert_eq!(refused(&warm, &pools), NpsError::LoadedOutsideSession);
        let mut threaded = pools.clone();
        threaded[1]
            .participant
            .launch
            .options
            .insert("Threads".into(), crate::UciOptionValue::String("2".into()));
        assert_eq!(
            refused(&loaded_design(6, 2, 2), &threaded),
            NpsError::LoadedThreads
        );
    }
}
