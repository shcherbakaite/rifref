//! Three-way merge of a board's lists (items, links, groups) when several people edit it.
//!
//! `base` is the version both sides started from (the last one this browser synced with the
//! server), `mine` the board as it is here, `theirs` the newer version someone else saved.
//! Records are matched by their stable id:
//!
//! * changed on one side only: that side's version wins;
//! * changed on both: `merge3` decides (items merge field by field, the rest keep mine);
//! * deleted on one side: deleted, unless the other side changed it meanwhile (then it stays,
//!   so nobody's work vanishes);
//! * added on either side: kept.
//!
//! Order (which is stacking order for items) follows `theirs` unless this side reordered
//! something itself; records new on the other side go in after their neighbour there.

use std::collections::{HashMap, HashSet};

pub fn merge_lists<T: Clone>(
    base: &[T],
    mine: &[T],
    theirs: &[T],
    id: impl Fn(&T) -> u64,
    same: impl Fn(&T, &T) -> bool,
    merge3: impl Fn(&T, &T, &T) -> T,
) -> Vec<T> {
    let b: HashMap<u64, &T> = base.iter().map(|x| (id(x), x)).collect();
    let m: HashMap<u64, &T> = mine.iter().map(|x| (id(x), x)).collect();
    let t: HashMap<u64, &T> = theirs.iter().map(|x| (id(x), x)).collect();

    // What survives, by id.
    let mut out: HashMap<u64, T> = HashMap::new();
    for (&k, &mv) in &m {
        match (b.get(&k), t.get(&k)) {
            (Some(&bv), Some(&tv)) => {
                let v = if same(mv, bv) {
                    tv.clone()
                } else if same(tv, bv) {
                    mv.clone()
                } else {
                    merge3(bv, mv, tv)
                };
                out.insert(k, v);
            }
            // They deleted it: gone, unless I changed it since.
            (Some(&bv), None) => {
                if !same(mv, bv) {
                    out.insert(k, mv.clone());
                }
            }
            // New here (or added on both sides: keep mine).
            (None, _) => {
                out.insert(k, mv.clone());
            }
        }
    }
    for (&k, &tv) in &t {
        if m.contains_key(&k) {
            continue;
        }
        match b.get(&k) {
            // I deleted it: gone, unless they changed it since.
            Some(&bv) => {
                if !same(tv, bv) {
                    out.insert(k, tv.clone());
                }
            }
            None => {
                out.insert(k, tv.clone());
            }
        }
    }

    // Order: did this side reorder anything it shares with the base?
    let in_base: HashSet<u64> = b.keys().copied().collect();
    let mine_common: Vec<u64> = mine.iter().map(&id).filter(|k| in_base.contains(k) && t.contains_key(k)).collect();
    let base_common: Vec<u64> = base
        .iter()
        .map(&id)
        .filter(|k| m.contains_key(k) && t.contains_key(k))
        .collect();
    let (primary, secondary) = if mine_common == base_common { (theirs, mine) } else { (mine, theirs) };

    let mut order: Vec<u64> = primary.iter().map(&id).filter(|k| out.contains_key(k)).collect();
    let mut placed: HashSet<u64> = order.iter().copied().collect();
    // Records only the other list has go after their nearest placed predecessor there.
    let sec_ids: Vec<u64> = secondary.iter().map(&id).collect();
    for (i, &k) in sec_ids.iter().enumerate() {
        if placed.contains(&k) || !out.contains_key(&k) {
            continue;
        }
        let after = sec_ids[..i].iter().rev().find(|p| placed.contains(p));
        let at = match after {
            Some(p) => order.iter().position(|x| x == p).map_or(order.len(), |i| i + 1),
            None => 0,
        };
        order.insert(at, k);
        placed.insert(k);
    }
    order.into_iter().filter_map(|k| out.remove(&k)).collect()
}

/// Whether two lists hold the same records in the same order.
pub fn lists_same<T>(a: &[T], b: &[T], id: impl Fn(&T) -> u64, same: impl Fn(&T, &T) -> bool) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| id(x) == id(y) && same(x, y))
}

/// A three-way pick for a single value: the side that changed it wins, mine if both did.
pub fn pick<T: PartialEq + Clone>(base: &T, mine: &T, theirs: &T) -> T {
    if mine == base {
        theirs.clone()
    } else {
        mine.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Debug, PartialEq)]
    struct R {
        id: u64,
        a: i32,
        b: i32,
    }

    fn r(id: u64, a: i32, b: i32) -> R {
        R { id, a, b }
    }

    fn merge(base: &[R], mine: &[R], theirs: &[R]) -> Vec<R> {
        merge_lists(base, mine, theirs, |x| x.id, |x, y| x == y, |b, m, t| R {
            id: m.id,
            a: if m.a == b.a { t.a } else { m.a },
            b: if m.b == b.b { t.b } else { m.b },
        })
    }

    #[test]
    fn changes_to_different_records_both_survive() {
        let base = [r(1, 0, 0), r(2, 0, 0)];
        let mine = [r(1, 5, 0), r(2, 0, 0)];
        let theirs = [r(1, 0, 0), r(2, 7, 0)];
        assert_eq!(merge(&base, &mine, &theirs), vec![r(1, 5, 0), r(2, 7, 0)]);
    }

    #[test]
    fn changes_to_different_fields_of_one_record_merge() {
        let base = [r(1, 0, 0)];
        assert_eq!(merge(&base, &[r(1, 5, 0)], &[r(1, 0, 9)]), vec![r(1, 5, 9)]);
        // Same field on both sides: mine.
        assert_eq!(merge(&base, &[r(1, 5, 0)], &[r(1, 6, 0)]), vec![r(1, 5, 0)]);
    }

    #[test]
    fn additions_on_both_sides_are_kept_in_place() {
        let base = [r(1, 0, 0), r(2, 0, 0)];
        let mine = [r(1, 0, 0), r(3, 0, 0), r(2, 0, 0)];
        let theirs = [r(1, 0, 0), r(2, 0, 0), r(4, 0, 0)];
        let ids: Vec<u64> = merge(&base, &mine, &theirs).iter().map(|x| x.id).collect();
        assert_eq!(ids, vec![1, 3, 2, 4]);
    }

    #[test]
    fn deletions_win_unless_the_other_side_edited() {
        let base = [r(1, 0, 0), r(2, 0, 0)];
        // They deleted 1 and 2; I edited 2.
        let mine = [r(1, 0, 0), r(2, 1, 0)];
        assert_eq!(merge(&base, &mine, &[]), vec![r(2, 1, 0)]);
        // I deleted 1; they edited it.
        assert_eq!(merge(&base, &[r(2, 0, 0)], &[r(1, 3, 0), r(2, 0, 0)]), vec![r(1, 3, 0), r(2, 0, 0)]);
    }

    #[test]
    fn order_follows_whoever_reordered() {
        let base = [r(1, 0, 0), r(2, 0, 0), r(3, 0, 0)];
        // They brought 1 to the front (end of the list); I changed nothing about order.
        let theirs = [r(2, 0, 0), r(3, 0, 0), r(1, 0, 0)];
        let ids: Vec<u64> = merge(&base, &base, &theirs).iter().map(|x| x.id).collect();
        assert_eq!(ids, vec![2, 3, 1]);
        // I reordered: mine wins.
        let mine = [r(3, 0, 0), r(1, 0, 0), r(2, 0, 0)];
        let ids: Vec<u64> = merge(&base, &mine, &theirs).iter().map(|x| x.id).collect();
        assert_eq!(ids, vec![3, 1, 2]);
    }

    #[test]
    fn no_changes_anywhere_is_a_no_op() {
        let base = [r(1, 1, 1), r(2, 2, 2)];
        assert_eq!(merge(&base, &base, &base), base.to_vec());
        assert!(lists_same(&base, &base, |x| x.id, |a, b| a == b));
    }
}
