//! Support for the real-engine smoke tests.

use std::path::{Path, PathBuf};

/// Copy the engine into a temporary directory that lives as long as the
/// returned guard.
pub fn copy_to_temp(src: &Path) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("create temp dir");
    let dest = dir.path().join(src.file_name().expect("engine file name"));
    std::fs::copy(src, &dest).expect("copy engine");
    (dir, dest)
}

/// A temporary copy of the engine that `COLOSSEUM_SMOKE_ENGINE` names. Without
/// a usable engine the test fails instead of skipping, because someone asked
/// for it.
pub fn smoke_engine() -> (tempfile::TempDir, PathBuf) {
    let source = std::env::var("COLOSSEUM_SMOKE_ENGINE")
        .expect("real-engine smoke test requires COLOSSEUM_SMOKE_ENGINE to name a UCI executable");
    let source = PathBuf::from(source);
    assert!(
        source.is_file(),
        "COLOSSEUM_SMOKE_ENGINE must name an existing executable file: {}",
        source.display()
    );
    copy_to_temp(&source)
}
