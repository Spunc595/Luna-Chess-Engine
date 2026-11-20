use crate::board::Mossa;
use crate::search::MATE_THRESHOLD;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Bound {
    Exact = 1,
    Alpha = 2, // Upper Bound
    Beta = 3,  // Lower Bound
}

#[derive(Clone, Copy, Debug)]
pub struct TTEntry {
    pub score: i32,
    pub move_data: u16, // We only store the move's raw data
    pub depth: u8,
    pub bound: u8,      // Bound converted to u8 for compactness
}

/// Packs (score, move_data, depth, bound, generation) into a single u64:
/// bits 0-15 move_data, 16-23 depth, 24-31 bound, 32-39 generation, 40-63
/// score (24 bits, two's complement — Luna's scores stay within roughly
/// +/-50_000 (`INFINITY`/`MATE_SCORE` in search.rs), comfortably inside a
/// 24-bit signed range of +/-8_388_608). Byte-aligned on purpose: no bit
/// squeezed further than it needs to be, since all five fields fit
/// exactly in 64 bits at these widths with no contention.
#[inline(always)]
fn pack_data(score: i32, move_data: u16, depth: u8, bound: u8, generation: u8) -> u64 {
    let score_bits = (score as i64 as u64) & 0xFF_FFFF;
    (score_bits << 40)
        | ((generation as u64) << 32)
        | ((bound as u64) << 24)
        | ((depth as u64) << 16)
        | (move_data as u64)
}

/// Inverse of `pack_data`. The score's sign-extension trick: shift the
/// 24-bit field all the way to the top of a 64-bit word (so its own sign
/// bit lands on bit 63), then arithmetic-shift back down by the same
/// amount — the shift right replicates bit 63 into every vacated high
/// bit, which is exactly two's-complement sign extension.
#[inline(always)]
fn unpack_data(data: u64) -> (i32, u16, u8, u8, u8) {
    let move_data = (data & 0xFFFF) as u16;
    let depth = ((data >> 16) & 0xFF) as u8;
    let bound = ((data >> 24) & 0xFF) as u8;
    let generation = ((data >> 32) & 0xFF) as u8;
    let score_bits = (data >> 40) & 0xFF_FFFF;
    let score = ((score_bits << 40) as i64 >> 40) as i32;
    (score, move_data, depth, bound, generation)
}

/// One lock-free bucket. Physically stores `key_xor = key ^ data` and
/// `data` (packed via `pack_data`/`unpack_data` above) in two separate
/// atomics — the classic two-word XOR trick used by Stockfish and most
/// lock-free chess engine transposition tables. A read recomputes `key_xor
/// ^ data` and compares it to the key being searched for: a mismatch —
/// including one caused by another thread's store landing mid-write,
/// between this read's two atomic loads — is simply treated as a miss,
/// never as corrupted data. No locks, no blocking; a torn read costs a
/// cache miss, never incorrect search behavior.
struct Bucket {
    key_xor: AtomicU64,
    data: AtomicU64,
}

pub struct TranspositionTable {
    entries: Vec<Bucket>,
    mask: usize,
    generation: u8,
}

fn real_size_for(mb_size: usize) -> usize {
    let size = (mb_size * 1024 * 1024) / std::mem::size_of::<Bucket>();
    let mut real_size = 1;
    // `real_size * 2 <= size`, not `real_size <= size`: for any power-
    // of-two `size` (the common case — Hash is usually given in
    // round MB values), the old `<=` condition kept doubling one step
    // past `size` itself, silently allocating double the requested
    // Hash every time.
    while real_size * 2 <= size { real_size *= 2; }
    real_size
}

impl TranspositionTable {
    pub fn new(mb_size: usize) -> Self {
        let real_size = real_size_for(mb_size);
        TranspositionTable {
            // `vec![Bucket {...}; n]` isn't available: atomics deliberately
            // don't implement `Clone` (that would defeat their purpose).
            entries: (0..real_size)
                .map(|_| Bucket { key_xor: AtomicU64::new(0), data: AtomicU64::new(0) })
                .collect(),
            mask: real_size - 1,
            generation: 1,
        }
    }

    /// Fallible counterpart to `new`, for the UCI `setoption Hash` path: a
    /// tournament GUI or mobile host can request more memory than the
    /// device actually has, and the default allocator aborts the whole
    /// process on an allocation failure it can't recover from — `new`
    /// would take the engine down mid-game with no chance to fall back to
    /// the table it already had. `try_reserve_exact` surfaces the failure
    /// as a normal `Err` instead, so the caller can just keep the current
    /// table and report the problem over UCI rather than crashing.
    pub fn try_new(mb_size: usize) -> Option<Self> {
        let real_size = real_size_for(mb_size);
        let mut entries: Vec<Bucket> = Vec::new();
        entries.try_reserve_exact(real_size).ok()?;
        entries.extend((0..real_size).map(|_| Bucket { key_xor: AtomicU64::new(0), data: AtomicU64::new(0) }));
        Some(TranspositionTable { entries, mask: real_size - 1, generation: 1 })
    }

    /// Advances the generation counter: call once per "go", before the
    /// search starts. Without this, `store`'s `old_generation != self.generation`
    /// replacement branch never fires — every entry is written under the
    /// same generation value the table was constructed with, so aging
    /// silently does nothing and only the depth-based replacement rule
    /// ever kicks in. Wraps past 255 back to 1, not 0: 0 is the value an
    /// empty (never-written) slot unpacks to, so a live generation must
    /// never collide with it.
    pub fn new_search(&mut self) {
        self.generation = if self.generation == u8::MAX { 1 } else { self.generation + 1 };
    }

    /// Hardware prefetch hint for the bucket `key` would land in. Issued
    /// right after a move's hash is fully known (see
    /// `Scacchiera::esegui_mossa`) so the cache-line fetch overlaps with
    /// the NNUE accumulator update that follows, instead of stalling the
    /// later `probe`/`store` call that actually reads it. A hint only:
    /// never changes which entry is read/written, only (at best) its
    /// latency -- `&self`, same lock-free table every search thread
    /// already shares. x86_64 uses `_mm_prefetch` (temporal, L1);
    /// aarch64 uses the `prfm` instruction via inline `asm!` (stable in
    /// Rust); any other target is a no-op (correctness never depends on
    /// this running).
    #[inline(always)]
    pub fn prefetch(&self, key: u64) {
        let idx = (key as usize) & self.mask;
        let addr = &self.entries[idx] as *const Bucket;
        #[cfg(target_arch = "x86_64")]
        unsafe {
            use std::arch::x86_64::{_mm_prefetch, _MM_HINT_T0};
            _mm_prefetch(addr as *const i8, _MM_HINT_T0);
        }
        #[cfg(target_arch = "aarch64")]
        unsafe {
            std::arch::asm!("prfm pldl1keep, [{0}]", in(reg) addr, options(nostack, preserves_flags, readonly));
        }
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        {
            let _ = addr;
        }
    }

    pub fn clear(&mut self) {
        for bucket in &self.entries {
            bucket.key_xor.store(0, Ordering::Relaxed);
            bucket.data.store(0, Ordering::Relaxed);
        }
        self.generation = 1;
    }

    /// Converts a mate score from "distance to mate from the current
    /// search ply" (the convention negamax operates in) to a ply-
    /// independent form safe to store in the TT: the same physical
    /// position can be reached again at a DIFFERENT ply (a different move
    /// order to get there), so a mate score tied to "this many plies from
    /// THIS particular root" would silently misreport the mate distance
    /// on a later hit from a different ply. Standard technique, same as
    /// Stockfish's `value_to_tt`.
    #[inline(always)]
    fn score_to_tt(score: i32, ply: i32) -> i32 {
        if score >= MATE_THRESHOLD { score + ply }
        else if score <= -MATE_THRESHOLD { score - ply }
        else { score }
    }

    /// Inverse of `score_to_tt`: re-expresses a ply-independent TT score
    /// relative to the CURRENT node's ply (which may differ from the ply
    /// it was originally stored at).
    #[inline(always)]
    fn score_from_tt(score: i32, ply: i32) -> i32 {
        if score >= MATE_THRESHOLD { score - ply }
        else if score <= -MATE_THRESHOLD { score + ply }
        else { score }
    }

    /// Reads the entry at `key`'s bucket, only if the XOR check confirms
    /// it genuinely belongs to `key` (see `Bucket`'s doc comment above).
    #[inline(always)]
    fn read(&self, key: u64) -> Option<TTEntry> {
        let idx = (key as usize) & self.mask;
        let bucket = &self.entries[idx];
        let key_xor = bucket.key_xor.load(Ordering::Relaxed);
        let data = bucket.data.load(Ordering::Relaxed);
        if key_xor ^ data != key {
            return None;
        }
        let (score, move_data, depth, bound, _generation) = unpack_data(data);
        Some(TTEntry { score, move_data, depth, bound })
    }

    // Updated to accept search.rs's parameters
    // Returns Option<value> for cutoff
    pub fn probe(&self, key: u64, depth: i32, ply: i32, alpha: i32, beta: i32) -> Option<i32> {
        if let Some(entry) = self.read(key) {
            if entry.depth as i32 >= depth {
                let score = Self::score_from_tt(entry.score, ply);
                let bound = entry.bound;

                if bound == Bound::Exact as u8 {
                    return Some(score);
                }
                if bound == Bound::Alpha as u8 && score <= alpha {
                    return Some(score);
                }
                if bound == Bound::Beta as u8 && score >= beta {
                    return Some(score);
                }
            }
        }
        None
    }

    /// Esperimento 08: peeks at the entry for `key` regardless of its
    /// stored depth or of any alpha/beta cutoff condition (unlike
    /// `probe`), already converted to this node's ply convention. Used by
    /// `eval_potatura` (search.rs) to borrow a TT-backed score for the
    /// pruning heuristics even when the entry is not deep enough to
    /// produce a direct `probe` cutoff -- exactly the case where `probe`
    /// returns `None` and the caller falls through to the static eval.
    pub fn peek_score(&self, key: u64, ply: i32) -> Option<(i32, Bound)> {
        self.read(key).map(|entry| {
            let score = Self::score_from_tt(entry.score, ply);
            let bound = if entry.bound == Bound::Exact as u8 { Bound::Exact }
                else if entry.bound == Bound::Beta as u8 { Bound::Beta }
                else { Bound::Alpha };
            (score, bound)
        })
    }

    /// Diagnosi esplorativa esperimento 08 (analisi 4): come `peek_score`
    /// ma restituisce anche la profondita' della voce, per confrontarla
    /// con la profondita' del nodo corrente. Nessun uso nel percorso di
    /// ricerca -- solo strumentazione diagnostica dietro env var.
    pub fn peek_score_with_depth(&self, key: u64, ply: i32) -> Option<(i32, Bound, u8)> {
        self.read(key).map(|entry| {
            let score = Self::score_from_tt(entry.score, ply);
            let bound = if entry.bound == Bound::Exact as u8 { Bound::Exact }
                else if entry.bound == Bound::Beta as u8 { Bound::Beta }
                else { Bound::Alpha };
            (score, bound, entry.depth)
        })
    }

    // Helper method to retrieve the move (used for move ordering)
    pub fn get_move(&self, key: u64) -> Mossa {
        match self.read(key) {
            Some(entry) => Mossa::from_data(entry.move_data),
            None => Mossa::null(),
        }
    }

    // `&self`, not `&mut self`: the atomics give interior mutability,
    // which is exactly what lets multiple search threads share one
    // `&TranspositionTable` with no Mutex (see main.rs's "go" handler).
    pub fn store(&self, key: u64, depth: i32, ply: i32, score: i32, bound: Bound, best_move: Mossa) {
        let score = Self::score_to_tt(score, ply);
        let idx = (key as usize) & self.mask;
        let bucket = &self.entries[idx];

        // Raw peek at whatever is physically in this slot right now, NOT
        // gated on it actually belonging to `key` (faithful to the
        // original struct-based version, which read `entry.move_data`
        // unconditionally too) — two separate atomic loads, so in the rare
        // case another thread stores to this exact bucket in between, the
        // replacement-policy decision below or the preserved `move_data`
        // can be based on a torn combination. Benign: the worst case is a
        // slightly suboptimal replacement choice or a stale kept move,
        // never a crash or a corrupted read (same "accept rare statistical
        // dirtiness" tradeoff already made for the shared history tables).
        let old_data = bucket.data.load(Ordering::Relaxed);
        let old_key_xor = bucket.key_xor.load(Ordering::Relaxed);
        let old_key = old_key_xor ^ old_data;
        let (_, old_move_data, old_depth, _, old_generation) = unpack_data(old_data);

        // Simple replacement policy: greater depth or different generation
        if old_key != key || depth as u8 >= old_depth || old_generation != self.generation {
            let move_data = if !best_move.is_null() { best_move.data } else { old_move_data };
            let data = pack_data(score, move_data, depth as u8, bound as u8, self.generation);
            bucket.key_xor.store(key ^ data, Ordering::Relaxed);
            bucket.data.store(data, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod pack_tests {
    use super::*;

    #[test]
    fn pack_unpack_round_trip() {
        let cases: [(i32, u16, u8, u8, u8); 7] = [
            (0, 0, 0, 0, 0),
            (1, 1, 1, 1, 1),
            (-1, 0xFFFF, 255, 3, 255),
            (50_000, 0x1234, 64, Bound::Beta as u8, 200),
            (-50_000, 0xABCD, 64, Bound::Alpha as u8, 1),
            (49_000, 0, 0, Bound::Exact as u8, 0), // MATE_SCORE-adjacent
            (-49_000, u16::MAX, 200, 3, 128), // near a generation wraparound
        ];
        for (score, move_data, depth, bound, generation) in cases {
            let packed = pack_data(score, move_data, depth, bound, generation);
            let (s, m, d, b, g) = unpack_data(packed);
            assert_eq!(s, score, "score round-trip failed for {:?}", (score, move_data, depth, bound, generation));
            assert_eq!(m, move_data);
            assert_eq!(d, depth);
            assert_eq!(b, bound);
            assert_eq!(g, generation);
        }
    }

    #[test]
    fn store_and_probe_round_trip() {
        let tt = TranspositionTable::new(1);
        let key = 0x1234_5678_9ABC_DEF0u64;
        tt.store(key, 5, 3, -1234, Bound::Exact, Mossa::null());
        assert_eq!(tt.probe(key, 5, 3, -50_000, 50_000), Some(-1234));
        assert_eq!(tt.probe(key.wrapping_add(1), 5, 3, -50_000, 50_000), None);
    }

    /// Esperimento 08, analisi 4 ("verifica con un test che il punteggio
    /// usato sia nella prospettiva del lato al tratto e normalizzato come
    /// la sonda TT"): `peek_score`/`peek_score_with_depth` devono
    /// restituire ESATTAMENTE lo stesso punteggio di `probe` quando
    /// quest'ultima produce un cutoff per lo stesso bound/ply -- stessa
    /// convenzione negamax (prospettiva del lato al tratto in QUESTA
    /// posizione), stessa normalizzazione di matto (`score_from_tt`,
    /// stesso ply di lettura). Se `peek_score` avesse un segno invertito
    /// o un ply non corretto, questo test fallirebbe.
    #[test]
    fn peek_score_concorda_con_probe_su_valore_e_prospettiva() {
        let tt = TranspositionTable::new(1);
        let key = 0xAAAA_BBBB_CCCC_DDDDu64;
        // Esatto, memorizzato a ply 2 con un punteggio di matto (D=3 ply
        // dalla posizione memorizzata): la convenzione negamax vuole lo
        // stesso segno (positivo = buono per chi muove IN QUESTA
        // posizione) sia per `probe` sia per `peek_score`.
        let mate_score_at_store = crate::search::MATE_SCORE - 3;
        tt.store(key, 10, 2, mate_score_at_store, Bound::Exact, Mossa::null());

        // Letto allo STESSO ply di scrittura: probe e peek devono coincidere.
        let probed = tt.probe(key, 10, 2, -50_000, 50_000).unwrap();
        let (peeked, bound, depth) = tt.peek_score_with_depth(key, 2).unwrap();
        assert_eq!(peeked, probed, "peek_score diverge da probe allo stesso ply");
        assert_eq!(bound, Bound::Exact);
        assert_eq!(depth, 10);

        // Letto a un ply DIVERSO (5): la distanza di matto dalla posizione
        // (3 ply) deve restare la stessa, quindi il punteggio ri-basato
        // deve valere MATE_SCORE - 3 anche qui -- non MATE_SCORE - 3 preso
        // a caso: e' la stessa identita' che garantisce `probe`.
        let probed_ply5 = tt.probe(key, 10, 5, -50_000, 50_000).unwrap();
        let (peeked_ply5, _, _) = tt.peek_score_with_depth(key, 5).unwrap();
        assert_eq!(peeked_ply5, probed_ply5, "peek_score diverge da probe a un ply diverso da quello di scrittura");
        // d (distanza di matto dalla POSIZIONE, invariante) = 3 - ply_store(2) = 1:
        // letto a ply_probe=5, il punteggio corretto e' MATE_SCORE-(ply_probe+d) = MATE_SCORE-6,
        // non MATE_SCORE-3 (quello sarebbe ply-INDIPENDENTE sbagliato: confonderebbe
        // d con la distanza assoluta dalla radice usata solo allo store).
        assert_eq!(peeked_ply5, crate::search::MATE_SCORE - 6);

        // Un limite inferiore (Beta) negativo: la prospettiva (segno) deve
        // restare quella del lato al tratto nella posizione memorizzata,
        // non invertita.
        let key2 = 0x1111_2222_3333_4444u64;
        tt.store(key2, 4, 0, -250, Bound::Beta, Mossa::null());
        let (peeked2, bound2, _) = tt.peek_score_with_depth(key2, 0).unwrap();
        assert_eq!(peeked2, -250, "il segno del punteggio e' stato invertito rispetto alla prospettiva memorizzata");
        assert_eq!(bound2, Bound::Beta);
    }

    /// A mate score stored at one ply must come back correctly re-based
    /// when probed from a DIFFERENT ply (the whole point of `score_to_tt`/
    /// `score_from_tt`): the intrinsic "plies to mate from this exact
    /// position" (D=2 here) is what must survive unchanged; the score's
    /// numeric value relative to the root necessarily differs depending
    /// on which ply the position is reached at (reaching the same good
    /// position sooner means the mate itself lands sooner too).
    #[test]
    fn mate_score_rebased_across_ply() {
        let tt = TranspositionTable::new(1);
        let key = 0xDEAD_BEEF_0000_0001u64;

        // D=2: "mate in 2 plies from this position". At the node that
        // found it, ply=10, negamax's own convention makes the raw score
        // MATE_SCORE - (ply + D).
        let ply_at_store = 10;
        let d = 2;
        let raw_score_at_store = crate::search::MATE_SCORE - (ply_at_store + d);
        tt.store(key, 1, ply_at_store, raw_score_at_store, Bound::Exact, Mossa::null());

        // Probed from a different ply (say the same position is reached
        // sooner via a transposition): must reflect the SAME D, re-based
        // to the new ply, i.e. MATE_SCORE - (new_ply + D).
        let ply_at_probe = 4;
        let got = tt.probe(key, 1, ply_at_probe, -50_000, 50_000).unwrap();
        assert_eq!(got, crate::search::MATE_SCORE - (ply_at_probe + d));

        // Probed back at the original ply, it must round-trip exactly.
        let got_at_original_ply = tt.probe(key, 1, ply_at_store, -50_000, 50_000).unwrap();
        assert_eq!(got_at_original_ply, raw_score_at_store);
    }

    /// `new_search()` must actually change what `store` sees as "the
    /// current generation" — otherwise the generation-mismatch branch in
    /// `store` (`old_generation != self.generation`) can never fire and
    /// aging silently does nothing (the bug this test guards against).
    #[test]
    fn new_search_advances_generation_and_enables_aging() {
        let mut tt = TranspositionTable::new(1);
        let key = 0xC0FF_EE00_0000_0001u64;

        // Deep entry stored under generation 1.
        tt.store(key, 10, 0, 100, Bound::Exact, Mossa::null());
        assert_eq!(tt.probe(key, 10, 0, -50_000, 50_000), Some(100));

        // A same-generation, SHALLOWER store must be rejected (depth-based
        // replacement only) -- sanity check that this test's setup
        // actually exercises the branch it claims to.
        tt.store(key, 3, 0, 200, Bound::Exact, Mossa::null());
        assert_eq!(tt.probe(key, 10, 0, -50_000, 50_000), Some(100));

        // Advance to a new generation: a shallower store must now be
        // ACCEPTED purely because the generation differs, even though
        // depth alone would have rejected it above.
        tt.new_search();
        tt.store(key, 3, 0, 300, Bound::Exact, Mossa::null());
        assert_eq!(tt.probe(key, 3, 0, -50_000, 50_000), Some(300));
    }

    /// Generation must wrap past `u8::MAX` back to 1, not 0: 0 is what an
    /// empty slot's packed data unpacks to, so a live generation value
    /// colliding with it would make `store`'s "same generation" check
    /// treat a genuinely-old entry as current.
    #[test]
    fn generation_wraps_to_one_not_zero() {
        let mut tt = TranspositionTable::new(1);
        for _ in 0..300 {
            tt.new_search();
        }
        assert_ne!(tt.generation, 0);
    }
}
