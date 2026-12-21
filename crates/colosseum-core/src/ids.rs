//! UUID newtypes, so one kind of identifier cannot be passed for another.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[cfg(test)]
static TEST_ID_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

macro_rules! id_type {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub struct $name(pub Uuid);

        impl $name {
            #[must_use]
            pub const fn from_uuid(value: Uuid) -> Self {
                Self(value)
            }

            #[must_use]
            pub const fn from_u128(value: u128) -> Self {
                Self(Uuid::from_u128(value))
            }

            #[must_use]
            pub const fn as_uuid(self) -> Uuid {
                self.0
            }

            /// Sequential identifiers for this crate's unit tests.
            #[cfg(test)]
            #[must_use]
            #[allow(clippy::new_without_default)]
            pub fn new() -> Self {
                use std::sync::atomic::Ordering;
                Self::from_u128(u128::from(TEST_ID_COUNTER.fetch_add(1, Ordering::Relaxed)))
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "{}", self.0)
            }
        }
    };
}

id_type!(
    /// One engine configuration.
    EngineId
);
id_type!(
    /// One participant of a run.
    ParticipantId
);
id_type!(
    /// One game of a tournament.
    GameId
);
id_type!(
    /// One durable run.
    RunId
);
id_type!(
    /// One scheduled unit of work.
    UnitId
);
id_type!(
    /// One colour-reversed opening pair.
    PairId
);
