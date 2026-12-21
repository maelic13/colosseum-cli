//! PGN writer: tags, and SAN movetext wrapped at 80 columns. Move numbers
//! follow a start FEN's fullmove number and side to move.

use colosseum_core::{GameResult, Termination};

/// Version of the per-move comment form, stored in every run record so that a
/// reader knows which fields a comment can hold.
pub const PGN_ANNOTATION_WRITER: &str = "colosseum-move-comment/4";

/// From the mover's point of view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnnotationScore {
    Centipawns(i32),
    /// In moves; negative when the mover is being mated.
    MateIn(i32),
}

impl AnnotationScore {
    fn render(self) -> String {
        match self {
            Self::Centipawns(cp) => cp.to_string(),
            Self::MateIn(moves) => format!("#{moves}"),
        }
    }
}

/// What an engine reported about one search. A field it did not report is left
/// out of the comment, so that it is not taken for a reported zero.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SearchAnnotation {
    pub score: Option<AnnotationScore>,
    pub depth: Option<u32>,
    /// Charged time, by the run's clock model.
    pub time_ms: Option<u64>,
    /// Charged time minus the engine's reported time, to the nearest
    /// millisecond. `None` when the engine reported none, or when its clock
    /// started before the charge did, as with a `ponderhit`.
    pub overhead_ms: Option<i64>,
    pub nodes: Option<u64>,
    /// The mover's clock after the move, with any increment and new period's
    /// time added. `None` without a clock, and on a forfeit.
    pub clock_ms: Option<u64>,
}

/// The PGN comment of one half-move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveAnnotation {
    /// Played from the opening, without a search.
    Book,
    Search(SearchAnnotation),
}

impl SearchAnnotation {
    fn fields(self) -> Vec<String> {
        let search = self;
        let mut fields = Vec::new();
        if let Some(score) = search.score {
            fields.push(format!("s={}", score.render()));
        }
        if let Some(depth) = search.depth {
            fields.push(format!("d={depth}"));
        }
        if let Some(time_ms) = search.time_ms {
            fields.push(format!("t={time_ms}ms"));
        }
        if let Some(overhead_ms) = search.overhead_ms {
            fields.push(format!("h={overhead_ms}ms"));
        }
        if let Some(nodes) = search.nodes {
            fields.push(format!("n={nodes}"));
        }
        if let Some(clock_ms) = search.clock_ms {
            fields.push(format!("c={clock_ms}ms"));
        }
        fields
    }

    /// Comment of a search that lost on time and played no move; a plain
    /// `{forfeit}` when its answer never came.
    fn render_forfeit(self) -> String {
        let fields = self.fields();
        if fields.is_empty() {
            "{forfeit}".into()
        } else {
            format!("{{forfeit {}}}", fields.join(" "))
        }
    }
}

impl MoveAnnotation {
    /// `None` for an engine move with nothing reported.
    fn render(self) -> Option<String> {
        match self {
            Self::Book => Some("{book}".into()),
            Self::Search(search) => {
                let fields = search.fields();
                (!fields.is_empty()).then(|| format!("{{{}}}", fields.join(" ")))
            }
        }
    }
}

/// A game's place in its schedule. Paired statistics are computed over
/// colour-reversed pairs, so these tags let a PGN alone reproduce the
/// pentanomial counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GamePairIdentity {
    /// In schedule order, from one.
    pub game_number: u32,
    /// The colour-reversed pair, or the tournament encounter, from one.
    pub pair_number: u32,
    /// The game within its pair: 1 or 2.
    pub pair_game: u32,
    /// Index into the resolved opening order, from zero; `None` without a book.
    pub opening_index: Option<usize>,
    /// `startpos` without a book.
    pub opening_label: String,
}

#[derive(Debug, Clone)]
pub struct PgnTags {
    pub event: String,
    pub site: String,
    pub date: String, // "YYYY.MM.DD"
    pub round: u32,
    pub white: String,
    pub black: String,
    pub result: GameResult,
    /// White's then Black's `TimeControl` tag values: one tag when they are the
    /// same, else a tag for each side. An empty value writes no tag.
    pub time_controls: [String; 2],
    pub termination: Option<Termination>,
    /// Start position, for the `SetUp` and `FEN` tags; `None` is the standard
    /// one.
    pub fen: Option<String>,
    /// Half-moves played from the opening, which no engine searched.
    pub opening_plies: u32,
    pub identity: Option<GamePairIdentity>,
    /// White's then Black's: how far a move's charged time may exceed the clock
    /// before it forfeits.
    pub time_margins_ms: Option<[u64; 2]>,
    /// White's then Black's fixed node count, which the time control tag does
    /// not show.
    pub node_budgets: [Option<u64>; 2],
    /// White's then Black's fixed depth, which the time control tag does not
    /// show.
    pub depth_limits: [Option<u32>; 2],
    /// Counting from zero.
    pub slot: Option<usize>,
    /// The search that lost on time without playing a move, written as a
    /// comment before the result.
    pub forfeited_search: Option<SearchAnnotation>,
}

/// `annotations` is parallel to `san_moves`; a shorter list leaves the
/// remaining moves without comments.
#[must_use]
pub fn build_pgn(tags: &PgnTags, san_moves: &[String], annotations: &[MoveAnnotation]) -> String {
    let mut out = String::new();
    let mut tag = |key: &str, value: &str| {
        let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
        out.push_str(&format!("[{key} \"{escaped}\"]\n"));
    };

    tag("Event", &tags.event);
    tag("Site", &tags.site);
    tag("Date", &tags.date);
    tag("Round", &tags.round.to_string());
    tag("White", &tags.white);
    tag("Black", &tags.black);
    tag("Result", tags.result.pgn());
    let [white, black] = &tags.time_controls;
    let controls = if white == black {
        vec![("TimeControl", white)]
    } else {
        vec![("WhiteTimeControl", white), ("BlackTimeControl", black)]
    };
    for (key, value) in controls {
        if !value.is_empty() {
            tag(key, value);
        }
    }
    if let Some(term) = tags.termination {
        tag("Termination", termination_tag(term));
    }
    if let Some(fen) = &tags.fen {
        tag("SetUp", "1");
        tag("FEN", fen);
    }
    if tags.opening_plies > 0 {
        tag("OpeningPlyCount", &tags.opening_plies.to_string());
    }
    if let Some(identity) = &tags.identity {
        tag("GameNumber", &identity.game_number.to_string());
        tag("PairNumber", &identity.pair_number.to_string());
        tag("PairGame", &identity.pair_game.to_string());
        if let Some(index) = identity.opening_index {
            tag("OpeningIndex", &index.to_string());
        }
        tag("OpeningLabel", &identity.opening_label);
    }
    if let Some([white, black]) = tags.time_margins_ms {
        tag("WhiteTimeMarginMs", &white.to_string());
        tag("BlackTimeMarginMs", &black.to_string());
    }
    if let Some(nodes) = tags.node_budgets[0] {
        tag("WhiteNodeBudget", &nodes.to_string());
    }
    if let Some(nodes) = tags.node_budgets[1] {
        tag("BlackNodeBudget", &nodes.to_string());
    }
    if let Some(depth) = tags.depth_limits[0] {
        tag("WhiteDepthLimit", &depth.to_string());
    }
    if let Some(depth) = tags.depth_limits[1] {
        tag("BlackDepthLimit", &depth.to_string());
    }
    if let Some(slot) = tags.slot {
        tag("GameSlot", &slot.to_string());
    }

    let (start_move, black_first) = fen_move_context(tags.fen.as_deref());

    out.push('\n');
    out.push_str(&movetext(
        san_moves,
        annotations,
        tags.forfeited_search,
        tags.result,
        start_move,
        black_first,
    ));
    out.push('\n');
    out
}

/// The starting fullmove number, and whether Black moves first. `(1, false)`
/// without a FEN; a missing or invalid number is 1.
fn fen_move_context(fen: Option<&str>) -> (u32, bool) {
    let Some(fen) = fen else {
        return (1, false);
    };
    let fields: Vec<&str> = fen.split_whitespace().collect();
    let black_first = fields.get(1).is_some_and(|s| *s == "b");
    let start_move = fields
        .get(5)
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(1);
    (start_move, black_first)
}

fn movetext(
    san_moves: &[String],
    annotations: &[MoveAnnotation],
    forfeited_search: Option<SearchAnnotation>,
    result: GameResult,
    start_move: u32,
    black_first: bool,
) -> String {
    const WRAP: usize = 80;
    let mut tokens: Vec<String> = Vec::with_capacity(san_moves.len() * 3);
    let mut move_no = start_move;
    let mut white_to_move = !black_first;
    for (ply, san) in san_moves.iter().enumerate() {
        if white_to_move {
            tokens.push(format!("{move_no}."));
        } else if ply == 0 {
            // Black moves first, so its number is written with three dots.
            tokens.push(format!("{move_no}..."));
        }
        tokens.push(san.clone());
        if let Some(comment) = annotations
            .get(ply)
            .copied()
            .and_then(MoveAnnotation::render)
        {
            tokens.push(comment);
        }
        if !white_to_move {
            move_no += 1;
        }
        white_to_move = !white_to_move;
    }
    if let Some(search) = forfeited_search {
        tokens.push(search.render_forfeit());
    }
    tokens.push(result.pgn().to_string());

    let mut lines = String::new();
    let mut line = String::new();
    for token in tokens {
        if !line.is_empty() && line.len() + 1 + token.len() > WRAP {
            lines.push_str(&line);
            lines.push('\n');
            line.clear();
        }
        if line.is_empty() {
            line.push_str(&token);
        } else {
            line.push(' ');
            line.push_str(&token);
        }
    }
    if !line.is_empty() {
        lines.push_str(&line);
        lines.push('\n');
    }
    lines
}

fn termination_tag(termination: Termination) -> &'static str {
    match termination {
        Termination::TimeForfeit => "time forfeit",
        Termination::EngineCrash | Termination::Aborted => "abandoned",
        Termination::IllegalMove => "rules infraction",
        Termination::AdjudicatedDraw | Termination::AdjudicatedResign | Termination::MaxMoves => {
            "adjudication"
        }
        _ => "normal",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_header_and_movetext() {
        let tags = PgnTags {
            event: "Colosseum".into(),
            site: "Local".into(),
            date: "2026.06.08".into(),
            round: 1,
            white: "Stockfish".into(),
            black: "Basilisk".into(),
            result: GameResult::WhiteWin,
            time_controls: ["0.1/move".into(), "0.1/move".into()],
            termination: Some(Termination::Checkmate),
            fen: None,
            identity: None,
            opening_plies: 2,
            time_margins_ms: Some([20, 25]),
            node_budgets: [Some(5_000), None],
            depth_limits: [None, None],
            slot: Some(3),
            forfeited_search: None,
        };
        let pgn = build_pgn(&tags, &["e4".into(), "e5".into(), "Qh5".into()], &[]);
        assert!(pgn.contains("[White \"Stockfish\"]"));
        assert!(pgn.contains("[Result \"1-0\"]"));
        assert!(pgn.contains("[Termination \"normal\"]"));
        assert!(pgn.contains("[OpeningPlyCount \"2\"]"));
        assert!(pgn.contains("[WhiteTimeMarginMs \"20\"]"));
        assert!(pgn.contains("[BlackTimeMarginMs \"25\"]"));
        assert!(pgn.contains("[WhiteNodeBudget \"5000\"]"));
        assert!(!pgn.contains("BlackNodeBudget"));
        assert!(pgn.contains("[GameSlot \"3\"]"));
        assert!(pgn.contains("1. e4 e5 2. Qh5"));
        assert!(pgn.trim_end().ends_with("1-0"));
    }

    #[test]
    fn sides_on_different_controls_are_tagged_apart() {
        let tags = PgnTags {
            event: "E".into(),
            site: "?".into(),
            date: "?".into(),
            round: 1,
            white: "W".into(),
            black: "B".into(),
            result: GameResult::Draw,
            time_controls: ["40/10".into(), "40/10".into()],
            termination: None,
            fen: None,
            opening_plies: 0,
            identity: None,
            time_margins_ms: None,
            node_budgets: [None, None],
            depth_limits: [None, Some(8)],
            slot: None,
            forfeited_search: None,
        };
        let pgn = build_pgn(&tags, &[], &[]);
        assert!(pgn.contains("[TimeControl \"40/10\"]"), "{pgn}");
        assert!(pgn.contains("[BlackDepthLimit \"8\"]"), "{pgn}");
        assert!(!pgn.contains("WhiteDepthLimit"), "{pgn}");

        let apart = PgnTags {
            time_controls: ["40/10".into(), "-".into()],
            ..tags
        };
        let pgn = build_pgn(&apart, &[], &[]);
        assert!(
            pgn.contains("[WhiteTimeControl \"40/10\"]\n[BlackTimeControl \"-\"]\n"),
            "{pgn}"
        );
        assert!(!pgn.contains("[TimeControl "), "{pgn}");
    }

    #[test]
    fn fen_start_numbers_from_fullmove_and_black_first() {
        // After 1. e4 e5 2. Nf3: Black to move at move 2.
        let tags = PgnTags {
            event: "E".into(),
            site: "S".into(),
            date: "2026.01.01".into(),
            round: 1,
            white: "W".into(),
            black: "B".into(),
            result: GameResult::Draw,
            time_controls: Default::default(),
            termination: None,
            fen: Some("rnbqkbnr/pppp1ppp/8/4p3/4P3/5N2/PPPP1PPP/RNBQKB1R b KQkq - 1 2".into()),
            identity: None,
            opening_plies: 0,
            time_margins_ms: None,
            node_budgets: [None, None],
            depth_limits: [None, None],
            slot: None,
            forfeited_search: None,
        };
        let pgn = build_pgn(&tags, &["Nc6".into(), "Bb5".into(), "a6".into()], &[]);
        assert!(pgn.contains("2... Nc6 3. Bb5 a6"));
        assert!(pgn.contains("[FEN \""));
        assert!(pgn.contains("[SetUp \"1\"]"));
    }

    #[test]
    fn escapes_quotes_in_names() {
        let tags = PgnTags {
            event: "E".into(),
            site: "S".into(),
            date: "2026.01.01".into(),
            round: 1,
            white: "Engine \"X\"".into(),
            black: "Y".into(),
            result: GameResult::Draw,
            time_controls: Default::default(),
            termination: None,
            fen: None,
            identity: None,
            opening_plies: 0,
            time_margins_ms: None,
            node_budgets: [None, None],
            depth_limits: [None, None],
            slot: None,
            forfeited_search: None,
        };
        let pgn = build_pgn(&tags, &[], &[]);
        assert!(pgn.contains("[White \"Engine \\\"X\\\"\"]"));
        assert!(!pgn.contains("[TimeControl"));
        assert!(!pgn.contains("MarginMs"));
        assert!(!pgn.contains("GameSlot"));
        assert!(!pgn.contains("forfeit"));
    }

    #[test]
    fn a_forfeited_search_is_written_before_the_result_with_what_is_known_of_it() {
        let mut tags = PgnTags {
            event: "E".into(),
            site: "S".into(),
            date: "2026.01.01".into(),
            round: 1,
            white: "W".into(),
            black: "B".into(),
            result: GameResult::WhiteWin,
            time_controls: Default::default(),
            termination: Some(Termination::TimeForfeit),
            fen: None,
            identity: None,
            opening_plies: 0,
            time_margins_ms: None,
            node_budgets: [None, None],
            depth_limits: [None, None],
            slot: None,
            forfeited_search: Some(SearchAnnotation {
                time_ms: Some(164),
                overhead_ms: Some(150),
                ..SearchAnnotation::default()
            }),
        };
        let pgn = build_pgn(&tags, &["e4".into()], &[]);
        assert!(pgn.contains("1. e4 {forfeit t=164ms h=150ms} 1-0"), "{pgn}");
        tags.forfeited_search = Some(SearchAnnotation::default());
        let pgn = build_pgn(&tags, &["e4".into()], &[]);
        assert!(pgn.contains("1. e4 {forfeit} 1-0"), "{pgn}");
    }

    #[test]
    fn a_search_comment_carries_the_overhead_beside_the_charged_time() {
        let search = |overhead_ms| {
            MoveAnnotation::Search(SearchAnnotation {
                score: Some(AnnotationScore::Centipawns(12)),
                depth: Some(9),
                time_ms: Some(57),
                overhead_ms,
                nodes: Some(1_000),
                clock_ms: None,
            })
            .render()
            .unwrap()
        };
        assert_eq!(search(Some(4)), "{s=12 d=9 t=57ms h=4ms n=1000}");
        assert_eq!(search(Some(-1)), "{s=12 d=9 t=57ms h=-1ms n=1000}");
        assert_eq!(search(None), "{s=12 d=9 t=57ms n=1000}");
    }

    #[test]
    fn a_search_comment_ends_with_the_clock_left_after_the_move() {
        let search = |clock_ms| {
            MoveAnnotation::Search(SearchAnnotation {
                score: Some(AnnotationScore::Centipawns(12)),
                depth: Some(9),
                time_ms: Some(57),
                overhead_ms: Some(4),
                nodes: Some(1_000),
                clock_ms,
            })
            .render()
            .unwrap()
        };
        assert_eq!(
            search(Some(9_973)),
            "{s=12 d=9 t=57ms h=4ms n=1000 c=9973ms}"
        );
        assert_eq!(search(Some(0)), "{s=12 d=9 t=57ms h=4ms n=1000 c=0ms}");
        assert_eq!(search(None), "{s=12 d=9 t=57ms h=4ms n=1000}");
    }

    /// The comment form that `tests/fixtures/annotated-games.pgn` holds. A
    /// field not reported is absent, while a reported zero is written.
    #[test]
    fn move_comments_render_the_documented_form() {
        let search = |score, depth, time_ms, nodes| {
            MoveAnnotation::Search(SearchAnnotation {
                score: Some(score),
                depth: Some(depth),
                time_ms: Some(time_ms),
                overhead_ms: None,
                nodes,
                clock_ms: None,
            })
            .render()
            .unwrap()
        };
        use AnnotationScore::{Centipawns, MateIn};
        assert_eq!(MoveAnnotation::Book.render().unwrap(), "{book}");
        assert_eq!(
            search(Centipawns(24), 14, 97, Some(1_204_513)),
            "{s=24 d=14 t=97ms n=1204513}"
        );
        assert_eq!(
            search(Centipawns(-18), 15, 103, Some(1_550_922)),
            "{s=-18 d=15 t=103ms n=1550922}"
        );
        assert_eq!(search(Centipawns(30), 13, 88, None), "{s=30 d=13 t=88ms}");
        assert_eq!(
            search(MateIn(1), 6, 12, Some(41_233)),
            "{s=#1 d=6 t=12ms n=41233}"
        );
        assert_eq!(
            search(MateIn(-1), 9, 31, Some(210_044)),
            "{s=#-1 d=9 t=31ms n=210044}"
        );
        assert_eq!(
            search(Centipawns(18), 0, 1, Some(0)),
            "{s=18 d=0 t=1ms n=0}"
        );
        // An engine that reported nothing gets no comment.
        assert_eq!(
            MoveAnnotation::Search(SearchAnnotation::default()).render(),
            None
        );

        // In movetext each comment follows its move.
        let tags = PgnTags {
            event: "E".into(),
            site: "S".into(),
            date: "2026.01.01".into(),
            round: 1,
            white: "W".into(),
            black: "B".into(),
            result: GameResult::WhiteWin,
            time_controls: Default::default(),
            termination: None,
            fen: None,
            identity: None,
            opening_plies: 2,
            time_margins_ms: None,
            node_budgets: [None, None],
            depth_limits: [None, None],
            slot: None,
            forfeited_search: None,
        };
        let pgn = build_pgn(
            &tags,
            &["e4".into(), "e5".into(), "Bc4".into()],
            &[
                MoveAnnotation::Book,
                MoveAnnotation::Book,
                MoveAnnotation::Search(SearchAnnotation {
                    score: Some(Centipawns(24)),
                    depth: Some(14),
                    time_ms: Some(97),
                    overhead_ms: None,
                    nodes: Some(1_204_513),
                    clock_ms: None,
                }),
            ],
        );
        assert!(
            pgn.contains("1. e4 {book} e5 {book} 2. Bc4 {s=24 d=14 t=97ms n=1204513} 1-0"),
            "{pgn}"
        );
    }
}
