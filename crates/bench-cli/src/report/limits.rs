//! Limits that an attempt reached. No result depends on this count, but a limit
//! can have ended the work or made a command fail. Whoever compares the arms has
//! to see that.
use super::{Place, Report, render::count};
use crate::{preset::Preset, render::plain, trial::harness::TOO_MANY};
use modernflowbench_core::suite::{End, Grade, Trial};
use serde::Serialize;

/// What the sandbox of an agent allows.
#[derive(Clone, Copy, Serialize)]
pub(super) struct Sizes {
    pub processes: u64,
    pub memory_mib: u64,
}

impl Sizes {
    pub fn new(agent: &Preset) -> Self {
        Self {
            processes: agent.limits.processes,
            memory_mib: agent.limits.memory_mib,
        }
    }
}

/// In one attempt.
#[derive(Clone, Copy, Serialize)]
pub(super) struct Reached {
    /// How often the kernel refused the agent a process or thread, and how often
    /// it stopped something for lack of memory. `None` if nobody could read it.
    pub refused_processes: Option<u64>,
    pub oom_kills: Option<u64>,
    /// How many the verifier allows, if it refused the edit one.
    pub verifier_processes: Option<u64>,
    /// How many the plan allows, if the agent wanted one more. That ended it.
    pub calls: Option<u64>,
}

impl Reached {
    /// `calls` is what the plan allows.
    pub fn new(calls: u64, trial: &Trial, grade: &Grade) -> Self {
        let report = trial.report();
        // An attempt can also be refused for other reasons, even after its last call.
        let capped = report.end == End::Refused && report.detail.as_deref() == Some(TOO_MANY);
        Self {
            refused_processes: report.refused_processes,
            oom_kills: report.oom_kills,
            verifier_processes: grade.refused(),
            calls: capped.then_some(calls),
        }
    }

    pub fn lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if let Some(most) = self.calls {
            let most = count(most as usize, "call");
            lines.push(format!("The agent wanted more than the {most} to the model that the plan allows. That ended its work."));
        }
        let times = |n: u64| count(usize::try_from(n).unwrap_or(usize::MAX), "time");
        if let Some(n) = self.refused_processes.filter(|n| *n > 0) {
            let times = times(n);
            lines.push(format!("The kernel refused the agent a process or thread {times}, because it had reached its limit."));
        }
        if let Some(n) = self.oom_kills.filter(|n| *n > 0) {
            let times = times(n);
            lines.push(format!("The memory of the agent was used up, and the kernel stopped one of its processes {times}."));
        }
        let what = match (self.refused_processes, self.oom_kills) {
            (None, None) => Some("processes and memory"),
            (None, _) => Some("processes"),
            (_, None) => Some("memory"),
            _ => None,
        };
        if let Some(what) = what {
            lines.push(format!(
                "Nobody could read whether the agent reached its limit on {what}."
            ));
        }
        if let Some(most) = self.verifier_processes {
            lines.push(format!("The edit needed more than the {most} processes and threads that the verifier allows. What is missing because of that counts like any other missing answer."));
        }
        lines
    }
}

/// In one arm. Each number counts places with at least one such attempt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub(super) struct Limited {
    processes: usize,
    memory: usize,
    verifier_processes: usize,
    calls: usize,
    /// Nobody could read one of the two counters of the agent.
    unknown: usize,
}

impl Limited {
    /// `None` without a subscription, because the records say less there.
    pub fn new<'a>(places: impl Iterator<Item = &'a Place>) -> Option<Self> {
        let rows: Vec<Vec<_>> = places
            .map(|place| place.attempts.iter().filter_map(|a| a.limits).collect())
            .filter(|attempts: &Vec<Reached>| !attempts.is_empty())
            .collect();
        let count = |what: fn(&Reached) -> bool| {
            let found = rows.iter().filter(|attempts| attempts.iter().any(what));
            found.count()
        };
        (!rows.is_empty()).then(|| Self {
            processes: count(|r| r.refused_processes.is_some_and(|n| n > 0)),
            memory: count(|r| r.oom_kills.is_some_and(|n| n > 0)),
            verifier_processes: count(|r| r.verifier_processes.is_some()),
            calls: count(|r| r.calls.is_some()),
            unknown: count(|r| r.refused_processes.is_none() || r.oom_kills.is_none()),
        })
    }
    fn reached(self) -> [usize; 4] {
        [
            self.processes,
            self.memory,
            self.verifier_processes,
            self.calls,
        ]
    }
}

/// One arm with its number of places and how many of them reached a limit.
type Row<'a> = (&'a str, usize, Limited);

/// `None` if no arm has such a place.
fn places(arms: &[Row<'_>], what: fn(&Limited) -> usize) -> Option<String> {
    let rows = arms.iter().map(|(arm, of, limited)| {
        let of = count(*of, "place");
        format!("{} at {} of {of}", plain(arm), what(limited))
    });
    let affected = arms.iter().any(|(_, _, limited)| what(limited) > 0);
    affected.then(|| rows.collect::<Vec<_>>().join(", "))
}

/// `most` is what the verifier allows, and `calls` what the plan does.
fn lines(arms: &[Row<'_>], sizes: Sizes, most: Option<u64>, calls: Option<u64>) -> Vec<String> {
    let Sizes {
        processes,
        memory_mib,
    } = sizes;
    let mut lines = Vec::new();
    if let (Some(places), Some(calls)) = (places(arms, |l| l.calls), calls) {
        let calls = count(calls as usize, "call");
        lines.push(format!("Agents wanted more than the {calls} to the model that the plan allows: {places}. That ended their work."));
    }
    if let Some(places) = places(arms, |l| l.processes) {
        lines.push(format!("Agents reached their limit of {processes} processes and threads: {places}. A command can have failed because of this limit, and not because of its work."));
    }
    if let Some(places) = places(arms, |l| l.memory) {
        lines.push(format!("Agents reached their limit of {memory_mib} MiB of memory: {places}. A command can have failed because of this limit, and not because of its work."));
    }
    if let (Some(places), Some(most)) = (places(arms, |l| l.verifier_processes), most) {
        lines.push(format!("Edits needed more than the {most} processes and threads that the verifier allows: {places}. What is missing because of that counts like any other missing answer."));
    }
    let uneven = arms
        .iter()
        .any(|row| row.2.reached() != arms[0].2.reached());
    if uneven {
        lines.push("The arms did not reach these limits equally often, so a difference between them can come from that.".into());
    }
    if let Some(places) = places(arms, |l| l.unknown) {
        lines.push(format!(
            "Nobody could read whether the agent reached a limit: {places}."
        ));
    }
    lines
}

impl Report {
    /// Right behind the results, also if every arm is affected.
    pub(super) fn limits(&self) -> Vec<String> {
        let Some(agent) = &self.agent else {
            return vec![];
        };
        let all = || self.places.iter().chain(&self.others);
        let arms = self.arms.iter().map(|arm| &arm.name);
        let arms = arms.chain(self.others.first().map(|place| &place.arm));
        let arms = arms.map(|arm| {
            let own = || all().filter(|place| place.arm == *arm);
            let limited = Limited::new(own()).unwrap_or_default();
            (&**arm, own().count(), limited)
        });
        let found = || all().flat_map(|p| &p.attempts).filter_map(|a| a.limits);
        let most = found().filter_map(|limits| limits.verifier_processes).max();
        let calls = found().filter_map(|limits| limits.calls).max();
        lines(&arms.collect::<Vec<_>>(), agent.limits, most, calls)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::subscription::{
        Calls,
        tests::{attempt, known, place},
    };

    fn reached(
        refused_processes: Option<u64>,
        oom_kills: Option<u64>,
        verifier_processes: Option<u64>,
    ) -> Reached {
        Reached {
            refused_processes,
            oom_kills,
            verifier_processes,
            calls: None,
        }
    }

    #[test]
    fn an_attempt_says_which_limit_it_reached() {
        assert!(reached(Some(0), Some(0), None).lines().is_empty());
        let unknown = |refused, kills| {
            let lines = reached(refused, kills, None).lines();
            let [line] = &lines[..] else {
                panic!("{lines:?}")
            };
            let (start, what) = line.split_once(" on ").unwrap();
            assert_eq!(
                start,
                "Nobody could read whether the agent reached its limit"
            );
            what.to_owned()
        };
        assert_eq!(unknown(None, None), "processes and memory.");
        assert_eq!(unknown(None, Some(0)), "processes.");
        assert_eq!(unknown(Some(0), None), "memory.");
        let all = reached(Some(1), Some(2), Some(1024)).lines();
        assert_eq!(all.len(), 3);
        assert!(all[0].contains(" 1 time,") && all[1].ends_with(" 2 times."));
        assert!(all[2].contains(" 1024 processes and threads "));
        let mut capped = reached(Some(0), Some(0), None);
        capped.calls = Some(80);
        let text = "The agent wanted more than the 80 calls to the model that the plan allows. That ended its work.";
        assert_eq!(capped.lines(), [text]);
    }

    #[test]
    fn a_place_counts_once_for_each_limit_that_any_of_its_attempts_reached() {
        let row = |rows: &[Reached]| {
            let attempts = rows.iter().map(|&limits| {
                let mut attempt = attempt(Calls::default(), known(0));
                attempt.limits = Some(limits);
                attempt
            });
            place(known(0), attempts.collect())
        };
        let nothing = reached(Some(0), Some(0), None);
        let places = [
            row(&[reached(Some(2), Some(0), None), nothing]),
            row(&[
                reached(Some(1), Some(1), None),
                reached(Some(5), Some(1), None),
            ]),
            row(&[nothing, reached(None, Some(0), Some(64))]),
            row(&[reached(Some(0), None, None)]),
            row(&[Reached {
                calls: Some(80),
                ..nothing
            }]),
            row(&[nothing]),
            // Nobody has launched it.
            row(&[]),
        ];
        let expected = Limited {
            processes: 2,
            memory: 1,
            verifier_processes: 1,
            calls: 1,
            unknown: 2,
        };
        assert_eq!(Limited::new(places.iter()), Some(expected));
        assert_eq!(Limited::new(places[6..].iter()), None);
    }
    #[test]
    fn arms_that_reach_a_limit_equally_often_are_named_as_well() {
        let sizes = Sizes {
            processes: 1024,
            memory_mib: 2048,
        };
        let with = |processes, memory, unknown| Limited {
            processes,
            memory,
            unknown,
            ..Limited::default()
        };
        let said = |a, b| lines(&[("a", 4, a), ("b", 1, b)], sizes, None, Some(80));
        assert!(said(with(0, 0, 0), with(0, 0, 0)).is_empty());
        let [line] = &said(with(1, 0, 0), with(1, 0, 0))[..] else {
            panic!()
        };
        let named = "1024 processes and threads: a at 1 of 4 places, b at 1 of 1 place. ";
        assert!(line.contains(named), "{line}");
        let capped = Limited {
            calls: 1,
            ..Limited::default()
        };
        let named = "Agents wanted more than the 80 calls to the model that the plan allows: a at 1 of 4 places, b at 1 of 1 place. That ended their work.";
        assert_eq!(said(capped, capped), [named]);
        // Two limits, each equally often.
        assert_eq!(said(with(1, 2, 0), with(1, 2, 0)).len(), 2);
        let uneven = "The arms did not reach these limits equally often";
        for (a, b) in [
            (with(2, 0, 0), with(1, 0, 0)),
            (with(0, 0, 0), with(0, 1, 0)),
            (with(1, 0, 0), with(0, 1, 0)),
            (with(0, 0, 0), capped),
        ] {
            let found = said(a, b);
            assert!(found.last().unwrap().starts_with(uneven), "{found:?}");
        }
        // Unknown is no limit that somebody reached.
        let [line] = &said(with(0, 0, 0), with(0, 0, 1))[..] else {
            panic!()
        };
        let named = "Nobody could read whether the agent reached a limit: a at 0 of 4 places, b at 1 of 1 place.";
        assert_eq!(line, named);
    }
}
