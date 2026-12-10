//! The random choices of groups (`GroupMode::Random`, a shuffled playlist).
//!
//! Every choice is a pure function of a seed, the group's id, how many times
//! the group has drawn (its `count`) and how many children it has: no other
//! state. So two computers of a show network that have the same seed and
//! counts choose the same child, a "don't repeat" round needs nothing kept but
//! the count, and the child a group will pick next can be shown before it is
//! fired. The seed is made when the engine is (another each run of NewQ, so
//! not the same order every night); a follower takes the primary's seed and
//! counts from its heartbeat (`PlayState::draws`, `Engine::net_correct`).
//!
//! The numbers come from SplitMix64, written out here rather than taken from a
//! crate: the same seed must give the same child on every computer and every
//! version of NewQ, whatever a crate's next release does.

use crate::show::CueId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// One step of SplitMix64.
fn mix(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// A number from the seed, the group and up to two more numbers.
fn hash(seed: u64, group: CueId, a: u64, b: u64) -> u64 {
    mix(mix(mix(seed ^ mix(group.0)) ^ a) ^ b.wrapping_mul(0xD6E8_FEB8_6659_FD93))
}

/// A number in `0..n` (n > 0), without the bias of a plain `%` that matters.
fn below(x: u64, n: usize) -> usize {
    ((u128::from(x) * n as u128) >> 64) as usize
}

/// The order of pass `pass` of a shuffled group of `n` children (indices into
/// them). A pass never starts with the child the pass before ended with: the
/// first is swapped with one in the middle, never the last, so each pass's last
/// child is its own draw's and nothing chains back through the passes. Two
/// children can only alternate one way, so every pass is the first's order.
///
/// Without `join` (a shuffled playlist that doesn't loop: its passes aren't
/// played one after another) each pass is its own shuffle, two children too.
pub fn order(seed: u64, group: CueId, pass: u64, n: usize, join: bool) -> Vec<usize> {
    if !join {
        return raw_order(seed, group, pass, n);
    }
    let pass = if n == 2 { 0 } else { pass };
    let mut v = raw_order(seed, group, pass, n);
    if pass > 0 && n >= 3 {
        let before = raw_order(seed, group, pass - 1, n)[n - 1];
        if v[0] == before {
            let j = 1 + below(hash(seed, group, pass, u64::MAX), n - 2);
            v.swap(0, j);
        }
    }
    v
}

/// A Fisher-Yates shuffle of `0..n` for this pass.
fn raw_order(seed: u64, group: CueId, pass: u64, n: usize) -> Vec<usize> {
    let mut v: Vec<usize> = (0..n).collect();
    for i in (1..n).rev() {
        let j = below(hash(seed, group, pass, i as u64), i + 1);
        v.swap(i, j);
    }
    v
}

/// The child (an index) draw number `count` of a random group of `n` children
/// picks. With `no_repeat` the draws go round in shuffled rounds of all `n`
/// (and never the same child twice in a row across rounds); without, each is
/// any child, the one just played too.
pub fn pick(seed: u64, group: CueId, count: u64, n: usize, no_repeat: bool) -> Option<usize> {
    if n == 0 {
        return None;
    }
    if n == 1 {
        return Some(0);
    }
    let n64 = n as u64;
    if no_repeat {
        return Some(order(seed, group, count / n64, n, true)[(count % n64) as usize]);
    }
    Some(below(hash(seed, group, count, 1), n))
}

/// The engine's random state: the seed and each group's count. A random
/// group's count is how many times it has been fired; a shuffled playlist's,
/// how many passes it has begun.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draws {
    pub seed: u64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub counts: BTreeMap<CueId, u64>,
}

impl Draws {
    /// A new seed from the time and the process's own randomness.
    pub fn fresh() -> Draws {
        use std::hash::{BuildHasher, Hasher};
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        h.write_u128(nanos);
        Draws {
            seed: h.finish(),
            counts: BTreeMap::new(),
        }
    }

    pub fn count(&self, group: CueId) -> u64 {
        self.counts.get(&group).copied().unwrap_or(0)
    }

    /// Take the next draw's number for `group` (and count it).
    pub fn take(&mut self, group: CueId) -> u64 {
        let c = self.counts.entry(group).or_insert(0);
        let n = *c;
        *c += 1;
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const G: CueId = CueId(7);

    #[test]
    fn the_same_seed_gives_the_same_choices_and_another_seed_others() {
        let a: Vec<_> = (0..50).map(|k| pick(1, G, k, 6, false)).collect();
        let b: Vec<_> = (0..50).map(|k| pick(1, G, k, 6, false)).collect();
        let c: Vec<_> = (0..50).map(|k| pick(2, G, k, 6, false)).collect();
        assert_eq!(a, b);
        assert_ne!(a, c);
        // Another group with the same seed draws otherwise too.
        let d: Vec<_> = (0..50).map(|k| pick(1, CueId(8), k, 6, false)).collect();
        assert_ne!(a, d);
    }

    #[test]
    fn a_pick_reaches_every_child_and_is_spread() {
        let mut seen = [0u32; 4];
        for k in 0..4000 {
            seen[pick(9, G, k, 4, false).unwrap()] += 1;
        }
        assert!(seen.iter().all(|&c| (800..1200).contains(&c)), "{seen:?}");
        assert_eq!(pick(3, G, 5, 1, false), Some(0));
        assert_eq!(pick(3, G, 5, 0, true), None);
    }

    #[test]
    fn no_repeat_plays_every_child_once_a_round_and_never_twice_in_a_row() {
        for seed in 0..50 {
            for n in 1..7usize {
                let v: Vec<usize> = (0..(n as u64 * 12))
                    .map(|k| pick(seed, G, k, n, true).unwrap())
                    .collect();
                for round in v.chunks(n) {
                    let mut r = round.to_vec();
                    r.sort_unstable();
                    assert_eq!(r, (0..n).collect::<Vec<_>>(), "seed {seed} n {n}: {v:?}");
                }
                if n > 1 {
                    assert!(
                        v.windows(2).all(|w| w[0] != w[1]),
                        "seed {seed} n {n}: {v:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_shuffle_is_a_new_order_each_pass_never_repeating_across_the_join() {
        let mut orders = std::collections::HashSet::new();
        for seed in 0..50 {
            for n in 1..8usize {
                let mut last = None;
                for pass in 0..30 {
                    let o = order(seed, G, pass, n, true);
                    let mut s = o.clone();
                    s.sort_unstable();
                    assert_eq!(s, (0..n).collect::<Vec<_>>());
                    if n > 1 {
                        assert_ne!(Some(o[0]), last, "seed {seed} n {n} pass {pass}");
                    }
                    last = o.last().copied();
                    if n == 5 {
                        orders.insert(o);
                    }
                }
            }
        }
        // Not the same order each time.
        assert!(orders.len() > 50, "{}", orders.len());
        // Without a join (no loop), two children can come either way round.
        let firsts: std::collections::HashSet<usize> =
            (0..40).map(|p| order(3, G, p, 2, false)[0]).collect();
        assert_eq!(firsts.len(), 2);
    }
}
