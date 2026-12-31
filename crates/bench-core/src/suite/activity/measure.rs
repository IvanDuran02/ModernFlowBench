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
    pub unknown_outcome: usize,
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

struct CheckRun<'a> {
    command: &'a Command,
    // Can this check's outcome be attributed to the files at its finish?
    coverage: Evidence<()>,
}

impl Command {
    fn might_include_check(&self) -> bool {
        self.group == Group::Mixed || self.programs.contains(&None)
    }
}

fn first_check(commands: &[Command]) -> Evidence<u64> {
    let first = commands.iter().find(|c| c.group == Group::Checks);
    if commands
        .iter()
        .any(|c| c.might_include_check() && first.is_none_or(|f| c.start_ms < f.start_ms))
    {
        return Err(Reason::AmbiguousCommand);
    }
    first.map(|c| c.start_ms).ok_or(Reason::NeverChecked)
}

enum Comparison {
    Endpoints,
    DuringCheck,
}

/// When a state is asked for, and what the harness claims about it.
#[derive(Clone, Copy)]
enum Boundary<'a> {
    Start(&'a Command),
    End(&'a Command),
    Stop(Option<u64>),
}

struct FileStates<'a> {
    seen: &'a Observed,
    commands: &'a [Command],
    // Boundary samples in time order. The flag identifies coordinator readings.
    samples: Vec<(u64, bool, u64)>,
}

impl<'a> FileStates<'a> {
    fn new(seen: &'a Observed, commands: &'a [Command]) -> Self {
        let mut samples: Vec<_> = seen
            .file_states
            .iter()
            .filter_map(|(ms, state)| state.get().ok().map(|n| (*ms, true, *n)))
            .collect();
        for cmd in commands {
            for (ms, state) in [(cmd.start_ms, cmd.start_state), (cmd.end_ms, cmd.end_state)] {
                if let Some(n) = state
                    && seen.file_states.binary_search_by_key(&ms, |s| s.0).is_err()
                {
                    samples.push((ms, false, n));
                }
            }
        }
        samples.sort_unstable();
        Self {
            seen,
            commands,
            samples,
        }
    }

    /// The first and last moment of a reading. It may have begun as early as its
    /// model call. After the stop, nothing moves any more.
    fn walk(&self, at: u64) -> Option<u64> {
        if at == self.seen.duration_ms {
            return Some(at);
        }
        let i = self.seen.model.partition_point(|span| span[1] <= at);
        let began = self.seen.model.get(i)?[0];
        (began <= at).then_some(began)
    }

    /// A reading from another moment also holds at this boundary if the report
    /// has no command between the two. The nearest missing one gives its reason.
    fn quiet(&self, boundary: Boundary) -> Evidence<u64> {
        let states = &self.seen.file_states;
        let mut why = Reason::MissingState;
        let mut known = |state: &Reading<u64>| match state.get() {
            Ok(n) => Some(*n),
            Err(reason) => {
                if why == Reason::MissingState {
                    why = reason;
                }
                None
            }
        };
        let found = if let Boundary::End(check) = boundary {
            // What starts in the same millisecond may have come afterwards.
            let next = (self.commands.iter())
                .filter(|c| !std::ptr::eq(*c, check))
                .filter(|c| c.end_ms > check.end_ms || c.start_ms == check.end_ms)
                .map(|c| c.start_ms.max(check.end_ms))
                .min();
            let first = states.partition_point(|s| s.0 <= check.end_ms);
            states[first..]
                .iter()
                .take_while(|s| next.is_none_or(|next| s.0 < next))
                .filter(|s| self.walk(s.0).is_some_and(|began| began >= check.end_ms))
                .find_map(|s| known(&s.1))
        } else {
            let (at, before) = match boundary {
                Boundary::Start(check) => (check.start_ms, check.start_ms),
                _ => (self.seen.duration_ms, u64::MAX),
            };
            let last = (self.commands.iter())
                .filter(|c| c.start_ms < before)
                .map(|c| c.end_ms)
                .max()
                .unwrap_or_default();
            let end = states.partition_point(|s| s.0 < at);
            states[..end]
                .iter()
                .rev()
                .take_while(|s| s.0 >= last)
                .filter(|s| self.walk(s.0).is_some_and(|began| began >= last))
                .find_map(|s| known(&s.1))
        };
        found.ok_or(why)
    }

    /// Whether the coordinator knows it, and its number.
    fn state(&self, boundary: Boundary) -> Evidence<(bool, u64)> {
        let (at, reported) = self.place(boundary);
        match self.seen.file_states.binary_search_by_key(&at, |s| s.0) {
            Ok(i) => self.seen.file_states[i].1.get().map(|n| (true, *n)),
            Err(_) => match reported {
                Some(n) => Ok((false, n)),
                None => self.quiet(boundary).map(|n| (true, n)),
            },
        }
    }

    fn place(&self, boundary: Boundary) -> (u64, Option<u64>) {
        match boundary {
            Boundary::Start(c) => (c.start_ms, c.start_state),
            Boundary::End(c) => (c.end_ms, c.end_state),
            Boundary::Stop(state) => (self.seen.duration_ms, state),
        }
    }

    /// State numbers have separate namespaces. An observation supersedes
    /// a claim at the same boundary, even when that leaves no common source.
    fn unchanged(&self, a: Boundary, b: Boundary, comparison: Comparison) -> Evidence<bool> {
        let (mut source, mut left) = self.state(a)?;
        let (other, mut right) = self.state(b)?;
        if source != other {
            // Another reading may replace the claim. A claim replaces nothing.
            let claimed = if source { b } else { a };
            let n = self.quiet(claimed).map_err(|_| Reason::DifferentSources)?;
            *(if source { &mut right } else { &mut left }) = n;
            source = true;
        }
        let (a, b) = (self.place(a), self.place(b));
        if matches!(comparison, Comparison::Endpoints) || left != right {
            return Ok(left == right);
        }
        // Equal endpoints can hide an edit that was reverted. Look for a
        // difference within either source, keeping their numbers separate.
        let mut observed = source.then_some(left);
        let mut reported = (!source).then_some(left);
        let i = self.samples.partition_point(|s| s.0 <= a.0);
        for &(ms, coordinator, n) in &self.samples[i..] {
            if ms >= b.0 {
                break;
            }
            let value = if coordinator {
                &mut observed
            } else {
                &mut reported
            };
            if *value.get_or_insert(n) != n {
                return Ok(false);
            }
        }
        Ok(true)
    }

    // Without an overlapping command, a change in the harness report may
    // just be the check's output. Only compare coordinator samples here.
    fn observed_change(&self, cmd: &Command) -> bool {
        let states = &self.seen.file_states;
        let first = states.partition_point(|s| s.0 < cmd.start_ms);
        let mut values = states[first..]
            .iter()
            .take_while(|s| s.0 <= cmd.end_ms)
            .filter_map(|(_, state)| state.get().ok());
        values
            .next()
            .is_some_and(|initial| values.any(|n| n != initial))
    }

    fn check_runs<'c>(&self, commands: &'c [Command]) -> Vec<CheckRun<'c>> {
        let mut runs = Vec::new();
        let mut latest_end = 0;
        for (i, cmd) in commands.iter().enumerate() {
            // Commands are in start order. Equal starts have no reliable
            // order, even if a command took less than one millisecond.
            let concurrent = latest_end > cmd.start_ms
                || (i > 0 && commands[i - 1].start_ms == cmd.start_ms)
                || commands.get(i + 1).is_some_and(|next| {
                    next.start_ms == cmd.start_ms || next.start_ms < cmd.end_ms
                });
            latest_end = latest_end.max(cmd.end_ms);
            if cmd.group != Group::Checks {
                continue;
            }
            let coverage = if concurrent {
                // The check itself could have produced the change, or an
                // overlapping edit could have left the new version untested.
                self.unchanged(
                    Boundary::Start(cmd),
                    Boundary::End(cmd),
                    Comparison::DuringCheck,
                )
                .and_then(|same| same.then_some(()).ok_or(Reason::ConcurrentChange))
            } else if self.observed_change(cmd) {
                Err(Reason::ConcurrentChange)
            } else {
                Ok(())
            };
            runs.push(CheckRun {
                command: cmd,
                coverage,
            });
        }
        runs
    }

    fn final_version(
        &self,
        checks: &[CheckRun],
        commands: &[Command],
        last: Option<u64>,
    ) -> Evidence<FinalVersion> {
        let latest = checks.iter().max_by_key(|r| r.command.end_ms);
        if commands
            .iter()
            .any(|c| c.might_include_check() && latest.is_none_or(|r| c.end_ms >= r.command.end_ms))
        {
            return Err(Reason::AmbiguousCommand);
        }
        let Some(run) = latest else {
            return Ok(FinalVersion::NeverChecked);
        };
        let check = run.command;
        if checks
            .iter()
            .filter(|r| r.command.end_ms == check.end_ms)
            .count()
            > 1
        {
            return Err(Reason::AmbiguousOrder);
        }
        let result = match check.status {
            Status::Passed => FinalVersion::Passed,
            Status::Failed => FinalVersion::Failed,
            Status::Unfinished => return Err(Reason::Unfinished),
            Status::Unknown => return Err(Reason::UnknownOutcome),
        };
        run.coverage?;
        if self.unchanged(
            Boundary::End(check),
            Boundary::Stop(last),
            Comparison::Endpoints,
        )? {
            Ok(result)
        } else {
            Ok(FinalVersion::Changed)
        }
    }

    fn repeats<'c>(&self, checks: &[CheckRun<'c>]) -> Evidence<Vec<&'c Command>> {
        // Parallel copies are not each other's repeat. An interrupted run
        // can repeat an earlier run but cannot establish a completed check.
        let mut runs = std::collections::BTreeMap::<usize, Vec<&CheckRun>>::new();
        for run in checks {
            if run.command.status != Status::Unfinished {
                runs.entry(run.command.invocation).or_default().push(run);
            }
        }
        for same in runs.values_mut() {
            same.sort_by_key(|r| r.command.end_ms);
        }
        let mut repeats = Vec::new();
        for run in checks {
            let current = run.command;
            let Some(same) = runs.get(&current.invocation) else {
                continue;
            };
            let end = same.partition_point(|r| r.command.end_ms <= current.start_ms);
            // A sub-millisecond check can start and finish at the same offset.
            let mut earlier = same[..end]
                .iter()
                .rev()
                .copied()
                .filter(|&r| !std::ptr::eq(r, run));
            let Some(previous) = earlier.next() else {
                continue;
            };
            let prior = previous.command;
            if prior.start_ms == current.start_ms
                || earlier
                    .next()
                    .is_some_and(|r| r.command.end_ms == prior.end_ms)
            {
                return Err(Reason::AmbiguousOrder);
            }
            previous.coverage?;
            if self.unchanged(
                Boundary::End(prior),
                Boundary::Start(current),
                Comparison::Endpoints,
            )? {
                run.coverage?;
                repeats.push(current);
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
        let states = FileStates::new(seen, commands);
        let checks = states.check_runs(commands);
        let repeats = states.repeats(&checks);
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
        let partial = self.missing_end_from_ms();
        if let Some(start) = partial {
            events.push((start, 0, 0));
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
                } else if report.is_ok()
                    && !on(Unrecognized)
                    && partial.is_none_or(|start| at <= start)
                {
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
        let count = |status| checks.iter().filter(|r| r.command.status == status).count();
        let measures = report.map(|report| {
            let complete = partial.map_or(Ok(()), |_| Err(Reason::MissingEnd));
            let first = match partial {
                Some(start) => first_check(commands)
                    .ok()
                    .filter(|ms| *ms <= start)
                    .ok_or(Reason::MissingEnd),
                None => first_check(commands),
            };
            Checks {
                passed: count(Status::Passed),
                failed: count(Status::Failed),
                unfinished: count(Status::Unfinished),
                unknown_outcome: count(Status::Unknown),
                unrecognized_ms: unrecognized,
                share: reading(
                    complete.and(
                        (eligible > 0)
                            .then_some([split.checks_ms, eligible])
                            .ok_or(Reason::NoActiveTime),
                    ),
                ),
                first_check_ms: reading(first),
                repeats: reading(complete.and(repeats).map(|rows| Repeats {
                    count: rows.len(),
                    ms: repeated,
                })),
                final_version: reading(
                    complete
                        .and_then(|()| states.final_version(&checks, commands, report.final_state)),
                ),
            }
        });
        Summary {
            between_calls_ms: Reading::known(between),
            split: Reading::known(split),
            checks: reading(measures),
        }
    }
}
