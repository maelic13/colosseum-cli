//! An engine that starts but never speaks UCI is a setup crash and leaves an
//! incident file. The incident directory can be set once per process, so this
//! test has a binary of its own. Its name avoids "setup", for which Windows
//! asks for administrator rights before it runs a program.

use std::time::Duration;

use colosseum_core::{AdjudicationConfig, EngineId, GameId, GameResult, TimeControl};
use colosseum_engine::runner::{EngineGameSpec, GameSpec, run_game};
use colosseum_uci::SpawnOptions;

/// The affinity fixture without its gate argument exits at once and leaves
/// standard output empty, so the handshake sees its pipes close.
fn silent_process() -> SpawnOptions {
    SpawnOptions::new(env!("CARGO_BIN_EXE_colosseum-affinity-fixture"))
}

#[tokio::test]
async fn setup_failure_writes_incident() {
    let dir = tempfile::tempdir().unwrap();
    colosseum_engine::incidents::set_dir(dir.path().to_path_buf());

    let bogus = |name: &str| EngineGameSpec {
        id: EngineId::from_uuid(uuid::Uuid::new_v4()),
        name: name.to_string(),
        spawn: silent_process(),
        options: vec![("Threads".to_string(), Some("1".to_string()))],
        allocated_cpus: colosseum_application::CpuAllocation::Unrestricted,
    };

    let game = GameSpec {
        game_id: GameId::from_uuid(uuid::Uuid::new_v4()),
        event: "Setup Fail".into(),
        site: "Local".into(),
        date: "2026.07.04".into(),
        round: 7,
        white: bogus("BrokenWhite"),
        black: bogus("BrokenBlack"),
        start_fen: None,
        opening_moves: Vec::new(),
        white_time_control: TimeControl::PerMove { ms: 20 },
        black_time_control: TimeControl::PerMove { ms: 20 },
        time_control_label: "movetime/20ms".into(),
        adjudication: AdjudicationConfig::default(),
        ponder: false,
        white_time_margin: Duration::from_secs(2),
        black_time_margin: Duration::from_secs(2),
        // The pipes close at once, so this only bounds a hang.
        handshake_timeout: Duration::from_secs(60),
        identity: None,
        slot: None,
        host_load: None,
    };

    let live = colosseum_engine::LiveGameState::new_handle(
        game.game_id,
        game.round,
        (game.white.id, game.white.name.clone()),
        (game.black.id, game.black.name.clone()),
        game.start_fen.clone(),
        game.white_time_control,
    );
    let report = run_game(game, live).await;
    // Both engines fail, and White's crash decides the game.
    assert_eq!(report.result, GameResult::BlackWin);
    let error = report.error.expect("a setup crash is reported");
    let (_, file) = error
        .split_once("logs/incidents/")
        .unwrap_or_else(|| panic!("error should reference the incident file: {error}"));

    let name = file.trim();
    assert!(name.contains("SetupCrash"), "unexpected name: {name}");
    let text = std::fs::read_to_string(dir.path().join(name)).unwrap();
    assert!(text.contains("EngineCrash (during setup)"), "{text}");
    assert!(text.contains("BrokenWhite"), "{text}");
}
