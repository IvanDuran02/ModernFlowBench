//! Exact arithmetic shared by both paired reducers for balanced tasks (or steps within one episode).
//! All tasks have the same number of repetitions, so k cancels in weighted
//! ratios. Never subtract two already-rounded wire rates.

use crate::Outcome;
use serde::Serialize;

const LIMIT: u64 = (1 << 53) - 1;
const PPM: i128 = 1_000_000;

/// The protocols differ in how they account for time before pairing.
/// Both use the same population, weights, arithmetic and uncertainty bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reducer {
    Paired,
    Subscription,
}

impl Reducer {
    #[must_use]
    pub fn id(self) -> &'static str {
        match self {
            Self::Paired => "paired-1",
            Self::Subscription => "paired-subscription-1",
        }
    }

    /// Compare already reduced cells, one observation per scheduled place.
    pub fn compare(self, tasks: &[Task]) -> Result<Comparison, Error> {
        match self {
            Self::Paired | Self::Subscription => compare(tasks),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Observation {
    pub outcome: Outcome,
    pub matched: bool,
    pub cost: Option<u64>,
    pub elapsed_ms: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct Task {
    pub weight: u64,
    pub repetitions: Vec<[Observation; 2]>,
}

impl Task {
    /// (any of k, all of k) per arm. Only fully matched tasks qualify.
    pub fn consistency(&self) -> Option<[(bool, bool); 2]> {
        if self.repetitions.is_empty() {
            return None;
        }
        let mut result = [(false, true); 2];
        for pair in &self.repetitions {
            for (cell, (any, all)) in pair.iter().zip(&mut result) {
                if !cell.matched {
                    return None;
                }
                let pass = cell.outcome.strict_pass()?;
                *any |= pass;
                *all &= pass;
            }
        }
        Some(result)
    }
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Summary {
    pub scheduled: usize,
    pub passed: usize,
    pub failed: usize,
    pub invalid: usize,
    pub unrun: usize,
    pub valid_rate_ppm: Option<i64>,
    pub scheduled_rate_ppm: i64,
    pub weighted_rate_ppm: Option<i64>,
    pub total_usd_micros: Option<u64>,
    pub observed_per_delivery_usd_micros: Option<i64>,
    pub weighted_per_delivery_usd_micros: Option<i64>,
    pub p50_ms: Option<u64>,
    pub p95_ms: Option<u64>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Comparison {
    pub arms: [Summary; 2],
    pub delta_ppm: Option<i64>,
    pub lower_ppm: i64,
    pub upper_ppm: i64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    InvalidDesign,
    Overflow,
}

/// Add disjoint charges once. A missing charge prevents a complete total.
pub fn total(values: impl IntoIterator<Item = Option<u64>>) -> Result<Option<u64>, Error> {
    let mut sum = 0;
    let mut complete = true;
    for value in values {
        match value {
            Some(x) if x <= LIMIT - sum => sum += x,
            Some(_) => return Err(Error::Overflow),
            None => complete = false,
        }
    }
    Ok(complete.then_some(sum))
}

pub(crate) fn round(n: i128, d: i128) -> Result<i64, Error> {
    debug_assert!(d > 0);
    let (q, r) = (n.div_euclid(d), n.rem_euclid(d));
    let value = q + i128::from(r > d - r || (r == d - r && q % 2 != 0));
    if value.abs() > i128::from(LIMIT) {
        return Err(Error::Overflow);
    }
    Ok(value as i64)
}

struct Arm {
    summary: Summary,
    low: i128,
    high: i128,
}

fn summarize(tasks: &[Task], index: usize, denominator: i128) -> Result<Arm, Error> {
    let mut times = Vec::new();
    let (mut passed, mut failed, mut invalid, mut unrun) = (0, 0, 0, 0);
    let (mut low, mut high) = (0, denominator);
    let mut weighted_cost = 0;
    let cells = tasks.iter().flat_map(|t| {
        t.repetitions
            .iter()
            .map(move |row| (i128::from(t.weight), row[index]))
    });
    // The wire limit on total spend also bounds weighted spend by LIMIT².
    let cost = total(cells.clone().map(|(_, cell)| cell.cost))?;
    for (weight, cell) in cells {
        match cell.outcome {
            Outcome::Pass => passed += 1,
            Outcome::Fail => failed += 1,
            Outcome::Invalid => invalid += 1,
            Outcome::Unrun => unrun += 1,
        }
        if cell.matched {
            match cell.outcome.strict_pass() {
                Some(true) => low += weight,
                Some(false) => high -= weight,
                None => {}
            }
        }
        weighted_cost += weight * i128::from(cell.cost.unwrap_or_default());
        if let Some(t) = cell.elapsed_ms {
            if t > LIMIT {
                return Err(Error::Overflow);
            }
            times.push(t);
        }
    }
    let scheduled = passed + failed + invalid + unrun;
    times.sort_unstable();
    let percentile =
        |p: usize| (times.len() == scheduled).then(|| times[(scheduled * p).div_ceil(100) - 1]);
    let valid = passed + failed;
    let hits = passed as i128 * PPM;
    Ok(Arm {
        low,
        high,
        summary: Summary {
            scheduled,
            passed,
            failed,
            invalid,
            unrun,
            valid_rate_ppm: (valid > 0)
                .then(|| round(hits, valid as i128))
                .transpose()?,
            scheduled_rate_ppm: round(hits, scheduled as i128)?,
            weighted_rate_ppm: (low == high)
                .then(|| round(low * PPM, denominator))
                .transpose()?,
            total_usd_micros: cost,
            observed_per_delivery_usd_micros: cost
                .filter(|_| passed > 0)
                .map(|n| round(n.into(), passed as i128))
                .transpose()?,
            weighted_per_delivery_usd_micros: cost
                .filter(|_| low == high && low > 0)
                .map(|_| round(weighted_cost, low))
                .transpose()?,
            p50_ms: percentile(50),
            p95_ms: percentile(95),
        },
    })
}

pub fn compare(tasks: &[Task]) -> Result<Comparison, Error> {
    let k = tasks.first().ok_or(Error::InvalidDesign)?.repetitions.len();
    if !(1..=100).contains(&k)
        || tasks.len() > 50_000 / (k * 2)
        || tasks
            .iter()
            .any(|t| !(1..=LIMIT).contains(&t.weight) || t.repetitions.len() != k)
    {
        return Err(Error::InvalidDesign);
    }
    // At most 25,000 terms of 53 bits, including repetitions.
    let d = tasks.iter().map(|t| i128::from(t.weight)).sum::<i128>() * k as i128;
    let a = summarize(tasks, 0, d)?;
    let b = summarize(tasks, 1, d)?;
    let lower_ppm = round((b.low - a.high) * PPM, d)?;
    let upper_ppm = round((b.high - a.low) * PPM, d)?;
    Ok(Comparison {
        lower_ppm,
        upper_ppm,
        delta_ppm: (a.low == a.high && b.low == b.high).then_some(lower_ppm),
        arms: [a.summary, b.summary],
    })
}

#[cfg(test)]
mod tests;
