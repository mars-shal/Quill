//! `networkx.community.greedy_modularity_communities` (Clauset-Newman-Moore) on an
//! unweighted, undirected graph with default resolution, cutoff and best_n: the call
//! `KnowledgeGraph.communities` makes.
//!
//! The algorithm and its bookkeeping follow networkx 3.x line for line, including
//! `MappedQueue`, whose elements order by `(priority, (u, v))` with node names compared
//! as strings. Nodes are therefore numbered here by their rank in name order, so
//! comparing two node numbers is comparing their names.

use std::collections::{BTreeMap, BTreeSet, HashMap};

type Pair = (usize, usize);

/// A `_HeapElement`: orders by priority, then by the `(u, v)` it names.
#[derive(Debug, Clone, Copy)]
struct Item {
    priority: f64,
    key: Pair,
}

impl Item {
    fn lt(&self, other: &Item) -> bool {
        if self.priority == other.priority {
            self.key < other.key
        } else {
            self.priority < other.priority
        }
    }
}

/// `MappedQueue`: a min-heap that also finds, removes and re-prioritises any element.
#[derive(Debug, Default)]
struct MappedQueue {
    heap: Vec<Item>,
    position: HashMap<Pair, usize>,
}

impl MappedQueue {
    fn from_items(heap: Vec<Item>) -> Self {
        let mut queue = Self {
            heap,
            position: HashMap::new(),
        };
        // `heapq.heapify`: sift each parent up to a leaf, then back down to where it belongs.
        for pos in (0..queue.heap.len() / 2).rev() {
            queue.sift_up(pos, pos);
        }
        queue.position = queue
            .heap
            .iter()
            .enumerate()
            .map(|(pos, item)| (item.key, pos))
            .collect();
        queue
    }

    fn len(&self) -> usize {
        self.heap.len()
    }

    fn top(&self) -> Item {
        self.heap[0]
    }

    fn push(&mut self, item: Item) -> bool {
        if self.position.contains_key(&item.key) {
            return false;
        }
        let pos = self.heap.len();
        self.heap.push(item);
        self.position.insert(item.key, pos);
        self.sift_down(0, pos);
        true
    }

    fn pop(&mut self) -> Item {
        let item = self.heap[0];
        self.position.remove(&item.key);
        let last = self.heap.pop().expect("the heap has a root");
        if !self.heap.is_empty() {
            self.heap[0] = last;
            self.position.insert(last.key, 0);
            self.sift_up(0, 0);
        }
        item
    }

    /// Replaces the element named `old` with `new`.
    fn update(&mut self, old: Pair, new: Item) {
        let pos = self.position.remove(&old).expect("the element is queued");
        self.heap[pos] = new;
        self.position.insert(new.key, pos);
        self.sift_up(pos, 0);
    }

    fn remove(&mut self, key: Pair) {
        let pos = self.position.remove(&key).expect("the element is queued");
        let last = self.heap.pop().expect("the heap is not empty");
        if pos == self.heap.len() {
            return;
        }
        self.heap[pos] = last;
        self.position.insert(last.key, pos);
        self.sift_up(pos, 0);
    }

    /// `_siftup`: moves the smaller child up until a leaf, then the item up from there as
    /// far as `floor`.
    fn sift_up(&mut self, mut pos: usize, floor: usize) {
        let end = self.heap.len();
        let item = self.heap[pos];
        let mut child = 2 * pos + 1;
        while child < end {
            if child + 1 < end && !self.heap[child].lt(&self.heap[child + 1]) {
                child += 1;
            }
            self.heap[pos] = self.heap[child];
            self.position.insert(self.heap[pos].key, pos);
            pos = child;
            child = 2 * pos + 1;
        }
        while pos > floor {
            let parent = (pos - 1) >> 1;
            if !item.lt(&self.heap[parent]) {
                break;
            }
            self.heap[pos] = self.heap[parent];
            self.position.insert(self.heap[pos].key, pos);
            pos = parent;
        }
        self.heap[pos] = item;
        self.position.insert(item.key, pos);
    }

    /// `_siftdown`: moves the item at `pos` up while it is smaller than its parent.
    fn sift_down(&mut self, start: usize, mut pos: usize) {
        let item = self.heap[pos];
        while pos > start {
            let parent = (pos - 1) >> 1;
            if !item.lt(&self.heap[parent]) {
                break;
            }
            self.heap[pos] = self.heap[parent];
            self.position.insert(self.heap[pos].key, pos);
            pos = parent;
        }
        self.heap[pos] = item;
        self.position.insert(item.key, pos);
    }
}

/// The generator's state: modularity gains per node pair, one heap per row and a heap of
/// row maxima.
struct Merger {
    /// The fraction of degree per node (`a`, which is also `b` on an undirected graph).
    a: Vec<f64>,
    dq: Vec<BTreeMap<usize, f64>>,
    rows: Vec<MappedQueue>,
    maxima: MappedQueue,
    communities: Vec<Option<Vec<usize>>>,
}

impl Merger {
    fn new(nodes: usize, edges: &[Pair]) -> Self {
        let q0 = 1.0 / edges.len() as f64;
        let mut degree = vec![0.0f64; nodes];
        let mut dq: Vec<BTreeMap<usize, f64>> = vec![BTreeMap::new(); nodes];
        for &(u, v) in edges {
            degree[u] += 1.0;
            degree[v] += 1.0;
            if u != v {
                *dq[u].entry(v).or_default() += 1.0;
                *dq[v].entry(u).or_default() += 1.0;
            }
        }
        let a: Vec<f64> = degree.iter().map(|d| d * q0 * 0.5).collect();
        for u in 0..nodes {
            let neighbors: Vec<usize> = dq[u].keys().copied().collect();
            for v in neighbors {
                let weight = dq[u][&v];
                dq[u].insert(v, q0 * weight - (a[u] * a[v] + a[u] * a[v]));
            }
        }
        let rows: Vec<MappedQueue> = (0..nodes)
            .map(|u| {
                MappedQueue::from_items(
                    dq[u]
                        .iter()
                        .map(|(&v, &gain)| Item {
                            priority: -gain,
                            key: (u, v),
                        })
                        .collect(),
                )
            })
            .collect();
        let maxima = MappedQueue::from_items(
            rows.iter()
                .filter(|row| row.len() > 0)
                .map(MappedQueue::top)
                .collect(),
        );
        Self {
            a,
            dq,
            rows,
            maxima,
            communities: (0..nodes).map(|n| Some(vec![n])).collect(),
        }
    }

    /// The best merge as `(gain, u, v)`, or `None` once no pair of connected communities is left.
    fn best(&mut self) -> Option<(f64, usize, usize)> {
        if self.maxima.len() <= 1 {
            return None;
        }
        let item = self.maxima.pop();
        Some((-item.priority, item.key.0, item.key.1))
    }

    /// Merges community `u` into `v` after `best` returned that pair.
    fn merge(&mut self, u: usize, v: usize) {
        self.rows[u].pop();
        if self.rows[u].len() > 0 {
            let top = self.rows[u].top();
            self.maxima.push(top);
        }
        // The pair also tops row v when its mirror is the row's maximum: drop that duplicate too.
        if self.rows[v].top().key == (v, u) {
            self.maxima.remove((v, u));
            self.rows[v].remove((v, u));
            if self.rows[v].len() > 0 {
                let top = self.rows[v].top();
                self.maxima.push(top);
            }
        } else {
            self.rows[v].remove((v, u));
        }

        let moved = self.communities[u].take().expect("u is a community");
        self.communities[v]
            .as_mut()
            .expect("v is a community")
            .extend(moved);

        let u_neighbors: BTreeSet<usize> = self.dq[u].keys().copied().collect();
        let v_neighbors: BTreeSet<usize> = self.dq[v].keys().copied().collect();
        let all: BTreeSet<usize> = u_neighbors
            .union(&v_neighbors)
            .copied()
            .filter(|&w| w != u && w != v)
            .collect();
        for &w in &all {
            let (au, av, aw) = (self.a[u], self.a[v], self.a[w]);
            let gain = if u_neighbors.contains(&w) && v_neighbors.contains(&w) {
                self.dq[v][&w] + self.dq[u][&w]
            } else if v_neighbors.contains(&w) {
                self.dq[v][&w] - (au * aw + aw * au)
            } else {
                self.dq[u][&w] - (av * aw + aw * av)
            };
            for (row, col) in [(v, w), (w, v)] {
                self.dq[row].insert(col, gain);
                let old_max = (self.rows[row].len() > 0).then(|| self.rows[row].top());
                let item = Item {
                    priority: -gain,
                    key: (row, col),
                };
                if v_neighbors.contains(&w) {
                    self.rows[row].update((row, col), item);
                } else {
                    self.rows[row].push(item);
                }
                match old_max {
                    None => {
                        self.maxima.push(item);
                    }
                    Some(old) => {
                        let max = self.rows[row].top();
                        if old.key != max.key || old.priority != max.priority {
                            self.maxima.update(old.key, max);
                        }
                    }
                }
            }
        }

        // Drop row and column u.
        let gone: Vec<usize> = self.dq[u].keys().copied().collect();
        for w in gone {
            self.dq[w].remove(&u);
            if w == v {
                continue;
            }
            for (row, col) in [(w, u), (u, w)] {
                if self.rows[row].top().key == (row, col) {
                    self.rows[row].remove((row, col));
                    self.maxima.remove((row, col));
                    if self.rows[row].len() > 0 {
                        let top = self.rows[row].top();
                        self.maxima.push(top);
                    }
                } else {
                    self.rows[row].remove((row, col));
                }
            }
        }
        self.dq[u].clear();
        self.rows[u] = MappedQueue::default();
        self.a[v] += self.a[u];
        self.a[u] = 0.0;
    }
}

/// The communities of the undirected graph on `names` with the given edges (each pair once,
/// self-loops allowed; every node touches an edge): lists of node indices, largest first,
/// equal sizes in node order, as `greedy_modularity_communities` returns them. Merging stops
/// where modularity would fall.
pub(super) fn greedy_modularity_communities(names: &[String], edges: &[Pair]) -> Vec<Vec<usize>> {
    if edges.is_empty() {
        return (0..names.len()).map(|n| vec![n]).collect();
    }
    // Number the nodes by name order, so that node numbers compare as their names do.
    let mut by_name: Vec<usize> = (0..names.len()).collect();
    by_name.sort_by(|&a, &b| names[a].cmp(&names[b]));
    let mut rank = vec![0; names.len()];
    for (at, &node) in by_name.iter().enumerate() {
        rank[node] = at;
    }
    let ranked_edges: Vec<Pair> = edges.iter().map(|&(u, v)| (rank[u], rank[v])).collect();

    let mut merger = Merger::new(names.len(), &ranked_edges);
    let mut remaining = names.len();
    while remaining > 1 {
        let Some((gain, u, v)) = merger.best() else {
            break;
        };
        if gain < 0.0 {
            break;
        }
        merger.merge(u, v);
        remaining -= 1;
    }
    // Communities in node order, then by size, largest first (a stable sort).
    let mut found: Vec<Vec<usize>> = (0..names.len())
        .filter_map(|node| merger.communities[rank[node]].clone())
        .map(|members| members.into_iter().map(|r| by_name[r]).collect())
        .collect();
    found.sort_by_key(|members| std::cmp::Reverse(members.len()));
    found
}
