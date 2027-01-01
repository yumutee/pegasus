//! Codes, feedback and the symmetries of the board.
//!
//! A code is a `u16`: five 3-bit colours, position 1 in the highest bits, so
//! numeric order is the same as reading order ("11111" < "11112" < ...).

pub const PEGS: usize = 5;
pub const COLORS: usize = 8;
pub const CODES: usize = 1 << (3 * PEGS); // 8^5 = 32,768

/// Feedback is packed as `8 * (black + white) + black`.
pub const FEEDBACKS: usize = 48;
pub const WIN: usize = 8 * PEGS + PEGS;

/// Number of colour multisets: C(12, 5). Table rows are padded to a power of
/// two so that an index can be masked instead of bounds-checked.
const MULTISETS: usize = 792;
const ROW: usize = 1024;

pub type Code = u16;

#[inline]
pub fn digit(code: Code, pos: usize) -> usize {
    (code >> (3 * (PEGS - 1 - pos))) as usize & 7
}

pub fn from_digits(d: [usize; PEGS]) -> Code {
    d.iter().fold(0, |c, &x| c << 3 | x as Code)
}

/// Reads a code written with the digits 1 to 8, e.g. "11234".
pub fn parse_code(s: &str) -> Option<Code> {
    let mut d = [0; PEGS];
    let mut n = 0;
    for ch in s.chars().filter(|c| !c.is_whitespace()) {
        let v = ch.to_digit(10)? as usize;
        if n == PEGS || !(1..=COLORS).contains(&v) {
            return None;
        }
        d[n] = v - 1;
        n += 1;
    }
    (n == PEGS).then(|| from_digits(d))
}

pub fn show(code: Code) -> String {
    (0..PEGS).map(|p| (b'1' + digit(code, p) as u8) as char).collect()
}

/// Feedback straight from the rules. Slow; used to build and check the tables.
pub fn feedback_by_rules(guess: Code, secret: Code) -> (usize, usize) {
    let black = (0..PEGS).filter(|&p| digit(guess, p) == digit(secret, p)).count();
    let count = |code, c| (0..PEGS).filter(|&p| digit(code, p) == c).count();
    let common: usize = (0..COLORS).map(|c| count(guess, c).min(count(secret, c))).sum();
    (black, common - black)
}

pub fn pack(black: usize, white: usize) -> usize {
    8 * (black + white) + black
}

/// A candidate carries its code (low half) and its colour-multiset id (high
/// half), so scoring needs only two small lookups that stay in L1 cache.
pub type Cand = u32;

#[inline]
pub fn code_of(c: Cand) -> Code {
    c as Code
}

pub struct Tables {
    /// Number of blacks, indexed by `guess ^ secret`.
    black: Vec<u8>,
    /// `8 * common colours`, indexed by both multiset ids.
    common: Vec<u8>,
    pub cands: Vec<Cand>,
    /// For each set of usable colours, all the codes made from them, in order.
    lists: Vec<Vec<Code>>,
}

impl Tables {
    pub fn new() -> Self {
        let black = (0..CODES as Code)
            .map(|x| (0..PEGS).filter(|&p| digit(x, p) == 0).count() as u8)
            .collect();
        let mut ids = std::collections::HashMap::new();
        let mut sets: Vec<[u8; COLORS]> = vec![];
        let cands = (0..CODES as Code)
            .map(|c| {
                let mut m = [0u8; COLORS];
                (0..PEGS).for_each(|p| m[digit(c, p)] += 1);
                let id = *ids.entry(m).or_insert_with(|| {
                    sets.push(m);
                    sets.len() - 1
                });
                c as Cand | (id as Cand) << 16
            })
            .collect();
        assert_eq!(sets.len(), MULTISETS);
        let mut common = vec![0; MULTISETS * ROW];
        for (i, a) in sets.iter().enumerate() {
            for (j, b) in sets.iter().enumerate() {
                common[i * ROW + j] = 8 * a.iter().zip(b).map(|(x, y)| x.min(y)).sum::<u8>();
            }
        }
        let lists = (0..1usize << COLORS)
            .map(|mask| {
                (0..CODES as Code)
                    .filter(|&c| (0..PEGS).all(|p| mask >> digit(c, p) & 1 == 1))
                    .collect()
            })
            .collect();
        Tables { black, common, cands, lists }
    }

    #[inline]
    fn row(&self, guess: Code) -> &[u8; ROW] {
        let id = (self.cands[guess as usize] >> 16) as usize;
        self.common[id * ROW..(id + 1) * ROW].try_into().unwrap()
    }

    #[inline]
    pub fn feedback(&self, guess: Code, secret: Cand) -> usize {
        self.black[(guess ^ code_of(secret)) as usize] as usize
            + self.row(guess)[(secret >> 16) as usize] as usize
    }

    /// Calls `f` with the feedback each candidate would give. This is the hot
    /// loop of the whole program.
    #[inline(always)]
    pub fn each_feedback(&self, guess: Code, set: &[Cand], mut f: impl FnMut(usize)) {
        let row = self.row(guess);
        let black: &[u8; CODES] = self.black[..].try_into().unwrap();
        for &c in set {
            let x = (guess ^ code_of(c)) as usize % CODES;
            f((black[x] + row[(c >> 16) as usize % ROW]) as usize % 64);
        }
    }

    /// Splits the candidates by feedback, keeping their order.
    pub fn split(&self, guess: Code, set: &[Cand]) -> Vec<(usize, Vec<Cand>)> {
        let mut parts: Vec<Vec<Cand>> = vec![vec![]; FEEDBACKS];
        for &c in set {
            parts[self.feedback(guess, c)].push(c);
        }
        parts.into_iter().enumerate().filter(|(_, p)| !p.is_empty()).collect()
    }

    /// Guesses worth scoring. Colours that no candidate contains all behave the
    /// same, so only the lowest of them is kept. `syms` then removes guesses
    /// that are mirror images of an earlier one.
    pub fn guesses(&self, set: &[Cand], syms: &[Sym]) -> std::borrow::Cow<'_, [Code]> {
        let used = used_colors(set);
        let list = &self.lists[used | (!used & (used + 1)) & 0xff];
        if syms.len() < 2 {
            return list.into();
        }
        let merge = merge_unused(used);
        let mut seen = vec![false; CODES];
        let mut reps = vec![];
        for &g in list {
            if !seen[g as usize] {
                reps.push(g);
                for s in syms {
                    seen[merge_code(s.apply(g), &merge) as usize] = true;
                }
            }
        }
        reps.into()
    }
}

fn used_colors(set: &[Cand]) -> usize {
    let mut used = 0;
    for &c in set {
        for p in 0..PEGS {
            used |= 1 << digit(code_of(c), p);
        }
        if used == 0xff {
            break;
        }
    }
    used
}

/// Maps every colour missing from `used` to the lowest missing one.
fn merge_unused(used: usize) -> [usize; COLORS] {
    let low = (!used).trailing_zeros() as usize;
    std::array::from_fn(|c| if used >> c & 1 == 1 { c } else { low })
}

fn merge_code(code: Code, merge: &[usize; COLORS]) -> Code {
    from_digits(std::array::from_fn(|p| merge[digit(code, p)]))
}

/// A relabelling of positions and colours. It never changes feedback, as long
/// as it is applied to both the guess and the secret.
#[derive(Clone)]
pub struct Sym {
    from: [usize; PEGS],
    color: [usize; COLORS],
}

impl Sym {
    #[inline]
    pub fn apply(&self, code: Code) -> Code {
        from_digits(std::array::from_fn(|p| self.color[digit(code, self.from[p])]))
    }

    /// Every symmetry that leaves the opening guess unchanged.
    pub fn fixing(opening: Code) -> Vec<Sym> {
        let mut out = vec![];
        permutations::<PEGS>(&mut |from| {
            permutations::<COLORS>(&mut |color| {
                let s = Sym { from: *from, color: *color };
                if s.apply(opening) == opening {
                    out.push(s);
                }
            })
        });
        out
    }

    /// The symmetries that survive once `guess` has been played on `set`.
    pub fn keep(syms: &[Sym], guess: Code, set: &[Cand]) -> Vec<Sym> {
        if syms.len() < 2 {
            return vec![];
        }
        let merge = merge_unused(used_colors(set));
        let target = merge_code(guess, &merge);
        syms.iter().filter(|s| merge_code(s.apply(guess), &merge) == target).cloned().collect()
    }
}

fn permutations<const N: usize>(f: &mut impl FnMut(&[usize; N])) {
    fn go<const N: usize>(a: &mut [usize; N], k: usize, f: &mut impl FnMut(&[usize; N])) {
        if k == N {
            return f(a);
        }
        for i in k..N {
            a.swap(k, i);
            go(a, k + 1, f);
            a.swap(k, i);
        }
    }
    go(&mut std::array::from_fn(|i| i), 0, f)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(s: &str) -> Code {
        parse_code(s).unwrap()
    }

    #[test]
    fn feedback_follows_the_rules() {
        // Repeats are the usual trap: a peg can only be matched once.
        assert_eq!(feedback_by_rules(code("11223"), code("11223")), (5, 0));
        assert_eq!(feedback_by_rules(code("11223"), code("22114")), (0, 4));
        assert_eq!(feedback_by_rules(code("11111"), code("12345")), (1, 0));
        assert_eq!(feedback_by_rules(code("11223"), code("31415")), (1, 2));
        assert_eq!(feedback_by_rules(code("12345"), code("67888")), (0, 0));
    }

    #[test]
    fn tables_match_the_rules() {
        let t = Tables::new();
        for guess in (0..CODES as Code).step_by(61) {
            for &c in &t.cands {
                let (black, white) = feedback_by_rules(guess, code_of(c));
                assert_eq!(t.feedback(guess, c), pack(black, white));
            }
        }
    }

    #[test]
    fn symmetries_keep_the_opening_and_the_feedback() {
        let t = Tables::new();
        let opening = code("11223");
        let syms = Sym::fixing(opening);
        assert_eq!(syms.len(), 8 * 120); // 8 ways on 11|22|3, 5! on the unused colours
        for s in &syms {
            assert_eq!(s.apply(opening), opening);
            for c in (0..CODES).step_by(997) {
                let image = t.cands[s.apply(c as Code) as usize];
                assert_eq!(t.feedback(opening, t.cands[c]), t.feedback(opening, image));
            }
        }
    }
}
