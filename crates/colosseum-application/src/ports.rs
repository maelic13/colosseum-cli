use std::future::Future;
use std::pin::Pin;

use colosseum_core::RunId;

use crate::model::{
    ApplicationError, CommittedRunSnapshot, CompletedUnit, EngineInspection, ProcessCpuTime,
    ProgressEvent, RuntimeParticipant, SearchObservation, SearchRequest,
};

pub type PortFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub trait EngineSession: Send {
    fn inspect(&mut self) -> PortFuture<'_, Result<EngineInspection, ApplicationError>>;
    fn is_ready(&mut self) -> PortFuture<'_, Result<(), ApplicationError>>;
    fn set_option(
        &mut self,
        name: &str,
        value: Option<&str>,
    ) -> PortFuture<'_, Result<(), ApplicationError>>;
    fn new_game(&mut self) -> PortFuture<'_, Result<(), ApplicationError>>;
    fn search(
        &mut self,
        request: SearchRequest,
    ) -> PortFuture<'_, Result<SearchObservation, ApplicationError>>;
    fn start_search(
        &mut self,
        request: SearchRequest,
    ) -> PortFuture<'_, Result<(), ApplicationError>>;
    fn stop(
        &mut self,
        deadline_ms: u64,
    ) -> PortFuture<'_, Result<SearchObservation, ApplicationError>>;
    fn shutdown(&mut self) -> PortFuture<'_, Result<(), ApplicationError>>;
    /// CPU time the engine's process has used so far; `None` where it cannot be
    /// read finely enough to time a search.
    fn cpu_time(&mut self) -> Option<ProcessCpuTime> {
        None
    }
}

pub trait EngineSessionFactory: Send + Sync {
    fn open(
        &self,
        participant: &RuntimeParticipant,
    ) -> PortFuture<'_, Result<Box<dyn EngineSession>, ApplicationError>>;
}

pub trait RunRepository: Send + Sync {
    fn commit_unit(
        &self,
        completed: &CompletedUnit,
    ) -> PortFuture<'_, Result<CommittedRunSnapshot, ApplicationError>>;
    fn snapshot(
        &self,
        run_id: RunId,
    ) -> PortFuture<'_, Result<CommittedRunSnapshot, ApplicationError>>;
}

pub trait ProgressSink: Send + Sync {
    fn publish(&self, event: ProgressEvent);
}
