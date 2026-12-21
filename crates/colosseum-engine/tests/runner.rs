//! Smoke tests of the one-game runner with a real engine. They are built only
//! with the `real-engine-smoke` feature, need `COLOSSEUM_SMOKE_ENGINE`, and are
//! neither run by CI nor release evidence.

mod common;

use std::time::Duration;

use colosseum_core::{
    AdjudicationConfig, DrawAdjudication, EngineId, GameId, ResignAdjudication, TimeControl,
};
use colosseum_engine::runner::{EngineGameSpec, GameSpec, run_game};
use colosseum_uci::SpawnOptions;

fn live_for(game: &GameSpec) -> colosseum_engine::LiveGameHandle {
    colosseum_engine::LiveGameState::new_handle(
        game.game_id,
        game.round,
        (game.white.id, game.white.name.clone()),
        (game.black.id, game.black.name.clone()),
        game.start_fen.clone(),
        game.white_time_control,
    )
}

fn spec(
    id: EngineId,
    name: &str,
    exe: &std::path::Path,
    options: Vec<(&str, &str)>,
) -> EngineGameSpec {
    EngineGameSpec {
        id,
        name: name.to_string(),
        spawn: SpawnOptions::new(exe),
        options: options
            .into_iter()
            .map(|(k, v)| (k.to_string(), Some(v.to_string())))
            .collect(),
        allocated_cpus: colosseum_application::CpuAllocation::Unrestricted,
    }
}

#[tokio::test]
async fn an_engine_plays_itself_for_one_game() {
    let (_guard, exe) = common::smoke_engine();

    let white = spec(
        EngineId::from_uuid(uuid::Uuid::new_v4()),
        "Strong",
        &exe,
        vec![("Threads", "1"), ("Hash", "16")],
    );
    let black = spec(
        EngineId::from_uuid(uuid::Uuid::new_v4()),
        "Weak",
        &exe,
        vec![
            ("Threads", "1"),
            ("Hash", "16"),
            ("UCI_LimitStrength", "true"),
            ("UCI_Elo", "1320"),
        ],
    );

    let game = GameSpec {
        game_id: GameId::from_uuid(uuid::Uuid::new_v4()),
        event: "Colosseum Test".into(),
        site: "Local".into(),
        date: "2026.06.08".into(),
        round: 1,
        white,
        black,
        start_fen: None,
        opening_moves: Vec::new(),
        white_time_control: TimeControl::PerMove { ms: 30 },
        black_time_control: TimeControl::PerMove { ms: 30 },
        time_control_label: "movetime/30ms".into(),
        adjudication: AdjudicationConfig {
            max_moves: Some(40),
            draw: Some(DrawAdjudication {
                min_ply: 20,
                move_count: 8,
                score_cp: 10,
            }),
            resign: Some(ResignAdjudication {
                move_count: 4,
                score_cp: 900,
                two_sided: true,
            }),
        },
        ponder: false,
        fault_early_bestmove: false,
        white_time_margin: Duration::from_secs(2),
        black_time_margin: Duration::from_secs(2),
        handshake_timeout: Duration::from_secs(5),
        identity: None,
        slot: None,
        host_load: None,
    };

    let live = live_for(&game);
    let report = run_game(game, live).await;

    assert!(
        report.error.is_none(),
        "unexpected engine error: {:?}",
        report.error
    );
    assert!(!report.san_moves.is_empty(), "no moves were played");
    assert_eq!(report.san_moves.len(), report.uci_moves.len());
    assert_eq!(report.stats.plies as usize, report.san_moves.len());
    assert!(report.pgn.contains("[White \"Strong\"]"));
    assert!(report.pgn.contains("[Black \"Weak\"]"));
    assert!(report.pgn.contains(report.result.pgn()));
    assert!(report.stats.white_nps.is_some());

    eprintln!(
        "result={:?} termination={:?} plies={}",
        report.result, report.termination, report.stats.plies
    );
}

#[tokio::test]
async fn game_pre_plays_opening_moves() {
    let (_guard, exe) = common::smoke_engine();

    let white = spec(
        EngineId::from_uuid(uuid::Uuid::new_v4()),
        "One",
        &exe,
        vec![("Threads", "1")],
    );
    let black = spec(
        EngineId::from_uuid(uuid::Uuid::new_v4()),
        "Two",
        &exe,
        vec![("Threads", "1")],
    );

    let game = GameSpec {
        game_id: GameId::from_uuid(uuid::Uuid::new_v4()),
        event: "Opening Test".into(),
        site: "Local".into(),
        date: "2026.06.09".into(),
        round: 1,
        white,
        black,
        start_fen: None,
        opening_moves: vec!["e2e4".into(), "e7e5".into(), "g1f3".into()],
        white_time_control: TimeControl::PerMove { ms: 20 },
        black_time_control: TimeControl::PerMove { ms: 20 },
        time_control_label: "movetime/20ms".into(),
        adjudication: AdjudicationConfig {
            max_moves: Some(30),
            draw: None,
            resign: Some(ResignAdjudication {
                move_count: 3,
                score_cp: 600,
                two_sided: true,
            }),
        },
        ponder: false,
        fault_early_bestmove: false,
        white_time_margin: Duration::from_secs(2),
        black_time_margin: Duration::from_secs(2),
        handshake_timeout: Duration::from_secs(5),
        identity: None,
        slot: None,
        host_load: None,
    };

    let live = live_for(&game);
    let report = run_game(game, live).await;
    assert!(report.error.is_none(), "engine error: {:?}", report.error);
    assert!(
        report.uci_moves.len() >= 3,
        "expected at least the opening plies, got {}",
        report.uci_moves.len()
    );
    assert_eq!(&report.uci_moves[0..3], &["e2e4", "e7e5", "g1f3"]);
    assert_eq!(&report.san_moves[0..3], &["e4", "e5", "Nf3"]);
    assert!(report.san_moves.len() > 3, "game did not continue");
}

#[tokio::test]
async fn game_starts_from_fen() {
    let (_guard, exe) = common::smoke_engine();

    // After 1.e4 e5 2.Nf3, Black to move.
    let fen = "rnbqkbnr/pppp1ppp/8/4p3/4P3/5N2/PPPP1PPP/RNBQKB1R b KQkq - 1 2";

    let white = spec(
        EngineId::from_uuid(uuid::Uuid::new_v4()),
        "One",
        &exe,
        vec![("Threads", "1")],
    );
    let black = spec(
        EngineId::from_uuid(uuid::Uuid::new_v4()),
        "Two",
        &exe,
        vec![("Threads", "1")],
    );

    let game = GameSpec {
        game_id: GameId::from_uuid(uuid::Uuid::new_v4()),
        event: "FEN Start".into(),
        site: "Local".into(),
        date: "2026.06.09".into(),
        round: 1,
        white,
        black,
        start_fen: Some(fen.to_string()),
        opening_moves: Vec::new(),
        white_time_control: TimeControl::PerMove { ms: 20 },
        black_time_control: TimeControl::PerMove { ms: 20 },
        time_control_label: "movetime/20ms".into(),
        adjudication: AdjudicationConfig {
            max_moves: Some(20),
            draw: None,
            resign: Some(ResignAdjudication {
                move_count: 3,
                score_cp: 600,
                two_sided: true,
            }),
        },
        ponder: false,
        fault_early_bestmove: false,
        white_time_margin: Duration::from_secs(2),
        black_time_margin: Duration::from_secs(2),
        handshake_timeout: Duration::from_secs(5),
        identity: None,
        slot: None,
        host_load: None,
    };

    let live = live_for(&game);
    let report = run_game(game, live).await;
    assert!(report.error.is_none(), "engine error: {:?}", report.error);
    assert!(!report.san_moves.is_empty(), "no moves were played");
    assert!(report.pgn.contains(&format!("[FEN \"{fen}\"]")));
    assert!(report.pgn.contains("[SetUp \"1\"]"));
}
