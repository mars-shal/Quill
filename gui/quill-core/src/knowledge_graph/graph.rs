//! The one slice of `networkx.MultiDiGraph` the knowledge graph uses, with the order
//! networkx iterates it in: nodes by first appearance, edges grouped by source node,
//! then by target, then by key.

use std::collections::HashMap;

/// An edge's attributes: how often its endpoints were related, and how.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Edge {
    pub source: usize,
    pub target: usize,
    pub weight: i64,
    pub relations: Vec<String>,
}

#[derive(Debug, Default)]
pub(super) struct Graph {
    names: Vec<String>,
    index: HashMap<String, usize>,
    /// Per node: its successors in first-seen order, each with the keys of its edges.
    successors: Vec<Vec<(usize, Vec<usize>)>>,
    /// Per node: its predecessors in first-seen order.
    predecessors: Vec<Vec<usize>>,
    edges: Vec<Edge>,
}

impl Graph {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn node_count(&self) -> usize {
        self.names.len()
    }

    pub fn edge_count(&self) -> usize {
        self.edges.len()
    }

    pub fn names(&self) -> &[String] {
        &self.names
    }

    pub fn index_of(&self, name: &str) -> Option<usize> {
        self.index.get(name).copied()
    }

    /// `add_node`: a node already there keeps its place.
    pub fn add_node(&mut self, name: &str) -> usize {
        if let Some(&at) = self.index.get(name) {
            return at;
        }
        let at = self.names.len();
        self.names.push(name.to_string());
        self.index.insert(name.to_string(), at);
        self.successors.push(Vec::new());
        self.predecessors.push(Vec::new());
        at
    }

    /// `add_edge`: adds the source, then the target, when missing; a second edge between the
    /// same pair is a parallel edge with the next key.
    pub fn add_edge(&mut self, source: &str, target: &str, weight: i64, relations: Vec<String>) {
        let (s, t) = (self.add_node(source), self.add_node(target));
        let key = self.edges.len();
        self.edges.push(Edge {
            source: s,
            target: t,
            weight,
            relations,
        });
        match self.successors[s].iter_mut().find(|(to, _)| *to == t) {
            Some((_, keys)) => keys.push(key),
            None => {
                self.successors[s].push((t, vec![key]));
                self.predecessors[t].push(s);
            }
        }
    }

    pub fn has_edge(&self, source: usize, target: usize) -> bool {
        self.successors[source].iter().any(|(to, _)| *to == target)
    }

    /// `graph[source][target][0]`: the first edge between the pair.
    pub fn first_edge_mut(&mut self, source: &str, target: &str) -> Option<&mut Edge> {
        let (s, t) = (self.index_of(source)?, self.index_of(target)?);
        let key = *self.successors[s]
            .iter()
            .find(|(to, _)| *to == t)?
            .1
            .first()?;
        self.edges.get_mut(key)
    }

    /// `get_edge_data(source, target).values()`: every edge between the pair, by key.
    pub fn edges_between(&self, source: usize, target: usize) -> Vec<&Edge> {
        self.successors[source]
            .iter()
            .filter(|(to, _)| *to == target)
            .flat_map(|(_, keys)| keys.iter().map(|&key| &self.edges[key]))
            .collect()
    }

    /// `degree`: edges in plus edges out, so a self-loop counts twice.
    pub fn degree(&self, node: usize) -> usize {
        let out: usize = self.successors[node]
            .iter()
            .map(|(_, keys)| keys.len())
            .sum();
        let incoming: usize = self.predecessors[node]
            .iter()
            .map(|&source| {
                self.successors[source]
                    .iter()
                    .find(|(to, _)| *to == node)
                    .map_or(0, |(_, keys)| keys.len())
            })
            .sum();
        out + incoming
    }

    /// `successors(n) | predecessors(n)`, successors first.
    pub fn neighbors(&self, node: usize) -> Vec<usize> {
        let mut seen: Vec<usize> = self.successors[node].iter().map(|(to, _)| *to).collect();
        for &source in &self.predecessors[node] {
            if !seen.contains(&source) {
                seen.push(source);
            }
        }
        seen
    }

    /// `edges(data=True)`: grouped by source node, then target, then key.
    pub fn edges(&self) -> impl Iterator<Item = &Edge> {
        self.successors
            .iter()
            .flatten()
            .flat_map(|(_, keys)| keys.iter().map(|&key| &self.edges[key]))
    }
}
