//! The openings a run plays and which game gets which.

use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpeningAssignment {
    pub book_index: Option<usize>,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "mode", rename_all = "kebab-case")]
pub enum OpeningPolicyReport {
    Startpos {
        warning: String,
    },
    Book {
        path: PathBuf,
        format: OpeningFormat,
        order: OpeningOrder,
        start_index: usize,
        plies: u32,
        available_openings: usize,
        /// Openings this schedule consumes: one per colour-reversed pair, or
        /// one per tournament encounter.
        scheduled_openings: u32,
        /// The exact zero-based index range the run will consume, inclusive.
        first_index: usize,
        last_index: usize,
        /// Modular reuse was explicitly opted into.
        wrap: bool,
        reused_openings: u32,
        reuse_fraction: f64,
        /// An EPD book's positions by where their move counters came from:
        /// the two integers after the four EPD fields, the `hmvc` and `fmvn`
        /// opcodes, or the default `0 1`. Absent for a PGN book.
        #[serde(skip_serializing_if = "Option::is_none")]
        move_counters: Option<MoveCounterSources>,
    },
}

#[derive(Debug, Clone)]
pub struct MatchOpenings {
    // Shared, never copied: a book holds millions of openings and these
    // settings are cloned once per launched game or pair. A deep copy cost
    // about half a second on the one task that launches games, which
    // serialised every SPSA iteration and every SPRT pair behind it.
    pub(super) entries: Arc<OpeningList>,
    report: OpeningPolicyReport,
}

impl MatchOpenings {
    #[must_use]
    pub fn report(&self) -> &OpeningPolicyReport {
        &self.report
    }

    pub(super) fn assignment(&self, number: u32) -> (ResolvedOpening, OpeningAssignment) {
        if self.entries.is_empty() {
            return (
                ResolvedOpening::startpos(),
                OpeningAssignment {
                    book_index: None,
                    label: "startpos".into(),
                },
            );
        }
        let start_index = match self.report {
            OpeningPolicyReport::Book { start_index, .. } => start_index,
            OpeningPolicyReport::Startpos { .. } => 0,
        };
        let pair_index = (number.saturating_sub(1) / 2) as usize;
        let book_index = (start_index + pair_index) % self.entries.len();
        let opening = self.entries.get(book_index);
        let assignment = OpeningAssignment {
            book_index: Some(book_index),
            label: opening.label.clone(),
        };
        (opening, assignment)
    }

    pub(crate) fn select_encounter(&self, encounter: u32) -> (Self, OpeningAssignment) {
        if self.entries.is_empty() {
            return (
                self.clone(),
                OpeningAssignment {
                    book_index: None,
                    label: "startpos".into(),
                },
            );
        }
        let start_index = match self.report {
            OpeningPolicyReport::Book { start_index, .. } => start_index,
            OpeningPolicyReport::Startpos { .. } => 0,
        };
        let book_index = (start_index + encounter.saturating_sub(1) as usize) % self.entries.len();
        let opening = self.entries.get(book_index);
        let assignment = OpeningAssignment {
            book_index: Some(book_index),
            label: opening.label.clone(),
        };
        (
            Self {
                entries: Arc::new(OpeningList::from_resolved([opening])),
                report: OpeningPolicyReport::Startpos {
                    warning: "opening preselected by the tournament encounter".into(),
                },
            },
            assignment,
        )
    }
}

/// Resolve the openings a schedule will consume.
///
/// `required` is how many book entries the schedule needs: one per
/// colour-reversed pair for a match, SPRT, calibration or tune, and one per
/// encounter for a tournament. Entries are consumed sequentially from
/// `start_index` in the resolved order. A run that needs more than remain is
/// refused rather than wrapping silently, because two segments of one book
/// that quietly replay the same openings narrow the error bars of both.
pub fn resolve_openings(
    book: Option<OpeningBook>,
    start_index: usize,
    required: u32,
    wrap: bool,
    master_seed: u64,
) -> Result<MatchOpenings, MatchError> {
    let Some(mut book) = book else {
        return Ok(MatchOpenings {
            entries: Arc::new(OpeningList::default()),
            report: OpeningPolicyReport::Startpos {
                warning:
                    "no opening book: every game starts from startpos; opening diversity is absent"
                        .into(),
            },
        });
    };
    book.seed = master_seed;
    let entries = load_openings_named(&book, master_seed)
        .map_err(|error| MatchError::Opening(error.to_string()))?;
    if start_index >= entries.len() {
        return Err(MatchError::BookStartOutOfRange {
            start_index,
            openings: entries.len(),
        });
    }
    let remaining = entries.len() - start_index;
    if !wrap && required as usize > remaining {
        return Err(MatchError::BookExhausted {
            start_index,
            openings: entries.len(),
            remaining,
            required: required as usize,
            shortfall: required as usize - remaining,
        });
    }
    let assigned = (0..required)
        .map(|index| (start_index + index as usize) % entries.len())
        .collect::<Vec<_>>();
    let unique = assigned.iter().copied().collect::<BTreeSet<_>>().len() as u32;
    let reused_openings = required.saturating_sub(unique);
    let reuse_fraction = if required == 0 {
        0.0
    } else {
        f64::from(reused_openings) / f64::from(required)
    };
    let report = OpeningPolicyReport::Book {
        path: book.path.clone(),
        format: book.format,
        order: book.order,
        start_index,
        plies: book.plies,
        available_openings: entries.len(),
        scheduled_openings: required,
        first_index: assigned.first().copied().unwrap_or(start_index),
        last_index: assigned.last().copied().unwrap_or(start_index),
        wrap,
        reused_openings,
        reuse_fraction,
        move_counters: (book.format == OpeningFormat::Epd).then(|| entries.move_counters()),
    };
    Ok(MatchOpenings {
        entries: Arc::new(entries),
        report,
    })
}
