// SPDX-License-Identifier: GPL-3.0-or-later
//! Opening books: reads an EPD or PGN file into start positions and moves to
//! pre-play. A random order is shuffled from a seed, and a count then cuts the
//! list.

use colosseum_core::rng::stream_names;
use colosseum_core::{NamedRng, OpeningBook, OpeningFormat, OpeningOrder};
use serde::{Deserialize, Serialize};
use shakmaty::fen::Fen;
use shakmaty::san::San;
use shakmaty::uci::UciMove;
use shakmaty::{CastlingMode, Chess, EnPassantMode, Position};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum OpeningError {
    #[error("could not read opening book: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid opening book: {0}")]
    Invalid(String),
}

/// Where a game starts, and the moves played before the engines take over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedOpening {
    /// `None` is the standard start position.
    pub start_fen: Option<String>,
    /// UCI moves to pre-play, which become part of the game's move history.
    pub moves: Vec<String>,
    /// The FEN, or the opening's moves in SAN.
    pub label: String,
}

impl ResolvedOpening {
    #[must_use]
    pub fn startpos() -> Self {
        Self {
            start_fen: None,
            moves: Vec::new(),
            label: "startpos".to_string(),
        }
    }
}

/// A loaded book: one text buffer and a fixed-size entry per opening, since a
/// string per opening takes gigabytes for a book of millions. It is not
/// `Clone`, as copying a large one at each launch costs half a second; share it
/// in an `Arc`.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct OpeningList {
    buffer: String,
    entries: Vec<CompactOpening>,
    move_counters: MoveCounterSources,
}

/// How many EPD positions took their move counters from the two integers after
/// the four EPD fields, from the `hmvc` and `fmvn` opcodes, or from the default
/// `0 1`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveCounterSources {
    pub fields: usize,
    pub opcodes: usize,
    pub default: usize,
}

impl MoveCounterSources {
    fn count(&mut self, source: CounterSource) {
        match source {
            CounterSource::Fields => self.fields += 1,
            CounterSource::Opcodes => self.opcodes += 1,
            CounterSource::Default => self.default += 1,
        }
    }

    fn add(&mut self, other: Self) {
        self.fields += other.fields;
        self.opcodes += other.opcodes;
        self.default += other.default;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CounterSource {
    Fields,
    Opcodes,
    Default,
}

/// Where one opening's parts lie in the buffer: the start FEN, then the UCI
/// moves with one space between them, then the label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CompactOpening {
    start: usize,
    /// Zero for the standard start position.
    fen_len: u32,
    moves_len: u32,
    /// Zero when the label is the start FEN, as for every EPD line.
    label_len: u32,
}

impl OpeningList {
    #[must_use]
    pub fn from_resolved(openings: impl IntoIterator<Item = ResolvedOpening>) -> Self {
        let mut list = Self::default();
        for opening in openings {
            let label = (opening.start_fen.as_deref() != Some(opening.label.as_str()))
                .then_some(opening.label.as_str());
            list.push(opening.start_fen.as_deref(), &opening.moves, label);
        }
        list
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn part(&self, start: usize, len: u32) -> &str {
        &self.buffer[start..start + len as usize]
    }

    /// Counted over the whole book, before `count` cuts the list; all zero for
    /// a PGN book.
    #[must_use]
    pub fn move_counters(&self) -> MoveCounterSources {
        self.move_counters
    }

    /// `None` for the standard start position.
    #[must_use]
    pub fn start_fen(&self, index: usize) -> Option<&str> {
        let entry = self.entries[index];
        (entry.fen_len > 0).then(|| self.part(entry.start, entry.fen_len))
    }

    pub fn moves(&self, index: usize) -> impl Iterator<Item = &str> {
        self.moves_text(index)
            .split(' ')
            .filter(|mv| !mv.is_empty())
    }

    /// As stored, with one space between moves.
    #[must_use]
    pub fn moves_text(&self, index: usize) -> &str {
        let entry = self.entries[index];
        self.part(entry.start + entry.fen_len as usize, entry.moves_len)
    }

    #[must_use]
    pub fn label(&self, index: usize) -> &str {
        let entry = self.entries[index];
        if entry.label_len == 0 {
            self.part(entry.start, entry.fen_len)
        } else {
            self.part(
                entry.start + entry.fen_len as usize + entry.moves_len as usize,
                entry.label_len,
            )
        }
    }

    #[must_use]
    pub fn get(&self, index: usize) -> ResolvedOpening {
        ResolvedOpening {
            start_fen: self.start_fen(index).map(str::to_owned),
            moves: self.moves(index).map(str::to_owned).collect(),
            label: self.label(index).to_owned(),
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = ResolvedOpening> + '_ {
        (0..self.len()).map(|index| self.get(index))
    }

    fn push(&mut self, fen: Option<&str>, moves: &[String], label: Option<&str>) {
        let start = self.buffer.len();
        let fen = fen.unwrap_or_default();
        self.buffer.push_str(fen);
        let moves_start = self.buffer.len();
        for (index, mv) in moves.iter().enumerate() {
            if index > 0 {
                self.buffer.push(' ');
            }
            self.buffer.push_str(mv);
        }
        let moves_len = self.buffer.len() - moves_start;
        let label = label.unwrap_or_default();
        self.buffer.push_str(label);
        self.entries.push(CompactOpening {
            start,
            fen_len: fen.len() as u32,
            moves_len: moves_len as u32,
            label_len: label.len() as u32,
        });
    }

    fn extend(&mut self, other: Self) {
        self.move_counters.add(other.move_counters);
        let shift = self.buffer.len();
        self.buffer.push_str(&other.buffer);
        self.entries
            .extend(other.entries.into_iter().map(|entry| CompactOpening {
                start: entry.start + shift,
                ..entry
            }));
    }
}

/// Loads a book, shuffled from its own seed when its order is random. A book
/// with no usable opening is an error, so that a run cannot start from the
/// standard position unnoticed.
pub fn load_openings(book: &OpeningBook) -> Result<OpeningList, OpeningError> {
    load_openings_with_order(book, |entries| {
        if book.order == OpeningOrder::Random {
            shuffle(entries, book.seed);
        }
        Ok(())
    })
}

/// Loads a book like [`load_openings`], but shuffles it with the master seed's
/// named random stream.
pub fn load_openings_named(
    book: &OpeningBook,
    master_seed: u64,
) -> Result<OpeningList, OpeningError> {
    load_openings_with_order(book, |entries| {
        if book.order == OpeningOrder::Random {
            NamedRng::new(master_seed, stream_names::OPENING_ORDER)
                .map_err(|error| OpeningError::Invalid(error.to_string()))?
                .shuffle(entries);
        }
        Ok(())
    })
}

/// `order` permutes the entries, and `count` then cuts the list.
fn load_openings_with_order(
    book: &OpeningBook,
    order: impl FnOnce(&mut [CompactOpening]) -> Result<(), OpeningError>,
) -> Result<OpeningList, OpeningError> {
    let text = std::fs::read_to_string(&book.path)?;
    let mut openings = match book.format {
        OpeningFormat::Epd => parse_epd(&text),
        OpeningFormat::Pgn => parse_pgn(&text, book.plies.max(1) as usize),
    };

    if openings.is_empty() {
        return Err(OpeningError::Invalid(format!(
            "no usable openings found in {}",
            book.path.display()
        )));
    }

    order(&mut openings.entries)?;

    if let Some(count) = book.count {
        openings.entries.truncate(count.max(1) as usize);
    }

    Ok(openings)
}

/// Lines that are worth a parsing thread, at about 40 bytes a line.
const EPD_PARALLEL_LINES: usize = 20_000;

/// Parses a large book on several threads, since checking every line's position
/// is most of the cost. The chunks are joined in file order.
fn parse_epd(text: &str) -> OpeningList {
    let threads = std::thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .min(text.len() / (EPD_PARALLEL_LINES * 40) + 1);
    parse_epd_in_chunks(text, threads)
}

/// Cuts the text at line boundaries into at most `threads` chunks.
fn parse_epd_in_chunks(text: &str, threads: usize) -> OpeningList {
    if threads <= 1 {
        return parse_epd_lines(text);
    }
    let mut bounds = vec![0];
    for chunk in 1..threads {
        let target = text.len() * chunk / threads;
        // The byte after a newline always starts a character, so a cut never
        // splits one.
        let cut = text.as_bytes()[target..]
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(text.len(), |offset| target + offset + 1);
        if cut > *bounds.last().expect("bounds start at zero") {
            bounds.push(cut);
        }
    }
    bounds.push(text.len());
    bounds.dedup();
    let parts = std::thread::scope(|scope| {
        bounds
            .windows(2)
            .map(|window| {
                let part = &text[window[0]..window[1]];
                scope.spawn(move || parse_epd_lines(part))
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|handle| handle.join().expect("an EPD parsing thread panicked"))
            .collect::<Vec<_>>()
    });
    let mut list = OpeningList::default();
    for part in parts {
        list.extend(part);
    }
    list
}

fn parse_epd_lines(text: &str) -> OpeningList {
    let mut list = OpeningList {
        buffer: String::with_capacity(text.len()),
        ..OpeningList::default()
    };
    let mut fen = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(source) = epd_fen_into(line, &mut fen) {
            list.push(Some(&fen), &[], None);
            list.move_counters.count(source);
        }
    }
    list
}

/// EPD has no move counters of its own; [`epd_counters`] supplies them.
fn epd_to_fen(line: &str) -> Option<String> {
    let mut fen = String::new();
    epd_fen_into(line, &mut fen).map(|_| fen)
}

/// Writes the line's FEN into `fen`; `None` when it is not a legal position of
/// standard chess.
fn epd_fen_into(line: &str, fen: &mut String) -> Option<CounterSource> {
    fen.clear();
    let mut rest = line;
    for index in 0..4 {
        let (field, after) = next_token(rest)?;
        if index > 0 {
            fen.push(' ');
        }
        fen.push_str(field);
        rest = after;
    }
    let (halfmoves, fullmoves, source) = epd_counters(rest);
    fen.push(' ');
    fen.push_str(halfmoves);
    fen.push(' ');
    fen.push_str(fullmoves);
    fen.parse::<Fen>()
        .ok()
        .and_then(|f| f.into_position::<Chess>(CastlingMode::Standard).ok())
        .map(|_| source)
}

fn next_token(text: &str) -> Option<(&str, &str)> {
    let text = text.trim_start();
    if text.is_empty() {
        return None;
    }
    let end = text.find(char::is_whitespace).unwrap_or(text.len());
    Some((&text[..end], &text[end..]))
}

/// Halfmove clock and fullmove number from what follows an EPD line's four
/// fields: two integers there, else the `hmvc` and `fmvn` opcodes, else `0 1`.
/// An opcode missing beside the other takes its default.
fn epd_counters(rest: &str) -> (&str, &str, CounterSource) {
    let is_count = |token: &str| !token.is_empty() && token.bytes().all(|b| b.is_ascii_digit());
    if let Some((halfmoves, after)) = next_token(rest)
        && let Some((fullmoves, _)) = next_token(after)
        && is_count(halfmoves)
        && is_count(fullmoves)
    {
        return (halfmoves, fullmoves, CounterSource::Fields);
    }
    // Most lines name neither opcode, and skip the scan.
    if !rest.contains("hmvc") && !rest.contains("fmvn") {
        return ("0", "1", CounterSource::Default);
    }
    let (mut halfmoves, mut fullmoves) = (None, None);
    for operation in epd_operations(rest) {
        let mut words = operation.split_whitespace();
        let (Some(opcode), Some(operand), None) = (words.next(), words.next(), words.next()) else {
            continue;
        };
        match opcode {
            "hmvc" => halfmoves = Some(operand),
            "fmvn" => fullmoves = Some(operand),
            _ => {}
        }
    }
    if halfmoves.is_none() && fullmoves.is_none() {
        return ("0", "1", CounterSource::Default);
    }
    (
        halfmoves.unwrap_or("0"),
        fullmoves.unwrap_or("1"),
        CounterSource::Opcodes,
    )
}

/// Operations end at `;`, except inside a quoted operand.
fn epd_operations(text: &str) -> Vec<&str> {
    let mut quoted = false;
    let mut start = 0;
    let mut operations = Vec::new();
    for (index, byte) in text.bytes().enumerate() {
        match byte {
            b'"' => quoted = !quoted,
            b';' if !quoted => {
                operations.push(&text[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    operations.push(&text[start..]);
    operations
}

/// Takes the first `plies` half-moves of each game.
fn parse_pgn(text: &str, plies: usize) -> OpeningList {
    let mut out = OpeningList::default();
    for game in split_pgn_games(text) {
        if let Some(opening) = parse_pgn_game(&game, plies) {
            out.push(
                opening.start_fen.as_deref(),
                &opening.moves,
                Some(&opening.label),
            );
        }
    }
    out
}

/// A new game begins at the first tag after movetext.
fn split_pgn_games(text: &str) -> Vec<String> {
    let mut games: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_moves = false;

    for line in text.lines() {
        let trimmed = line.trim_start();
        let is_tag = trimmed.starts_with('[');
        if is_tag && in_moves {
            if !current.trim().is_empty() {
                games.push(std::mem::take(&mut current));
            }
            in_moves = false;
        }
        if !is_tag && !trimmed.is_empty() {
            in_moves = true;
        }
        current.push_str(line);
        current.push('\n');
    }
    if !current.trim().is_empty() {
        games.push(current);
    }
    games
}

/// Up to `plies` moves, from the game's `FEN` tag or else the standard start.
fn parse_pgn_game(game: &str, plies: usize) -> Option<ResolvedOpening> {
    let start_fen = extract_fen_tag(game);
    let mut pos: Chess = match &start_fen {
        Some(fen) => fen
            .parse::<Fen>()
            .ok()?
            .into_position(CastlingMode::Standard)
            .ok()?,
        None => Chess::default(),
    };

    let movetext = strip_tags(game);
    let mut moves: Vec<String> = Vec::new();
    let mut sans: Vec<String> = Vec::new();

    for token in tokenize_movetext(&movetext) {
        if moves.len() >= plies {
            break;
        }
        let Ok(san) = token.parse::<San>() else {
            continue; // not a move
        };
        let Ok(mv) = san.to_move(&pos) else {
            break; // illegal here: keep the moves before it
        };
        let uci = mv.to_uci(CastlingMode::Standard).to_string();
        pos.play_unchecked(mv);
        sans.push(token.to_string());
        moves.push(uci);
    }

    if moves.is_empty() {
        return None;
    }
    Some(ResolvedOpening {
        start_fen,
        label: sans.join(" "),
        moves,
    })
}

fn extract_fen_tag(game: &str) -> Option<String> {
    for line in game.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("[FEN ") {
            let inner = rest.trim_end_matches(']').trim().trim_matches('"');
            if !inner.is_empty() {
                return Some(inner.to_string());
            }
        }
    }
    None
}

fn strip_tags(game: &str) -> String {
    game.lines()
        .filter(|l| !l.trim_start().starts_with('['))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Splits movetext into tokens, without comments, variations, NAGs, move
/// numbers and results.
fn tokenize_movetext(movetext: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut chars = movetext.chars().peekable();
    let mut depth_brace = 0u32; // { comment }
    let mut depth_paren = 0u32; // ( variation )
    let mut current = String::new();

    let flush = |current: &mut String, tokens: &mut Vec<String>| {
        if !current.is_empty() {
            tokens.push(std::mem::take(current));
        }
    };

    while let Some(c) = chars.next() {
        match c {
            '{' => depth_brace += 1,
            '}' => depth_brace = depth_brace.saturating_sub(1),
            '(' => depth_paren += 1,
            ')' => depth_paren = depth_paren.saturating_sub(1),
            _ if depth_brace > 0 || depth_paren > 0 => {}
            c if c.is_whitespace() => flush(&mut current, &mut tokens),
            '$' => {
                // NAG: skip its digits.
                while chars.peek().is_some_and(|d| d.is_ascii_digit()) {
                    chars.next();
                }
            }
            _ => current.push(c),
        }
    }
    flush(&mut current, &mut tokens);

    tokens.into_iter().filter(|t| is_san_candidate(t)).collect()
}

fn is_san_candidate(token: &str) -> bool {
    if token.is_empty() {
        return false;
    }
    if matches!(token, "1-0" | "0-1" | "1/2-1/2" | "*") {
        return false;
    }
    // Move numbers: `1.` or `12...`.
    if token.chars().next().is_some_and(|c| c.is_ascii_digit())
        && token.chars().all(|c| c.is_ascii_digit() || c == '.')
    {
        return false;
    }
    true
}

/// Fisher–Yates shuffle driven by SplitMix64.
fn shuffle<T>(items: &mut [T], seed: u64) {
    let mut state = seed ^ 0x9E37_79B9_7F4A_7C15;
    let mut next = || {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };
    let n = items.len();
    for i in (1..n).rev() {
        let j = (next() % (i as u64 + 1)) as usize;
        items.swap(i, j);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpeningAudit {
    pub format: String,
    pub candidates: usize,
    pub usable: usize,
    pub rejected_indices: Vec<usize>,
}

impl OpeningAudit {
    #[must_use]
    pub fn valid(&self) -> bool {
        self.usable > 0 && self.rejected_indices.is_empty()
    }
}

/// Checks every EPD line or PGN game, and lists by number, from one, those a
/// normal load would skip.
pub fn audit_opening_book(book: &OpeningBook) -> Result<OpeningAudit, OpeningError> {
    let text = std::fs::read_to_string(&book.path)?;
    let validity = match book.format {
        OpeningFormat::Epd => text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(|line| epd_to_fen(line).is_some())
            .collect::<Vec<_>>(),
        OpeningFormat::Pgn => split_pgn_games(&text)
            .iter()
            .map(|game| parse_pgn_game(game, book.plies.max(1) as usize).is_some())
            .collect::<Vec<_>>(),
    };
    let rejected_indices = validity
        .iter()
        .enumerate()
        .filter_map(|(index, valid)| (!valid).then_some(index + 1))
        .collect::<Vec<_>>();
    Ok(OpeningAudit {
        format: book.format.label().into(),
        candidates: validity.len(),
        usable: validity.iter().filter(|valid| **valid).count(),
        rejected_indices,
    })
}

/// Whether the castling field names rooks by file, the Chess960 encoding. A
/// shuffled position with `KQkq` cannot be told from standard chess.
#[must_use]
pub fn is_chess960_fen(fen: &str) -> bool {
    let Some(castling) = fen.split_whitespace().nth(2) else {
        return false;
    };
    castling != "-"
        && castling
            .chars()
            .any(|right| matches!(right, 'a'..='h' | 'A'..='H') && !matches!(right, 'k' | 'K'))
}

/// `None` for an illegal position, and for Chess960 castling, which is refused
/// rather than read as standard castling.
#[must_use]
pub fn position_from_fen(fen: &str) -> Option<Chess> {
    if is_chess960_fen(fen) {
        return None;
    }
    fen.parse::<Fen>()
        .ok()
        .and_then(|f| f.into_position(CastlingMode::Standard).ok())
}

#[must_use]
pub fn fen_after(start_fen: Option<&str>, moves: &[String]) -> Option<String> {
    let mut pos: Chess = match start_fen {
        Some(fen) => position_from_fen(fen)?,
        None => Chess::default(),
    };
    for m in moves {
        let uci = m.parse::<UciMove>().ok()?;
        let mv = uci.to_move(&pos).ok()?;
        pos.play_unchecked(mv);
    }
    Some(Fen::from_position(&pos, EnPassantMode::Legal).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// Reference loader: one owned opening per line, shuffled as a list. The
    /// compact loader must give the same openings in the same order.
    fn owned_reference(book: &OpeningBook, master_seed: u64) -> Vec<ResolvedOpening> {
        let text = std::fs::read_to_string(&book.path).unwrap();
        let mut openings = match book.format {
            OpeningFormat::Epd => text
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with('#'))
                .filter_map(epd_to_fen)
                .map(|fen| ResolvedOpening {
                    label: fen.clone(),
                    start_fen: Some(fen),
                    moves: Vec::new(),
                })
                .collect::<Vec<_>>(),
            OpeningFormat::Pgn => split_pgn_games(&text)
                .iter()
                .filter_map(|game| parse_pgn_game(game, book.plies.max(1) as usize))
                .collect(),
        };
        if book.order == OpeningOrder::Random {
            NamedRng::new(master_seed, stream_names::OPENING_ORDER)
                .unwrap()
                .shuffle(&mut openings);
        }
        if let Some(count) = book.count {
            openings.truncate(count.max(1) as usize);
        }
        openings
    }

    /// Legal positions, each a few pseudo-random moves from the start position.
    fn synthetic_epd(lines: usize) -> String {
        let mut text = String::with_capacity(lines * 64);
        let mut state = 0x2545_F491_4F6C_DD1D_u64;
        for index in 0..lines {
            let mut position = Chess::default();
            for _ in 0..(4 + index % 5) {
                let moves = position.legal_moves();
                if moves.is_empty() {
                    break;
                }
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                let chosen = moves[(state % moves.len() as u64) as usize];
                position.play_unchecked(chosen);
            }
            let fen = Fen::from_position(&position, EnPassantMode::Legal).to_string();
            let epd = fen.split_whitespace().take(4).collect::<Vec<_>>().join(" ");
            text.push_str(&epd);
            if index % 97 == 0 {
                text.push_str(" bm e4; id \"line\";");
            }
            text.push('\n');
            if index % 1_001 == 0 {
                text.push_str("# a comment, é and all\n\nnot a position\n");
            }
        }
        text
    }

    #[test]
    fn the_compact_book_gives_the_same_openings_in_the_same_order() {
        let (_dir, path) = write_temp("identity.epd", &synthetic_epd(300));
        for (order, count) in [
            (OpeningOrder::Sequential, None),
            (OpeningOrder::Random, None),
            (OpeningOrder::Random, Some(100)),
        ] {
            let mut book = OpeningBook::new(path.clone());
            book.order = order;
            book.count = count;
            let compact = load_openings_named(&book, 42).unwrap();
            let reference = owned_reference(&book, 42);
            assert_eq!(compact.len(), reference.len());
            assert_eq!(
                compact.iter().collect::<Vec<_>>(),
                reference,
                "{order:?} {count:?}"
            );
        }
        let pgn = "[Event \"a\"]

1. e4 e5 2. Nf3 Nc6 1-0

[Event \"b\"]
[FEN \"8/8/8/8/8/8/K7/7k w - - 0 1\"]

1. Ka3 Kg1 1/2-1/2

[Event \"c\"]

1. d4 d5 0-1
";
        let (_pgn_dir, pgn_path) = write_temp("identity.pgn", pgn);
        let mut book = OpeningBook::new(pgn_path);
        book.format = OpeningFormat::Pgn;
        book.plies = 3;
        book.order = OpeningOrder::Random;
        assert_eq!(
            load_openings_named(&book, 7)
                .unwrap()
                .iter()
                .collect::<Vec<_>>(),
            owned_reference(&book, 7)
        );
    }

    #[test]
    fn a_book_parsed_in_chunks_is_the_book_parsed_in_one_pass() {
        let text = synthetic_epd(300);
        let single = parse_epd_lines(&text);
        assert_eq!(single.len(), 300);
        for threads in [2, 3, 7, 64] {
            assert_eq!(
                parse_epd_in_chunks(&text, threads),
                single,
                "{threads} chunks"
            );
        }
    }

    #[test]
    fn only_a_file_letter_castling_field_marks_a_chess960_position() {
        // The standard start and ordinary castling rights.
        assert!(!is_chess960_fen(
            "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1"
        ));
        assert!(!is_chess960_fen("8/8/8/8/8/8/K7/7k w - - 0 1"));
        // A shuffled start with `KQkq` reads as standard chess.
        assert!(!is_chess960_fen(
            "bqnbrkrn/pppppppp/8/8/8/8/PPPPPPPP/BQNBRKRN w KQkq - 0 1"
        ));
        // The castling rooks are named by file.
        assert!(is_chess960_fen(
            "bqnbrkrn/pppppppp/8/8/8/8/PPPPPPPP/BQNBRKRN w GEge - 0 1"
        ));
        assert!(is_chess960_fen(
            "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w HAha - 0 1"
        ));
        assert!(is_chess960_fen(
            "nrbbqkrn/pppppppp/8/8/8/8/PPPPPPPP/NRBBQKRN w Kkb - 0 1"
        ));
        // No castling field at all.
        assert!(!is_chess960_fen("8/8/8/8/8/8/K7/7k w"));
        assert!(
            position_from_fen("bqnbrkrn/pppppppp/8/8/8/8/PPPPPPPP/BQNBRKRN w GEge - 0 1").is_none()
        );
    }

    fn write_temp(name: &str, contents: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        let mut f = std::fs::File::create(&path).unwrap();
        f.write_all(contents.as_bytes()).unwrap();
        (dir, path)
    }

    #[test]
    fn epd_lines_become_fens() {
        let epd = "\
# a comment
rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1
r1bqkbnr/pppp1ppp/2n5/4p3/4P3/5N2/PPPP1PPP/RNBQKB1R b KQkq - bm Nf6;
";
        let (_dir, path) = write_temp("test.epd", epd);
        let book = OpeningBook::new(path);
        let openings = load_openings(&book).unwrap();
        assert_eq!(openings.len(), 2);
        assert!(openings.start_fen(0).unwrap().starts_with("rnbqkbnr"));
        assert!(openings.get(0).moves.is_empty());
        // The second line's trailing opcode is ignored.
        assert!(position_from_fen(openings.start_fen(1).unwrap()).is_some());
    }

    #[test]
    fn an_epd_line_keeps_its_move_counters() {
        const BOARD: &str = "r1bqkbnr/pppp1ppp/2n5/4p3/4P3/5N2/PPPP1PPP/RNBQKB1R w KQkq -";
        let cases = [
            // A FEN's two counters, with or without opcodes after them.
            ("2 4", "2 4", CounterSource::Fields),
            ("12 31 bm Bb5; hmvc 0;", "12 31", CounterSource::Fields),
            // The opcodes, in either order, and each alone.
            ("hmvc 3; fmvn 7;", "3 7", CounterSource::Opcodes),
            ("id \"x\"; fmvn 9; hmvc 1", "1 9", CounterSource::Opcodes),
            ("fmvn 5;", "0 5", CounterSource::Opcodes),
            ("hmvc 6;", "6 1", CounterSource::Opcodes),
            // A quoted operand is not an operation.
            ("id \"a; hmvc 9; fmvn 9\";", "0 1", CounterSource::Default),
            // One integer is not a pair of counters.
            ("5 bm Bb5;", "0 1", CounterSource::Default),
            ("", "0 1", CounterSource::Default),
            ("bm Bb5; id \"Ruy Lopez\";", "0 1", CounterSource::Default),
        ];
        let mut fen = String::new();
        for (rest, counters, source) in cases {
            let line = format!("{BOARD} {rest}");
            assert_eq!(epd_fen_into(&line, &mut fen), Some(source), "{line}");
            assert_eq!(fen, format!("{BOARD} {counters}"), "{line}");
        }
        // Counters are kept as written; ones that make no FEN reject the line.
        assert_eq!(
            epd_to_fen(&format!("{BOARD} 0 0")),
            Some(format!("{BOARD} 0 0"))
        );
        assert_eq!(epd_to_fen(&format!("{BOARD} hmvc x;")), None);

        // The counts by source do not depend on the chunks.
        let text = cases
            .iter()
            .map(|(rest, ..)| format!("{BOARD} {rest}\n"))
            .collect::<String>()
            .repeat(40);
        let single = parse_epd_lines(&text);
        assert_eq!(
            single.move_counters(),
            MoveCounterSources {
                fields: 80,
                opcodes: 160,
                default: 160,
            }
        );
        assert_eq!(parse_epd_in_chunks(&text, 7), single);
    }

    #[test]
    fn strict_audit_accounts_for_rejected_candidates() {
        let (_dir, path) = write_temp(
            "audit.epd",
            "8/8/8/8/8/8/K7/7k w - -\nnot a valid epd\n# ignored\n",
        );
        let book = OpeningBook::new(path);
        let audit = audit_opening_book(&book).unwrap();
        assert_eq!(audit.candidates, 2);
        assert_eq!(audit.usable, 1);
        assert_eq!(audit.rejected_indices, [2]);
        assert!(!audit.valid());
    }

    #[test]
    fn pgn_first_plies_become_moves() {
        let pgn = "\
[Event \"Test\"]
[White \"A\"]
[Black \"B\"]

1. e4 e5 2. Nf3 Nc6 3. Bb5 a6 1-0

[Event \"Test2\"]

1. d4 d5 2. c4 *
";
        let (_dir, path) = write_temp("test.pgn", pgn);
        let mut book = OpeningBook::new(path);
        book.plies = 4;
        let openings = load_openings(&book).unwrap();
        assert_eq!(openings.len(), 2);
        assert_eq!(openings.get(0).moves, vec!["e2e4", "e7e5", "g1f3", "b8c6"]);
        assert_eq!(openings.moves_text(0), "e2e4 e7e5 g1f3 b8c6");
        assert!(openings.start_fen(0).is_none());
        // The second game has only 3 plies.
        assert_eq!(openings.get(1).moves, vec!["d2d4", "d7d5", "c2c4"]);
    }

    #[test]
    fn fen_after_moves_matches_known_position() {
        // 1. e4 from the start position.
        let fen = fen_after(None, &["e2e4".to_string()]).unwrap();
        assert!(fen.starts_with("rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b"));
    }

    #[test]
    fn count_and_random_order_are_deterministic() {
        let epd = "\
8/8/8/8/8/8/8/4K2k w - -
rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq -
r1bqkbnr/pppp1ppp/2n5/4p3/4P3/5N2/PPPP1PPP/RNBQKB1R b KQkq -
rnbqkb1r/pppppppp/5n2/8/8/5N2/PPPPPPPP/RNBQKB1R w KQkq -
";
        let (_dir, path) = write_temp("order.epd", epd);
        let mut book = OpeningBook::new(path);
        book.order = OpeningOrder::Random;
        book.seed = 42;
        book.count = Some(2);
        let a = load_openings(&book).unwrap();
        let b = load_openings(&book).unwrap();
        assert_eq!(a.len(), 2);
        assert_eq!(a, b, "same seed yields the same order");
    }

    #[test]
    fn cli_named_random_order_is_reproducible_from_the_master_seed() {
        let epd = "\
8/8/8/8/8/8/8/4K2k w - -
rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq -
r1bqkbnr/pppp1ppp/2n5/4p3/4P3/5N2/PPPP1PPP/RNBQKB1R b KQkq -
rnbqkb1r/pppppppp/5n2/8/8/5N2/PPPPPPPP/RNBQKB1R w KQkq -
";
        let (_dir, path) = write_temp("named-order.epd", epd);
        let mut book = OpeningBook::new(path);
        book.order = OpeningOrder::Random;
        let first = load_openings_named(&book, 42).unwrap();
        let repeated = load_openings_named(&book, 42).unwrap();
        assert_eq!(first, repeated);
        assert_ne!(
            first,
            load_openings_named(&book, 43).unwrap(),
            "the reviewed fixture exercises the seed"
        );
    }

    #[test]
    fn missing_or_empty_book_errors() {
        let (_dir, path) = write_temp("empty.epd", "\n# only a comment\n");
        let book = OpeningBook::new(path);
        assert!(load_openings(&book).is_err());
    }
}
