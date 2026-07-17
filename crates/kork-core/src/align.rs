//! Sequence alignment between the execution steps of two traces (A/B diff).
//!
//! Steps are matched by event name using a patience-diff strategy: trim the
//! common prefix/suffix, anchor on names that occur exactly once in both
//! ranges (longest increasing subsequence keeps anchors in order), recurse
//! between anchors; small leftovers get exact LCS, large anchor-less ones a
//! windowed greedy match. This scales to hundreds of thousands of steps when
//! the traces are similar — the interesting case for an A/B diff.

use std::collections::HashMap;
use std::ops::Range;

use crate::model::Trace;

/// Step-level match maps: `b_of_a[i]` = matched step in B for A's step i
/// (u32::MAX if unmatched), and vice versa.
pub struct Alignment {
    pub b_of_a: Vec<u32>,
    pub a_of_b: Vec<u32>,
}

const LCS_CAP: usize = 16_384; // max cells for the exact-DP base case
const GREEDY_WINDOW: usize = 64;

pub fn align_steps(a: &Trace, b: &Trace) -> Alignment {
    // Intern both traces' step names into one shared id space.
    let mut shared: HashMap<String, u32> = HashMap::new();
    let mut seq = |t: &Trace| -> Vec<u32> {
        (0..t.steps.len())
            .map(|s| {
                let name = t.names.get(t.name_id[t.steps.event[s] as usize]);
                let next = shared.len() as u32;
                *shared.entry(name.to_string()).or_insert(next)
            })
            .collect()
    };
    let sa = seq(a);
    let sb = seq(b);

    let mut al = Alignment {
        b_of_a: vec![u32::MAX; sa.len()],
        a_of_b: vec![u32::MAX; sb.len()],
    };
    align_range(&sa, &sb, 0..sa.len(), 0..sb.len(), &mut al);
    al
}

fn record(al: &mut Alignment, ia: usize, ib: usize) {
    al.b_of_a[ia] = ib as u32;
    al.a_of_b[ib] = ia as u32;
}

fn align_range(sa: &[u32], sb: &[u32], mut ra: Range<usize>, mut rb: Range<usize>, al: &mut Alignment) {
    // Common prefix.
    while ra.start < ra.end && rb.start < rb.end && sa[ra.start] == sb[rb.start] {
        record(al, ra.start, rb.start);
        ra.start += 1;
        rb.start += 1;
    }
    // Common suffix.
    while ra.start < ra.end && rb.start < rb.end && sa[ra.end - 1] == sb[rb.end - 1] {
        record(al, ra.end - 1, rb.end - 1);
        ra.end -= 1;
        rb.end -= 1;
    }
    let (la, lb) = (ra.len(), rb.len());
    if la == 0 || lb == 0 {
        return;
    }
    if la * lb <= LCS_CAP {
        lcs_dp(sa, sb, ra, rb, al);
        return;
    }

    // Patience anchors: names unique within both ranges.
    let mut count_a: HashMap<u32, (usize, usize)> = HashMap::new(); // id -> (count, pos)
    for i in ra.clone() {
        let e = count_a.entry(sa[i]).or_insert((0, i));
        e.0 += 1;
        e.1 = i;
    }
    let mut count_b: HashMap<u32, (usize, usize)> = HashMap::new();
    for j in rb.clone() {
        let e = count_b.entry(sb[j]).or_insert((0, j));
        e.0 += 1;
        e.1 = j;
    }
    let mut candidates: Vec<(usize, usize)> = ra
        .clone()
        .filter_map(|i| {
            let (ca, _) = count_a[&sa[i]];
            let (cb, pos_b) = *count_b.get(&sa[i])?;
            (ca == 1 && cb == 1).then_some((i, pos_b))
        })
        .collect();
    candidates.sort();

    if candidates.is_empty() {
        greedy(sa, sb, ra, rb, al);
        return;
    }

    // Longest increasing subsequence over the B positions keeps anchor order.
    let anchors = lis(&candidates);
    let (mut pa, mut pb) = (ra.start, rb.start);
    for &(ia, ib) in &anchors {
        align_range(sa, sb, pa..ia, pb..ib, al);
        record(al, ia, ib);
        pa = ia + 1;
        pb = ib + 1;
    }
    align_range(sa, sb, pa..ra.end, pb..rb.end, al);
}

/// LIS on (pos_a asc, pos_b) pairs -> subset with pos_b strictly increasing.
fn lis(pairs: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut tails: Vec<usize> = Vec::new(); // index into pairs
    let mut prev: Vec<Option<usize>> = vec![None; pairs.len()];
    for (k, &(_, b)) in pairs.iter().enumerate() {
        let pos = tails.partition_point(|&t| pairs[t].1 < b);
        if pos > 0 {
            prev[k] = Some(tails[pos - 1]);
        }
        if pos == tails.len() {
            tails.push(k);
        } else {
            tails[pos] = k;
        }
    }
    let mut out = Vec::new();
    let mut cur = tails.last().copied();
    while let Some(k) = cur {
        out.push(pairs[k]);
        cur = prev[k];
    }
    out.reverse();
    out
}

/// Exact LCS via DP for small ranges.
fn lcs_dp(sa: &[u32], sb: &[u32], ra: Range<usize>, rb: Range<usize>, al: &mut Alignment) {
    let (la, lb) = (ra.len(), rb.len());
    let mut dp = vec![0u32; (la + 1) * (lb + 1)];
    let idx = |i: usize, j: usize| i * (lb + 1) + j;
    for i in (0..la).rev() {
        for j in (0..lb).rev() {
            dp[idx(i, j)] = if sa[ra.start + i] == sb[rb.start + j] {
                dp[idx(i + 1, j + 1)] + 1
            } else {
                dp[idx(i + 1, j)].max(dp[idx(i, j + 1)])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < la && j < lb {
        if sa[ra.start + i] == sb[rb.start + j] {
            record(al, ra.start + i, rb.start + j);
            i += 1;
            j += 1;
        } else if dp[idx(i + 1, j)] >= dp[idx(i, j + 1)] {
            i += 1;
        } else {
            j += 1;
        }
    }
}

/// Windowed greedy matcher for large anchor-less ranges (e.g. thousands of
/// identical small ops): match equal heads, otherwise skip on the side whose
/// next match is closer.
fn greedy(sa: &[u32], sb: &[u32], ra: Range<usize>, rb: Range<usize>, al: &mut Alignment) {
    let (mut i, mut j) = (ra.start, rb.start);
    while i < ra.end && j < rb.end {
        if sa[i] == sb[j] {
            record(al, i, j);
            i += 1;
            j += 1;
            continue;
        }
        let da = (i..(i + GREEDY_WINDOW).min(ra.end)).position(|k| sa[k] == sb[j]);
        let db = (j..(j + GREEDY_WINDOW).min(rb.end)).position(|k| sb[k] == sa[i]);
        match (da, db) {
            (Some(x), Some(y)) if x <= y => i += x,
            (Some(_), Some(y)) => j += y,
            (Some(x), None) => i += x,
            (None, Some(y)) => j += y,
            (None, None) => {
                i += 1;
                j += 1;
            }
        }
    }
}
