//! Smoke test of the UCI session with a real engine. It is built only with the
//! `real-engine-smoke` feature, needs `COLOSSEUM_SMOKE_ENGINE`, and is neither
//! run by CI nor release evidence.

use std::path::{Path, PathBuf};
use std::time::Duration;

use colosseum_uci::{EngineProcess, GoLimits, SpawnOptions, UciPosition};

fn smoke_engine_path() -> PathBuf {
    let path = PathBuf::from(
        std::env::var("COLOSSEUM_SMOKE_ENGINE")
            .expect("UCI smoke test requires COLOSSEUM_SMOKE_ENGINE to name a UCI executable"),
    );
    assert!(
        path.is_file(),
        "COLOSSEUM_SMOKE_ENGINE must name an existing executable file: {}",
        path.display()
    );
    path
}

/// Copy the engine into a temporary directory that lives as long as the
/// returned guard.
fn copy_to_temp(src: &Path) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("create temp dir");
    let dest = dir.path().join(src.file_name().expect("engine file name"));
    std::fs::copy(src, &dest).expect("copy engine");
    (dir, dest)
}

#[tokio::test]
async fn an_engine_completes_a_full_session() {
    let src = smoke_engine_path();
    let (_guard, exe) = copy_to_temp(&src);

    let mut engine = EngineProcess::spawn(SpawnOptions::new(&exe))
        .await
        .expect("spawn engine");

    engine
        .handshake(Duration::from_secs(5))
        .await
        .expect("handshake");
    let name = engine.name().unwrap_or_default();
    assert!(!name.is_empty(), "engine reported no id name");

    let option_names: Vec<String> = engine
        .options()
        .iter()
        .map(|o| o.name().to_string())
        .collect();
    assert!(
        option_names.iter().any(|n| n == "Threads"),
        "no Threads option"
    );
    assert!(option_names.iter().any(|n| n == "Hash"), "no Hash option");

    engine.set_option("Threads", Some("1")).await.unwrap();
    engine.set_option("Hash", Some("16")).await.unwrap();
    engine.is_ready(Duration::from_secs(5)).await.unwrap();
    engine.new_game().await.unwrap();
    engine.is_ready(Duration::from_secs(5)).await.unwrap();

    let startpos = UciPosition::StartPos { moves: vec![] };

    let out = engine
        .search(
            &startpos,
            &GoLimits::MoveTime(Duration::from_millis(100)),
            Duration::from_secs(3),
            |_| {},
        )
        .await
        .expect("search 100ms");
    assert_ne!(out.best_move, "(none)");
    assert!(
        out.best_move.len() == 4 || out.best_move.len() == 5,
        "unexpected bestmove {:?}",
        out.best_move
    );
    assert!(out.score.is_some(), "no score reported");

    // Fast games need a 10 ms search to work too.
    let fast = engine
        .search(
            &startpos,
            &GoLimits::MoveTime(Duration::from_millis(10)),
            Duration::from_secs(1),
            |_| {},
        )
        .await
        .expect("search 10ms");
    assert!(!fast.best_move.is_empty());

    let after_e4 = UciPosition::StartPos {
        moves: vec!["e2e4".into()],
    };
    let reply = engine
        .search(
            &after_e4,
            &GoLimits::MoveTime(Duration::from_millis(50)),
            Duration::from_secs(2),
            |_| {},
        )
        .await
        .expect("search after e4");
    assert_ne!(reply.best_move, "(none)");

    engine.quit(Duration::from_secs(2)).await.expect("quit");
}
