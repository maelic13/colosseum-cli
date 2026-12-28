//! The check of requested UCI options against the ones each engine advertises,
//! made before a run plays its first game and in its dry run.

use colosseum_application::{EngineInspection, EngineLaunchSpec, check_requested_option};
use colosseum_uci::inspect_engine;
use serde::Serialize;

use crate::RunRecorder;
use crate::composition::durable::StartFailure;
use crate::match_runner::HANDSHAKE_TIMEOUT;

/// How a requested option compares with the engine's handshake.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum OptionStatus {
    /// Advertised, with a value the engine allows.
    Accepted,
    /// Not advertised, or with a value the engine does not allow; sent only
    /// under `--allow-unsupported-options`.
    Unsupported,
    /// Not compared: `Ponder` of an engine that does not advertise it, or an
    /// engine whose options could not be read.
    Unchecked,
}

#[derive(Debug, Clone, Serialize)]
struct SentOption {
    name: String,
    /// `None` for a button.
    value: Option<String>,
    status: OptionStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    problem: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct EngineOptions {
    /// Which engine of the command it is, as messages name it.
    #[serde(skip)]
    role: String,
    engine: String,
    options: Vec<SentOption>,
}

/// The options each engine is sent, as the run record and the dry run show
/// them. The engines are in the command's order.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct EngineOptionsReport {
    allow_unsupported_options: bool,
    engines: Vec<EngineOptions>,
}

const ANOMALY_CODE: &str = "unsupported-option-sent";

impl EngineOptionsReport {
    /// For a dry run, which shows the report only when an option was asked for.
    pub(crate) fn if_any(&self) -> Option<&Self> {
        self.engines
            .iter()
            .flat_map(|engine| &engine.options)
            .any(|option| !is_set_by_ponder(&option.name))
            .then_some(self)
    }

    fn problems(&self) -> impl Iterator<Item = String> + '_ {
        self.engines.iter().flat_map(|engine| {
            engine
                .options
                .iter()
                .filter_map(|option| option.problem.as_ref())
                .map(|problem| format!("{} ({}): {problem}", engine.role, engine.engine))
        })
    }

    /// Keeps every option sent against the engine's handshake in the run record
    /// as an anomaly.
    pub(crate) fn note(&self, recorder: &mut RunRecorder) -> Result<(), StartFailure> {
        for problem in self.problems() {
            recorder
                .add_anomaly(ANOMALY_CODE, problem)
                .map_err(StartFailure::record)?;
        }
        Ok(())
    }
}

/// `--ponder` sets this option, and engines that ponder may not advertise it.
fn is_set_by_ponder(name: &str) -> bool {
    name.eq_ignore_ascii_case("Ponder")
}

/// Starts each engine that is given an option, reads the options it advertises
/// and compares. An option it lacks or a value it does not allow is refused,
/// and so is an engine that cannot be asked, unless `allow` is set. An engine
/// without options is not started. Each engine comes with its role in the
/// command.
pub(crate) async fn check_engine_options(
    engines: Vec<(String, &EngineLaunchSpec)>,
    allow: bool,
) -> Result<EngineOptionsReport, StartFailure> {
    // Engines that differ only in label, options or CPUs are asked once.
    let mut asked: Vec<(&EngineLaunchSpec, Result<EngineInspection, String>)> = Vec::new();
    let mut report = EngineOptionsReport {
        allow_unsupported_options: allow,
        engines: Vec::with_capacity(engines.len()),
    };
    for (role, launch) in engines {
        let engine = launch.display_name();
        let inspection = if launch.options.keys().all(|name| is_set_by_ponder(name)) {
            None
        } else {
            let known = asked
                .iter()
                .position(|(other, _)| same_process(other, launch));
            let index = match known {
                Some(index) => index,
                None => {
                    let answer = inspect_engine(launch, HANDSHAKE_TIMEOUT)
                        .await
                        .map_err(|error| format!("its UCI options could not be read: {error}"));
                    asked.push((launch, answer));
                    asked.len() - 1
                }
            };
            Some(&asked[index].1)
        };
        if let Some(Err(error)) = inspection
            && !allow
        {
            return Err(StartFailure::engine(format!("{role} ({engine}): {error}")));
        }
        let options = launch
            .options
            .iter()
            .map(|(name, value)| {
                let checked = match inspection {
                    Some(Ok(found)) => Some(check_requested_option(name, value, &found.options)),
                    _ => None,
                };
                let (status, problem) = match (checked, inspection) {
                    (Some(Ok(())), _) => (OptionStatus::Accepted, None),
                    (Some(Err(problem)), _) if !is_set_by_ponder(name) => {
                        (OptionStatus::Unsupported, Some(problem))
                    }
                    (_, Some(Err(error))) => (
                        OptionStatus::Unchecked,
                        Some(format!("UCI option {name:?} was not checked: {error}")),
                    ),
                    _ => (OptionStatus::Unchecked, None),
                };
                SentOption {
                    name: name.clone(),
                    value: value.command_value(),
                    status,
                    problem,
                }
            })
            .collect();
        report.engines.push(EngineOptions {
            role,
            engine,
            options,
        });
    }
    let problems = report.problems().collect::<Vec<_>>();
    if allow {
        for problem in &problems {
            eprintln!("warning: {problem}; sent because of --allow-unsupported-options");
        }
    } else if !problems.is_empty() {
        return Err(StartFailure::configuration(format!(
            "{}\n`engine inspect` lists an engine's options; --allow-unsupported-options sends them regardless",
            problems.join("\nconfiguration error: ")
        )));
    }
    Ok(report)
}

fn same_process(a: &EngineLaunchSpec, b: &EngineLaunchSpec) -> bool {
    a.executable == b.executable
        && a.arguments == b.arguments
        && a.working_directory == b.working_directory
        && a.environment == b.environment
}

/// Engines A and B of a paired run, for [`check_engine_options`].
pub(crate) fn paired_engines<'a>(
    a: &'a EngineLaunchSpec,
    b: &'a EngineLaunchSpec,
) -> Vec<(String, &'a EngineLaunchSpec)> {
    vec![("engine A".to_owned(), a), ("engine B".to_owned(), b)]
}
