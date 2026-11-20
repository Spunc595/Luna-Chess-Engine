mod board;
mod movegen;
mod attacks;
mod zobrist;
mod nnue;
mod evaluation;
mod search;
mod tt;
mod book;

use std::io::{self, BufRead, Write};
use std::thread::{self, JoinHandle};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use crate::board::{Scacchiera, Colore, Mossa};
use crate::zobrist::get_zobrist_keys;
use crate::nnue::LunaNNUE;
use crate::evaluation::EvalParams;
use crate::search::{iterative_deepening, NodeCounters, SearchInfo, SharedHistory, MAX_PLY};
use crate::tt::TranspositionTable;
use crate::book::OpeningBook;

/// Path of `luna.nnue` next to the EXECUTABLE, not the process's working
/// directory. A UCI GUI/wrapper (e.g. lichess-bot) can launch the engine
/// from any folder: a plain relative path ("luna.nnue") would be resolved
/// against that working directory, not against the folder where the file
/// actually is, which the user always places next to the binary. If for
/// any reason the executable's path cannot be determined, we fall back to
/// the plain relative name (previous behavior), not to a fatal error.
fn nnue_path_next_to_exe() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("luna.nnue")))
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "luna.nnue".to_string())
}

/// Same fix as `nnue_path_next_to_exe`, for `book.bin`: a plain relative
/// path resolves against the process's working directory, which a UCI
/// GUI/wrapper can launch the engine from anywhere in, not necessarily
/// the folder the book file was actually placed in next to the binary.
fn book_path_next_to_exe() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("book.bin")))
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "book.bin".to_string())
}

/// Blocks until a still-running `go` search thread (if any) has actually
/// finished, signalling it to stop first. Every command that needs
/// exclusive access to `s`/`tt`/etc. (a new "go", "position", "setoption",
/// "ucinewgame", "quit") calls this first. When the previous search already
/// finished on its own (the normal case: no "stop" was sent, the thread
/// printed "bestmove" and returned), `handle.join()` here returns
/// immediately — this is not a blocking wait in that case, just cleanup.
fn join_pending(search_state: &mut Option<(JoinHandle<()>, Arc<AtomicBool>)>) {
    if let Some((handle, stop_flag)) = search_state.take() {
        stop_flag.store(true, Ordering::Relaxed);
        let _ = handle.join();
    }
}

/// UCI "Move Overhead" default (ms): the fixed safety margin subtracted from the remaining
/// clock before 4.1.1, now a configurable option (see "setoption name Move Overhead" below).
/// The unit test module below checks against this same constant, not a separate literal, so
/// that changing this default without updating the test's own frozen `old_formula` (which
/// hardcodes the historical value `50` on purpose, as the thing being compared against) is
/// caught as a test failure rather than silently changing what "default" means.
const DEFAULT_MOVE_OVERHEAD: u128 = 50;
/// Declared UCI max for "Move Overhead" ("option name Move Overhead ... max 5000" below).
/// Unlike Hash/Threads, this option's declared range IS enforced in code: there is no real
/// resource limit (unlike Hash's allocation) or internal floor need (unlike Threads' own
/// `.max(1)`) to lean on instead, so without this clamp any value a GUI sends would be
/// accepted as-is. Hash and Threads are intentionally left exactly as they were.
const MAX_MOVE_OVERHEAD: u128 = 5000;

/// Clamps a raw "setoption name Move Overhead value N" to the declared UCI range [0, 5000].
/// The lower bound is automatic (`u128` cannot be negative); only the upper bound needs
/// enforcing. Pure and separately unit-tested (Gate for Modifica 1's clamp requirement).
fn clamp_move_overhead(n: u128) -> u128 {
    n.min(MAX_MOVE_OVERHEAD)
}

/// Pure move-time calculation for the "go wtime/btime [movestogo N]" case: own remaining
/// time `t`, own increment `inc`, optional moves-to-go, and the configured move overhead
/// (ms reserved against network/GUI latency -- UCI "Move Overhead" option). Extracted
/// verbatim from the inline calculation that used to hardcode the overhead to 50; the
/// formula itself is unchanged.
fn compute_clock_movetime(t: u128, inc: u128, movestogo: Option<u128>, overhead: u128) -> u128 {
    // Classic rated-tournament clocks (e.g. "40/90"-style TCEC controls) send "movestogo N":
    // divide by N+1, not N, so this move's estimate leaves one move's worth of safety margin
    // even if the actual time control boundary lands a move early (a GUI/arbiter rounding
    // difference). With no "movestogo" (increment-only or sudden death, the common case for
    // engine-engine and online play) fall back to the original fixed t/25 fraction.
    let base = match movestogo {
        Some(mtg) if mtg > 0 => t / (mtg + 1),
        _ => t / 25,
    };
    // 80% of the increment, not 100%: a margin against network latency (the increment gets
    // credited AFTER the move is sent, not before). The final cap still guarantees we never
    // plan to think longer than the time actually left on the clock minus the overhead, even
    // in edge cases with a small `t` and a proportionally large increment.
    let inc_contribution = inc * 8 / 10;
    (base + inc_contribution).min(t.saturating_sub(overhead)).max(1)
}

fn main() {
    // Force the magic-bitboard/attack tables to build now, not lazily on
    // whichever call touches them first (previously the engine's very
    // first search, silently absorbing ~636ms of one-time setup into that
    // search's own reported time).
    attacks::init_attack_tables();

    let z = get_zobrist_keys();
    let nnue_path = nnue_path_next_to_exe();
    println!("info string Looking for NNUE at: {}", nnue_path);
    // External file takes priority if present and valid (e.g. to try a
    // different/updated net without recompiling); the network embedded in
    // the binary (see nnue.rs) is always available as a guaranteed
    // fallback, unconditionally — no feature flag needed, unlike the old
    // ~21MB HalfKP net this replaced, which was too large to embed by
    // default. This permanently removes the "external NNUE file wasn't
    // placed correctly next to the executable" failure class, without
    // requiring anyone to opt in — very likely the cause of a previous
    // MCEC tournament result with zero wins.
    let mut nnue = LunaNNUE::load(&nnue_path);
    if nnue.is_none() {
        println!("info string External NNUE not found or invalid, falling back to the network embedded in the binary.");
        nnue = LunaNNUE::load_embedded();
    }
    if nnue.is_none() {
        println!("info string NNUE not loaded: '{}' not found or not compatible (using classic PST evaluation).", nnue_path);
    }
    // Wrapped in Arc once loading is done and never mutated again: a "go"
    // search now runs on its own thread (to let "stop" interrupt it — see
    // below), and `thread::spawn` needs 'static, owned/shared data rather
    // than a borrow of a local. `(*nnue).as_ref()` gets back the
    // `Option<&LunaNNUE>` the rest of the code expects.
    let nnue: Arc<Option<LunaNNUE>> = Arc::new(nnue);

    // Same reasoning as `nnue` above: shared across the search thread via Arc.
    let params: Arc<EvalParams> = Arc::new(EvalParams::default());

    let book_path = book_path_next_to_exe();
    let mut book = OpeningBook::load(&book_path);
    match book {
        Some(_) => println!("info string Book: Active and loaded!"),
        None => println!("info string Book: '{}' not found.", book_path),
    }

    let mut tt_size: usize = 256;
    let mut tt = Arc::new(TranspositionTable::new(tt_size));
    // Quiet-move/capture history, shared by reference across every search
    // thread (see search.rs::SharedHistory's doc comment): owned once,
    // here, like `tt`, and cleared alongside it on "ucinewgame". Wrapped in
    // Arc for the same "go" runs on its own thread" reason as `nnue`/
    // `params` above; `clear()` only needs `&self` (it's atomics
    // internally), so sharing it this way never requires exclusive access.
    let shared_history = Arc::new(SharedHistory::new());
    // Lazy SMP thread count, default 1 (single-threaded, unchanged
    // behavior unless a UCI GUI/wrapper explicitly asks for more via
    // "setoption name Threads value N").
    let mut num_threads: usize = 1;
    // "setoption name UseNNUE value false" (see the "uci"/"setoption"
    // handlers below): forces classical PST evaluation regardless of
    // whether a network is loaded. Defaults to true — unchanged behavior
    // for every existing UCI caller that never sets this option.
    let mut use_nnue: bool = true;
    // "setoption name Move Overhead value N" (see the "uci"/"setoption" handlers below):
    // ms reserved against network/GUI latency, subtracted from the remaining clock before
    // planning a move's time budget (see `compute_clock_movetime`). Defaults to the same
    // 50ms that was previously hardcoded -- unchanged behavior for any caller that never
    // sets this option.
    let mut move_overhead: u128 = DEFAULT_MOVE_OVERHEAD;
    // "setoption name Exp07Instrument value true" (Esperimento 07, Fase A,
    // docs/experiments/07-iterazione-interrotta.md): sola misura, di
    // default false -- unchanged behavior for every existing caller.
    let mut exp07_instrument: bool = false;
    let mut s = Scacchiera::new_iniziale(z);
    s.refresh_nnue((*nnue).as_ref());

    // The currently running "go" search, if any: its thread handle plus
    // the flag used to ask it to stop early (UCI "stop"). `None` whenever
    // the engine is idle. See `join_pending` above.
    let mut search_state: Option<(JoinHandle<()>, Arc<AtomicBool>)> = None;

    println!("info string Luna CE v4.2.0");
    io::stdout().flush().unwrap();

    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        // A stdin I/O error (closed pipe, invalid encoding) used to
        // `unwrap()` here and take the whole engine process down mid-game
        // — an automatic loss on time instead of a recoverable hiccup.
        // Skip the malformed line and keep the UCI loop alive instead.
        let line = match line {
            Ok(l) => l,
            Err(_) => continue,
        };
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.is_empty() { continue; }

        match parts[0] {
            "uci" => {
                println!("id name Luna CE v4.2.0");
                println!("id author Daniele Marpino");
                println!("option name Hash type spin default 256 min 1 max 512");
                println!("option name Threads type spin default 1 min 1 max 64");
                println!("option name Move Overhead type spin default {} min 0 max {}", DEFAULT_MOVE_OVERHEAD, MAX_MOVE_OVERHEAD);
                // Runtime toggle for NNUE evaluation, independent of whether
                // a network actually loaded. Needed because the embedded
                // net (see nnue.rs) always loads successfully unless its
                // bytes are corrupt: "no external NNUE file" is no longer a
                // way to force classical-only evaluation. Self-play used to
                // train a TCEC-compliant net needs exactly that — labels
                // must come from Luna's own search, seeded from classical
                // PST evaluation, not from a net trained on non-compliant
                // data — so this needs an explicit, provable switch rather
                // than an implicit fallback.
                println!("option name UseNNUE type check default true");
                // Esperimento 07, Fase A (docs/experiments/07-iterazione-interrotta.md):
                // sola misura, disattivata di default. Nessun caller esistente che non
                // la imposta esplicitamente vede alcun cambiamento di comportamento.
                println!("option name Exp07Instrument type check default false");
                println!("uciok");
            }
            "isready" => println!("readyok"),
            "stop" => {
                // Non-blocking: just raise the flag and go straight back to
                // reading stdin, as UCI expects "stop" to be acknowledged
                // immediately. The search thread checks this flag on every
                // node (see SearchInfo::check_time), notices it within a
                // node or two, prints "bestmove" itself and exits — the
                // actual join/cleanup happens lazily, in `join_pending`,
                // the next time a command needs exclusive access.
                if let Some((_, stop_flag)) = &search_state {
                    stop_flag.store(true, Ordering::Relaxed);
                }
            }
            "ucinewgame" => {
                // A search from the previous game must be fully stopped
                // and joined before touching `tt`/`shared_history`: both
                // are shared with that thread via Arc, and `tt.clear()`
                // needs exclusive (`&mut`) access.
                join_pending(&mut search_state);
                // Clear the Transposition Table: without this, entries from
                // a completely different game (positions, scores, stored
                // moves) remain in the table and get queried in the new
                // game too. With a 64-bit hash an actual collision is
                // astronomically unlikely, but it's still wasted memory and
                // poor hygiene between consecutive games (the normal case
                // on lichess-bot, which sends "ucinewgame" before every new
                // game). Killer moves and the history heuristic instead
                // live in `SearchInfo`, recreated from scratch on every
                // "go": no need to touch them here.
                match Arc::get_mut(&mut tt) {
                    Some(tt_mut) => tt_mut.clear(),
                    // `join_pending` just joined the only other possible
                    // owner of this Arc, so this should never trigger in
                    // practice; kept as a safe fallback (a fresh empty
                    // table of the same size) rather than risk aliasing.
                    None => tt = Arc::new(TranspositionTable::new(tt_size)),
                }
                shared_history.clear();
            }
            "setoption" => {
                if parts.len() >= 5 && parts[2] == "Hash" {
                    if let Ok(new_size) = parts[4].parse::<usize>() {
                        join_pending(&mut search_state);
                        match TranspositionTable::try_new(new_size) {
                            Some(new_tt) => { tt = Arc::new(new_tt); tt_size = new_size; }
                            None => println!("info string Hash {} MB allocation failed, keeping previous table", new_size),
                        }
                    }
                } else if parts.len() >= 5 && parts[2] == "Threads" {
                    if let Ok(n) = parts[4].parse::<usize>() {
                        num_threads = n.max(1);
                    }
                } else if parts.len() >= 6 && parts[2] == "Move" && parts[3] == "Overhead" {
                    if let Ok(n) = parts[5].parse::<u128>() {
                        move_overhead = clamp_move_overhead(n);
                    }
                } else if parts.len() >= 5 && parts[2] == "UseNNUE" {
                    join_pending(&mut search_state);
                    use_nnue = parts[4] == "true";
                    // Explicit, greppable proof this took effect — not
                    // inferred from silence. A preflight check (or the
                    // shard manifest) can point at this exact line instead
                    // of assuming the option was honored.
                    if use_nnue {
                        println!("info string UseNNUE=true — NNUE evaluation active (if a network is loaded)");
                    } else {
                        println!("info string UseNNUE=false — NNUE evaluation DISABLED, using classic PST evaluation only");
                    }
                    // Recompute from the (now classical-only, if disabled)
                    // evaluation source: the accumulator otherwise still
                    // reflects whatever was loaded at startup.
                    s.refresh_nnue(if use_nnue { (*nnue).as_ref() } else { None });
                } else if parts.len() >= 5 && parts[2] == "Exp07Instrument" {
                    exp07_instrument = parts[4] == "true";
                }
            }
            "position" => {
                join_pending(&mut search_state);
                if parts.len() > 1 {
                    if parts[1] == "startpos" {
                        s = Scacchiera::new_iniziale(z);
                    } else if parts[1] == "fen" {
                        let m_idx = parts.iter().position(|&p| p == "moves").unwrap_or(parts.len());
                        let fen_str = parts[2..m_idx].join(" ");
                        // A FEN that is not a chess position is refused and the
                        // previous position kept, never a panic: a malformed
                        // string (truncated FEN, missing king, ...) must not be
                        // able to kill the process, whatever produced it.
                        match Scacchiera::try_from_fen(&fen_str, z) {
                            Ok(board) => s = board,
                            Err(reason) => {
                                println!("info string invalid FEN, position unchanged: {}", reason);
                                continue;
                            }
                        }
                    }
                    // Full recompute only once for the new position; from
                    // here on esegui_mossa keeps the accumulator updated
                    // incrementally. Gated on `use_nnue`, same reasoning as
                    // the "setoption UseNNUE" handler above: with it
                    // disabled, the accumulator must never be fed real
                    // network weights, or a stray code path reading it
                    // directly (instead of going through `eval`/search's
                    // own use_nnue gate) would silently leak NNUE back in.
                    let nnue_ref = if use_nnue { (*nnue).as_ref() } else { None };
                    s.refresh_nnue(nnue_ref);
                    if let Some(m_idx) = parts.iter().position(|&p| p == "moves") {
                        for &m_str in &parts[m_idx + 1..] {
                            let moves = s.genera_mosse_legali(z);
                            for m in moves {
                                if m.to_uci() == m_str { s.esegui_mossa(&m, z, nnue_ref, None); break; }
                            }
                        }
                    }
                }
            }
            "go" => {
                // Any search left over from a previous "go" must be fully
                // stopped and joined first: only one search can own `s`'s
                // clone/threads at a time, and a compliant GUI always sends
                // "stop" (or waits for "bestmove") before the next "go"
                // anyway — this is just defensive cleanup for that case.
                join_pending(&mut search_state);

                // Advance the TT generation once per "go", so `store`'s
                // aging-based replacement (tt.rs) actually has two
                // different generation values to compare instead of
                // always comparing the constructor's value to itself.
                // Same `Arc::get_mut` access pattern as `clear()` above:
                // `join_pending` just joined the only other possible
                // owner of this Arc, so this is safe, uncontended
                // exclusive access.
                if let Some(tt_mut) = Arc::get_mut(&mut tt) {
                    tt_mut.new_search();
                }

                // Cleared before every search, not just on "ucinewgame":
                // matches the pre-multi-threading behavior (a fresh
                // `SearchInfo`, history included, was created on every
                // single "go"). Persisting history across moves within a
                // game is a DIFFERENT idea ("persist-heuristics") already
                // SPRT-tested on its own and found neutral — keeping that
                // variable out of this change avoids conflating "does
                // multi-threading help" with "does persisting history
                // across moves help", which would muddy the comparison.
                shared_history.clear();

                let mut mossa_trovata = false;
                if let Some(ref mut b) = book {
                    if let Some(book_move) = b.get_move(&mut s) {
                        println!("bestmove {}", book_move.to_uci());
                        mossa_trovata = true;
                    }
                }

                if !mossa_trovata {
                    // Default = MAX_PLY, not an arbitrary ply count: in a
                    // standard "go wtime/btime" command (the normal case
                    // for any UCI GUI/wrapper, incl. lichess-bot) the
                    // "depth" token never arrives, so this default value is
                    // to all effects the one always in use during a game.
                    // Setting it to a low number (like the previous 12)
                    // means stopping the search well before the assigned
                    // time is used up, wasting most of the budget: with
                    // MAX_PLY as the ceiling, it's the time-based stop
                    // logic in `iterative_deepening` (soft/hard limit,
                    // best-move stability) that really decides when to
                    // stop, exactly as it was always meant to do.
                    let mut depth = MAX_PLY as i32;
                    let mut own_time: Option<u128> = None;
                    let mut own_inc: u128 = 0;
                    let mut movetime_token: Option<u128> = None;
                    let mut nodes_token: Option<u64> = None;
                    // `depth` already defaults to MAX_PLY, so "absent" cannot be told
                    // from "assigned" by its value: a separate flag records that the
                    // command really carried a depth.
                    let mut depth_token_present = false;
                    let mut movestogo_token: Option<u128> = None;
                    // UCI "go infinite": search until "stop" (or the depth/
                    // node limit, if also given), never on a clock. Needs
                    // its own flag: it carries no value, so it would
                    // otherwise fall into the catch-all `_` branch below and
                    // be silently ignored, leaving `movetime` to default to
                    // the plain 5000 ms case as if no token had been given
                    // at all (see the movetime match below).
                    let mut infinite_token = false;

                    // First pass: we only collect the tokens, without
                    // computing `movetime` yet. Needed because winc/binc
                    // can arrive either before OR after wtime/btime in the
                    // "go" command (the order is not guaranteed by the UCI
                    // protocol), and the final calculation needs both
                    // together.
                    //
                    // FIX: the old loop advanced in fixed pairs
                    // (`step_by(2)`), assuming EVERY token is followed by a
                    // value. That's not true for UCI flags without an
                    // argument like "ponder" and "infinite": when they
                    // appear BEFORE wtime/btime (e.g. "go ponder wtime
                    // 205520 btime 15685 binc 2000", exactly the command a
                    // GUI/wrapper with pondering enabled sends), the bogus
                    // "ponder"+"wtime" pair was consumed together, then
                    // "205520"+"btime" as another pair, misaligning
                    // EVERYTHING else: wtime/btime/binc were no longer
                    // read, and it fell back to the hardcoded default of
                    // 5000ms, ignoring the real time on the clock. Now the
                    // index advances by 1 for valueless flags and by 2 only
                    // for recognized key-value pairs.
                    let mut i = 1;
                    while i < parts.len() {
                        let has_value = i + 1 < parts.len();
                        match parts[i] {
                            "wtime" if has_value => {
                                if s.turno == Colore::Bianco { own_time = parts[i + 1].parse().ok(); }
                                i += 2;
                            }
                            "btime" if has_value => {
                                if s.turno == Colore::Nero { own_time = parts[i + 1].parse().ok(); }
                                i += 2;
                            }
                            "winc" if has_value => {
                                if s.turno == Colore::Bianco { own_inc = parts[i + 1].parse().unwrap_or(0); }
                                i += 2;
                            }
                            "binc" if has_value => {
                                if s.turno == Colore::Nero { own_inc = parts[i + 1].parse().unwrap_or(0); }
                                i += 2;
                            }
                            "depth" if has_value => {
                                depth = parts[i + 1].parse().unwrap_or(MAX_PLY as i32);
                                depth_token_present = true;
                                i += 2;
                            }
                            "movetime" if has_value => {
                                movetime_token = parts[i + 1].parse().ok();
                                i += 2;
                            }
                            "nodes" if has_value => {
                                nodes_token = parts[i + 1].parse().ok();
                                i += 2;
                            }
                            "movestogo" if has_value => {
                                movestogo_token = parts[i + 1].parse().ok();
                                i += 2;
                            }
                            "infinite" => {
                                infinite_token = true;
                                i += 1;
                            }
                            // "ponder", "searchmoves <...>" and any
                            // unrecognized token: one token at a time,
                            // without consuming a nonexistent value.
                            _ => { i += 1; }
                        }
                    }

                    let movetime = if infinite_token {
                        // Not "5000 ms because no other token matched" (the
                        // pre-fix bug: this token used to fall into the
                        // catch-all `_` branch above and be silently
                        // dropped, so "go infinite" behaved exactly like a
                        // bare "go" with no clock info at all). A generous
                        // wall-clock ceiling, same idea as the "go nodes"/
                        // "go depth" safety net below: what actually ends
                        // the search is the "stop" command (checked every
                        // node via `stop_signal`, independent of this
                        // value) or, if also given, the depth/node limit —
                        // never this timer.
                        24 * 60 * 60 * 1000
                    } else {
                        match movetime_token {
                        // "go movetime N": explicit fixed budget, not
                        // touched by any wtime/winc calculation.
                        Some(mt) => mt,
                        None => match own_time {
                            Some(t) => compute_clock_movetime(t, own_inc, movestogo_token, move_overhead),
                            // "go nodes N" with no time info at all (the
                            // normal case for reproducible, node-capped
                            // self-play data generation): a generous
                            // wall-clock safety net, not the usual 5000ms
                            // default, so the node cap below is what
                            // actually decides when to stop, not an
                            // unrelated short timeout.
                            None if nodes_token.is_some() => 600_000,
                            // "go depth N" with no time info at all: UCI says "search N
                            // plies", so it must not carry a hidden time limit. With the
                            // usual 5000 ms default the search stopped (soft limit 3000 ms,
                            // hard limit 5000 ms) short of the requested depth and printed
                            // `bestmove` with no sign of it, making fixed-depth analysis and
                            // benchmarks depend on machine speed. Same safety-net treatment
                            // as "go nodes" above; "stop" still interrupts immediately.
                            None if depth_token_present => 600_000,
                            None => 5000,
                        },
                        }
                    };

                    // The search itself now runs on its own thread instead
                    // of blocking this UCI command loop: that's what lets
                    // "stop" (handled above) actually interrupt a search in
                    // progress instead of only being read after "bestmove"
                    // has already been printed. `thread::spawn` needs
                    // 'static data, hence the Arc clones below (all cheap:
                    // just refcount bumps, not deep copies) instead of the
                    // plain borrows `thread::scope` used before.
                    //
                    // NOTE: `iterative_deepening` already internally
                    // guarantees (see the fallback on best_move.is_null())
                    // that the returned move is legal — no redundant legal-
                    // move regeneration here (see the "uirs16HE" time-loss
                    // postmortem this avoided, previously noted here).
                    let stop_flag = Arc::new(AtomicBool::new(false));
                    let mut board_clone = s.clone();
                    let tt_arc = Arc::clone(&tt);
                    let sh_arc = Arc::clone(&shared_history);
                    // With UseNNUE disabled, hand the search thread a
                    // network-free Arc rather than gating each eval call:
                    // one decision here, made once per "go", instead of a
                    // use_nnue check that would need to be threaded through
                    // every downstream call site (and could be missed).
                    let nnue_arc: Arc<Option<LunaNNUE>> = if use_nnue { Arc::clone(&nnue) } else { Arc::new(None) };
                    let params_arc = Arc::clone(&params);
                    let stop_flag_thread = Arc::clone(&stop_flag);
                    let threads = num_threads;
                    let exp07_instrument_flag = exp07_instrument;

                    let handle = thread::spawn(move || {
                        let best_m = if threads <= 1 {
                            let mut info = SearchInfo::new(movetime, depth as i32);
                            info.max_nodes = nodes_token;
                            info.stop_signal = stop_flag_thread;
                            info.exp07_instrument = exp07_instrument_flag;
                            let (best_m, _score, _depth) = iterative_deepening(&mut board_clone, &mut info, &tt_arc, &sh_arc, z, (*nnue_arc).as_ref(), &params_arc, 1, true);
                            best_m
                        } else {
                            // Lazy SMP: every thread runs its own full
                            // iterative-deepening search of the SAME root
                            // position, cooperating only through the shared
                            // TT (tt.rs) and shared history (search.rs) —
                            // no work-splitting, no coordination beyond
                            // that. Each thread gets its own cloned
                            // `Scacchiera` and its own `SearchInfo` (killer
                            // moves, counter-moves, node count, timing all
                            // stay per-thread — see SharedHistory's doc
                            // comment in search.rs for why only history/
                            // capture_history are shared). Nested inside
                            // the outer spawned thread so the whole Lazy
                            // SMP fan-out still counts as a single unit the
                            // UCI loop can "stop" and join.
                            let nnue_ref = (*nnue_arc).as_ref();
                            let counters = Arc::new(NodeCounters::new(threads));
                            let counters_ref = &counters;
                            thread::scope(|scope| {
                                let handles: Vec<_> = (0..threads)
                                    .map(|thread_id| {
                                        let mut thread_board = board_clone.clone();
                                        let tt_ref = &tt_arc;
                                        let sh_ref = &sh_arc;
                                        let params_ref = &params_arc;
                                        let stop_ref = Arc::clone(&stop_flag_thread);
                                        scope.spawn(move || {
                                            let mut info = SearchInfo::new(movetime, depth as i32);
                                            info.max_nodes = nodes_token;
                                            info.stop_signal = stop_ref;
                                            info.counters = Some(Arc::clone(counters_ref));
                                            info.thread_id = thread_id;
                                            info.exp07_instrument = exp07_instrument_flag;
                                            // Diversity (round 1, kept simple):
                                            // secondary threads skip the depth-1
                                            // iteration, cheap and largely
                                            // redundant across threads anyway.
                                            // Only thread 0 prints "info depth"
                                            // lines, to avoid flooding the
                                            // GUI/wrapper with interleaved
                                            // output from several simultaneous
                                            // searches of the same "go".
                                            let start_depth = if thread_id == 0 { 1 } else { 2 };
                                            let report_info = thread_id == 0;
                                            iterative_deepening(&mut thread_board, &mut info, tt_ref, sh_ref, z, nnue_ref, params_ref, start_depth, report_info)
                                        })
                                    })
                                    .collect();

                                // Selection rule: the deepest completed result
                                // wins; ties favor thread 0 (searched every
                                // depth from 1, no skipped iterations). A
                                // depth-weighted majority vote across threads'
                                // PVs would be more robust but is an explicit
                                // round-2 refinement, not in this first version.
                                let results: Vec<(Mossa, i32, i32)> = handles.into_iter().map(|h| h.join().unwrap()).collect();
                                let best_idx = results.iter().enumerate()
                                    .max_by_key(|(idx, (_, _, reached_depth))| (*reached_depth, if *idx == 0 { 1 } else { 0 }))
                                    .map(|(idx, _)| idx)
                                    .unwrap_or(0);
                                results[best_idx].0
                            })
                        };
                        println!("bestmove {}", best_m.to_uci());
                        let _ = io::stdout().flush();
                    });
                    search_state = Some((handle, stop_flag));
                }
            }
            "quit" => {
                if let Some((_, stop_flag)) = &search_state {
                    stop_flag.store(true, Ordering::Relaxed);
                }
                break;
            }
            "eval" => {
                 // search::eval, not a direct call to NNUE/PST: this way
                 // the debug command reflects exactly what the search sees,
                 // not an intermediate stage. Gated on use_nnue for the
                 // same reason as everywhere else it's threaded through —
                 // this is also the preflight probe a self-play harness can
                 // use to prove UseNNUE=false actually changed the
                 // evaluation source (compare this output before/after).
                 let score = search::eval(&s, if use_nnue { (*nnue).as_ref() } else { None }, &params);
                 println!("Evaluation: {} cp (NNUE {})", score, if use_nnue { "active" } else { "disabled: classic PST" });
            }
            _ => {}
        }
        io::stdout().flush().unwrap();
    }
}

#[cfg(test)]
mod move_overhead_tests {
    use super::{clamp_move_overhead, compute_clock_movetime, DEFAULT_MOVE_OVERHEAD, MAX_MOVE_OVERHEAD};

    /// Frozen copy of the pre-4.1.1 formula (what `src/main.rs` computed inline before
    /// "Move Overhead" existed, with the overhead hardcoded to the literal `50`). Never
    /// edit this to "fix" a mismatch -- it exists only as the fixed point `compute_clock_
    /// movetime` must reproduce exactly when called with the historical default overhead.
    fn old_formula(t: u128, inc: u128, movestogo: Option<u128>) -> u128 {
        let base = match movestogo {
            Some(mtg) if mtg > 0 => t / (mtg + 1),
            _ => t / 25,
        };
        let inc_contribution = inc * 8 / 10;
        (base + inc_contribution).min(t.saturating_sub(50)).max(1)
    }

    /// Gate G1: wide grid, including t=0, t<50, t=50, huge increments, movestogo
    /// absent/present, and overhead 0/50/5000. At the default overhead the new function
    /// must match the frozen old formula on every single combination in the grid.
    #[test]
    fn matches_old_formula_at_default_overhead() {
        let times: [u128; 10] = [0, 1, 10, 49, 50, 51, 100, 1_000, 60_000, 7_200_000];
        let incs: [u128; 6] = [0, 1, 50, 2_000, 60_000, 10_000_000];
        let movestogos: [Option<u128>; 6] = [None, Some(0), Some(1), Some(5), Some(40), Some(100)];
        let overheads: [u128; 3] = [0, DEFAULT_MOVE_OVERHEAD, 5000];

        let mut checked_at_default = 0u64;
        for &t in &times {
            for &inc in &incs {
                for &mtg in &movestogos {
                    for &overhead in &overheads {
                        let new_val = compute_clock_movetime(t, inc, mtg, overhead);
                        if overhead == DEFAULT_MOVE_OVERHEAD {
                            let old_val = old_formula(t, inc, mtg);
                            assert_eq!(
                                new_val, old_val,
                                "mismatch at t={} inc={} movestogo={:?} overhead={}",
                                t, inc, mtg, overhead
                            );
                            checked_at_default += 1;
                        }
                    }
                }
            }
        }
        // Sanity: make sure the default-overhead branch above actually ran on the whole
        // grid, not silently on zero combinations (e.g. if DEFAULT_MOVE_OVERHEAD were
        // changed to a value absent from `overheads`).
        assert_eq!(checked_at_default, (times.len() * incs.len() * movestogos.len()) as u64);
    }

    /// The result is never 0 even when the clock/overhead math would otherwise produce it
    /// (t=0, or overhead >= t): `.max(1)` in the formula guarantees a search always gets at
    /// least 1ms, never a zero-or-negative budget.
    #[test]
    fn always_at_least_one_ms() {
        for &overhead in &[0u128, 50, 5000] {
            assert_eq!(compute_clock_movetime(0, 0, None, overhead), 1);
            assert_eq!(compute_clock_movetime(overhead, 0, None, overhead), 1);
        }
    }

    /// "setoption name Move Overhead value N": N is clamped to the declared [0, 5000] range
    /// (lower bound automatic via `u128`). This is specific to Move Overhead -- Hash and
    /// Threads are intentionally left exactly as they were, with no equivalent clamp.
    #[test]
    fn setoption_value_is_clamped_to_the_declared_range() {
        assert_eq!(clamp_move_overhead(0), 0);
        assert_eq!(clamp_move_overhead(50), 50);
        assert_eq!(clamp_move_overhead(MAX_MOVE_OVERHEAD), MAX_MOVE_OVERHEAD);
        assert_eq!(clamp_move_overhead(MAX_MOVE_OVERHEAD + 1), MAX_MOVE_OVERHEAD);
        assert_eq!(clamp_move_overhead(99_999), MAX_MOVE_OVERHEAD);
        assert_eq!(clamp_move_overhead(u128::MAX), MAX_MOVE_OVERHEAD);
    }
}