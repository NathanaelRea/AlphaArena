//! The board's shape (fixed) and its layout (rolled per game).
//!
//! The shape is a rectangle of 20 hexes in 4 rows of 5, odd rows shifted half a hex to the right
//! (pointy-top hexes). Its corners are the 58 **sites** where posts stand and its sides the 77
//! **edges** where trails run. Sites are numbered top to bottom, then left to right; edges by their two
//! sites. The layout (which terrain and number each hex has) comes from the game's seed.

use std::sync::OnceLock;

use aa_sim::Rng;

pub const ROWS: usize = 4;
pub const COLS: usize = 5;
pub const N_HEXES: usize = ROWS * COLS;
pub const N_SITES: usize = 58;
pub const N_EDGES: usize = 77;

/// Production numbers on the hexes (four hexes of each).
pub const NUMBERS: [u8; 5] = [2, 3, 4, 5, 6];

/// Chances out of 36 that a roll of two dice produces on number `n`: the higher die shows `n` and the
/// dice differ (doubles are a storm, not production). Index by number; 0 and 1 never produce.
pub const WEIGHT: [u8; 7] = [0, 0, 2, 4, 6, 8, 10];

/// The production chance of a hex numbered `n`, per roll.
pub fn chance(n: u8) -> f32 {
    WEIGHT[n as usize] as f32 / 36.0
}

/// The fixed board graph.
#[derive(Debug)]
pub struct Topology {
    /// (row, column) of each hex.
    pub hex_rc: Vec<(u8, u8)>,
    /// The six corner sites of each hex, clockwise from the top.
    pub hex_sites: Vec<[u8; 6]>,
    /// Hexes sharing a side with each hex.
    pub hex_neighbors: Vec<Vec<u8>>,
    /// The hexes around each site (1 to 3), in hex order.
    pub site_hexes: Vec<Vec<u8>>,
    /// The edges at each site (2 or 3).
    pub site_edges: Vec<Vec<u8>>,
    /// The sites one edge away from each site.
    pub site_neighbors: Vec<Vec<u8>>,
    /// The two sites of each edge (lower number first).
    pub edge_sites: Vec<[u8; 2]>,
}

impl Topology {
    fn build() -> Topology {
        // Pointy-top hexes in axial coordinates. Positions are integers in units of (sqrt3/2, 1/2):
        // a hex's center is (2q + r, 3r) and its corners are (x, y-2), (x+1, y-1), (x+1, y+1),
        // (x, y+2), (x-1, y+1), (x-1, y-1).
        let mut hex_rc = Vec::new();
        let mut corners: Vec<[(i32, i32); 6]> = Vec::new();
        for r in 0..ROWS as i32 {
            for c in 0..COLS as i32 {
                let q = c - (r - (r & 1)) / 2;
                let (x, y) = (2 * q + r, 3 * r);
                hex_rc.push((r as u8, c as u8));
                corners.push([(x, y - 2), (x + 1, y - 1), (x + 1, y + 1), (x, y + 2), (x - 1, y + 1), (x - 1, y - 1)]);
            }
        }
        let mut points: Vec<(i32, i32)> = corners.iter().flatten().copied().collect();
        points.sort_by_key(|&(x, y)| (y, x));
        points.dedup();
        assert_eq!(points.len(), N_SITES);
        let site_of = |p: (i32, i32)| points.iter().position(|&q| q == p).unwrap() as u8;
        let hex_sites: Vec<[u8; 6]> = corners.iter().map(|cs| cs.map(site_of)).collect();
        let mut edge_sites: Vec<[u8; 2]> = Vec::new();
        for s in &hex_sites {
            for k in 0..6 {
                let (a, b) = (s[k], s[(k + 1) % 6]);
                edge_sites.push([a.min(b), a.max(b)]);
            }
        }
        edge_sites.sort();
        edge_sites.dedup();
        assert_eq!(edge_sites.len(), N_EDGES);
        let mut site_hexes = vec![Vec::new(); N_SITES];
        for (h, s) in hex_sites.iter().enumerate() {
            for &v in s {
                site_hexes[v as usize].push(h as u8);
            }
        }
        let mut site_edges = vec![Vec::new(); N_SITES];
        let mut site_neighbors = vec![Vec::new(); N_SITES];
        for (e, &[a, b]) in edge_sites.iter().enumerate() {
            site_edges[a as usize].push(e as u8);
            site_edges[b as usize].push(e as u8);
            site_neighbors[a as usize].push(b);
            site_neighbors[b as usize].push(a);
        }
        let hex_neighbors = (0..N_HEXES)
            .map(|h| {
                (0..N_HEXES)
                    .filter(|&o| o != h && hex_sites[h].iter().filter(|v| hex_sites[o].contains(v)).count() == 2)
                    .map(|o| o as u8)
                    .collect()
            })
            .collect();
        Topology { hex_rc, hex_sites, hex_neighbors, site_hexes, site_edges, site_neighbors, edge_sites }
    }
}

/// The board graph (built once per process).
pub fn topo() -> &'static Topology {
    static T: OnceLock<Topology> = OnceLock::new();
    T.get_or_init(Topology::build)
}

/// Rolls a layout: 5 hexes of each terrain and 4 of each number 2..6, placed at random, then the
/// numbers rearranged by swaps until no two neighboring hexes share a number (a few hundred swaps at
/// most; in the rare case that fails, the last arrangement stands). How much of each resource a board
/// yields differs from game to game. Returns (terrain, number).
pub fn roll_layout(rng: &mut Rng) -> ([u8; N_HEXES], [u8; N_HEXES]) {
    let t = topo();
    let mut terrain: [u8; N_HEXES] = std::array::from_fn(|h| (h / 5) as u8);
    let mut number: [u8; N_HEXES] = std::array::from_fn(|h| NUMBERS[h % 5]);
    rng.shuffle(&mut terrain);
    rng.shuffle(&mut number);
    let conflicts = |number: &[u8; N_HEXES], h: usize| {
        t.hex_neighbors[h].iter().filter(|&&o| number[o as usize] == number[h]).count()
    };
    for _ in 0..2000 {
        let bad: Vec<usize> = (0..N_HEXES).filter(|&h| conflicts(&number, h) > 0).collect();
        if bad.is_empty() {
            break;
        }
        let i = bad[rng.below(bad.len() as u32) as usize];
        let j = rng.below(N_HEXES as u32) as usize;
        let before = conflicts(&number, i) + conflicts(&number, j);
        number.swap(i, j);
        if conflicts(&number, i) + conflicts(&number, j) > before {
            number.swap(i, j);
        }
    }
    (terrain, number)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_graph_is_consistent() {
        let t = topo();
        assert_eq!((t.hex_sites.len(), t.site_hexes.len(), t.edge_sites.len()), (N_HEXES, N_SITES, N_EDGES));
        for s in 0..N_SITES {
            let k = t.site_hexes[s].len();
            assert!((1..=3).contains(&k));
            assert!((2..=3).contains(&t.site_edges[s].len()));
            assert_eq!(t.site_edges[s].len(), t.site_neighbors[s].len());
        }
        // Every hex has six distinct corners and six sides.
        for h in 0..N_HEXES {
            let mut v = t.hex_sites[h].to_vec();
            v.sort();
            v.dedup();
            assert_eq!(v.len(), 6);
            for k in 0..6 {
                let (a, b) = (t.hex_sites[h][k], t.hex_sites[h][(k + 1) % 6]);
                assert!(t.edge_sites.contains(&[a.min(b), a.max(b)]));
            }
        }
        // Interior hexes have six neighbors, corner hexes two or three.
        let n: Vec<usize> = t.hex_neighbors.iter().map(Vec::len).collect();
        assert_eq!(n.iter().max(), Some(&6));
        assert!(n.iter().all(|&k| k >= 2));
        // Euler: V - E + F = 2 (faces: hexes plus the outside).
        assert_eq!(N_SITES as i32 - N_EDGES as i32 + N_HEXES as i32 + 1, 2);
    }

    #[test]
    fn layouts_have_every_tile_and_are_mostly_conflict_free() {
        let t = topo();
        let mut clean = 0;
        for seed in 0..500 {
            let (terrain, number) = roll_layout(&mut Rng::new(seed));
            for r in 0..4 {
                assert_eq!(terrain.iter().filter(|&&x| x == r).count(), 5);
            }
            for n in NUMBERS {
                assert_eq!(number.iter().filter(|&&x| x == n).count(), 4);
            }
            let ok = (0..N_HEXES).all(|h| t.hex_neighbors[h].iter().all(|&o| number[o as usize] != number[h]));
            clean += ok as u32;
        }
        assert!(clean >= 490, "only {clean}/500 layouts without neighboring equal numbers");
    }
}
