//! Adapter from [`EngineProcess`] to the application's engine-session port.

use std::sync::Arc;
use std::time::Duration;

use colosseum_application::{
    ApplicationError, CpuAllocation, EngineInspection, EngineLaunchSpec, EngineSession,
    EngineSessionFactory, PortFuture, ProcessCpuTime, RuntimeParticipant, SearchLimit,
    SearchObservation, SearchRequest, UciOptionSchema,
};
use colosseum_core::{ParticipantId, UciOption};

use crate::{
    EngineProcess, GoLimits, SearchOutput, SpawnError, SpawnOptions, UciError, UciPosition,
};

#[derive(Debug, Clone, Default)]
pub struct UciSessionFactory;

pub type ProcessAffinityFn = fn(u32, &CpuAllocation) -> Result<(), String>;

#[derive(Clone)]
pub struct AffinityUciSessionFactory {
    apply: ProcessAffinityFn,
    observer: Option<SpawnObserver>,
}

/// Called with every engine process before it is configured, so a host-load
/// sampler knows which processes belong to the run.
pub type SpawnObserver = Arc<dyn Fn(&EngineProcess, &CpuAllocation) + Send + Sync>;

impl std::fmt::Debug for AffinityUciSessionFactory {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AffinityUciSessionFactory")
            .field("observed", &self.observer.is_some())
            .finish_non_exhaustive()
    }
}

impl AffinityUciSessionFactory {
    #[must_use]
    pub fn new(apply: ProcessAffinityFn) -> Self {
        Self {
            apply,
            observer: None,
        }
    }

    #[must_use]
    pub fn with_spawn_observer(mut self, observer: SpawnObserver) -> Self {
        self.observer = Some(observer);
        self
    }
}

impl EngineSessionFactory for UciSessionFactory {
    fn open(
        &self,
        participant: &RuntimeParticipant,
    ) -> PortFuture<'_, Result<Box<dyn EngineSession>, ApplicationError>> {
        open_session(participant.id, participant.launch.clone(), None, None)
    }
}

impl EngineSessionFactory for AffinityUciSessionFactory {
    fn open(
        &self,
        participant: &RuntimeParticipant,
    ) -> PortFuture<'_, Result<Box<dyn EngineSession>, ApplicationError>> {
        open_session(
            participant.id,
            participant.launch.clone(),
            Some(self.apply),
            self.observer.clone(),
        )
    }
}

fn open_session(
    id: ParticipantId,
    launch: EngineLaunchSpec,
    apply_affinity: Option<ProcessAffinityFn>,
    observer: Option<SpawnObserver>,
) -> PortFuture<'static, Result<Box<dyn EngineSession>, ApplicationError>> {
    Box::pin(async move {
        if !matches!(launch.allocated_cpus, CpuAllocation::Unrestricted) && apply_affinity.is_none()
        {
            return Err(ApplicationError::ConfigurationFault(
                "logical CPU allocation requires a composed affinity adapter".into(),
            ));
        }
        let options = SpawnOptions {
            path: launch.executable,
            args: launch.arguments,
            working_dir: launch.working_directory,
            env: launch.environment,
        };
        let process = EngineProcess::spawn_with(options, &launch.allocated_cpus, |process_id| {
            apply_affinity.map_or(Ok(()), |apply| apply(process_id, &launch.allocated_cpus))
        })
        .await
        .map_err(|error| match error {
            SpawnError::Process(error) => engine_error(id, error),
            SpawnError::BeforeStart(message) => ApplicationError::InfrastructureFault {
                operation: "process-affinity".into(),
                message,
            },
        })?;
        if let Some(observer) = &observer {
            observer(&process, &launch.allocated_cpus);
        }
        Ok(Box::new(UciSession {
            id,
            process: Some(process),
        }) as Box<dyn EngineSession>)
    })
}

struct UciSession {
    id: ParticipantId,
    process: Option<EngineProcess>,
}

impl UciSession {
    fn process(&mut self) -> Result<&mut EngineProcess, ApplicationError> {
        self.process
            .as_mut()
            .ok_or_else(|| ApplicationError::InfrastructureFault {
                operation: "engine-session".into(),
                message: "session is already closed".into(),
            })
    }
}

impl EngineSession for UciSession {
    fn inspect(&mut self) -> PortFuture<'_, Result<EngineInspection, ApplicationError>> {
        let id = self.id;
        let process = self.process();
        Box::pin(async move {
            let process = process?;
            process
                .handshake(Duration::from_secs(10))
                .await
                .map_err(|error| engine_error(id, error))?;
            Ok(inspection(process))
        })
    }

    fn is_ready(&mut self) -> PortFuture<'_, Result<(), ApplicationError>> {
        let id = self.id;
        let process = self.process();
        Box::pin(async move {
            process?
                .is_ready(Duration::from_secs(10))
                .await
                .map_err(|error| engine_error(id, error))
        })
    }

    fn set_option(
        &mut self,
        name: &str,
        value: Option<&str>,
    ) -> PortFuture<'_, Result<(), ApplicationError>> {
        let id = self.id;
        let process = self.process();
        let name = name.to_owned();
        let value = value.map(str::to_owned);
        Box::pin(async move {
            process?
                .set_option(&name, value.as_deref())
                .await
                .map_err(|error| engine_error(id, error))
        })
    }

    fn new_game(&mut self) -> PortFuture<'_, Result<(), ApplicationError>> {
        let id = self.id;
        let process = self.process();
        Box::pin(async move {
            process?
                .new_game()
                .await
                .map_err(|error| engine_error(id, error))
        })
    }

    fn search(
        &mut self,
        request: SearchRequest,
    ) -> PortFuture<'_, Result<SearchObservation, ApplicationError>> {
        let id = self.id;
        let process = self.process();
        Box::pin(async move {
            let position = position(request.position, request.moves);
            let limits = search_limits(request.limit);
            let process = process?;
            let output = process
                .search(
                    &position,
                    &limits,
                    Duration::from_millis(request.deadline_ms),
                    |_| {},
                )
                .await
                .map_err(|error| engine_error(id, error))?;
            let mut observation = observation(output);
            observation.cpu_time = process.search_cpu_time();
            Ok(observation)
        })
    }

    fn start_search(
        &mut self,
        request: SearchRequest,
    ) -> PortFuture<'_, Result<(), ApplicationError>> {
        let id = self.id;
        let process = self.process();
        Box::pin(async move {
            let position = position(request.position, request.moves);
            let limits = search_limits(request.limit);
            process?
                .start_search(&position, &limits)
                .await
                .map_err(|error| engine_error(id, error))
        })
    }

    fn stop(
        &mut self,
        deadline_ms: u64,
    ) -> PortFuture<'_, Result<SearchObservation, ApplicationError>> {
        let id = self.id;
        let process = self.process();
        Box::pin(async move {
            let output = process?
                .stop_search(Duration::from_millis(deadline_ms), |_| {})
                .await
                .map_err(|error| engine_error(id, error))?;
            Ok(observation(output))
        })
    }

    fn shutdown(&mut self) -> PortFuture<'_, Result<(), ApplicationError>> {
        let id = self.id;
        let process = self.process.take();
        Box::pin(async move {
            let Some(process) = process else {
                return Ok(());
            };
            process
                .quit(Duration::from_secs(2))
                .await
                .map_err(|error| engine_error(id, error))
        })
    }

    fn cpu_time(&mut self) -> Option<ProcessCpuTime> {
        self.process.as_ref()?.cpu_time()
    }
}

/// Starts the engine, reads what its `uci` handshake advertises within
/// `deadline`, and quits it. No option is sent.
pub async fn inspect_engine(
    launch: &EngineLaunchSpec,
    deadline: Duration,
) -> Result<EngineInspection, UciError> {
    let mut process = EngineProcess::spawn(SpawnOptions {
        path: launch.executable.clone(),
        args: launch.arguments.clone(),
        working_dir: launch.working_directory.clone(),
        env: launch.environment.clone(),
    })
    .await?;
    let handshake = process.handshake(deadline).await;
    let inspection = inspection(&process);
    // How the engine exits says nothing about its options.
    let _ = process.quit(Duration::from_secs(2)).await;
    handshake.map(|()| inspection)
}

fn inspection(process: &EngineProcess) -> EngineInspection {
    EngineInspection {
        name: process.name().map(str::to_owned),
        author: process.author().map(str::to_owned),
        options: process.options().iter().map(option_schema).collect(),
        diagnostics: process.transcript(),
    }
}

fn position(position: String, moves: Vec<String>) -> UciPosition {
    if position == "startpos" {
        UciPosition::StartPos { moves }
    } else {
        UciPosition::Fen {
            fen: position,
            moves,
        }
    }
}

fn search_limits(limit: SearchLimit) -> GoLimits {
    match limit {
        SearchLimit::MoveTimeMs(milliseconds) => {
            GoLimits::MoveTime(Duration::from_millis(milliseconds))
        }
        SearchLimit::Nodes(nodes) => GoLimits::Nodes(nodes),
        SearchLimit::Depth(depth) => GoLimits::Depth(depth),
    }
}

fn observation(output: SearchOutput) -> SearchObservation {
    SearchObservation {
        best_move: output.best_move,
        ponder: output.ponder,
        reported_nodes: output.reported_nodes,
        reported_depth: output.depth,
        reported_time_ms: output.reported_time_ms,
        reported_nps: output.reported_nps,
        harness_elapsed_ns: output.elapsed.as_nanos().try_into().unwrap_or(u64::MAX),
        diagnostics: Vec::new(),
        cpu_time: None,
    }
}

fn option_schema(option: &UciOption) -> UciOptionSchema {
    match option {
        UciOption::Check { name, default } => UciOptionSchema::Check {
            name: name.clone(),
            default: *default,
        },
        UciOption::Spin {
            name,
            default,
            min,
            max,
        } => UciOptionSchema::Spin {
            name: name.clone(),
            default: *default,
            min: *min,
            max: *max,
        },
        UciOption::Combo {
            name,
            default,
            vars,
        } => UciOptionSchema::Combo {
            name: name.clone(),
            default: default.clone(),
            values: vars.clone(),
        },
        UciOption::Button { name } => UciOptionSchema::Button { name: name.clone() },
        UciOption::Str { name, default } => UciOptionSchema::String {
            name: name.clone(),
            default: default.clone(),
        },
    }
}

fn engine_error(participant: ParticipantId, error: UciError) -> ApplicationError {
    ApplicationError::EngineFault {
        participant,
        kind: error.to_string(),
    }
}
