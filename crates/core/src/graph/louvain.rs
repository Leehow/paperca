//! Louvain community detection (modularity, weighted, undirected): research topics are the
//! communities of the cites + similar graph (DESIGN §9.3). Deterministic: nodes are visited in
//! id order and ties keep the current community.

use std::collections::{BTreeMap, HashMap};

/// `edges`: `(a, b, weight)` between node ids (both directions are the same edge). Returns the
/// communities, each sorted, largest first. Isolated nodes are not returned.
pub fn communities(edges: &[(i64, i64, f64)]) -> Vec<Vec<i64>> {
    // Node ids -> 0..n.
    let mut ids: Vec<i64> = edges.iter().flat_map(|e| [e.0, e.1]).collect();
    ids.sort_unstable();
    ids.dedup();
    let index: HashMap<i64, usize> = ids.iter().enumerate().map(|(i, id)| (*id, i)).collect();
    let mut adj: Vec<BTreeMap<usize, f64>> = vec![BTreeMap::new(); ids.len()];
    for &(a, b, w) in edges {
        if a == b || w <= 0.0 {
            continue;
        }
        let (i, j) = (index[&a], index[&b]);
        *adj[i].entry(j).or_default() += w;
        *adj[j].entry(i).or_default() += w;
    }
    // membership[original node] = community, refined level by level.
    let mut membership: Vec<usize> = (0..ids.len()).collect();
    loop {
        let (level, moved) = one_level(&adj);
        if !moved {
            break;
        }
        for m in membership.iter_mut() {
            *m = level[*m];
        }
        adj = aggregate(&adj, &level);
    }
    let mut groups: BTreeMap<usize, Vec<i64>> = BTreeMap::new();
    for (i, c) in membership.iter().enumerate() {
        groups.entry(*c).or_default().push(ids[i]);
    }
    let mut out: Vec<Vec<i64>> = groups.into_values().collect();
    out.sort_by(|a, b| b.len().cmp(&a.len()).then(a[0].cmp(&b[0])));
    out
}

/// One pass of local moves. Returns the community of each node (renumbered 0..k) and whether
/// anything moved.
fn one_level(adj: &[BTreeMap<usize, f64>]) -> (Vec<usize>, bool) {
    let n = adj.len();
    let k: Vec<f64> = adj.iter().map(|m| m.values().sum()).collect();
    let m2: f64 = k.iter().sum();
    if m2 == 0.0 {
        return ((0..n).collect(), false);
    }
    let mut comm: Vec<usize> = (0..n).collect();
    let mut tot: Vec<f64> = k.clone();
    let mut moved_any = false;
    loop {
        let mut moved = false;
        for i in 0..n {
            let ci = comm[i];
            let mut to: BTreeMap<usize, f64> = BTreeMap::new();
            for (j, w) in &adj[i] {
                if *j != i {
                    *to.entry(comm[*j]).or_default() += w;
                }
            }
            tot[ci] -= k[i];
            let gain = |c: usize, kin: f64| kin - tot[c] * k[i] / m2;
            let mut best = (ci, gain(ci, *to.get(&ci).unwrap_or(&0.0)));
            for (c, kin) in &to {
                let g = gain(*c, *kin);
                if g > best.1 + 1e-12 {
                    best = (*c, g);
                }
            }
            tot[best.0] += k[i];
            if best.0 != ci {
                comm[i] = best.0;
                moved = true;
                moved_any = true;
            }
        }
        if !moved {
            break;
        }
    }
    let mut renum: BTreeMap<usize, usize> = BTreeMap::new();
    for c in &comm {
        let next = renum.len();
        renum.entry(*c).or_insert(next);
    }
    (comm.iter().map(|c| renum[c]).collect(), moved_any)
}

/// The graph of communities: one node per community, weights summed (self loops kept).
fn aggregate(adj: &[BTreeMap<usize, f64>], level: &[usize]) -> Vec<BTreeMap<usize, f64>> {
    let k = level.iter().max().map_or(0, |m| m + 1);
    let mut out = vec![BTreeMap::new(); k];
    for (i, m) in adj.iter().enumerate() {
        for (j, w) in m {
            *out[level[i]].entry(level[*j]).or_insert(0.0) += w;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_cliques_joined_by_one_edge_are_two_communities() {
        let mut e = Vec::new();
        for (a, b) in [(1, 2), (1, 3), (2, 3), (1, 4), (2, 4), (3, 4)] {
            e.push((a, b, 1.0));
        }
        for (a, b) in [(10, 11), (10, 12), (11, 12), (10, 13), (11, 13), (12, 13)] {
            e.push((a, b, 1.0));
        }
        e.push((4, 10, 0.2));
        let c = communities(&e);
        assert_eq!(c, vec![vec![1, 2, 3, 4], vec![10, 11, 12, 13]]);
    }

    #[test]
    fn empty_and_self_loops() {
        assert!(communities(&[]).is_empty());
        assert_eq!(communities(&[(5, 5, 1.0), (5, 6, 1.0)]), vec![vec![5, 6]]);
    }
}
