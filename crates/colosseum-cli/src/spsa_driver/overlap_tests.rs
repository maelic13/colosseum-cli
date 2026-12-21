//! The overlap rule under chosen completion orders. Test games sleep a scripted
//! time on a paused clock.
//!
//! A game's result depends on the plus arm's sent value, so arms on the wrong
//! centre give other centres. The expected tune comes from the core functions
//! alone.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use colosseum_application::{CompletePair, SpsaRunSettings, VerifiedSpsaSchedule};
use colosseum_core::{
    GameResult, SpsaEndSpec, SpsaIteration, SpsaScheduleArtifact, Termination, prepare_iteration,
    update_centers,
};
use colosseum_engine::{
    ClockAccountingReport, CpuPlacementPolicy, EngineFaultKind, GameFault, GameSide,
    GameSlotCpuAllocation, SlotAllocation,
};

use super::{
    SpsaCheckpoint, SpsaCommittedIteration, SpsaDriverError, SpsaDriverReport, SpsaDriverRequest,
    SpsaInvalidIteration, SpsaObserver, SpsaProgress, SpsaStatus, replay_iterations, run_spsa_with,
};
use crate::cancellation::Cancellation;
use crate::match_runner::{
    ConfiguredTimeControl, FaultPolicy, MatchGame, MatchSide, OpeningAssignment, PairGameSettings,
    plan_execution, resolve_openings,
};

const SEED: u64 = 7;
const START: f64 = 10.0;

fn artifact(iterations: u32) -> SpsaScheduleArtifact {
    SpsaScheduleArtifact::derive(
        iterations,
        0.3,
        SEED,
        &[SpsaEndSpec {
            name: "Tempo".into(),
            min: -100,
            max: 100,
            c_end: 4.0,
        }],
    )
    .unwrap()
}

/// Win, draw or loss for the plus arm, from the value it was sent.
fn plus_score(number: u32, plus: i64) -> i32 {
    match (plus + i64::from(number)).rem_euclid(3) {
        0 => 1,
        1 => 0,
        _ => -1,
    }
}

/// The tune by definition: iteration `k`'s arms are on `θ[max(0, k − L)]` and
/// its update moves `θ[k]`. Returns every iteration's arms and every centre.
fn expected_tune(iterations: u32, games: u32, overlap: u32) -> (Vec<SpsaIteration>, Vec<Vec<f64>>) {
    let artifact = artifact(iterations);
    let knobs = artifact
        .knobs
        .iter()
        .map(|knob| knob.knob().unwrap())
        .collect::<Vec<_>>();
    let mut theta = vec![vec![START]];
    let mut prepared_all = Vec::new();
    for k in 0..iterations {
        let under_arms = &theta[k.saturating_sub(overlap) as usize];
        let prepared = prepare_iteration(artifact.schedule, SEED, k, under_arms, &knobs).unwrap();
        let score = (k * games + 1..=(k + 1) * games)
            .map(|number| plus_score(number, prepared.plus[0].sent))
            .sum::<i32>();
        let next = update_centers(&theta[k as usize], &knobs, &prepared, score).unwrap();
        theta.push(next);
        prepared_all.push(prepared);
    }
    (prepared_all, theta)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Event {
    Launch { game: u32, slot: usize },
    Finish { game: u32 },
    Commit { iteration: u32 },
}

/// A run's launches, finishes and commits in order, and the number of game
/// futures still alive.
#[derive(Default)]
struct Timeline {
    events: Mutex<Vec<Event>>,
    live: AtomicUsize,
}

impl Timeline {
    fn record(&self, event: Event) {
        self.events.lock().unwrap().push(event);
    }

    fn events(&self) -> Vec<Event> {
        self.events.lock().unwrap().clone()
    }

    fn launched(&self) -> Vec<u32> {
        self.events()
            .into_iter()
            .filter_map(|event| match event {
                Event::Launch { game, .. } => Some(game),
                _ => None,
            })
            .collect()
    }
}

/// Counts a game's future as alive until it is dropped.
struct LiveGame(Arc<Timeline>);

impl Drop for LiveGame {
    fn drop(&mut self) {
        self.0.live.fetch_sub(1, AtomicOrdering::SeqCst);
    }
}

#[derive(Clone)]
struct Script {
    /// Milliseconds game `number` takes.
    duration: Arc<dyn Fn(u32) -> u64 + Send + Sync>,
    /// Game `number`'s fault, and whether the game can be scored.
    fault: Arc<dyn Fn(u32) -> (Option<GameFault>, bool) + Send + Sync>,
}

impl Script {
    fn lengths(duration: impl Fn(u32) -> u64 + Send + Sync + 'static) -> Self {
        Self {
            duration: Arc::new(duration),
            fault: Arc::new(|_| (None, true)),
        }
    }

    fn with_fault(
        mut self,
        fault: impl Fn(u32) -> (Option<GameFault>, bool) + Send + Sync + 'static,
    ) -> Self {
        self.fault = Arc::new(fault);
        self
    }
}

type GameFuture = Pin<Box<dyn Future<Output = MatchGame> + Send>>;

fn player(
    timeline: Arc<Timeline>,
    script: Script,
) -> impl Fn(u32, GameSlotCpuAllocation, Arc<PairGameSettings>) -> GameFuture {
    move |number, slot, settings| {
        timeline.record(Event::Launch {
            game: number,
            slot: slot.slot_index,
        });
        timeline.live.fetch_add(1, AtomicOrdering::SeqCst);
        let live = LiveGame(Arc::clone(&timeline));
        let timeline = Arc::clone(&timeline);
        let duration = (script.duration)(number);
        let (fault, scorable) = (script.fault)(number);
        Box::pin(async move {
            let _live = live;
            tokio::time::sleep(Duration::from_millis(duration)).await;
            let plus = match settings.engine_a.options["Tempo"] {
                colosseum_application::UciOptionValue::Spin(value) => value,
                ref other => panic!("{other:?}"),
            };
            let a_is_white = number % 2 == 1;
            let result = match (plus_score(number, plus), a_is_white) {
                (0, _) => GameResult::Draw,
                (1, true) | (-1, false) => GameResult::WhiteWin,
                _ => GameResult::BlackWin,
            };
            timeline.record(Event::Finish { game: number });
            MatchGame {
                number,
                white: if a_is_white {
                    MatchSide::A
                } else {
                    MatchSide::B
                },
                result,
                scorable,
                termination: Termination::MaxMoves,
                clock_accounting: ClockAccountingReport {
                    model: "test".into(),
                    version: 1,
                    white_margin_ms: 0,
                    black_margin_ms: 0,
                    monotonic_resolution_ns: 1,
                    white_charged_elapsed: None,
                    black_charged_elapsed: None,
                    white_round_trip: None,
                    black_round_trip: None,
                    white_ponder: None,
                    black_ponder: None,
                    phases: None,
                },
                opening: OpeningAssignment {
                    book_index: None,
                    label: "startpos".into(),
                },
                fault,
                error: None,
                pgn: String::new(),
                slot: None,
            }
        })
    }
}

type Journal = Vec<(SpsaCommittedIteration, Vec<CompletePair<MatchGame>>)>;

/// Observer that records what it is handed and calls `on_commit` after each
/// commit, for example to request a stop.
struct Watcher {
    timeline: Arc<Timeline>,
    committed: Mutex<Journal>,
    invalid: Mutex<Vec<(SpsaInvalidIteration, Vec<CompletePair<MatchGame>>)>>,
    on_commit: Box<dyn Fn(u32) + Send + Sync>,
}

impl Watcher {
    fn new(timeline: Arc<Timeline>) -> Self {
        Self::acting(timeline, |_| {})
    }

    fn acting(timeline: Arc<Timeline>, on_commit: impl Fn(u32) + Send + Sync + 'static) -> Self {
        Self {
            timeline,
            committed: Mutex::default(),
            invalid: Mutex::default(),
            on_commit: Box::new(on_commit),
        }
    }

    fn journal(&self) -> BTreeMap<u32, Vec<CompletePair<MatchGame>>> {
        self.committed
            .lock()
            .unwrap()
            .iter()
            .map(|(committed, pairs)| (committed.iteration, pairs.clone()))
            .collect()
    }
}

impl SpsaObserver for Watcher {
    fn iteration_committed(
        &self,
        iteration: &SpsaCommittedIteration,
        pairs: &[CompletePair<MatchGame>],
    ) -> Result<(), String> {
        self.timeline.record(Event::Commit {
            iteration: iteration.iteration,
        });
        self.committed
            .lock()
            .unwrap()
            .push((iteration.clone(), pairs.to_vec()));
        (self.on_commit)(iteration.iteration);
        Ok(())
    }

    fn iteration_invalid(
        &self,
        iteration: &SpsaInvalidIteration,
        pairs: &[CompletePair<MatchGame>],
    ) -> Result<(), String> {
        self.invalid
            .lock()
            .unwrap()
            .push((iteration.clone(), pairs.to_vec()));
        Ok(())
    }
}

#[derive(Clone)]
struct Case {
    iterations: u32,
    games: u32,
    overlap: u32,
    slots: usize,
    stop_after_iteration: Option<u32>,
    fault_policy: FaultPolicy,
    cancellation: Cancellation,
}

impl Case {
    fn new(iterations: u32, games: u32, overlap: u32, slots: usize) -> Self {
        Self {
            iterations,
            games,
            overlap,
            slots,
            stop_after_iteration: None,
            fault_policy: FaultPolicy::sequential(None, None),
            cancellation: Cancellation::inactive(),
        }
    }

    fn settings(&self) -> SpsaRunSettings {
        SpsaRunSettings::new(self.iterations, self.games)
            .unwrap()
            .with_overlap(self.overlap)
    }

    fn request(&self, checkpoint: SpsaCheckpoint, watcher: Arc<Watcher>) -> SpsaDriverRequest {
        let artifact = artifact(self.iterations);
        let engine = colosseum_application::EngineLaunchSpec::path_only("engine".into());
        SpsaDriverRequest {
            schedule: VerifiedSpsaSchedule::verify_written(&artifact, artifact.clone()).unwrap(),
            settings: self.settings(),
            initial_centers: vec![START],
            base_engine: engine.clone(),
            game_settings: PairGameSettings {
                engine_a: engine.clone(),
                engine_b: engine.clone(),
                engine_a_time_control: ConfiguredTimeControl::default(),
                engine_b_time_control: ConfiguredTimeControl::default(),
                adjudication: colosseum_core::AdjudicationConfig::default(),
                ponder: false,
                fault_early_bestmove: false,
                openings: resolve_openings(None, 0, 0, false, SEED).unwrap(),
                synthetic_games: true,
                engines: None,
                host_load: None,
            },
            execution: plan_execution(
                &engine,
                &engine,
                self.slots,
                SlotAllocation::Shared { cores_per_game: 1 },
                CpuPlacementPolicy::Off,
                None,
            )
            .unwrap(),
            fault_policy: self.fault_policy,
            checkpoint,
            progress: SpsaProgress::default(),
            stop_after_iteration: self.stop_after_iteration,
            cancellation: self.cancellation.clone(),
            observer: Some(watcher),
        }
    }

    async fn play(
        &self,
        script: &Script,
        checkpoint: SpsaCheckpoint,
        watcher: Arc<Watcher>,
    ) -> Result<SpsaDriverReport, SpsaDriverError> {
        let request = self.request(checkpoint, Arc::clone(&watcher));
        run_spsa_with(
            request,
            player(Arc::clone(&watcher.timeline), script.clone()),
        )
        .await
    }

    /// The checkpoint a resume builds from `journal`.
    fn resume_from(&self, journal: BTreeMap<u32, Vec<CompletePair<MatchGame>>>) -> SpsaCheckpoint {
        let artifact = artifact(self.iterations);
        let replay = replay_iterations(
            VerifiedSpsaSchedule::verify_written(&artifact, artifact.clone()).unwrap(),
            self.settings(),
            vec![START],
            journal,
        )
        .unwrap();
        SpsaCheckpoint {
            completed_iterations: replay.completed_iterations,
            invalid_iteration: None,
        }
    }
}

/// Check a run: launches in number order, one game per slot, at most `L + 1`
/// iterations in flight, no iteration begun before its centre was committed,
/// and the journalled iterations whole, in order and equal to the recurrence.
/// Returns how many iterations began before the previous one was committed.
fn assert_the_rule(case: &Case, watcher: &Watcher, first_iteration: u32) -> usize {
    let games = case.games;
    let events = watcher.timeline.events();
    let iteration_of = |game: u32| (game - 1) / games;

    // Launches in number order, from the first uncommitted game.
    let launched = watcher.timeline.launched();
    let first_game = first_iteration * games + 1;
    assert_eq!(
        launched,
        (first_game..first_game + launched.len() as u32).collect::<Vec<_>>(),
        "games were not launched in number order"
    );

    let mut first_launch = BTreeMap::<u32, usize>::new();
    let mut commit = BTreeMap::<u32, usize>::new();
    for (at, event) in events.iter().enumerate() {
        match *event {
            Event::Launch { game, .. } => {
                first_launch.entry(iteration_of(game)).or_insert(at);
            }
            Event::Commit { iteration } => {
                assert!(
                    commit.insert(iteration, at).is_none(),
                    "iteration {iteration} committed twice"
                );
            }
            Event::Finish { .. } => {}
        }
    }

    // One game per slot, and only the plan's slots.
    let mut holder = BTreeMap::<usize, u32>::new();
    let mut slot_of = BTreeMap::<u32, usize>::new();
    for (at, event) in events.iter().enumerate() {
        match *event {
            Event::Launch { game, slot } => {
                assert!(slot < case.slots, "slot {slot} of {}", case.slots);
                if let Some(other) = holder.insert(slot, game) {
                    panic!("game {game} launched on slot {slot} while game {other} held it");
                }
                slot_of.insert(game, slot);
                // At most `L + 1` iterations begun and uncommitted.
                let in_flight = first_launch
                    .iter()
                    .filter(|(iteration, begun)| {
                        **begun <= at && commit.get(iteration).is_none_or(|done| *done > at)
                    })
                    .count();
                assert!(
                    in_flight as u32 <= case.overlap + 1,
                    "{in_flight} iterations in flight at overlap {} when game {game} launched",
                    case.overlap
                );
            }
            Event::Finish { game } => {
                let slot = slot_of[&game];
                assert_eq!(holder.remove(&slot), Some(game));
            }
            Event::Commit { .. } => {}
        }
    }

    // No iteration began before iteration `k − L − 1` was committed.
    let mut overlapped_starts = 0;
    for (&iteration, &begun) in &first_launch {
        if let Some(needed) = iteration.checked_sub(case.overlap + 1)
            && needed >= first_iteration
        {
            let committed = commit
                .get(&needed)
                .unwrap_or_else(|| panic!("iteration {iteration} began; {needed} never committed"));
            assert!(
                *committed < begun,
                "iteration {iteration} began before iteration {needed} was committed"
            );
        }
        if let Some(before) = iteration.checked_sub(1)
            && before >= first_iteration
            && commit.get(&before).is_none_or(|done| *done > begun)
        {
            overlapped_starts += 1;
        }
    }

    // The iterations are whole, in order, and have the recurrence's arms and
    // centres.
    let (prepared, theta) = expected_tune(case.iterations, games, case.overlap);
    let committed = watcher.committed.lock().unwrap();
    for (index, (iteration, pairs)) in committed.iter().enumerate() {
        let k = first_iteration + index as u32;
        assert_eq!(iteration.iteration, k, "iterations journalled out of order");
        let numbers = pairs
            .iter()
            .flat_map(|pair| [pair.first.number, pair.second.number])
            .collect::<Vec<_>>();
        assert_eq!(
            numbers,
            (k * games + 1..=(k + 1) * games).collect::<Vec<_>>(),
            "iteration {k} not journalled whole and in game order"
        );
        assert_eq!(
            iteration.prepared, prepared[k as usize],
            "arms of iteration {k}"
        );
        assert_eq!(
            iteration.centers_before, theta[k as usize],
            "centre before {k}"
        );
        assert_eq!(
            iteration.centers_after,
            theta[k as usize + 1],
            "centre after {k}"
        );
    }
    overlapped_starts
}

/// Game 1, of iteration 0, outlasts all of iteration 1. Iteration 1 waits to
/// commit, and iteration 2 waits to begin, since its arms need iteration 0's
/// update.
#[tokio::test(start_paused = true)]
async fn an_iteration_that_finishes_first_waits_for_the_one_before_it() {
    let case = Case::new(6, 4, 1, 3);
    let script = Script::lengths(|game| {
        if game == 1 {
            1_000
        } else {
            10 + u64::from(game * 7 % 13)
        }
    });
    let timeline = Arc::new(Timeline::default());
    let watcher = Arc::new(Watcher::new(Arc::clone(&timeline)));
    let report = case
        .play(&script, SpsaCheckpoint::default(), Arc::clone(&watcher))
        .await
        .unwrap();
    assert_eq!(report.status, SpsaStatus::Completed);
    assert_eq!(report.completed_iterations.len(), 6);
    let overlapped = assert_the_rule(&case, &watcher, 0);
    assert!(
        overlapped > 0,
        "no iteration ever began early: nothing is under test"
    );

    let events = timeline.events();
    let at = |wanted: Event| events.iter().position(|event| *event == wanted).unwrap();
    for game in 5..=8 {
        assert!(at(Event::Finish { game }) < at(Event::Finish { game: 1 }));
    }
    assert!(at(Event::Commit { iteration: 0 }) < at(Event::Commit { iteration: 1 }));
    let iteration_2_begins = events
        .iter()
        .position(|event| matches!(event, Event::Launch { game: 9, .. }))
        .unwrap();
    assert!(at(Event::Commit { iteration: 0 }) < iteration_2_begins);
    // The same scoring at overlap 0 ends on another centre, so the lag shows.
    let (_, lagged) = expected_tune(6, 4, 1);
    let (_, synchronous) = expected_tune(6, 4, 0);
    assert_ne!(lagged.last(), synchronous.last());
    assert_eq!(report.final_centers, *lagged.last().unwrap());
    assert_eq!(timeline.live.load(AtomicOrdering::SeqCst), 0);
}

/// The games of three iterations share the slots, and a long game holds two
/// iterations back.
#[tokio::test(start_paused = true)]
async fn overlap_two_fills_more_slots_than_one_mini_match_has_games() {
    let case = Case::new(10, 2, 2, 4);
    let script = Script::lengths(|game| match game {
        3 => 400,
        11 => 250,
        _ => 5 + u64::from(game * 11 % 17),
    });
    let watcher = Arc::new(Watcher::new(Arc::new(Timeline::default())));
    let report = case
        .play(&script, SpsaCheckpoint::default(), Arc::clone(&watcher))
        .await
        .unwrap();
    assert_eq!(report.status, SpsaStatus::Completed);
    assert!(assert_the_rule(&case, &watcher, 0) > 0);
    // More games ran at once than one mini-match has.
    let events = watcher.timeline.events();
    let mut running = 0_usize;
    let mut most = 0_usize;
    for event in &events {
        match event {
            Event::Launch { .. } => running += 1,
            Event::Finish { .. } => running -= 1,
            Event::Commit { .. } => {}
        }
        most = most.max(running);
    }
    assert!(most > 2, "at most {most} games ran at once");
}

#[tokio::test(start_paused = true)]
async fn any_completion_order_commits_the_recurrence() {
    let mut state = 0x9E37_79B9_u64;
    let mut draw = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for overlap in [0, 1, 2, 3] {
        for (games, slots) in [(2, 1), (2, 3), (4, 2), (4, 5), (6, 4)] {
            for _ in 0..3 {
                let lengths = (0..=8 * games)
                    .map(|_| {
                        let length = 1 + draw() % 60;
                        if draw() % 7 == 0 { length * 20 } else { length }
                    })
                    .collect::<Vec<_>>();
                let case = Case::new(8, games, overlap, slots);
                let script = Script::lengths(move |game| lengths[game as usize]);
                let watcher = Arc::new(Watcher::new(Arc::new(Timeline::default())));
                let report = case
                    .play(&script, SpsaCheckpoint::default(), Arc::clone(&watcher))
                    .await
                    .unwrap();
                assert_eq!(report.status, SpsaStatus::Completed);
                assert_the_rule(&case, &watcher, 0);
                assert_eq!(watcher.committed.lock().unwrap().len(), 8);
            }
        }
    }
}

/// Uneven lengths for the stop and resume cases.
fn uneven() -> Script {
    Script::lengths(|game| 3 + u64::from(game * 29 % 41) + if game % 9 == 0 { 120 } else { 0 })
}

/// The same tune without a stop.
async fn uninterrupted(case: &Case) -> SpsaDriverReport {
    let whole = Case {
        stop_after_iteration: None,
        cancellation: Cancellation::inactive(),
        ..case.clone()
    };
    whole
        .play(
            &uneven(),
            SpsaCheckpoint::default(),
            Arc::new(Watcher::new(Arc::new(Timeline::default()))),
        )
        .await
        .unwrap()
}

/// Resume from `journal`. The tune must end as the uninterrupted one does and
/// play only the missing iterations.
async fn resume_and_compare(case: &Case, journal: BTreeMap<u32, Vec<CompletePair<MatchGame>>>) {
    let whole = uninterrupted(case).await;
    let replayed = journal.len() as u32;
    let resumed_case = Case {
        stop_after_iteration: None,
        cancellation: Cancellation::inactive(),
        ..case.clone()
    };
    let watcher = Arc::new(Watcher::new(Arc::new(Timeline::default())));
    let resumed = resumed_case
        .play(&uneven(), case.resume_from(journal), Arc::clone(&watcher))
        .await
        .unwrap();
    assert_eq!(resumed.status, SpsaStatus::Completed);
    assert_eq!(resumed.completed_iterations, whole.completed_iterations);
    assert_eq!(resumed.final_centers, whole.final_centers);
    // The first resumed iteration also plays on the centre `L` updates back.
    assert_the_rule(&resumed_case, &watcher, replayed);
}

/// The iterations with a game launched before `stop`.
fn begun_by(timeline: &Timeline, games: u32, stop: Event) -> Vec<u32> {
    let events = timeline.events();
    let at = events.iter().position(|event| *event == stop).unwrap();
    let mut begun = events[..at]
        .iter()
        .filter_map(|event| match event {
            Event::Launch { game, .. } => Some((game - 1) / games),
            _ => None,
        })
        .collect::<Vec<_>>();
    begun.dedup();
    begun
}

/// Only whole iterations are committed, counted from 0.
fn assert_whole_iterations(watcher: &Watcher, games: u32) {
    for (index, (iteration, pairs)) in watcher.committed.lock().unwrap().iter().enumerate() {
        assert_eq!(iteration.iteration, index as u32);
        assert_eq!(pairs.len() as u32, games / 2);
    }
}

/// A staged stop at `S` launches no game of iteration `S` or later and ends
/// when `S − 1` commits.
#[tokio::test(start_paused = true)]
async fn a_staged_stop_lands_on_its_boundary_and_resumes_exactly() {
    for overlap in [1, 2] {
        let case = Case {
            stop_after_iteration: Some(4),
            ..Case::new(9, 4, overlap, 3)
        };
        let watcher = Arc::new(Watcher::new(Arc::new(Timeline::default())));
        let report = case
            .play(&uneven(), SpsaCheckpoint::default(), Arc::clone(&watcher))
            .await
            .unwrap();
        assert_eq!(report.status, SpsaStatus::Cancelled);
        assert_eq!(report.completed_iterations.len(), 4);
        assert!(
            watcher
                .timeline
                .launched()
                .iter()
                .all(|game| *game <= 4 * 4),
            "a game of iteration 4 or later was launched"
        );
        assert_whole_iterations(&watcher, 4);
        // The same stop again plays nothing more.
        let again = Arc::new(Watcher::new(Arc::new(Timeline::default())));
        let repeated = case
            .play(
                &uneven(),
                case.resume_from(watcher.journal()),
                Arc::clone(&again),
            )
            .await
            .unwrap();
        assert_eq!(repeated.status, SpsaStatus::Cancelled);
        assert_eq!(repeated.completed_iterations.len(), 4);
        assert!(again.timeline.launched().is_empty());
        resume_and_compare(&case, watcher.journal()).await;
    }
}

/// Iterations that had begun are launched to their last game and commit; no
/// other begins.
#[tokio::test(start_paused = true)]
async fn an_interrupt_finishes_the_begun_iterations_and_resumes_exactly() {
    let cancellation = Cancellation::new(Duration::from_secs(3_600));
    let case = Case {
        cancellation: cancellation.clone(),
        ..Case::new(9, 4, 2, 3)
    };
    let timeline = Arc::new(Timeline::default());
    let stop = cancellation.clone();
    let watcher = Arc::new(Watcher::acting(Arc::clone(&timeline), move |iteration| {
        if iteration == 2 {
            stop.request_stop();
        }
    }));
    let report = case
        .play(&uneven(), SpsaCheckpoint::default(), Arc::clone(&watcher))
        .await
        .unwrap();
    assert_eq!(report.status, SpsaStatus::Cancelled);
    let begun = begun_by(&timeline, 4, Event::Commit { iteration: 2 });
    let last_begun = *begun.last().unwrap();
    assert!(last_begun > 2, "nothing was in flight at the interrupt");
    // Every begun iteration committed; nothing later was launched.
    assert_eq!(report.completed_iterations.len() as u32, last_begun + 1);
    assert!(
        timeline
            .launched()
            .iter()
            .all(|game| (game - 1) / 4 <= last_begun)
    );
    assert_whole_iterations(&watcher, 4);
    resume_and_compare(&case, watcher.journal()).await;
}

#[tokio::test(start_paused = true)]
async fn a_spent_unit_budget_stops_as_an_interrupt_does() {
    let cancellation = Cancellation::new(Duration::from_secs(3_600)).with_unit_budget(3);
    let case = Case {
        cancellation,
        ..Case::new(9, 4, 1, 4)
    };
    let timeline = Arc::new(Timeline::default());
    let watcher = Arc::new(Watcher::new(Arc::clone(&timeline)));
    let report = case
        .play(&uneven(), SpsaCheckpoint::default(), Arc::clone(&watcher))
        .await
        .unwrap();
    assert_eq!(report.status, SpsaStatus::Cancelled);
    let begun = begun_by(&timeline, 4, Event::Commit { iteration: 2 });
    assert_eq!(
        report.completed_iterations.len() as u32,
        *begun.last().unwrap() + 1
    );
    assert_whole_iterations(&watcher, 4);
    resume_and_compare(&case, watcher.journal()).await;
}

/// When the grace period runs out, or at a second interrupt, uncommitted
/// iterations are dropped and no game stays alive.
#[tokio::test(start_paused = true)]
async fn an_abandoned_stop_keeps_whole_iterations_and_resumes_exactly() {
    for second_interrupt in [false, true] {
        let cancellation = Cancellation::new(Duration::from_millis(50));
        let case = Case {
            cancellation: cancellation.clone(),
            ..Case::new(9, 4, 1, 3)
        };
        // Game 13, of iteration 3, outlasts the grace period.
        let script = Script::lengths(|game| {
            if game == 13 {
                100_000
            } else {
                3 + u64::from(game % 5)
            }
        });
        let timeline = Arc::new(Timeline::default());
        let stop = cancellation.clone();
        let watcher = Arc::new(Watcher::acting(Arc::clone(&timeline), move |iteration| {
            if iteration == 2 {
                stop.request_stop();
                if second_interrupt {
                    stop.request_abandon();
                }
            }
        }));
        let report = case
            .play(&script, SpsaCheckpoint::default(), Arc::clone(&watcher))
            .await
            .unwrap();
        assert_eq!(report.status, SpsaStatus::Cancelled);
        assert!(
            timeline.launched().contains(&13),
            "the long game never started: nothing was abandoned"
        );
        assert!(report.completed_iterations.len() >= 3);
        assert!(report.completed_iterations.len() <= 3 + 1);
        assert_whole_iterations(&watcher, 4);
        assert_eq!(
            timeline.live.load(AtomicOrdering::SeqCst),
            0,
            "a game outlived the abandoned run"
        );
        let committed = watcher.journal();
        let case = Case {
            cancellation: Cancellation::inactive(),
            ..case
        };
        resume_and_compare(&case, committed).await;
    }
}

/// The journal is cut inside an iteration; the replay drops it and the resumed
/// tune plays it again.
#[tokio::test(start_paused = true)]
async fn a_journal_cut_by_a_kill_resumes_exactly() {
    let case = Case {
        stop_after_iteration: Some(5),
        ..Case::new(9, 4, 2, 3)
    };
    let watcher = Arc::new(Watcher::new(Arc::new(Timeline::default())));
    case.play(&uneven(), SpsaCheckpoint::default(), Arc::clone(&watcher))
        .await
        .unwrap();
    let mut journal = watcher.journal();
    // The last iteration's second pair never reached the disk.
    journal.get_mut(&4).unwrap().truncate(1);
    let checkpoint = case.resume_from(journal.clone());
    assert_eq!(checkpoint.completed_iterations.len(), 4);
    journal.remove(&4);
    resume_and_compare(&case, journal).await;
}

fn crash() -> Option<GameFault> {
    Some(GameFault::Engine {
        side: GameSide::White,
        kind: EngineFaultKind::Crash,
        message: "crashed".into(),
    })
}

/// The iteration in flight behind the invalid one is not journalled, and no
/// game stays alive.
#[tokio::test(start_paused = true)]
async fn a_void_tune_writes_its_invalid_iteration_and_nothing_behind_it() {
    let case = Case {
        fault_policy: FaultPolicy::sequential(Some(0), None),
        ..Case::new(6, 4, 1, 6)
    };
    // Iteration 2 crashes. Iteration 3's games are long, so they are in flight
    // when iteration 2 commits.
    let script = Script::lengths(|game| match game {
        9..=12 => 50,
        13..=16 => 10_000,
        _ => 10,
    })
    .with_fault(|game| {
        if game == 9 {
            (crash(), true)
        } else {
            (None, true)
        }
    });
    let timeline = Arc::new(Timeline::default());
    let watcher = Arc::new(Watcher::new(Arc::clone(&timeline)));
    let report = case
        .play(&script, SpsaCheckpoint::default(), Arc::clone(&watcher))
        .await
        .unwrap();
    assert_eq!(report.status, SpsaStatus::Invalid);
    assert_eq!(report.invalid_iteration.as_ref().unwrap().iteration, 2);
    assert_eq!(report.completed_iterations.len(), 2);
    let committed = watcher
        .committed
        .lock()
        .unwrap()
        .iter()
        .map(|(iteration, _)| iteration.iteration)
        .collect::<Vec<_>>();
    assert_eq!(committed, [0, 1]);
    let invalid = watcher.invalid.lock().unwrap();
    assert_eq!(invalid.len(), 1);
    assert_eq!(invalid[0].0.iteration, 2);
    let numbers = invalid[0]
        .1
        .iter()
        .flat_map(|pair| [pair.first.number, pair.second.number])
        .collect::<Vec<_>>();
    assert_eq!(numbers, [9, 10, 11, 12]);
    // Iteration 3 was in flight, and none of its games finished.
    let launched = timeline.launched();
    assert!(launched.contains(&13), "{launched:?}");
    assert!(
        !timeline
            .events()
            .iter()
            .any(|event| matches!(event, Event::Finish { game: 13..=16 }))
    );
    assert_eq!(
        timeline.live.load(AtomicOrdering::SeqCst),
        0,
        "games in flight outlived the void tune"
    );
}

/// The run fails at the commit of the game's iteration, even when the game
/// finishes while older iterations still play.
#[tokio::test(start_paused = true)]
async fn an_unscorable_game_fails_the_run_at_its_iterations_commit() {
    // At overlap 2, iteration 3 begins once iteration 0 commits and is in
    // flight when iteration 2 fails.
    let case = Case::new(6, 4, 2, 6);
    // Game 9, of iteration 2, finishes long before iteration 1 commits.
    let script = Script::lengths(|game| match game {
        9 => 1,
        5..=8 => 200,
        13..=16 => 10_000,
        _ => 10,
    })
    .with_fault(|game| {
        if game == 9 {
            (None, false)
        } else {
            (None, true)
        }
    });
    let timeline = Arc::new(Timeline::default());
    let watcher = Arc::new(Watcher::new(Arc::clone(&timeline)));
    let error = case
        .play(&script, SpsaCheckpoint::default(), Arc::clone(&watcher))
        .await
        .unwrap_err();
    assert!(
        matches!(
            error,
            SpsaDriverError::InfrastructureMiniMatch { iteration: 2 }
        ),
        "{error}"
    );
    let committed = watcher
        .committed
        .lock()
        .unwrap()
        .iter()
        .map(|(iteration, _)| iteration.iteration)
        .collect::<Vec<_>>();
    assert_eq!(committed, [0, 1], "iteration 1 commits before 2 fails");
    assert!(timeline.launched().contains(&13), "nothing was in flight");
    assert_eq!(timeline.live.load(AtomicOrdering::SeqCst), 0);
}
