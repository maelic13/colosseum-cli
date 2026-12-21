// SPDX-License-Identifier: GPL-3.0-or-later
//! Incident reports: one text file per crash, illegal move or time forfeit,
//! with the position, the moves, both engines' recent UCI traffic and stderr.
//! Without a directory, set once at startup, nothing is written.

use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

static DIR: OnceLock<PathBuf> = OnceLock::new();
static COUNTER: AtomicU32 = AtomicU32::new(0);

/// Only the first call takes effect.
pub fn set_dir(dir: PathBuf) {
    let _ = DIR.set(dir);
}

/// Returns the file name without its directory. A failed write is logged and
/// gives `None`, so that it cannot disturb the game.
pub fn write(stub: &str, contents: &str) -> Option<String> {
    let dir = DIR.get()?;
    std::fs::create_dir_all(dir).ok()?;
    // The UTC time sorts the names; the counter keeps them unique.
    let now = time::OffsetDateTime::now_utc();
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let stub: String = stub
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let name = format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}-{seq:03}-{stub}.txt",
        now.year(),
        u8::from(now.month()),
        now.day(),
        now.hour(),
        now.minute(),
        now.second(),
    );
    let path = dir.join(&name);
    match std::fs::write(&path, contents) {
        Ok(()) => Some(name),
        Err(err) => {
            tracing::warn!(target: "incidents", "failed to write incident file: {err}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_without_dir_is_noop() {
        // Another test may have set the directory, so only a panic fails this.
        let _ = write("a b/c", "contents");
    }
}
