//! Calculated on demand. Nothing in the stored document can supply a total.
use super::{Activity, Command, Group, Observed, Reading, Reason, Status};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct Summary {
    /// Observed foreground opportunity, independent of every worker claim.
    pub between_calls_ms: Reading<u64>,
    /// Allocation of time to evidence, including unknown time. With a
    /// harness report, this breakdown relies on untrusted claims.
    pub split: Reading<Split>,
    pub checks: Reading<Checks>,
}

#[derive(Debug, Default, Serialize)]
pub struct Split {
    pub paused_ms: u64,
    pub checks_ms: u64,
    pub mixed_ms: u64,
    pub other_tools_ms: u64,
    pub provider_limit_ms: u64,
    pub model_ms: u64,
    pub idle_ms: u64,
    pub unknown_ms: u64,
}

#[derive(Debug, Serialize)]
pub struct Checks {
    pub passed: usize,
    pub failed: usize,
    pub unfinished: usize,
    /// Union of wholly unrecognized commands, except pauses.
    pub unrecognized_ms: u64,
    /// Exact numerator and denominator in milliseconds.
    pub share: Reading<[u64; 2]>,
    pub first_check_ms: Reading<u64>,
    pub repeats: Reading<Repeats>,
    pub final_version: Reading<FinalVersion>,
}

#[derive(Debug, Default, Serialize)]
pub struct Repeats {
    pub count: usize,
    pub ms: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FinalVersion {
    Passed,
    Failed,
    Changed,
    NeverChecked,
}

type Evidence<T> = Result<T, Reason>;

fn reading<T>(result: Evidence<T>) -> Reading<T> {
    match result {
        Ok(value) => Reading::known(value),
        Err(reason) => Reading::missing(reason),
    }
}

impl Observed {
    /// State numbers have separate namespaces. An observation supersedes
    /// a claim at the same boundary, even when that leaves no common source.
    fn unchanged(&self, a: (u64, Option<u64>), b: (u64, Option<u64>)) -> Evidence<bool> {
        let state = |(at, reported): (u64, Option<u64>)| match self
            .file_states
            .binary_search_by_key(&at, |&(ms, _)| ms)
        {
            Ok(i) => self.file_states[i].1.get().map(|n| (true, *n)),
            Err(_) => reported.map(|n| (false, n)).ok_or(Reason::MissingState),
        };
        let (source, left) = state(a)?;
        let (other, right) = state(b)?;
        if source != other {
            return Err(Reason::DifferentSources);
        }
        Ok(left == right)
    }

    fn final_version(&self, checks: &[&Command], last: Option<u64>) -> Evidence<FinalVersion> {
        let Some(check) = checks.iter().max_by_key(|c| c.end_ms) else {
            return Ok(FinalVersion::NeverChecked);
        };
        if checks.iter().filter(|c| c.end_ms == check.end_ms).count() > 1 {
            return Err(Reason::AmbiguousOrder);
        }
        let result = match check.status {
            Status::Passed => FinalVersion::Passed,
            Status::Failed => FinalVersion::Failed,
            Status::Unfinished => return Err(Reason::Unfinished),
        };
        if self.unchanged((check.end_ms, check.end_state), (self.duration_ms, last))? {
            Ok(result)
        } else {
            Ok(FinalVersion::Changed)
        }
    }

    fn repeats<'a>(&self, checks: &[&'a Command]) -> Evidence<Vec<&'a Command>> {
        // For each exact invocation, find the most recent run already
        // finished at this start. Parallel copies are not each other's repeat.
        let mut runs = std::collections::BTreeMap::<usize, Vec<&Command>>::new();
        for &check in checks {
            runs.entry(check.invocation).or_default().push(check);
        }
        let mut repeats = Vec::new();
        for same in runs.values_mut() {
            same.sort_by_key(|c| c.end_ms);
            for &current in same.iter() {
                let end = same.partition_point(|c| c.end_ms <= current.start_ms);
                // A sub-millisecond check can start and finish at the same offset.
                let mut earlier = same[..end]
                    .iter()
                    .rev()
                    .copied()
                    .filter(|&c| !std::ptr::eq(c, current));
                let Some(prior) = earlier.next() else {
                    continue;
                };
                if prior.start_ms == current.start_ms
                    || earlier.next().is_some_and(|c| c.end_ms == prior.end_ms)
                {
                    return Err(Reason::AmbiguousOrder);
                }
                if self.unchanged(
                    (prior.end_ms, prior.end_state),
                    (current.start_ms, current.start_state),
                )? {
                    repeats.push(current);
                }
            }
        }
        Ok(repeats)
    }
}

// Counts, not flags: one of two simultaneous commands may end first.
#[derive(Clone, Copy)]
enum Lane {
    Pause,
    Check,
    Mixed,
    Tool,
    ProviderLimit,
    Model,
    Unrecognized,
    Between,
    Repeat,
}
use Lane::*;

impl Activity {
    pub fn summary(&self) -> Summary {
        let seen = match self.observed().get() {
            Ok(seen) => seen,
            Err(reason) => {
                return Summary {
                    between_calls_ms: Reading::missing(reason),
                    split: Reading::missing(reason),
                    checks: Reading::missing(reason),
                };
            }
        };
        let report = self.0.reported.get();
        let commands = self.commands().unwrap_or_default();
        let checks: Vec<_> = commands
            .iter()
            .filter(|c| c.group == Group::Checks)
            .collect();
        let repeats = seen.repeats(&checks);
        let mut events = Vec::new();
        let mut mark = |[start, end]: [u64; 2], lane: Lane| {
            events.push((start, lane as usize, 1));
            events.push((end, lane as usize, -1));
        };
        for &span in &seen.pauses {
            mark(span, Pause);
        }
        for &span in &seen.provider_limit {
            mark(span, ProviderLimit);
        }
        for &span in &seen.model {
            mark(span, Model);
        }
        for &span in &seen.between_calls {
            mark(span, Between);
        }
        for cmd in commands {
            let lane = match cmd.group {
                Group::Checks => Check,
                Group::Mixed => Mixed,
                Group::OtherTools => Tool,
                Group::Unknown => Unrecognized,
            };
            mark([cmd.start_ms, cmd.end_ms], lane);
        }
        if let Ok(rows) = &repeats {
            for cmd in rows {
                mark([cmd.start_ms, cmd.end_ms], Repeat);
            }
        }
        events.push((seen.duration_ms, 0, 0));
        events.sort_unstable();
        let mut active = [0_i32; Repeat as usize + 1];
        let mut split = Split::default();
        let (mut previous, mut between, mut unrecognized, mut repeated) = (0, 0, 0, 0);
        for (at, lane, change) in events {
            let ms = at - previous;
            let on = |lane: Lane| active[lane as usize] > 0;
            if on(Pause) {
                split.paused_ms += ms;
            } else {
                if on(Between) {
                    between += ms;
                }
                if on(Unrecognized) {
                    unrecognized += ms;
                }
                if on(Repeat) {
                    repeated += ms;
                }
                if on(Check) {
                    split.checks_ms += ms;
                } else if on(Mixed) {
                    split.mixed_ms += ms;
                } else if on(Tool) {
                    split.other_tools_ms += ms;
                } else if on(ProviderLimit) {
                    split.provider_limit_ms += ms;
                } else if on(Model) {
                    split.model_ms += ms;
                } else if report.is_ok() && !on(Unrecognized) {
                    split.idle_ms += ms;
                } else {
                    split.unknown_ms += ms;
                }
            }
            active[lane] += change;
            previous = at;
        }
        // Exclude only the time allocated to a limit. A concurrent check
        // contributes to both numerator and denominator.
        let eligible = seen.duration_ms - split.paused_ms - split.provider_limit_ms;
        let count = |status| checks.iter().filter(|c| c.status == status).count();
        let measures = report.map(|report| Checks {
            passed: count(Status::Passed),
            failed: count(Status::Failed),
            unfinished: count(Status::Unfinished),
            unrecognized_ms: unrecognized,
            share: reading(
                (eligible > 0)
                    .then_some([split.checks_ms, eligible])
                    .ok_or(Reason::NoActiveTime),
            ),
            first_check_ms: reading(
                checks
                    .first()
                    .map(|c| c.start_ms)
                    .ok_or(Reason::NeverChecked),
            ),
            repeats: reading(repeats.map(|rows| Repeats {
                count: rows.len(),
                ms: repeated,
            })),
            final_version: reading(seen.final_version(&checks, report.final_state)),
        });
        Summary {
            between_calls_ms: Reading::known(between),
            split: Reading::known(split),
            checks: reading(measures),
        }
    }
}
