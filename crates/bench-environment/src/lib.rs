//! In-memory plans for trusted, fixed fixtures. No recipe parser, commands,
//! credentials or execution authority. The supervisor enforces the outer cap.
pub mod device;

use std::collections::{BTreeMap, BTreeSet};

const MAX_NODES: usize = 64;
const MAX_START_MS: u32 = 15_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Job,
    Service,
    Client,
    Android,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Condition {
    Completed,
    Ready,
}

impl Role {
    pub fn condition(self) -> Condition {
        match self {
            Self::Service => Condition::Ready,
            _ => Condition::Completed,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Node<'a> {
    pub id: u8,
    pub role: Role,
    pub timeout_ms: u32,
    pub requires: &'a [(u8, Condition)],
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    Size,
    Duplicate(u8),
    Unknown(u8),
    Edge(u8),
    Deadline,
    Cycle,
    AndroidUnavailable,
}

/// Only the selected dependency closure, in stable topological order.
#[derive(Debug)]
pub struct Plan<'a> {
    steps: Vec<Node<'a>>,
    startup_ms: u32,
}

impl<'a> Plan<'a> {
    pub fn compile(nodes: &[Node<'a>], target: u8) -> Result<Self, Refusal> {
        if nodes.is_empty() || nodes.len() > MAX_NODES {
            return Err(Refusal::Size);
        }
        let mut graph = BTreeMap::new();
        for &node in nodes {
            if node.requires.len() > nodes.len() {
                return Err(Refusal::Size);
            }
            if !(1..=MAX_START_MS).contains(&node.timeout_ms) {
                return Err(Refusal::Deadline);
            }
            if graph.insert(node.id, node).is_some() {
                return Err(Refusal::Duplicate(node.id));
            }
        }
        for node in nodes {
            let mut seen = BTreeSet::new();
            for &(id, condition) in node.requires {
                let dep = graph.get(&id).ok_or(Refusal::Unknown(id))?;
                if !seen.insert(id) || dep.role.condition() != condition {
                    return Err(Refusal::Edge(node.id));
                }
            }
        }
        if !graph.contains_key(&target) {
            return Err(Refusal::Unknown(target));
        }
        // Validate the entire proposal, even nodes outside this target.
        let mut ordered = Vec::new();
        while !graph.is_empty() {
            let (&id, _) = graph
                .iter()
                .find(|(_, n)| n.requires.iter().all(|(dep, _)| !graph.contains_key(dep)))
                .ok_or(Refusal::Cycle)?;
            ordered.push(graph.remove(&id).expect("selected remaining node"));
        }
        let mut selected = BTreeSet::from([target]);
        for node in ordered.iter().rev() {
            if selected.contains(&node.id) {
                selected.extend(node.requires.iter().map(|&(id, _)| id));
            }
        }
        ordered.retain(|n| selected.contains(&n.id));
        if ordered.iter().any(|n| n.role == Role::Android) {
            return Err(Refusal::AndroidUnavailable);
        }
        let startup_ms = ordered.iter().map(|n| n.timeout_ms).sum();
        if startup_ms > MAX_START_MS {
            return Err(Refusal::Deadline);
        }
        Ok(Self {
            steps: ordered,
            startup_ms,
        })
    }

    pub fn steps(&self) -> &[Node<'a>] {
        &self.steps
    }

    pub fn startup_ms(&self) -> u32 {
        self.startup_ms
    }

    pub fn begin(&self, now_ms: u64) -> Startup<'_> {
        Startup {
            steps: &self.steps,
            cursor: 0,
            last_ms: now_ms,
            failed: false,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    Order,
    Deadline,
    Unhealthy,
}

/// One non-replayable startup. A negative check, wrong edge or timeout is
/// terminal. A service reports Ready only after an application-level probe.
pub struct Startup<'a> {
    steps: &'a [Node<'a>],
    cursor: usize,
    last_ms: u64,
    failed: bool,
}

impl Startup<'_> {
    pub fn next_step(&self) -> Option<Node<'_>> {
        if self.failed {
            None
        } else {
            self.steps.get(self.cursor).copied()
        }
    }

    pub fn observe(
        &mut self,
        id: u8,
        observed: Option<Condition>,
        now_ms: u64,
    ) -> Result<(), Failure> {
        let step = self.next_step().ok_or(Failure::Order)?;
        let (expected_id, timeout, expected) = (step.id, step.timeout_ms, step.role.condition());
        self.failed = true;
        if id != expected_id {
            return Err(Failure::Order);
        }
        if now_ms
            .checked_sub(self.last_ms)
            .is_none_or(|n| n >= u64::from(timeout))
        {
            return Err(Failure::Deadline);
        }
        if observed != Some(expected) {
            return Err(Failure::Unhealthy);
        }
        self.last_ms = now_ms;
        self.cursor += 1;
        self.failed = false;
        Ok(())
    }

    pub fn complete(&self) -> bool {
        !self.failed && self.cursor == self.steps.len()
    }
}

#[cfg(test)]
mod tests;
