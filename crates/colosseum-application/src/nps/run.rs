//! Runs a read: warm-up passes, then measured cycles.

use std::ops::Range;
use std::sync::Mutex;

use crate::{
    ApplicationError, EngineSession, EngineSessionFactory, PortFuture, RuntimeParticipant,
    SearchLimit, SearchRequest,
};

use super::loaded::{NpsEngineCycle, run_loaded_pass};
use super::schedule::{nps_pass_schedule, validate};
use super::summary::summarize_nps;
use super::{
    NpsExperimentDesign, NpsExperimentParticipant, NpsExperimentReport, NpsMeasuredSample,
    NpsReport, NpsScheduleEntry, NpsStatePolicy, domain_error, report,
};

/// Receives a read's searches as they complete, for a journal or memory, and
/// says when to stop. Asked before every search.
pub trait NpsProgress: Send + Sync {
    /// Called before the first search of a warm-up pass or cycle.
    fn pass_started(
        &self,
        warmup: bool,
        cycle: u32,
    ) -> PortFuture<'_, Result<(), ApplicationError>>;

    fn search_completed(
        &self,
        sample: &NpsMeasuredSample,
    ) -> PortFuture<'_, Result<(), ApplicationError>>;

    /// Called after the last search of a pass, so not for a stopped one.
    /// `engines` holds the engines of a loaded read, and is empty otherwise.
    fn pass_completed(
        &self,
        warmup: bool,
        cycle: u32,
        engines: &[NpsEngineCycle],
    ) -> PortFuture<'_, Result<(), ApplicationError>>;

    fn stop_requested(&self) -> bool {
        false
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NpsRunOutcome {
    pub completed_cycles: Vec<u32>,
    pub stopped: bool,
}

pub struct RunNps;

impl RunNps {
    /// Run the warm-up passes, then `cycles`. An empty `cycles` runs nothing. A
    /// stop takes effect before the next search, and every process is shut down
    /// before an engine fault is returned.
    pub fn execute<'a>(
        sessions: &'a dyn EngineSessionFactory,
        participants: &'a [NpsExperimentParticipant],
        design: &'a NpsExperimentDesign,
        cycles: Range<u32>,
        progress: &'a dyn NpsProgress,
    ) -> PortFuture<'a, Result<NpsRunOutcome, ApplicationError>> {
        Box::pin(async move {
            validate(participants, design).map_err(domain_error)?;
            let mut outcome = NpsRunOutcome::default();
            if cycles.is_empty() {
                return Ok(outcome);
            }
            let passes = (0..design.warmup_repetitions)
                .map(|pass| (true, pass))
                .chain(cycles.map(|cycle| (false, cycle)))
                .collect::<Vec<_>>();
            let mut warm = Vec::<Box<dyn EngineSession>>::new();
            if design.state_policy == NpsStatePolicy::Warm {
                warm = open_all(sessions, participants, false).await?;
            }
            let mut failure = None;
            for (warmup, cycle) in passes {
                if progress.stop_requested() {
                    outcome.stopped = true;
                    break;
                }
                match run_pass(
                    sessions,
                    participants,
                    design,
                    &mut warm,
                    (warmup, cycle),
                    progress,
                )
                .await
                {
                    Ok(true) => {
                        if !warmup {
                            outcome.completed_cycles.push(cycle);
                        }
                    }
                    Ok(false) => {
                        outcome.stopped = true;
                        break;
                    }
                    Err(error) => {
                        failure = Some(error);
                        break;
                    }
                }
            }
            let shutdown = shutdown_all(&mut warm).await;
            match failure.or(shutdown) {
                Some(error) => Err(error),
                None => Ok(outcome),
            }
        })
    }
}

/// One pass; `Ok(false)` when it was stopped before its last search.
async fn run_pass(
    sessions: &dyn EngineSessionFactory,
    participants: &[NpsExperimentParticipant],
    design: &NpsExperimentDesign,
    warm: &mut [Box<dyn EngineSession>],
    (warmup, cycle): (bool, u32),
    progress: &dyn NpsProgress,
) -> Result<bool, ApplicationError> {
    if let Some(load) = &design.loaded {
        progress.pass_started(warmup, cycle).await?;
        let pass = (warmup, cycle);
        let engines = run_loaded_pass(sessions, participants, design, load, pass, progress).await?;
        if let Some(engines) = &engines {
            progress.pass_completed(warmup, cycle, engines).await?;
        }
        return Ok(engines.is_some());
    }
    let schedule = nps_pass_schedule(participants, design, warmup, cycle).map_err(domain_error)?;
    progress.pass_started(warmup, cycle).await?;
    let mut session_processes = Vec::<Box<dyn EngineSession>>::new();
    if design.state_policy == NpsStatePolicy::Session {
        session_processes = open_all(sessions, participants, true).await?;
    }
    let mut result = Ok(true);
    for entry in &schedule {
        if progress.stop_requested() {
            result = Ok(false);
            break;
        }
        let measured = match design.state_policy {
            NpsStatePolicy::Cold => {
                measure_cold(
                    sessions,
                    &participants[entry.participant_index].participant,
                    design,
                    entry,
                )
                .await
            }
            NpsStatePolicy::Warm => {
                measure_ready(warm[entry.participant_index].as_mut(), design, entry, true).await
            }
            NpsStatePolicy::Session => {
                measure_ready(
                    session_processes[entry.participant_index].as_mut(),
                    design,
                    entry,
                    false,
                )
                .await
            }
        };
        let committed = match measured {
            Ok(measurement) => {
                progress
                    .search_completed(&NpsMeasuredSample {
                        schedule: entry.clone(),
                        measurement,
                    })
                    .await
            }
            Err(error) => Err(error),
        };
        if let Err(error) = committed {
            result = Err(error);
            break;
        }
    }
    let shutdown = shutdown_all(&mut session_processes).await;
    let complete = match (result, shutdown) {
        (Err(error), _) | (Ok(_), Some(error)) => return Err(error),
        (Ok(complete), None) => complete,
    };
    if complete {
        progress.pass_completed(warmup, cycle, &[]).await?;
    }
    Ok(complete)
}

/// Every participant's process, configured and ready. `new_game` sends the one
/// `ucinewgame` of a `session` pass.
pub(super) async fn open_all(
    factory: &dyn EngineSessionFactory,
    participants: &[NpsExperimentParticipant],
    new_game: bool,
) -> Result<Vec<Box<dyn EngineSession>>, ApplicationError> {
    let mut open = Vec::<Box<dyn EngineSession>>::new();
    for configured in participants {
        let mut session = match factory.open(&configured.participant).await {
            Ok(session) => session,
            Err(error) => {
                shutdown_all(&mut open).await;
                return Err(error);
            }
        };
        let prepared = async {
            prepare_session(session.as_mut(), &configured.participant).await?;
            if new_game {
                session.new_game().await?;
                session.is_ready().await?;
            }
            Ok(())
        }
        .await;
        if let Err(error) = prepared {
            let _ = session.shutdown().await;
            shutdown_all(&mut open).await;
            return Err(error);
        }
        open.push(session);
    }
    Ok(open)
}

pub(super) async fn shutdown_all(
    sessions: &mut Vec<Box<dyn EngineSession>>,
) -> Option<ApplicationError> {
    let mut first = None;
    while let Some(mut session) = sessions.pop() {
        if let Err(error) = session.shutdown().await
            && first.is_none()
        {
            first = Some(error);
        }
    }
    first
}

async fn prepare_session(
    session: &mut dyn EngineSession,
    participant: &RuntimeParticipant,
) -> Result<(), ApplicationError> {
    let inspection = session.inspect().await?;
    for (name, value) in &participant.launch.options {
        if !inspection
            .options
            .iter()
            .any(|schema| schema.name() == name)
        {
            return Err(ApplicationError::ConfigurationFault(format!(
                "UCI option {name:?} was not advertised by the engine"
            )));
        }
        let value = value.command_value();
        session.set_option(name, value.as_deref()).await?;
    }
    session.is_ready().await
}

async fn measure_cold(
    factory: &dyn EngineSessionFactory,
    participant: &RuntimeParticipant,
    design: &NpsExperimentDesign,
    entry: &NpsScheduleEntry,
) -> Result<NpsReport, ApplicationError> {
    let mut session = factory.open(participant).await?;
    let result = async {
        prepare_session(session.as_mut(), participant).await?;
        if let Some(depth) = design.cold_init_depth {
            // Untimed search that builds the engine's lazy tables and touches
            // its hash pages; the next `ucinewgame` clears the hash again.
            session.new_game().await?;
            session.is_ready().await?;
            session
                .search(SearchRequest {
                    position: design.positions[entry.position_index].clone(),
                    moves: Vec::new(),
                    limit: SearchLimit::Depth(depth),
                    deadline_ms: design.deadline_ms,
                })
                .await?;
        }
        measure_ready(session.as_mut(), design, entry, true).await
    }
    .await;
    let shutdown = session.shutdown().await;
    match (result, shutdown) {
        (Err(error), _) | (Ok(_), Err(error)) => Err(error),
        (Ok(measurement), Ok(())) => Ok(measurement),
    }
}

/// Readies the engine for the timed search. `new_game` is false under `session`, where the hash table
/// carries over from the position before.
async fn measure_ready(
    session: &mut dyn EngineSession,
    design: &NpsExperimentDesign,
    entry: &NpsScheduleEntry,
    new_game: bool,
) -> Result<NpsReport, ApplicationError> {
    if new_game {
        session.new_game().await?;
    }
    session.is_ready().await?;
    measure(session, design, entry).await
}

/// The timed search of an engine that is ready.
pub(super) async fn measure(
    session: &mut dyn EngineSession,
    design: &NpsExperimentDesign,
    entry: &NpsScheduleEntry,
) -> Result<NpsReport, ApplicationError> {
    let observation = session
        .search(SearchRequest {
            position: design.positions[entry.position_index].clone(),
            moves: Vec::new(),
            limit: SearchLimit::Nodes(design.nodes),
            deadline_ms: design.deadline_ms,
        })
        .await?;
    report(design.nodes, observation).map_err(domain_error)
}

/// A read kept in memory, for `nps` without a run directory and for each point
/// of a scaling sweep.
pub struct CompareNps;

impl CompareNps {
    pub fn execute<'a>(
        sessions: &'a dyn EngineSessionFactory,
        participants: &'a [NpsExperimentParticipant],
        design: NpsExperimentDesign,
        cycles: u32,
        bootstrap_samples: u32,
    ) -> PortFuture<'a, Result<NpsExperimentReport, ApplicationError>> {
        Box::pin(async move {
            let memory = MemoryProgress::default();
            RunNps::execute(sessions, participants, &design, 0..cycles, &memory).await?;
            let poisoned = || ApplicationError::InfrastructureFault {
                operation: "nps-samples".into(),
                message: "sample store lock is poisoned".into(),
            };
            let samples = memory.samples.into_inner().map_err(|_| poisoned())?;
            let engines = memory.engines.into_inner().map_err(|_| poisoned())?;
            summarize_nps(&design, participants, &samples, &engines, bootstrap_samples)
                .map_err(domain_error)
        })
    }
}

#[derive(Default)]
struct MemoryProgress {
    samples: Mutex<Vec<NpsMeasuredSample>>,
    engines: Mutex<Vec<NpsEngineCycle>>,
}

impl NpsProgress for MemoryProgress {
    fn pass_started(&self, _: bool, _: u32) -> PortFuture<'_, Result<(), ApplicationError>> {
        Box::pin(async { Ok(()) })
    }

    fn search_completed(
        &self,
        sample: &NpsMeasuredSample,
    ) -> PortFuture<'_, Result<(), ApplicationError>> {
        let sample = sample.clone();
        Box::pin(async move {
            if !sample.schedule.warmup
                && let Ok(mut samples) = self.samples.lock()
            {
                samples.push(sample);
            }
            Ok(())
        })
    }

    fn pass_completed(
        &self,
        warmup: bool,
        _: u32,
        engines: &[NpsEngineCycle],
    ) -> PortFuture<'_, Result<(), ApplicationError>> {
        if !warmup && let Ok(mut kept) = self.engines.lock() {
            kept.extend_from_slice(engines);
        }
        Box::pin(async { Ok(()) })
    }
}
