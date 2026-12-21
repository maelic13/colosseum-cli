//! Engine scores from `info score ...`, seen from the side to move.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Score {
    /// Centipawns, positive when the side to move is better.
    Cp(i32),
    /// Moves to mate, negative when the side to move is mated.
    Mate(i32),
}

impl Score {
    /// One centipawn value for adjudication, with mates near `mate_value`.
    /// Still seen from the side to move.
    #[must_use]
    pub fn to_cp(self, mate_value: i32) -> i32 {
        match self {
            Self::Cp(cp) => cp,
            // A closer mate is larger.
            Self::Mate(m) if m >= 0 => mate_value - m,
            Self::Mate(m) => -mate_value - m,
        }
    }
}
