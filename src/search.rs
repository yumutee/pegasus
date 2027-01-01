//! Choosing guesses.
//!
//! The cost of a set of candidates is the total number of guesses needed to
//! find each of them in turn, so the average is `cost / set.len()`.

use crate::game::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::*};
use std::sync::Mutex;

/// A strategy: what to guess, then where to go for each feedback.
#[derive(Clone, Debug)]
pub struct Tree {
    pub guess: Code,
    pub next: Vec<(usize, Tree)>,
}

#[derive(Clone)]
pub struct Policy {
    /// Expected cost by set size, used only to rank guesses.
    pub rank: Vec<u64>,
    /// Sets up to this size are solved exactly.
    pub exact: usize,
    /// For larger sets, how many top-ranked guesses to try at turn 2, 3, 4...
    pub width: Vec<usize>,
}

impl Policy {
    /// Textbook maximum entropy: maximising entropy is the same as minimising
    /// the sum of n * log2(n) over the groups.
    pub fn entropy() -> Self {
        let rank = (0..=CODES).map(|n| fixed(n as f64 * (n.max(1) as f64).log2())).collect();
        Policy { rank, exact: 0, width: vec![1] }
    }

    /// Ranks by estimated cost instead, looks ahead, and finishes exactly.
    pub fn lookahead(exact: usize, width: Vec<usize>) -> Self {
        Policy { rank: cost_estimate(), exact, width }
    }
}

/// Fixed point keeps sums independent of their order, so ties are real ties.
fn fixed(x: f64) -> u64 {
    (x * (1u64 << 32) as f64).round() as u64
}

/// Average guesses per code for sets of various sizes, measured on finished
/// strategies. Sizes in between are interpolated on a log scale.
const PER_CODE: [(f64, f64); 27] = [
    (1.0, 1.0), (2.0, 1.5), (3.0, 1.69), (4.0, 1.805), (5.0, 1.876), (6.0, 1.926), (7.0, 1.964),
    (8.0, 1.995), (10.0, 2.042), (12.0, 2.1), (14.0, 2.155), (17.0, 2.25), (20.0, 2.32),
    (27.0, 2.46), (34.0, 2.57), (48.0, 2.71), (72.0, 2.84), (107.0, 2.985), (158.0, 3.14),
    (245.0, 3.32), (372.0, 3.49), (545.0, 3.64), (838.0, 3.8), (1980.0, 4.2), (3450.0, 4.42),
    (6000.0, 4.64), (32768.0, 5.47),
];

fn cost_estimate() -> Vec<u64> {
    let per_code = |n: f64| {
        let i = PER_CODE.partition_point(|p| p.0 < n).max(1);
        let ((x0, y0), (x1, y1)) = (PER_CODE[i - 1], PER_CODE[i]);
        y0 + (y1 - y0) * (n / x0).ln() / (x1 / x0).ln()
    };
    std::iter::once(0).chain((1..=CODES).map(|n| fixed(n as f64 * per_code(n as f64)))).collect()
}

/// The least any set of n could cost: 1 code found by the first guess, at most
/// 19 by the second, at most 19 * 19 by the third, and so on.
fn lower_bounds() -> Vec<u32> {
    let mut out = vec![0];
    let (mut depth, mut room, mut width, mut cost) = (1, 1, 1, 0);
    for _ in 0..CODES {
        if room == 0 {
            depth += 1;
            width *= 19;
            room = width;
        }
        cost += depth;
        room -= 1;
        out.push(cost);
    }
    out
}

pub struct Solver<'a> {
    t: &'a Tables,
    policy: &'a Policy,
    lower: &'a [u32],
    /// What one more code adds to the rank and lower bound of a small group.
    step: Vec<(u64, u32)>,
    /// Set hash -> (cost, guess), or (proven lower bound, NONE).
    memo: HashMap<u128, (u32, u32), std::hash::BuildHasherDefault<Passthrough>>,
}

const NONE: u32 = u32::MAX;

struct Choice {
    rank: u64,
    outsider: bool,
    guess: Code,
    floor: u32,
}

impl<'a> Solver<'a> {
    fn new(t: &'a Tables, policy: &'a Policy, lower: &'a [u32]) -> Self {
        let step = (0..64).map(|k| (policy.rank[k + 1] - policy.rank[k], lower[k + 1] - lower[k]));
        Solver { t, policy, lower, step: step.collect(), memo: HashMap::default() }
    }

    /// Scores every useful guess for `set`, best-ranked first, and keeps the
    /// top `keep`. Guesses that cannot finish below `limit` are dropped.
    fn options(&self, set: &[Cand], syms: &[Sym], mut limit: u32, keep: usize) -> Vec<Choice> {
        let n = set.len() as u32;
        let mut out = vec![];
        let mut bins = [0u32; 64];
        for &guess in self.t.guesses(set, syms).iter() {
            let (mut rank, mut floor, mut largest) = (0, n, 0);
            if n < 64 {
                // Small sets: update the sums as each group grows.
                self.t.each_feedback(guess, set, |fb| {
                    let k = &mut bins[fb];
                    rank += self.step[*k as usize].0;
                    floor += self.step[*k as usize].1;
                    *k += 1;
                    largest = largest.max(*k);
                });
                let hit = bins[WIN];
                self.t.each_feedback(guess, set, |fb| bins[fb] = 0);
                bins[WIN] = hit;
            } else {
                self.t.each_feedback(guess, set, |fb| bins[fb] += 1);
                let hit = bins[WIN];
                for k in &mut bins {
                    rank += self.policy.rank[*k as usize];
                    floor += self.lower[*k as usize];
                    largest = largest.max(*k);
                    *k = 0;
                }
                bins[WIN] = hit;
            }
            // The winning group is already solved, so it costs nothing more.
            let hit = std::mem::take(&mut bins[WIN]);
            if hit == 1 {
                rank -= self.policy.rank[1];
                floor -= 1;
            }
            if largest < n && floor < limit {
                // Rounding hides the last bits, where equal sums can differ.
                let rank = (rank + (1 << 11)) >> 12;
                out.push(Choice { rank, outsider: hit == 0, guess, floor });
                if largest <= 2 && keep == usize::MAX {
                    // Groups of one or two are settled, so this cost is exact
                    // and only strictly better guesses still matter. `choose`
                    // has ruled out 2n - 1 for small sets, so 2n is optimal.
                    limit = floor;
                    if n <= 20 && floor == 2 * n {
                        return out.pop().into_iter().collect();
                    }
                }
            }
        }
        let key = |o: &Choice| (o.rank, o.outsider, o.guess);
        if keep == 1 {
            return out.into_iter().min_by_key(key).into_iter().collect();
        }
        out.sort_unstable_by_key(key);
        if keep < out.len() {
            // Guesses that cut the set the same way are interchangeable.
            let mut seen = std::collections::HashSet::new();
            out.retain(|o| seen.len() < keep && seen.insert(self.shape(o.guess, set)));
        }
        out
    }

    /// A hash of how `guess` groups the set, whatever the feedbacks are.
    fn shape(&self, guess: Code, set: &[Cand]) -> u128 {
        let mut first = [0u32; FEEDBACKS];
        let mut h = Hash::new();
        for (i, &c) in set.iter().enumerate() {
            let fb = self.t.feedback(guess, c);
            if first[fb] == 0 {
                first[fb] = i as u32 + 1;
            }
            h.add(if fb == WIN { 0 } else { first[fb] });
        }
        h.0
    }

    fn width(&self, n: usize, turn: usize) -> usize {
        if n <= self.policy.exact {
            return usize::MAX;
        }
        let w = &self.policy.width;
        w[(turn - 2).min(w.len() - 1)]
    }

    /// The cost of `set` under the policy if it is below `limit`; otherwise
    /// some value that is at least `limit`.
    fn cost(&mut self, set: &[Cand], syms: &[Sym], turn: usize, limit: u32) -> u32 {
        let n = set.len();
        if n <= 2 {
            return [0, 1, 3][n];
        }
        if self.lower[n] >= limit {
            return limit;
        }
        let key = hash_set(set);
        if let Some(&(c, g)) = self.memo.get(&key) {
            if g != NONE || c >= limit {
                return c;
            }
        }
        let (cost, guess) = self.choose(set, syms, turn, limit);
        self.memo.insert(key, (cost, guess));
        cost
    }

    fn choose(&mut self, set: &[Cand], syms: &[Sym], turn: usize, limit: u32) -> (u32, u32) {
        let n = set.len();
        // Nothing beats a candidate that tells all the others apart.
        if n <= 20 && self.policy.exact > 0 {
            for &c in set {
                let (mut seen, mut clash) = (0u64, false);
                self.t.each_feedback(code_of(c), set, |fb| {
                    clash |= seen >> fb & 1 == 1;
                    seen |= 1 << fb;
                });
                if !clash {
                    return (2 * n as u32 - 1, code_of(c) as u32);
                }
            }
        }
        let options = self.options(set, syms, limit, self.width(n, turn));
        let mut best = (limit, NONE);
        for o in options {
            if o.floor < best.0 {
                let c = self.try_guess(set, syms, turn, &o, best.0);
                if c < best.0 {
                    best = (c, o.guess as u32);
                }
            }
        }
        best
    }

    fn try_guess(&mut self, set: &[Cand], syms: &[Sym], turn: usize, o: &Choice, limit: u32) -> u32 {
        let syms = Sym::keep(syms, o.guess, set);
        let mut parts = self.t.split(o.guess, set);
        parts.sort_by_key(|(_, p)| std::cmp::Reverse(p.len()));
        let mut total = o.floor;
        for (fb, part) in parts {
            if fb != WIN {
                let low = self.lower[part.len()];
                total += self.cost(&part, &syms, turn + 1, limit - (total - low)) - low;
                if total >= limit {
                    return limit;
                }
            }
        }
        total
    }

    /// Reads the chosen strategy back out of the memo.
    fn tree(&self, set: &[Cand]) -> Tree {
        let guess = match set.len() {
            1 | 2 => code_of(set[0]),
            _ => self.memo[&hash_set(set)].1 as Code,
        };
        self.tree_from(guess, set)
    }

    fn tree_from(&self, guess: Code, set: &[Cand]) -> Tree {
        let parts = self.t.split(guess, set);
        let next = parts.iter().filter(|(fb, _)| *fb != WIN).map(|(fb, p)| (*fb, self.tree(p)));
        Tree { guess, next: next.collect() }
    }
}

/// Builds a complete strategy that starts with `opening`, using all cores.
///
/// One job is one second guess tried on one first answer. Jobs share nothing
/// but the best cost so far, so the result does not depend on thread timing.
pub fn build(t: &Tables, policy: &Policy, opening: Code, progress: bool) -> Tree {
    let lower = lower_bounds();
    let syms = Sym::fixing(opening);
    let parts: Vec<_> = t.split(opening, &t.cands).into_iter().filter(|p| p.0 != WIN).collect();
    let mut jobs = vec![];
    {
        let s = Solver::new(t, policy, &lower);
        for (i, (_, set)) in parts.iter().enumerate() {
            let options = match set.len() {
                1 | 2 => vec![],
                n => s.options(set, &syms, u32::MAX, s.width(n, 2)),
            };
            jobs.extend(options.into_iter().enumerate().map(|(rank, o)| (rank, i, o)));
        }
    }
    // Best-ranked guesses first, so that later ones are cut off early.
    jobs.sort_by_key(|j| (j.0, std::cmp::Reverse(parts[j.1].1.len())));

    let best: Vec<AtomicU32> = parts.iter().map(|_| AtomicU32::new(u32::MAX - 1)).collect();
    let found: Vec<Mutex<Option<(u32, usize, Tree)>>> = parts.iter().map(|_| Mutex::new(None)).collect();
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..std::thread::available_parallelism().map_or(1, |n| n.get()) {
            scope.spawn(|| loop {
                let j = next.fetch_add(1, Relaxed);
                let Some((rank, i, o)) = jobs.get(j) else { break };
                let set = &parts[*i].1;
                let mut s = Solver::new(t, policy, &lower);
                // "+ 1" lets ties through; they are settled by rank below.
                let limit = best[*i].load(Relaxed) + 1;
                if o.floor < limit {
                    let c = s.try_guess(set, &syms, 2, o, limit);
                    if c < limit {
                        best[*i].fetch_min(c, Relaxed);
                        let mut slot = found[*i].lock().unwrap();
                        if slot.as_ref().map_or(true, |f| (c, *rank) < (f.0, f.1)) {
                            *slot = Some((c, *rank, s.tree_from(o.guess, set)));
                        }
                    }
                }
                if progress && (j + 1) % 20 == 0 {
                    eprint!("\r  {} of {} second guesses tried", j + 1, jobs.len());
                }
            });
        }
    });
    if progress {
        eprintln!();
    }
    let s = Solver::new(t, policy, &lower);
    let next = parts.iter().zip(found).map(|((fb, set), slot)| {
        (*fb, slot.into_inner().unwrap().map_or_else(|| s.tree(set), |f| f.2))
    });
    Tree { guess: opening, next: next.collect() }
}

struct Hash(u128);

impl Hash {
    fn new() -> Self {
        Hash(0x9e37_79b9_7f4a_7c15_f39c_c060_5ced_c835)
    }
    #[inline]
    fn add(&mut self, x: u32) {
        let h = (self.0 ^ x as u128).wrapping_mul(0xda94_2042_e4dd_58b5_a0b4_28db_9e6c_3a4f);
        self.0 = h ^ h >> 67;
    }
}

fn hash_set(set: &[Cand]) -> u128 {
    let mut h = Hash::new();
    set.iter().for_each(|&c| h.add(c));
    h.0
}

/// The keys are already hashes, so the map can use them as they are.
#[derive(Default)]
struct Passthrough(u64);

impl std::hash::Hasher for Passthrough {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, _: &[u8]) {
        unreachable!()
    }
    fn write_u128(&mut self, x: u128) {
        self.0 = x as u64;
    }
}
