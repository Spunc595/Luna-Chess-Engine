use crate::board::{Scacchiera, Mossa, Colore, Pezzo, MoveFlag};
use crate::tt::{TranspositionTable, Bound};
use crate::zobrist::ZobristKeys;
use crate::nnue::LunaNNUE;
use crate::evaluation::{evaluate, EvalParams}; // Imported EvalParams
use crate::movegen::see;
use std::time::Instant;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

pub const MAX_PLY: usize = 64;

// ============================================================================
// SEARCH CONSTANTS
// ============================================================================
//
// All the pruning heuristics introduced in this revision (RFP, Futility
// Pruning, LMR, NMP with anti-zugzwang guard, progressive aspiration
// window) depend on a small set of tunable constants, collected here
// instead of scattered throughout the function bodies. These are
// reasonable starting values (in line with the open-source literature on
// alpha-beta engines), not the result of tuning specific to Luna: they
// will probably need adjusting once the NNUE is trained on real data.

/// "Infinite" bound used as the initial value of alpha/beta and as the
/// return value for leaves with no moves. Stays well below i32::MAX to
/// avoid overflow risk when negated or added to margins.
const INFINITY: i32 = 50_000;

/// Base score for checkmate. The actual score for a mate found at `ply`
/// moves from the root is `-MATE_SCORE + ply`, so that mates closer to the
/// root get a higher (stronger) score than those farther away.
pub const MATE_SCORE: i32 = 49_000;

/// Any score whose absolute value exceeds this threshold is considered
/// "mate" (or at least at mate distance). Pruning heuristics based on the
/// static eval (RFP, Futility Pruning) are disabled at those nodes:
/// comparing a "normal" evaluation with a bound that actually encodes a
/// mate distance would make no sense and could corrupt mate detection
/// itself.
pub const MATE_THRESHOLD: i32 = MATE_SCORE - MAX_PLY as i32;

/// Maximum depth (in remaining ply) within which Reverse Futility Pruning
/// (static null move pruning) is attempted. Beyond this depth the static
/// eval is too crude an indicator to justify a cutoff without even
/// generating moves.
const RFP_MAX_DEPTH: i32 = 8;
const IIR_MIN_DEPTH: i32 = 4;
/// Safety margin per ply of RFP (unit: centipawn-equivalents).
const RFP_MARGIN_PER_PLY: i32 = 110;

/// Maximum depth within which Futility Pruning on quiet moves is active.
const FUTILITY_MAX_DEPTH: i32 = 6;
/// Safety margin per ply of Futility Pruning.
const FUTILITY_MARGIN_PER_PLY: i32 = 130;

/// Maximum depth within which Late Move Pruning (move-count-based pruning)
/// is active. Beyond this depth the move-count threshold (see
/// `lmp_move_limit` below) would already be larger than most real move
/// lists, making the heuristic a no-op anyway.
const LMP_MAX_DEPTH: i32 = 8;

/// Minimum depth and minimum number of moves already searched before LMR
/// can activate. The first moves (TT-move, good captures: already at the
/// front thanks to `ordina_mosse`) are never reduced.
const LMR_MIN_DEPTH: i32 = 3;
const LMR_MIN_MOVE_COUNT: i32 = 4;

/// Base reduction for Null Move Pruning. The actual reduction is
/// `NULL_MOVE_BASE_REDUCTION + new_depth / 4`: the deeper we are, the more
/// aggressively we can afford to reduce, because any resulting error is
/// still absorbed by the search levels above.
const NULL_MOVE_BASE_REDUCTION: i32 = 3;

/// Initial delta (centipawn-equivalents) of the aspiration window, and
/// safety margin for Delta Pruning in quiescence.
const ASPIRATION_INITIAL_DELTA: i32 = 25;
const DELTA_MARGIN: i32 = 200;

// ============================================================================
// REMOVED (v3.1.1): "progress adjustment" (passed pawns + mop-up + rule_50
// decay stacked onto the static eval)
// ============================================================================
//
// Added to fix a real observed symptom (huge-material-advantage games not
// converting, shuffling for hundreds of moves) but with the wrong
// diagnosis: the actual cause was the transposition table never
// ply-adjusting mate scores (fixed above, see `TranspositionTable::store`/
// `probe` in tt.rs), which made the search unable to reliably find and
// hold onto a mate line it had already seen. This patch instead stacked
// three flawed corrections onto every eval: an unconditional mop-up bonus
// triggered by eval magnitude alone (with no game-phase/material guard, so
// it fired throughout ordinary middlegames, not just bare-king endgames),
// a hard discontinuity at the trigger threshold (search-destabilizing),
// and a rule_50-based decay that rescaled the ENTIRE score — including
// whatever the NNUE/PST had assessed for reasons having nothing to do
// with conversion — not just a bonus term. Measured via SPRT after the
// mate-score fix: -96.6 Elo (LOS 100%, H1 accepted at 380 games) with this
// left in place. Removed entirely rather than re-tuned; a properly
// phase-guarded, non-discontinuous version would be a new, separate
// experiment, not a revival of this one.

/// Steps from promotion for a pawn of color `white` on square `sq` (1 =
/// promotes on the next move). Used by the search extension in the move
/// loop of `negamax` further below (formerly also by the passed-pawn
/// bonus removed above).
#[inline(always)]
fn promo_distance(sq: usize, white: bool) -> usize {
    let rank = sq / 8;
    if white { 7 - rank } else { rank }
}

#[derive(Clone)]
pub struct PvLine {
    pub moves: [Mossa; MAX_PLY],
    pub len: usize,
}

impl PvLine {
    pub fn new() -> Self {
        PvLine {
            moves: [Mossa::null(); MAX_PLY],
            len: 0,
        }
    }
}

/// Maximum value (in absolute value, so the usable range is
/// `[-HISTORY_MAX, HISTORY_MAX]`) that a history cell can reach, and the
/// denominator of the "gravity" term in `update_history_gravity`. Stays
/// well below the killer moves threshold (11000/12000) once combined with
/// the PST score in move ordering (see movegen.rs::score_move): history
/// must NEVER be able to exceed or equal the priority of killer moves,
/// which remain a stronger signal (an exact match on the move, not an
/// aggregated statistic).
const HISTORY_MAX: i32 = 8192;

/// Cap of the capture history (see `SearchInfo::capture_history`), higher
/// than `HISTORY_MAX`: same ratio used by Reckless (Rust engine,
/// 8192/12800) between quiet-move history and capture history — not a
/// critical value, just a reasonable starting point, leaving it to the
/// SPRT harness to confirm or disprove.
const CAPTURE_HISTORY_MAX: i32 = 12800;

/// Updates a history cell with "gravity" instead of a plain `+= bonus`
/// with a hard cap: the correction term `entry * delta.abs() / max` grows
/// the closer the cell already is to the maximum (in the direction of
/// `delta`), self-limiting its growth. Unlike a hard cap, which once
/// reached "freezes" the cell and makes it insensitive to any further
/// information, gravity keeps it always reactive. Same mechanism used
/// both for the bonus (`delta` positive, the move that caused the cutoff)
/// and for the malus (`delta` negative, moves tried before it that did
/// NOT cause it), both for the quiet-move history (`max = HISTORY_MAX`)
/// and for the capture history (`max = CAPTURE_HISTORY_MAX`) — idea taken
/// from Viridithas and confirmed identical in Reckless (both Rust chess
/// engines), a standard formula known as "history gravity".
#[inline(always)]
fn update_history_gravity(entry: &AtomicI32, delta: i32, max: i32) {
    let current = entry.load(Ordering::Relaxed);
    let updated = (current + delta - current * delta.abs() / max).clamp(-max, max);
    entry.store(updated, Ordering::Relaxed);
}

/// Quiet-move and capture history tables, shared by reference across every
/// search thread (see main.rs's "go" handler) instead of living inside the
/// per-thread `SearchInfo` — Lazy SMP's whole premise is threads helping
/// each other, and a shared history is a second channel of that beyond the
/// shared transposition table (see tt.rs). `AtomicI32` cells let every
/// thread read/update them with no lock: a `Relaxed` load-then-store is
/// not a single atomic read-modify-write, so a rare concurrent update from
/// another thread can be lost, but that "statistical dirtiness" costs
/// nothing measurable in practice — the same tradeoff already accepted
/// for the transposition table's replacement policy (see tt.rs::store).
///
/// `killer_moves`/`counter_moves` deliberately stay OUT of this struct and
/// remain per-thread fields on `SearchInfo`: killers are tied to a
/// specific ply in a specific thread's own tree shape, not a
/// position-independent statistic like history, so sharing them across
/// threads searching different move orders would mix unrelated signals.
pub struct SharedHistory {
    /// `history[colore][da][a]`, cumulative bonus for quiet moves that
    /// caused a beta-cutoff, independent of the ply at which it occurred.
    pub history: [[[AtomicI32; 64]; 64]; 2],
    /// `capture_history[pezzo_attaccante][a][pezzo_catturato]`, same
    /// gravity/malus mechanism applied to captures.
    pub capture_history: [[[AtomicI32; 6]; 64]; 6],
}

impl SharedHistory {
    pub fn new() -> Self {
        SharedHistory {
            history: std::array::from_fn(|_| std::array::from_fn(|_| std::array::from_fn(|_| AtomicI32::new(0)))),
            capture_history: std::array::from_fn(|_| std::array::from_fn(|_| std::array::from_fn(|_| AtomicI32::new(0)))),
        }
    }

    pub fn clear(&self) {
        for color in &self.history {
            for row in color {
                for cell in row { cell.store(0, Ordering::Relaxed); }
            }
        }
        for piece in &self.capture_history {
            for row in piece {
                for cell in row { cell.store(0, Ordering::Relaxed); }
            }
        }
    }
}

/// Node count published by each search thread, read only to print `info nodes`. A thread
/// stores its count every `NODE_FLUSH` nodes (a plain store into its own cache line, not a
/// shared read-modify-write) and exactly once when its search ends, so a report can lag a
/// thread by fewer than `NODE_FLUSH` nodes while the final count is exact.
pub const NODE_FLUSH: u64 = 1024;

#[repr(align(64))]
pub struct NodeSlot(AtomicU64);

pub struct NodeCounters {
    slots: Vec<NodeSlot>,
}

impl NodeCounters {
    pub fn new(threads: usize) -> Self {
        NodeCounters { slots: (0..threads).map(|_| NodeSlot(AtomicU64::new(0))).collect() }
    }

    pub fn publish(&self, thread_id: usize, nodes: u64) {
        self.slots[thread_id].0.store(nodes, Ordering::Relaxed);
    }

    pub fn total(&self) -> u64 {
        self.slots.iter().map(|s| s.0.load(Ordering::Relaxed)).sum()
    }
}

pub struct SearchInfo {
    pub start_time: Instant,
    pub hard_limit: u128,
    pub soft_limit: u128,
    pub depth_limit: i32,
    pub nodes: u64,
    pub counters: Option<Arc<NodeCounters>>,
    pub thread_id: usize,
    pub stopped: bool,
    pub killer_moves: [[Mossa; 2]; MAX_PLY],
    /// Counter-move heuristic: `counter_moves[pezzo][a]`, indexed by the
    /// piece and destination square of the LAST move played (by the
    /// opponent, the one that brought us to this position), not by ply
    /// like killer moves. Stores the best response seen so far against
    /// "that piece arriving on that square", independent of where in the
    /// tree this happens — a signal different both from killers (ply
    /// specific) and from flat history (no link to the opponent's move).
    /// Fixed array (6x64), same pattern as `killer_moves`. Per-thread for
    /// the same reason `killer_moves` is (see `SharedHistory`'s doc
    /// comment) — kept here, not promoted to `SharedHistory`.
    pub counter_moves: [[Mossa; 64]; 6],
    /// UCI "go nodes N": stop once `nodes` reaches this count, independent
    /// of `hard_limit`/wall-clock time. Used for reproducible, machine-
    /// load-independent self-play data generation (see the NNUE training
    /// pipeline notes) — `None` means no node cap, the normal case for
    /// real games under time control.
    pub max_nodes: Option<u64>,
    /// Set from the UCI "stop" command, checked alongside the time/node
    /// limits below. Lets the main thread interrupt an in-progress search
    /// from outside without touching `SearchInfo` directly (it lives on a
    /// separate search thread) — a plain `Arc<AtomicBool>` shared between
    /// the UCI command loop and the search. Defaults to a fresh, never-set
    /// flag so callers that don't need external stop (tests, the tuner)
    /// are unaffected.
    pub stop_signal: Arc<AtomicBool>,
}

/// The soft limit is always 60% of the allocation, with no exception for
/// small budgets (Esperimento 06: the `> 500` guard this replaced had no
/// measured basis -- see docs/experiments/06-tempo-limite-morbido.md).
#[inline(always)]
fn soft_limit_di(time_limit: u128) -> u128 {
    time_limit * 60 / 100
}

impl SearchInfo {
    #[inline(always)]
    fn publish_nodes(&self) {
        if let Some(c) = &self.counters {
            if self.nodes.is_multiple_of(NODE_FLUSH) { c.publish(self.thread_id, self.nodes); }
        }
    }

    /// Total nodes of all threads for an `info` report. The calling thread is stored exactly
    /// first; the others lag by less than `NODE_FLUSH` nodes each. Without counters (single-thread
    /// search) it is this thread's own count, unchanged.
    fn reported_nodes(&self) -> u64 {
        match &self.counters {
            None => self.nodes,
            Some(c) => {
                c.publish(self.thread_id, self.nodes);
                c.total()
            }
        }
    }

    pub fn new(time_limit: u128, depth_limit: i32) -> Self {
        let soft = soft_limit_di(time_limit);
        SearchInfo {
            start_time: Instant::now(),
            hard_limit: time_limit,
            soft_limit: soft,
            depth_limit,
            nodes: 0,
            counters: None,
            thread_id: 0,
            stopped: false,
            killer_moves: [[Mossa::null(); 2]; MAX_PLY],
            counter_moves: [[Mossa::null(); 64]; 6],
            max_nodes: None,
            stop_signal: Arc::new(AtomicBool::new(false)),
        }
    }

    #[inline(always)]
    pub fn check_time(&mut self) -> bool {
        // Checked on EVERY node, no longer every 2048. With a budget of a
        // few milliseconds (bullet/blitz endgame with the clock almost
        // out) a single, cheap iteration can stay under 2048 nodes for
        // its entire duration: in that case the old "every 2048 nodes"
        // check would never trigger mid-search, and the only checkpoint
        // was node 0 (elapsed time ~0), allowing `hard_limit` to be
        // overshot by a factor of 5-10x if that iteration turned out for
        // any reason slower than expected (empirically observed with a
        // 12ms budget: overshoot to 103ms). `Instant::elapsed()` costs a
        // few tens of nanoseconds, negligible compared to the cost of a
        // negamax node (move generation + make/unmake + eval, already on
        // the order of a hundred nanoseconds or more): checking on every
        // node does not measurably reduce NPS, but it eliminates the
        // blind window.
        let elapsed = self.start_time.elapsed().as_millis();
        if elapsed >= self.hard_limit {
            self.stopped = true;
        }
        if let Some(cap) = self.max_nodes {
            if self.nodes >= cap {
                self.stopped = true;
            }
        }
        if self.stop_signal.load(Ordering::Relaxed) {
            self.stopped = true;
        }
        self.stopped
    }
}

// NNUE INTEGRATION (Point 2):
// The single place where it is decided WHICH static evaluation to use. The
// network has priority if present; the classic PST (`evaluate`) remains
// as an automatic fallback if `nnue` is `None` (network not found on
// disk, corrupted file, etc.) — the engine keeps working regardless, it
// never fails just because the network is missing.
/// `pub` (not only for internal use within this module) because it is
/// also the correct way to answer the UCI "eval" diagnostic command in
/// main.rs.
#[inline(always)]
pub fn eval(board: &Scacchiera, nnue: Option<&LunaNNUE>, params: &EvalParams) -> i32 {
    match nnue {
        // Uses the incremental accumulator maintained by board.rs
        // (esegui_mossa/annulla_mossa) instead of recomputing layer 1 from
        // scratch: only layers 2/3 remain here, at a fixed cost
        // independent of the number of pieces on the board.
        Some(net) => net.evaluate_from_accumulator(&board.nnue_acc, board.turno == Colore::Bianco, board),
        None => evaluate(board, params),
    }
}

/// True if `score` represents (or is close enough to represent) a mate
/// score encoded according to the `±(MATE_SCORE - ply)` convention. Used
/// to disable pruning heuristics based on the static eval when alpha/beta
/// are already in mate territory.
#[inline(always)]
fn is_mate_score(score: i32) -> bool {
    score.abs() >= MATE_THRESHOLD
}

/// Esperimento 08: refines `static_eval` with a TT-backed score for
/// RFP/Futility/NMP, when the TT holds something more informative than
/// the plain static eval in the direction that matters. Accepts the TT
/// score only when it is `Exact`, or a bound that is strictly MORE
/// informative than `static_eval` in its own direction (a lower bound
/// strictly above it, an upper bound strictly below it); otherwise keeps
/// `static_eval` unchanged. Mate scores from the TT are excluded: a mate
/// bound here would either dominate the margin comparisons outright or
/// need its own ply-shift handling that the three callers don't expect.
/// Diagnosi esplorativa esperimento 08 (analisi 4): letta una sola volta
/// da `LUNA_EXP08_INSTRUMENT=1` (non un'opzione UCI -- strumentazione
/// locale, non pensata per restare nel codice). Default disattivata:
/// quando `false`, il ramo che la usa in `negamax` non stampa nulla e
/// non legge altro dalla TT di quanto gia' letto per `eval_potatura`.
fn exp08_instrument() -> bool {
    use std::sync::OnceLock;
    static FLAG: OnceLock<bool> = OnceLock::new();
    *FLAG.get_or_init(|| std::env::var("LUNA_EXP08_INSTRUMENT").map(|v| v == "1").unwrap_or(false))
}

#[inline(always)]
fn compute_eval_potatura(static_eval: i32, tt_peek: Option<(i32, crate::tt::Bound)>) -> i32 {
    use crate::tt::Bound;
    match tt_peek {
        Some((tt_score, _)) if is_mate_score(tt_score) => static_eval,
        Some((tt_score, Bound::Exact)) => tt_score,
        Some((tt_score, Bound::Beta)) if tt_score > static_eval => tt_score,
        Some((tt_score, Bound::Alpha)) if tt_score < static_eval => tt_score,
        _ => static_eval,
    }
}

#[cfg(test)]
mod eval_potatura_tests {
    use super::*;
    use crate::tt::Bound;

    #[test]
    fn nessuna_voce_tt_mantiene_static_eval() {
        assert_eq!(compute_eval_potatura(37, None), 37);
    }

    #[test]
    fn limite_esatto_sostituisce_sempre_static_eval() {
        assert_eq!(compute_eval_potatura(37, Some((100, Bound::Exact))), 100);
        assert_eq!(compute_eval_potatura(37, Some((-100, Bound::Exact))), -100);
    }

    #[test]
    fn limite_inferiore_beta_sostituisce_solo_se_sopra_static_eval() {
        // limite inferiore (Beta) sopra static_eval: piu' informativo, sostituisce.
        assert_eq!(compute_eval_potatura(37, Some((100, Bound::Beta))), 100);
        // limite inferiore sotto o uguale a static_eval: non aggiunge informazione, resta static_eval.
        assert_eq!(compute_eval_potatura(37, Some((10, Bound::Beta))), 37);
        assert_eq!(compute_eval_potatura(37, Some((37, Bound::Beta))), 37);
    }

    #[test]
    fn limite_superiore_alpha_sostituisce_solo_se_sotto_static_eval() {
        // limite superiore (Alpha) sotto static_eval: piu' informativo, sostituisce.
        assert_eq!(compute_eval_potatura(37, Some((-20, Bound::Alpha))), -20);
        // limite superiore sopra o uguale a static_eval: non aggiunge informazione, resta static_eval.
        assert_eq!(compute_eval_potatura(37, Some((100, Bound::Alpha))), 37);
        assert_eq!(compute_eval_potatura(37, Some((37, Bound::Alpha))), 37);
    }

    #[test]
    fn punteggio_di_matto_escluso_qualunque_sia_il_bound() {
        let matto = MATE_THRESHOLD + 5;
        assert_eq!(compute_eval_potatura(37, Some((matto, Bound::Exact))), 37);
        assert_eq!(compute_eval_potatura(37, Some((-matto, Bound::Exact))), 37);
        assert_eq!(compute_eval_potatura(37, Some((matto, Bound::Beta))), 37);
        assert_eq!(compute_eval_potatura(37, Some((-matto, Bound::Alpha))), 37);
    }
}

/// Anti-zugzwang guard for Null Move Pruning: true if side `side` owns at
/// least one piece other than pawns and king. In king-and-pawn-only
/// endgames "passing the turn" can be artificially advantageous
/// (zugzwang), and Null Move Pruning in those endgames tends to produce
/// incorrect cutoffs (typically stalemate positions or missed
/// opposition).
#[inline(always)]
fn has_non_pawn_material(board: &Scacchiera, side: Colore) -> bool {
    // Pawn = index 0, King = index 5 in Scacchiera's `pezzi` array.
    let non_pawn_king = !(board.pezzi[0] | board.pezzi[5]);
    (board.colori[side.indice()] & non_pawn_king) != 0
}

/// Value of the piece (if any) captured by a move, used by Delta Pruning
/// in quiescence. Explicitly handles en passant (the destination square
/// `m.a()` is empty: the captured pawn is on a different square).
#[inline(always)]
fn captured_piece_value(board: &Scacchiera, m: &Mossa) -> i32 {
    if m.move_flag() == MoveFlag::EnPassant {
        Pezzo::Pedone.valore()
    } else {
        board.pezzo_in(m.a())
            .map(|p| Pezzo::from_index(p).valore())
            .unwrap_or(0)
    }
}

/// LMR reduction table precomputed once (same OnceLock pattern already
/// used in attacks.rs for the magic tables and in zobrist.rs for the
/// keys): no `ln()` at runtime on the hot path of the search, just an
/// O(1) lookup in a static array.
static LMR_TABLE: OnceLock<[[i32; 64]; 64]> = OnceLock::new();

fn get_lmr_table() -> &'static [[i32; 64]; 64] {
    LMR_TABLE.get_or_init(|| {
        let mut table = [[0i32; 64]; 64];
        for depth in 1..64 {
            for move_count in 1..64 {
                // Classic simplified Stockfish-style formula: the
                // reduction grows with the logarithm of the remaining
                // depth and the number of moves already searched.
                // Starting point for tuning, not a definitive value.
                let d = (depth as f64).ln();
                let m = (move_count as f64).ln();
                let r = 0.75 + d * m / 2.25;
                table[depth][move_count] = r as i32;
            }
        }
        table
    })
}

#[inline(always)]
fn lmr_reduction(depth: i32, move_count: i32) -> i32 {
    let d = (depth.max(1) as usize).min(63);
    let m = (move_count.max(1) as usize).min(63);
    get_lmr_table()[d][m]
}

/// Move-count threshold for Late Move Pruning: once this many moves have
/// already been searched at this node (depth `depth`, which is always
/// `new_depth`, the one actually being searched at this node — same
/// convention as every other depth-indexed heuristic above), remaining
/// quiet moves are skipped outright rather than reduced. `3 + depth^2` is
/// the plain, untuned form of the formula used by several open-source
/// engines (no "improving" distinction — deliberately excluded here to
/// keep this patch to the one variable it is meant to test; RFP's own
/// "improving" flag was tried separately and found neutral, see the note
/// next to RFP above).
#[inline(always)]
fn lmp_move_limit(depth: i32) -> i32 {
    3 + depth * depth
}

pub fn iterative_deepening(
    board: &mut Scacchiera,
    info: &mut SearchInfo,
    tt: &TranspositionTable,
    sh: &SharedHistory,
    z: &ZobristKeys,
    nnue: Option<&LunaNNUE>,
    params: &EvalParams,
    // Lazy SMP thread diversity (see main.rs's "go" handler): secondary
    // threads pass a value above 1 here to skip the depth-1..start_depth-1
    // iterations, which are cheap and largely redundant across threads
    // anyway. The primary thread always passes 1 (search every depth,
    // unchanged from before multi-threading existed).
    start_depth: i32,
    // Only the primary thread (thread 0) should print "info depth ..."
    // lines: with several threads all doing their own iterative
    // deepening, letting every one of them print would flood a UCI
    // GUI/wrapper with conflicting, interleaved depth/score/pv lines from
    // different searches of the same "go" command.
    report_info: bool,
) -> (Mossa, i32, i32) {
    let mut best_move = Mossa::null();
    let mut score = 0;
    let mut last_best_move = Mossa::null();
    let mut stability_counter = 0;
    let mut last_completed_depth = 0;

    let mut alpha = -INFINITY;
    let mut beta = INFINITY;

    for depth in start_depth.max(1)..=info.depth_limit {
        let mut pv_line = PvLine::new();
        let mut delta = ASPIRATION_INITIAL_DELTA;

        // Only once this thread has already completed at least one
        // iteration do we have a reliable previous `score` to center a
        // narrow aspiration window on; the first iteration this thread
        // actually runs (depth 1 normally, but possibly later for a
        // secondary thread with start_depth > 1 — see above) always uses
        // a full window.
        if depth > start_depth.max(1) {
            alpha = (score - delta).max(-INFINITY);
            beta = (score + delta).min(INFINITY);
        }

        loop {
            score = negamax(board, depth, 0, alpha, beta, info, tt, sh, z, nnue, params, true, &mut pv_line, Mossa::null());

            if info.stopped { break; }

            if score <= alpha {
                // Fail-low: we widen the window PROGRESSIVELY (delta grows
                // by about 1.5x on each attempt) instead of jumping
                // straight to [-INFINITY, INFINITY]. We also narrow beta
                // toward the center: a standard technique that speeds up
                // convergence when the fail-low is "by a little".
                beta = (alpha + beta) / 2;
                alpha = (score - delta).max(-INFINITY);
                delta += delta / 2;
            } else if score >= beta {
                // Fail-high: we widen only beta, alpha stays unchanged.
                beta = (score + delta).min(INFINITY);
                delta += delta / 2;
            } else {
                // The score falls within the window: the estimate was good.
                break;
            }
        }

        if info.stopped && depth > start_depth.max(1) { break; }

        if pv_line.len > 0 {
            best_move = pv_line.moves[0];
            last_completed_depth = depth;
            let elapsed = info.start_time.elapsed().as_millis();

            if best_move.data == last_best_move.data {
                stability_counter += 1;
            } else {
                last_best_move = best_move;
                stability_counter = 0;
            }

            if elapsed > info.soft_limit && (stability_counter >= 3 || depth > 8) {
                info.stopped = true;
            }

            if report_info {
                let nodes = info.reported_nodes();
                let nps = if elapsed > 0 { nodes as u128 * 1000 / elapsed } else { 0 };

                if is_mate_score(score) {
                    let plies_to_mate = MATE_SCORE - score.abs();
                    let moves_to_mate = (plies_to_mate + 1) / 2;
                    let signed_moves = if score > 0 { moves_to_mate } else { -moves_to_mate };
                    print!("info depth {} score mate {} nodes {} nps {} time {} pv",
                        depth, signed_moves, nodes, nps, elapsed);
                } else {
                    print!("info depth {} score cp {} nodes {} nps {} time {} pv",
                        depth, score, nodes, nps, elapsed);
                }
                for i in 0..pv_line.len {
                    print!(" {}", pv_line.moves[i].to_uci());
                }
                println!();
            }
        }

        if info.stopped { break; }
    }

    if best_move.is_null() {
        let legali = board.genera_mosse_legali(z);
        if !legali.is_empty() { best_move = legali[0]; }
    }

    if let Some(c) = &info.counters { c.publish(info.thread_id, info.nodes); }
    (best_move, score, last_completed_depth)
}

fn negamax(
    board: &mut Scacchiera,
    depth: i32,
    ply: usize,
    mut alpha: i32,
    mut beta: i32,
    info: &mut SearchInfo,
    tt: &TranspositionTable,
    sh: &SharedHistory,
    z: &ZobristKeys,
    nnue: Option<&LunaNNUE>,
    params: &EvalParams,
    allow_null: bool,
    pv_line: &mut PvLine,
    prev_move: Mossa,
) -> i32 {
    pv_line.len = 0;

    if info.check_time() { return 0; }
    info.nodes += 1;
    info.publish_nodes();

    // Safety guard independent of the nominal requested depth: check
    // extensions (`new_depth = depth + 1` just below) can, along chains of
    // consecutive checks, push `ply` beyond what iterative deepening would
    // otherwise have requested. Without this limit, `pv_line.moves`/
    // `killer_moves` (fixed arrays of MAX_PLY elements) would risk an
    // out-of-bounds index. We treat the node as a leaf (quiescence)
    // exactly as for new_depth <= 0.
    if ply >= MAX_PLY - 1 {
        return quiescence(board, alpha, beta, ply as i32, info, tt, sh, z, nnue, params);
    }

    let pv_node = beta - alpha > 1;

    if ply > 0 && (board.is_repetition() || board.rule_50 >= 100) {
        return 0;
    }

    // --- MATE DISTANCE PRUNING ---
    // At this node (ply moves from the root), the worst case for the side
    // to move is already being checkmated HERE (score -MATE_SCORE+ply,
    // the same formula as the mate leaf just below), and the best case is
    // delivering checkmate with its OWN next move (score
    // MATE_SCORE-(ply+1), computed from the opponent's leaf at ply+1 and
    // then negated). Alpha can never be below that minimum, beta can
    // never be above that maximum: tightening them immediately often
    // allows an immediate cutoff when a faster mate is already guaranteed
    // elsewhere in the tree (e.g. an alternative line already found with
    // mate-in-3: there is no point continuing to search here beyond
    // mate-in-3, even if this exact branch had a mate-in-5). No
    // additional search cost: just integer comparisons, and it requires
    // the correction just made above (using `ply`, not `board.ply`) to
    // have correct foundations.
    let mate_alpha = (-MATE_SCORE + ply as i32).max(alpha);
    let mate_beta = (MATE_SCORE - ply as i32 - 1).min(beta);
    if mate_alpha >= mate_beta {
        return mate_alpha;
    }
    alpha = mate_alpha;
    beta = mate_beta;

    if let Some(entry) = tt.probe(board.hash, depth, ply as i32, alpha, beta) {
        if !pv_node { return entry; }
    }

    let tt_move = tt.get_move(board.hash);
    let in_check = board.in_scacco();
    let new_depth = if in_check { depth + 1 } else { depth };
    let new_depth = if tt_move.is_null() && !in_check && new_depth >= IIR_MIN_DEPTH { new_depth - 1 } else { new_depth };

    if new_depth <= 0 {
        return quiescence(board, alpha, beta, ply as i32, info, tt, sh, z, nnue, params);
    }

    // --- SHARED STATIC EVAL ---
    // Computed at most once per node and reused by RFP, NMP and Futility
    // Pruning: with NNUE a call to eval() is far from free, so we avoid
    // repeating it for each heuristic. At PV nodes, in check, or when
    // alpha/beta are already in mate territory, none of the three
    // heuristics applies, and in that case we avoid the call to eval()
    // altogether.
    let can_prune = !pv_node && !in_check && !is_mate_score(alpha) && !is_mate_score(beta);
    let static_eval = if can_prune { eval(board, nnue, params) } else { 0 };

    // --- EVAL_POTATURA (Esperimento 08, Passo 2, commit ii: cambiamento reale) ---
    // Valore usato in RFP/Futilita'/NMP al posto di `static_eval` diretto.
    // Raffinato con un punteggio della TT quando la voce esiste e, nella
    // propria direzione, e' piu' informativa di `static_eval` (vedi
    // `compute_eval_potatura`). La sonda qui e' SEPARATA da quella di
    // `tt.probe` a riga ~640: quella produce gia' un cutoff diretto per i
    // nodi non-PV con profondita' sufficiente, nel qual caso questa riga
    // non viene nemmeno raggiunta; questa invece non ha alcun gate sulla
    // profondita' della voce, proprio per i casi (voce presente ma non
    // sufficientemente profonda) in cui si arriva fin qui.
    let tt_peek = if can_prune { tt.peek_score(board.hash, ply as i32) } else { None };
    let eval_potatura = if can_prune {
        compute_eval_potatura(static_eval, tt_peek)
    } else {
        static_eval
    };

    // --- DIAGNOSI ESPLORATIVA, esperimento 08, analisi 4 (sanita' della
    // regola) --- Dietro env var, default disattivata: nessuna riga di
    // logica di ricerca dipende da `exp08_instrument()`, solo lettura e
    // stampa di valori gia' calcolati sopra. Non collegata a nessuna
    // opzione UCI (diagnosi locale, non pensata per restare nel codice).
    if can_prune && exp08_instrument() {
        if let Some((tt_score, bound, entry_depth)) = tt.peek_score_with_depth(board.hash, ply as i32) {
            let bound_s = match bound { Bound::Exact => "exact", Bound::Beta => "beta", Bound::Alpha => "alpha" };
            let would_use = compute_eval_potatura(static_eval, Some((tt_score, bound))) != static_eval;
            let line = format!(
                "exp08sanity static_eval={} tt_score={} bound={} entry_depth={} node_depth={} ply={} would_use={}",
                static_eval, tt_score, bound_s, entry_depth, new_depth, ply, would_use as u8
            );
            use std::io::Write as _;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open("exp08_sanity_log.txt") {
                let _ = writeln!(f, "{}", line);
            }
        }
    }

    // --- REVERSE FUTILITY PRUNING (Static Null Move Pruning) ---
    // If even after granting a safety margin proportional to depth the
    // static evaluation still remains above beta, the position is so
    // favorable that the node can be cut without even generating moves.
    //
    // NOTE: an "improving" flag (static eval better than 2 ply ago) to
    // narrow this margin was tried and discarded — two different tunings
    // (depth-scaled, then a fixed bonus) both turned out statistically
    // neutral on an SPRT test of a few thousand games. It's not ruled out
    // that the idea might pay off with a different tuning or combined
    // with something else, but for now it doesn't justify the extra
    // complexity (one more array in `SearchInfo`, one write per node).
    if can_prune && new_depth <= RFP_MAX_DEPTH {
        let margin = RFP_MARGIN_PER_PLY * new_depth;
        if eval_potatura - margin >= beta {
            return eval_potatura - margin;
        }
    }

    // --- NULL MOVE PRUNING (with anti-zugzwang guard) ---
    if allow_null && can_prune && new_depth >= 3 && eval_potatura >= beta
        && has_non_pawn_material(board, board.turno)
    {
        // NOTE: a reduction bonus tied to how much the static eval
        // exceeds beta (idea taken from Stockfish) was tried and reverted
        // — SPRT test of over 2000 games, neutral/slightly negative
        // result (-3 Elo, within noise but with no positive signal).
        let r = NULL_MOVE_BASE_REDUCTION + new_depth / 4;
        let undo = board.fai_mossa_nulla(z);
        let mut null_pv = PvLine::new();
        let null_val = -negamax(board, new_depth - 1 - r, ply + 1, -beta, -beta + 1, info, tt, sh, z, nnue, params, false, &mut null_pv, Mossa::null());
        board.annulla_mossa_nulla(undo, z);

        if info.stopped { return 0; }
        if null_val >= beta {
            return beta;
        }
    }

    let mut legal_moves = board.genera_mosse_legali(z);
    if legal_moves.is_empty() {
        // FIX: this used to use `board.ply` (the game's ABSOLUTE ply,
        // which keeps growing for the whole game) instead of `ply` (the
        // ply RELATIVE to the root of THIS search, as documented by the
        // comment on MATE_SCORE above: "mate found at `ply` moves from
        // the root"). In a still-young game the two values nearly
        // coincide (`board.ply` small), masking the problem; but in a
        // long game (board.ply beyond ~64, i.e. past full move 32 —
        // anything but rare, observed several times in real games during
        // this session) the resulting mate score (±(MATE_SCORE -
        // board.ply)) drifts away from ±MATE_SCORE by well more than
        // MATE_THRESHOLD, and `is_mate_score()` no longer recognizes it
        // as such: RFP/Futility remain active near a real mate, and the
        // mate distance pruning logic below would have no correct
        // foundation to operate on.
        return if in_check { -MATE_SCORE + (ply as i32) } else { 0 };
    }

    let safe_ply = if ply < MAX_PLY { ply } else { MAX_PLY - 1 };

    // Counter-move lookup: which response has already given good results
    // against "this piece, having arrived on this square" (the move that
    // brought us here). `prev_move` is null at the root and after a null
    // move: in those cases no counter-move is available, which is correct
    // behavior.
    let counter_move = if !prev_move.is_null() {
        let piece_idx = board.pezzo_in(prev_move.a()).unwrap_or(0);
        info.counter_moves[piece_idx][prev_move.a()]
    } else {
        Mossa::null()
    };

    crate::movegen::ordina_mosse(legal_moves.as_mut_slice(), board, tt_move, &info.killer_moves[safe_ply], &sh.history, counter_move, &sh.capture_history);

    // Futility Pruning parameters for this node: invariant for the whole
    // duration of the move loop, computed once outside the loop.
    let futility_applicable = can_prune && new_depth <= FUTILITY_MAX_DEPTH;
    let futility_margin_value = eval_potatura + FUTILITY_MARGIN_PER_PLY * new_depth;

    let mut best_val = -INFINITY;
    let mut flag = Bound::Alpha;
    let mut moves_searched: i32 = 0;
    let mut child_pv = PvLine::new();

    // Quiet moves already tried at this node, in order, for the history
    // malus when a later move causes the beta-cutoff (see
    // `update_history_gravity` further below). Fixed array instead of a
    // `Vec`: in practice a cutoff arrives almost always within the first
    // few moves of the ordering, but the search can still generate up to
    // ~218 legal moves in the limit case; beyond this capacity we simply
    // stop tracking more of them (the ones already tracked are enough for
    // the signal).
    let mut quiets_tried = [Mossa::null(); 64];
    let mut quiets_tried_count: usize = 0;

    // Same scheme as `quiets_tried`, but for captures: used for the
    // capture history malus (see `update_history_gravity` further below).
    // Fewer moves kept in mind compared to quiet moves: captures in a
    // typical position are few anyway.
    let mut captures_tried = [Mossa::null(); 32];
    let mut captures_tried_count: usize = 0;

    for m in legal_moves {
        let is_quiet = !m.is_cattura() && !m.is_promozione();

        // --- PASSED PAWN PUSHES: no aggressive pruning, extension instead ---
        // Computed BEFORE esegui_mossa: after the move the pawn is no
        // longer on `m.da()`. A passed pawn push must never be discarded
        // by futility/LMR like any other quiet move (it would risk never
        // seeing the promotion in endgames already found to be won, the
        // conversion problem observed in a real game), and if it brings
        // promotion within two steps or fewer it receives a one-ply
        // extension (same mechanism as the check extension just above),
        // otherwise the search might stop one ply too early to "see" the
        // capture/new Queen at the bottom of the tree.
        let is_passed_push = is_quiet
            && board.pezzo_in(m.da()) == Some(0)
            && board.pedone_passato(m.da(), board.turno == Colore::Bianco);
        let passed_push_extension = if is_passed_push
            && promo_distance(m.a(), board.turno == Colore::Bianco) <= 2
        { 1 } else { 0 };

        // --- FUTILITY PRUNING ---
        // We discard quiet, late moves (never the very first move of the
        // ordered list) when even a generous margin added to the static
        // eval would not be enough to reach alpha. Unlike LMR/RFP, here we
        // avoid entirely the cost of esegui_mossa / annulla_mossa for the
        // discarded move, not just that of the recursive search: it is
        // the cheapest of the three forms of pruning.
        if futility_applicable && is_quiet && !is_passed_push && moves_searched > 0 && futility_margin_value <= alpha {
            continue;
        }

        // --- LATE MOVE PRUNING ---
        // Unlike futility pruning above, this does not look at static_eval
        // at all: once move ordering has already offered this many quiet
        // moves without one of them raising alpha, the remaining quiet
        // moves in the list (the ones ordering itself ranks lowest) are
        // skipped outright. A separate mechanism from futility/RFP/NMP: it
        // prunes on move index, not on a margin over the position's
        // evaluation.
        if can_prune && !is_passed_push && is_quiet && new_depth <= LMP_MAX_DEPTH && moves_searched >= lmp_move_limit(new_depth) {
            continue;
        }

        if board.esegui_mossa(&m, z, nnue, Some(tt)) {
            moves_searched += 1;
            if is_quiet && quiets_tried_count < quiets_tried.len() {
                quiets_tried[quiets_tried_count] = m;
                quiets_tried_count += 1;
            } else if m.is_cattura() && captures_tried_count < captures_tried.len() {
                captures_tried[captures_tried_count] = m;
                captures_tried_count += 1;
            }
            let mut val;

            if moves_searched == 1 {
                val = -negamax(board, new_depth - 1 + passed_push_extension, ply + 1, -beta, -alpha, info, tt, sh, z, nnue, params, true, &mut child_pv, m);
            } else {
                // --- LATE MOVE REDUCTIONS ---
                // We reduce the depth for quiet, late moves in the ordered
                // list. If the reduced search still fails "high" (val >
                // alpha), we re-search first at full depth with a null
                // window, then possibly with a full window (the usual
                // three-stage PVS scheme).
                let mut reduction = 0;
                if new_depth >= LMR_MIN_DEPTH
                    && moves_searched >= LMR_MIN_MOVE_COUNT
                    && is_quiet
                    && !is_passed_push
                    && !in_check
                {
                    reduction = lmr_reduction(new_depth, moves_searched);
                    reduction = reduction.clamp(0, new_depth - 2);
                }

                val = -negamax(board, new_depth - 1 - reduction + passed_push_extension, ply + 1, -alpha - 1, -alpha, info, tt, sh, z, nnue, params, true, &mut child_pv, m);

                if val > alpha && reduction > 0 {
                    val = -negamax(board, new_depth - 1 + passed_push_extension, ply + 1, -alpha - 1, -alpha, info, tt, sh, z, nnue, params, true, &mut child_pv, m);
                }

                if val > alpha && val < beta {
                    val = -negamax(board, new_depth - 1 + passed_push_extension, ply + 1, -beta, -alpha, info, tt, sh, z, nnue, params, true, &mut child_pv, m);
                }
            }

            board.annulla_mossa(&m, z, nnue);

            if info.stopped { return 0; }

            if val > best_val {
                best_val = val;
                pv_line.moves[0] = m;
                pv_line.moves[1..child_pv.len + 1].copy_from_slice(&child_pv.moves[0..child_pv.len]);
                pv_line.len = child_pv.len + 1;
            }

            if val > alpha {
                alpha = val;
                flag = Bound::Exact;
            }

            if alpha >= beta {
                if is_quiet {
                    if safe_ply < MAX_PLY {
                        if info.killer_moves[safe_ply][0].data != m.data {
                            info.killer_moves[safe_ply][1] = info.killer_moves[safe_ply][0];
                            info.killer_moves[safe_ply][0] = m;
                        }
                    }

                    // --- HISTORY HEURISTIC (with "gravity" and malus) ---
                    // Bonus/malus proportional to the square of the depth:
                    // a cutoff found close to the root (high new_depth) is
                    // a much stronger signal than one found at the bottom
                    // of the tree, and quadratic growth reflects that
                    // without needing hand-calibrated weights. `board.turno`
                    // at this point has already been restored by the
                    // unmake (`board.annulla_mossa` just above) to the
                    // color that actually played `m`.
                    let bonus = new_depth * new_depth;
                    let side = board.turno.indice();
                    update_history_gravity(&sh.history[side][m.da()][m.a()], bonus, HISTORY_MAX);

                    // Malus for quiet moves tried BEFORE `m` at this same
                    // node, which therefore did NOT cause the cutoff: a
                    // signal complementary to the bonus, idea taken from
                    // Viridithas (Rust engine). Without this, history
                    // learns only from successes, never from failed
                    // attempts — a much poorer signal. `m` itself is the
                    // last element of `quiets_tried` (just added above),
                    // so we exclude it from the range.
                    for &tried in &quiets_tried[..quiets_tried_count.saturating_sub(1)] {
                        update_history_gravity(&sh.history[side][tried.da()][tried.a()], -bonus, HISTORY_MAX);
                    }

                    // --- COUNTER-MOVE HEURISTIC ---
                    // We register `m` as a response to `prev_move` only if
                    // a previous move really existed (not at the root, not
                    // after a null move): `board` here has already been
                    // restored by `annulla_mossa` to the state BEFORE `m`,
                    // i.e. exactly the state in which `prev_move` had just
                    // been played, so `pezzo_in(prev_move.a())` is still
                    // valid.
                    if !prev_move.is_null() {
                        let piece_idx = board.pezzo_in(prev_move.a()).unwrap_or(0);
                        info.counter_moves[piece_idx][prev_move.a()] = m;
                    }
                } else if m.is_cattura() {
                    // --- CAPTURE HISTORY (with "gravity" and malus) ---
                    // Same mechanism as the quiet-move history, applied to
                    // captures: today in `movegen.rs` they are ordered
                    // only via static SEE + MVV-LVA, with no learning from
                    // what actually happens in the search. Indexed by
                    // attacking piece, destination square and captured
                    // piece. En passant is a special case: the captured
                    // piece is not on the destination square (`m.a()`),
                    // but is always a pawn by definition of the move.
                    let bonus = new_depth * new_depth;
                    let attacker = board.pezzo_in(m.da()).unwrap_or(0);
                    let captured = if m.move_flag() == crate::board::MoveFlag::EnPassant {
                        0
                    } else {
                        board.pezzo_in(m.a()).unwrap_or(0)
                    };
                    update_history_gravity(&sh.capture_history[attacker][m.a()][captured], bonus, CAPTURE_HISTORY_MAX);

                    for &tried in &captures_tried[..captures_tried_count.saturating_sub(1)] {
                        let tried_attacker = board.pezzo_in(tried.da()).unwrap_or(0);
                        let tried_captured = if tried.move_flag() == crate::board::MoveFlag::EnPassant {
                            0
                        } else {
                            board.pezzo_in(tried.a()).unwrap_or(0)
                        };
                        update_history_gravity(&sh.capture_history[tried_attacker][tried.a()][tried_captured], -bonus, CAPTURE_HISTORY_MAX);
                    }
                }
                tt.store(board.hash, depth, ply as i32, beta, Bound::Beta, m);
                return beta;
            }
        }
    }

    let best_move_to_store = if pv_line.len > 0 { pv_line.moves[0] } else { Mossa::null() };
    tt.store(board.hash, depth, ply as i32, best_val, flag, best_move_to_store);

    best_val
}

fn quiescence(
    board: &mut Scacchiera,
    mut alpha: i32,
    beta: i32,
    ply: i32,
    info: &mut SearchInfo,
    tt: &TranspositionTable,
    sh: &SharedHistory,
    z: &ZobristKeys,
    nnue: Option<&LunaNNUE>,
    params: &EvalParams
) -> i32 {
    // Unlike negamax, quiescence can recurse arbitrarily deep through a
    // long forced-capture chain (common in simplified endgames) WITHOUT
    // ever returning to a negamax node — the only place that previously
    // called check_time(). On a pure "go nodes N" search with no external
    // wall-clock supervisor (e.g. a standalone annotator script, unlike
    // self-play under cutechess-cli which enforces its own per-move
    // deadline), that meant the node/time budget was read but never
    // refreshed once inside quiescence, so a long capture sequence could
    // run for the full hard_limit (up to 600s under "go nodes" with no
    // time info) or effectively hang. Same bail-out convention as negamax.
    if info.check_time() { return 0; }
    info.nodes += 1;
    info.publish_nodes();

    // --- PLY CAP (safety net, not a search change) ---
    // negamax already refuses to recurse past MAX_PLY (see the `ply >=
    // MAX_PLY - 1` guard right before it hands off to quiescence), but
    // quiescence itself had no such limit: a sufficiently long chain of
    // forced captures (the kind of thing simplified endgames produce) could
    // in principle recurse past MAX_PLY from inside quiescence alone,
    // without ever passing back through negamax's own check. In practice
    // this is not known to happen -- the gate below (bench-suite node
    // identity) exists specifically to confirm this patch changes NOTHING
    // observable in ordinary play, not to fix an observed bug. Checked
    // BEFORE the in-check branch below: this is a universal safety net,
    // not conditioned on check status.
    if ply >= MAX_PLY as i32 {
        return eval(board, nnue, params);
    }

    // --- CHECK EVASIONS ---
    // A side in check cannot "stand pat": declining to move is not a legal
    // option, so stand_pat must never be used as a lower bound here. The
    // only legal replies may be quiet (a king step, a block, an
    // interposition) rather than a capture, so the usual
    // captures/promotions-only filter below would silently search zero
    // moves at a node that actually has legal replies. `genera_mosse_legali`
    // (full legality, not the pseudo-legal capture filter used in the
    // non-check path) is the correct generator here; if it returns empty,
    // this is checkmate, same convention as negamax's own no-legal-move
    // branch (`-MATE_SCORE + ply`, ply-relative to this search's root, not
    // to the absolute game ply — see the FIX comment on that branch in
    // negamax for why the distinction matters). No TT probe/store in this
    // branch: the check-evasion patch never used the TT, and this merge
    // does not add that on top of it -- `tt` is only threaded through the
    // recursive call below because the function signature now requires it
    // (plumbing for the sibling patch merged below, not a behaviour change
    // here).
    if board.in_scacco() {
        let legal_moves = board.genera_mosse_legali(z);
        if legal_moves.is_empty() {
            return -MATE_SCORE + ply;
        }

        let mut moves = legal_moves;
        crate::movegen::ordina_mosse(moves.as_mut_slice(), board, Mossa::null(), &[Mossa::null(); 2], &sh.history, Mossa::null(), &sh.capture_history);

        for m in moves {
            // Already verified legal by genera_mosse_legali: esegui_mossa
            // here (this time WITH the real nnue, unlike the throwaway
            // legality check inside genera_mosse_legali itself) cannot
            // return false.
            board.esegui_mossa(&m, z, nnue, Some(tt));
            let score = -quiescence(board, -beta, -alpha, ply + 1, info, tt, sh, z, nnue, params);
            board.annulla_mossa(&m, z, nnue);

            if score >= beta { return beta; }
            if score > alpha { alpha = score; }
        }
        return alpha;
    }

    // --- TRANSPOSITION TABLE PROBE ---
    // Quiescence revisits the same tactical positions through different
    // capture orders very often (the same square can be the target of
    // several different attackers, explored in different sequences); a
    // hit here skips move generation/ordering and the whole exchange
    // entirely. Depth is always 0 (quiescence has no depth of its own),
    // so any entry already in the table — whether stored by an earlier
    // qsearch visit or inherited from a negamax node that transposed into
    // this same position — is always "deep enough" for another qsearch
    // probe. `ply` (threaded through from negamax, unlike before) is only
    // needed for the mate-score ply-rebasing `score_to_tt`/`score_from_tt`
    // already do for negamax; ordinary quiescence scores are unaffected
    // by it. Only reached for a side NOT in check: the branch above already
    // returned for the in-check case.
    if let Some(entry) = tt.probe(board.hash, 0, ply, alpha, beta) {
        return entry;
    }
    let tt_move = tt.get_move(board.hash);

    let original_alpha = alpha;

    // NNUE if available, otherwise PST (see eval() above)
    let stand_pat = eval(board, nnue, params);
    if stand_pat >= beta {
        tt.store(board.hash, 0, ply, beta, Bound::Beta, Mossa::null());
        return beta;
    }

    // --- DELTA PRUNING (global, over the entire node) ---
    // If even capturing the highest-value piece possible (a Queen) with
    // an additional safety margin cannot get us close to alpha, the
    // whole position is unrecoverable: we avoid generating/ordering moves
    // and bail out immediately. No TT store here: this is a bound on
    // stand_pat's own neighbourhood, not a searched result worth caching.
    if stand_pat + Pezzo::Regina.valore() + DELTA_MARGIN < alpha {
        return alpha;
    }

    if stand_pat > alpha { alpha = stand_pat; }

    // OPTIMIZATION (Point 1 - Quiescence): generate only pseudo-legal
    // captures/promotions directly (no make/unmake, no re_in_scacco,
    // and no quiet moves ever written then discarded -- see
    // `movegen::genera_mosse_catture_promozioni`, same set/order as the
    // previous generate-then-retain, verified by a dedicated test),
    // before any legality test.
    let mut moves = board.genera_mosse_catture_promozioni();

    // The history heuristic concerns only quiet moves: here `moves` is
    // already filtered to captures/promotions, so its contribution in
    // `score_move` will never be reached for these elements. We still
    // pass the real table (instead of a dummy one) so as not to introduce
    // a second parameter type just for this call site. `tt_move`, when
    // present, is now used to try the TT's own best move first, same as
    // in negamax.
    crate::movegen::ordina_mosse(moves.as_mut_slice(), board, tt_move, &[Mossa::null(); 2], &sh.history, Mossa::null(), &sh.capture_history);

    let mut best_move = Mossa::null();

    for m in moves {
        // --- SEE PRUNING (objectively losing captures) ---
        // A capture that loses material even in the best recapture
        // sequence for whoever plays it (see movegen::see, which
        // simulates the entire exchange, not just the first
        // attacker/victim pair like MVV-LVA) cannot improve the position
        // at a quiescence node: we discard it WITHOUT executing
        // make/unmake, regardless of stand_pat/alpha — a more precise
        // filter, and almost always more aggressive, than the delta
        // pruning below, which in fact handles the same kind of cases
        // only crudely (the victim's value, not the whole exchange).
        // Promotions are excluded for the same reason as delta pruning:
        // the gain of a new Queen can be part of a combination that is
        // worth trying anyway.
        if !m.is_promozione() && see(board, &m) < 0 {
            continue;
        }

        // --- DELTA PRUNING (per single move) ---
        // If even in the best case (we capture the largest possible piece
        // on this square, a "zero-cost" blow) the resulting score would
        // still stay below alpha by a safety margin, the move cannot
        // change the outcome of the node: we discard it WITHOUT executing
        // make/unmake, which is exactly the cost we want to avoid.
        // Promotions are excluded from pruning because the material gain
        // (new Queen) can drastically alter the evaluation compared to a
        // simple capture on the destination square.
        if !m.is_promozione() {
            let gain = captured_piece_value(board, &m);
            if stand_pat + gain + DELTA_MARGIN < alpha {
                continue;
            }
        }

        // Per-move legality test: esegui_mossa already performs the
        // unmake internally if the move turns out to be illegal (see
        // board.rs::annulla_mossa_veloce), so in that branch
        // annulla_mossa must NEVER be called explicitly.
        if board.esegui_mossa(&m, z, nnue, Some(tt)) {
            let score = -quiescence(board, -beta, -alpha, ply + 1, info, tt, sh, z, nnue, params);
            board.annulla_mossa(&m, z, nnue);

            if score >= beta {
                tt.store(board.hash, 0, ply, beta, Bound::Beta, m);
                return beta;
            }
            if score > alpha {
                alpha = score;
                best_move = m;
            }
        }
    }

    let flag = if alpha > original_alpha { Bound::Exact } else { Bound::Alpha };
    tt.store(board.hash, 0, ply, alpha, flag, best_move);
    alpha
}

#[cfg(test)]
mod soft_limit_tests {
    use super::soft_limit_di;

    // Esperimento 06: always 60%, no exception below 500ms. 501*60/100=300
    // by integer truncation (not 300.6), same as 500*60/100.
    #[test]
    fn always_sixty_percent_no_exception_below_500ms() {
        assert_eq!(soft_limit_di(50), 30);
        assert_eq!(soft_limit_di(100), 60);
        assert_eq!(soft_limit_di(500), 300);
        assert_eq!(soft_limit_di(501), 300);
        assert_eq!(soft_limit_di(1000), 600);
    }
}

#[cfg(test)]
mod ply_cap_tests {
    use super::*;
    use crate::zobrist::ZobristKeys;
    use crate::evaluation::EvalParams;

    // A position with one clearly profitable, undefended capture available
    // (White bishop e4 takes the undefended black pawn d5). Chosen
    // specifically so the two tests below can tell "the cap fired" apart
    // from "there was nothing to search anyway" by the RETURNED VALUE
    // alone: if the cap is bypassed, quiescence must find the capture and
    // return a score visibly better than the raw static eval; if the cap
    // fires, it returns the raw static eval unconditionally, ignoring the
    // capture entirely.
    const CAPTURE_AVAILABLE_FEN: &str = "4k3/8/8/3p4/4B3/8/8/4K3 w - - 0 1";

    /// The cap must fire at ply == MAX_PLY: even with a profitable capture
    /// sitting right there, quiescence must return the PLAIN static eval,
    /// not search it.
    #[test]
    fn ply_cap_fires_exactly_at_max_ply_and_ignores_the_available_capture() {
        let z = ZobristKeys::default();
        let params = EvalParams::default();
        let mut board = Scacchiera::from_fen(CAPTURE_AVAILABLE_FEN, &z);
        let sh = SharedHistory::new();
        let mut info = SearchInfo::new(5000, 1);
        let tt = crate::tt::TranspositionTable::new(1);

        let score = quiescence(&mut board, -INFINITY, INFINITY, MAX_PLY as i32, &mut info, &tt, &sh, &z, None, &params);
        let static_eval = eval(&board, None, &params);

        assert_eq!(score, static_eval, "ply cap did not return the plain static eval (it searched the capture instead)");
    }

    /// One ply below the cap, the SAME position must be searched normally:
    /// the available capture must be found, giving a score clearly better
    /// than the raw static eval (not just "didn't crash"). The exact margin
    /// isn't asserted -- only that it is a real, pawn-sized improvement,
    /// which the raw eval cannot produce on its own.
    #[test]
    fn ply_cap_does_not_fire_one_ply_below_and_the_capture_is_found() {
        let z = ZobristKeys::default();
        let params = EvalParams::default();
        let mut board = Scacchiera::from_fen(CAPTURE_AVAILABLE_FEN, &z);
        let sh = SharedHistory::new();
        let mut info = SearchInfo::new(5000, 1);
        let tt = crate::tt::TranspositionTable::new(1);

        let score = quiescence(&mut board, -INFINITY, INFINITY, MAX_PLY as i32 - 1, &mut info, &tt, &sh, &z, None, &params);
        let static_eval = eval(&board, None, &params);

        assert!(
            score > static_eval + 50,
            "ply cap fired one ply too early: expected the capture to be found (score well above static eval {static_eval}), got {score}"
        );
    }
}

#[cfg(test)]
mod mate_tests {
    use super::*;
    use crate::zobrist::ZobristKeys;
    use crate::tt::TranspositionTable;
    use crate::evaluation::EvalParams;

    /// Direct verification of the `board.ply` -> `ply` fix: the same
    /// forced checkmate position (the classic "reversed Fool's Mate",
    /// 1.f3 e5 2.g4 Qh4#, here right before the final move) must be
    /// recognized as such — a score whose magnitude exceeds
    /// MATE_THRESHOLD — both at the start of the game (`board.ply = 0`)
    /// and while simulating an already long game (`board.ply` beyond
    /// MAX_PLY, never reset by `Scacchiera::from_fen`, which always
    /// starts from 0: here we force it by hand to replicate what happens
    /// after dozens of real moves). Before the fix, the second case would
    /// have returned a score "close to zero" (still large, but below the
    /// threshold) instead of a score recognized as mate.
    #[test]
    fn mate_score_independent_from_absolute_game_ply() {
        let z = ZobristKeys::default();
        let params = EvalParams::default();

        for &simulated_ply in &[0u32, 100u32] {
            let mut board = Scacchiera::from_fen(
                "rnbqkbnr/pppp1ppp/8/4p3/6P1/5P2/PPPPP2P/RNBQKBNR b KQkq - 0 2",
                &z,
            );
            board.ply = simulated_ply;

            let mut tt = TranspositionTable::new(16);
            let mut info = SearchInfo::new(5000, 3);
            let sh = SharedHistory::new();
            let (best_move, score, _depth) = iterative_deepening(&mut board, &mut info, &mut tt, &sh, &z, None, &params, 1, true);

            assert_eq!(best_move.to_uci(), "d8h4", "mossa di matto non trovata (ply simulato = {})", simulated_ply);
            assert!(
                is_mate_score(score),
                "punteggio {} non riconosciuto come matto con ply simulato = {}",
                score, simulated_ply
            );
        }
    }

    /// Regression test for the check-evasion patch: a quiescence leaf where
    /// the side to move is in check, has NO capture available, and has NO
    /// legal move at all (checkmate) must be recognized as mate. Before
    /// this patch, `quiescence`'s capture/promotion-only filter would leave
    /// `moves` empty regardless of whether legal (quiet) replies existed,
    /// and the function would simply return `stand_pat` — never checking
    /// `in_scacco()` at all, so a checkmate reached exactly at the
    /// depth-0/qsearch boundary was invisible to it.
    #[test]
    fn quiescence_detects_checkmate_with_no_captures_available() {
        let z = ZobristKeys::default();
        let params = EvalParams::default();
        let mut board = Scacchiera::from_fen(
            "rnbqkbnr/pppp1ppp/8/4p3/6P1/5P2/PPPPP2P/RNBQKBNR b KQkq - 0 2",
            &z,
        );
        // Play the mating move (Qd8-h4#) to reach the actual checkmate
        // position: White to move, in check, no legal reply.
        let mating_move = board.genera_mosse_legali(&z).into_iter()
            .find(|m| m.to_uci() == "d8h4")
            .expect("Qd8-h4 must be a legal move in this position");
        board.esegui_mossa(&mating_move, &z, None, None);

        let sh = SharedHistory::new();
        let mut info = SearchInfo::new(5000, 1);
        let tt = TranspositionTable::new(1);
        let score = quiescence(&mut board, -INFINITY, INFINITY, 0, &mut info, &tt, &sh, &z, None, &params);

        assert!(is_mate_score(score), "checkmate at a qsearch leaf not recognized, score={score}");
        assert_eq!(score, -MATE_SCORE, "expected mate score at ply 0, got {score}");
    }
}

#[cfg(test)]
mod node_count_tests {
    use super::*;

    fn search_threads(threads: usize, depth: i32) -> (u64, u64, Vec<u64>) {
        let z = ZobristKeys::default();
        let params = EvalParams::default();
        let tt = TranspositionTable::new(16);
        let sh = SharedHistory::new();
        let counters = Arc::new(NodeCounters::new(threads));
        let fen = "8/5pk1/6p1/8/1P6/P4PKP/8/8 w - - 0 40";
        let per_thread: Vec<u64> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..threads).map(|t| {
                let (tt, sh, z, params) = (&tt, &sh, &z, &params);
                let counters = Arc::clone(&counters);
                scope.spawn(move || {
                    let mut board = Scacchiera::from_fen(fen, z);
                    let mut info = SearchInfo::new(600_000, depth);
                    info.counters = Some(counters);
                    info.thread_id = t;
                    let start_depth = if t == 0 { 1 } else { 2 };
                    iterative_deepening(&mut board, &mut info, tt, sh, z, None, params, start_depth, false);
                    info.nodes
                })
            }).collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let exact_sum: u64 = per_thread.iter().sum();
        (exact_sum, counters.total(), per_thread)
    }

    #[test]
    fn reported_total_equals_sum_of_threads_after_search() {
        for threads in [1usize, 2, 4] {
            let (exact_sum, published, per_thread) = search_threads(threads, 8);
            assert!(exact_sum > 0);
            assert_eq!(published, exact_sum, "threads={threads} per-thread={per_thread:?}");
        }
    }
}

#[cfg(test)]
mod coldstart_gate {
    use super::*;
    use crate::zobrist::ZobristKeys;
    use crate::tt::TranspositionTable;
    use crate::evaluation::EvalParams;

    /// Regression gate for the magic-bitboard cold-start fix (see attacks.rs): the very
    /// first real search of a process must not take meaningfully longer than its own
    /// hard_limit. 1.1x, not 1.0x, to leave room for ordinary scheduling noise -- this is
    /// NOT the same tolerance as a time-loss-safety margin, it exists only to catch a
    /// regression back to a multi-second one-time setup cost hiding inside the first
    /// search's reported time, which is exactly what this gate would have caught before the
    /// fix (measured 3.4x-5x overshoot, see BENCHMARKS.md). Calls `init_attack_tables()`
    /// explicitly first (same as main.rs does, before the UCI loop starts) rather than
    /// relying on test execution order to have warmed it already.
    #[test]
    fn first_search_of_a_fresh_init_stays_within_1_1x_hard_limit() {
        crate::attacks::init_attack_tables();

        let z = ZobristKeys::default();
        let params = EvalParams::default();
        let mut board = Scacchiera::from_fen(
            "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1", &z,
        );
        let tt = TranspositionTable::new(64);
        let sh = SharedHistory::new();
        let hard_limit: u128 = 480; // matches movetime at wtime=10000, winc=100, 10+0.1
        let mut info = SearchInfo::new(hard_limit, 64);

        let start = std::time::Instant::now();
        let _ = iterative_deepening(&mut board, &mut info, &tt, &sh, &z, None, &params, 1, false);
        let used = start.elapsed().as_millis();

        assert!(
            used <= hard_limit * 11 / 10,
            "first search took {used}ms, more than 1.1x its own hard_limit ({hard_limit}ms) -- \
             likely a cold-start regression (see attacks.rs's magic-bitboard fix)"
        );
    }
}

