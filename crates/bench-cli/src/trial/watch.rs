//! The boot clock keeps running through suspend. The monotonic clock stops.
//! Only differences within this trial count, including between provider ticks.
//! Nothing else knows when the time of the worker is over, because waiting for
//! the provider moves that.
use super::{ABSENT_MS, sandbox};
use rustix::time::{ClockId, clock_gettime};
use std::{
    sync::{
        Mutex, MutexGuard,
        mpsc::{self, RecvTimeoutError},
    },
    thread::Builder,
};

const NS_PER_MS: i64 = 1_000_000;

#[derive(Clone, Copy)]
pub(super) struct Reading {
    boot: i64,
    before: i64,
    after: i64,
}

impl Reading {
    pub(super) fn now() -> Self {
        Self::read(|clock| {
            let t = clock_gettime(clock);
            t.tv_sec * 1_000_000_000 + t.tv_nsec
        })
    }

    fn read(ns: impl Fn(ClockId) -> i64) -> Self {
        // Bracket the boot reading. Even a deschedule between clock reads
        // must not look like sleep. Compare before rounding to milliseconds.
        let before = ns(ClockId::Monotonic);
        let boot = ns(ClockId::Boottime);
        let after = ns(ClockId::Monotonic);
        Self {
            boot,
            before,
            after,
        }
    }

    pub(super) fn ms(self) -> i64 {
        self.boot / NS_PER_MS
    }
}

/// How much time the worker has.
#[derive(Clone, Copy)]
pub(super) struct TimeLimit {
    /// The deadline if it never has to wait for its provider.
    pub first: i64,
    /// Waits move it this far at most. Plans of earlier versions have no such
    /// number. They only count each wait.
    pub back: Option<i64>,
}

impl TimeLimit {
    /// No wait matters here.
    #[cfg(test)]
    pub(super) fn at(first: i64) -> Self {
        Self { first, back: None }
    }

    /// No wait moves the deadline beyond this.
    pub(super) fn last(self) -> i64 {
        self.first + self.back.unwrap_or(0)
    }
}

/// A moment, and for how long nobody had been there until then.
#[derive(Clone, Copy)]
pub(super) struct Mark {
    pub at: i64,
    paused_ns: i64,
}

/// The worker cannot go on without its provider.
struct Wait {
    from: i64,
    /// Waking up later than that is not the provider's fault.
    until: i64,
    /// All waits before this one.
    before: i64,
}

struct Observations {
    limit: TimeLimit,
    /// All waits so far, including the one that still goes on.
    waited_ms: i64,
    wait: Option<Wait>,
    last: Reading,
    paused_ns: i64,
    start: i64,
    record: bool,
    // End of a gap and the cumulative pause at that point, in milliseconds.
    pauses: Vec<(u64, u64)>,
    absent: bool,
    /// When nothing of the worker ran any more.
    ended: Option<i64>,
    #[cfg(test)]
    readings: std::collections::VecDeque<Reading>,
}

impl Observations {
    fn deadline(&self) -> i64 {
        let back = self.limit.back.unwrap_or(0);
        self.limit.first + self.waited_ms.min(back)
    }

    /// Up to where the wait counts at this time. After the last possible
    /// deadline nothing matters any more.
    fn counted(&self, wait: &Wait, at: i64) -> i64 {
        let end = match self.limit.back {
            Some(_) => wait.until.min(self.limit.last()),
            None => wait.until,
        };
        at.min(end)
    }

    /// Time in which the computer slept or nobody was there is no wait. The
    /// clocks cannot say where it was, so a wait can only get shorter by it.
    fn wait_ms(&self, wait: &Wait, from: i64, to: i64, paused_ns: i64) -> i64 {
        let ms = self.counted(wait, to) - self.counted(wait, from);
        match (paused_ns + NS_PER_MS / 2) / NS_PER_MS {
            0 => ms,
            paused => (ms - paused).max(0),
        }
    }

    fn observe(&mut self, now: Reading) {
        // Later gaps take nothing from anybody.
        if self.ended.is_some() {
            return;
        }
        let elapsed = now.boot - self.last.boot;
        let awake = now.after - self.last.before;
        let asleep = (elapsed - awake).max(0);
        // A long gap while awake counts in full, including any sleep within
        // it. Otherwise count only the sleep, even if shorter than a tick.
        let paused_ns = if elapsed - asleep >= ABSENT_MS * NS_PER_MS {
            elapsed
        } else {
            asleep
        };
        self.paused_ns += paused_ns;
        if let Some(wait) = &self.wait {
            self.waited_ms += self.wait_ms(wait, self.last.ms(), now.ms(), paused_ns);
        }
        let total = ((self.paused_ns + NS_PER_MS / 2) / NS_PER_MS) as u64;
        if self.record
            && total > self.pauses.last().map_or(0, |p| p.1)
            && self.pauses.len() <= 10_000
        {
            self.pauses.push(((now.ms() - self.start) as u64, total));
        }
        // For an unanswered conversation the full gap counts, including sleep.
        self.absent |= elapsed >= ABSENT_MS * NS_PER_MS;
        self.last = now;
    }
}

#[cfg(test)]
fn sample((boot, awake): (i64, i64)) -> Reading {
    Reading {
        boot: boot * NS_PER_MS,
        before: awake * NS_PER_MS,
        after: awake * NS_PER_MS,
    }
}

/// The coordinator and the provider heartbeat share one ordered timeline.
pub(super) struct Watch(Mutex<Observations>);

impl Watch {
    pub(super) fn new(start: Reading, limit: TimeLimit) -> Self {
        Self(Mutex::new(Observations {
            limit,
            waited_ms: 0,
            wait: None,
            last: start,
            paused_ns: 0,
            start: start.ms(),
            record: super::recording::enabled(),
            pauses: Vec::new(),
            absent: false,
            ended: None,
            #[cfg(test)]
            readings: Default::default(),
        }))
    }

    /// Start at zero. Each pair gives boot and awake milliseconds.
    #[cfg(test)]
    pub(super) fn scripted(times: &[(i64, i64)], limit: TimeLimit) -> Self {
        let watch = Self::new(sample((0, 0)), limit);
        watch.0.lock().unwrap().readings = times.iter().copied().map(sample).collect();
        watch
    }

    fn observed(&self) -> (MutexGuard<'_, Observations>, i64) {
        let mut log = self.0.lock().unwrap();
        let now = Reading::now();
        #[cfg(test)]
        let now = log.readings.pop_front().unwrap_or(now);
        log.observe(now);
        (log, now.ms())
    }

    pub(super) fn look(&self) -> i64 {
        self.observed().1
    }

    /// Whether the time of the worker is over by now.
    pub(super) fn over(&self) -> bool {
        let (log, now) = self.observed();
        now >= log.deadline()
    }

    /// When it is over, as far as anybody knows now.
    pub(super) fn deadline(&self) -> i64 {
        self.0.lock().unwrap().deadline()
    }

    /// Whether a wait until then leaves time for anything after it.
    pub(super) fn fits(&self, until: i64) -> bool {
        until < self.0.lock().unwrap().limit.last()
    }

    /// Whether waiting moves the deadline at all.
    pub(super) fn gives_back(&self) -> bool {
        self.0.lock().unwrap().limit.back.is_some()
    }

    pub(super) fn mark(&self) -> Mark {
        let (log, at) = self.observed();
        let paused_ns = log.paused_ns;
        Mark { at, paused_ns }
    }

    /// The worker has got nothing for its time since `since`, and that goes on
    /// until `until` at most. Whoever notices this only after the deadline is
    /// too late, except in an outage that was `known` before. A wait that goes
    /// on already only gets another end. With a later one, the time since the
    /// last one belongs to it as well.
    pub(super) fn wait(&self, since: Mark, until: i64, known: bool) {
        let (mut log, now) = self.observed();
        // Without a worker nobody waits.
        if log.ended.is_some() {
            return;
        }
        let late = log.limit.back.is_some() && !known && now >= log.deadline();
        let paused_ns = log.paused_ns - since.paused_ns;
        if let Some(mut wait) = log.wait.take() {
            if until <= wait.until {
                wait.until = until;
                let most = until.saturating_sub(wait.from).max(0);
                let most = most.saturating_add(wait.before);
                log.waited_ms = log.waited_ms.min(most);
            } else if !late {
                let from = log.counted(&wait, now).max(wait.from);
                wait.until = until;
                log.waited_ms += log.wait_ms(&wait, from, now, paused_ns);
            }
            log.wait = Some(wait);
            return;
        }
        if late {
            return;
        }
        let (from, before) = (since.at, log.waited_ms);
        let wait = Wait {
            from,
            until,
            before,
        };
        log.waited_ms += log.wait_ms(&wait, from, now, paused_ns).max(0);
        log.wait = Some(wait);
    }

    /// The worker can go on from this moment. Also returns what counted as a
    /// wait, without a look at pauses inside of it.
    pub(super) fn go_on(&self) -> (Mark, Option<(i64, i64)>) {
        let (mut log, at) = self.observed();
        let paused_ns = log.paused_ns;
        let waited = log.wait.take().and_then(|wait| {
            let now = log.ended.map_or(at, |ended| at.min(ended));
            let to = log.counted(&wait, now);
            (to > wait.from).then_some((wait.from, to))
        });
        (Mark { at, paused_ns }, waited)
    }

    pub(super) fn waited_ms(&self) -> u64 {
        self.0.lock().unwrap().waited_ms.max(0) as u64
    }

    /// The time of the worker is over, although the coordinator may still wait
    /// for something.
    pub(super) fn end(&self, at: i64) {
        let mut log = self.0.lock().unwrap();
        if let Some(wait) = &log.wait {
            // The last look can have been a moment before that, or after it.
            log.waited_ms += log.counted(wait, at) - log.counted(wait, log.last.ms());
        }
        log.ended = Some(at);
    }

    /// The end of that time, if it came before this one.
    pub(super) fn within(&self, at: i64) -> i64 {
        let ended = self.0.lock().unwrap().ended;
        ended.map_or(at, |ended| at.min(ended))
    }

    pub(super) fn absent(&self) -> bool {
        self.0.lock().unwrap().absent
    }

    /// As if the attempt had begun this much earlier, with nothing but a wait.
    #[cfg(test)]
    pub(super) fn waited_before(&self, ms: i64) {
        let mut log = self.0.lock().unwrap();
        (log.start, log.waited_ms) = (log.start - ms, ms);
    }

    #[cfg(test)]
    pub(super) fn start_ms(&self) -> i64 {
        self.0.lock().unwrap().start
    }

    pub(super) fn paused_ms(&self, duration_ms: u64) -> u64 {
        let ns = self.0.lock().unwrap().paused_ns;
        // Round once. The duration uses truncated boot timestamps, so it
        // can be one millisecond shorter than the rounded interval.
        duration_ms.min(((ns + NS_PER_MS / 2) / NS_PER_MS) as u64)
    }

    /// Put a short sleep at the end of its observation gap. The clocks
    /// cannot say where in that gap it happened. Allocate the differences of
    /// rounded totals, so short sleeps cannot accumulate rounding errors.
    pub(super) fn intervals(&self, duration: u64) -> Option<Vec<[u64; 2]>> {
        let log = self.0.lock().unwrap();
        if log.pauses.len() > 10_000 {
            return None;
        }
        let mut right = duration;
        let mut spans = Vec::new();
        for (i, &(at, total)) in log.pauses.iter().enumerate().rev() {
            let total = total.min(duration);
            let prior = if i == 0 {
                0
            } else {
                log.pauses[i - 1].1.min(duration)
            };
            // Truncating the clock can move an endpoint by a millisecond.
            let end = at.max(total).min(right);
            right = end - (total - prior);
            if right < end {
                spans.push([right, end]);
            }
        }
        spans.reverse();
        Some(spans)
    }

    /// Do something that may take its time. Only a process that stands still
    /// counts as absent meanwhile.
    pub(super) fn during<T>(&self, work: impl FnOnce() -> T) -> T {
        std::thread::scope(|scope| {
            // The other end is gone as soon as the work ends, in any way.
            let (working, ended) = mpsc::channel::<()>();
            // If this does not start, all of the time counts.
            let _ = Builder::new().spawn_scoped(scope, move || {
                while ended.recv_timeout(sandbox::TICK) == Err(RecvTimeoutError::Timeout) {
                    self.look();
                }
            });
            let result = work();
            drop(working);
            result
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread::sleep;
    use std::time::{Duration, Instant};

    // The boot clock advances through each simulated sleep. The monotonic
    // clock advances through a process stop but not a system sleep.
    #[test]
    fn sleep_and_gaps_count_once_across_the_whole_trial() {
        let sample = |boot, awake| {
            Reading::read(|id| match id {
                ClockId::Boottime => boot * NS_PER_MS,
                ClockId::Monotonic => awake * NS_PER_MS,
                _ => panic!("unexpected trial clock"),
            })
        };
        let watch = Watch::new(sample(5_000, 200), TimeLimit::at(i64::MAX));
        for (boot, awake, paused) in [
            (5_999, 1_199, 0),      // 999 ms is below the threshold.
            (6_999, 2_199, 1_000),  // Exactly one second away.
            (7_249, 2_249, 1_200),  // Slept 200 ms between ticks.
            (10_299, 2_299, 4_200), // Another sleep, not the 50 ms awake.
            (12_099, 3_599, 6_000), // A gap with 500 ms of sleep inside it.
            (12_149, 3_649, 6_000),
        ] {
            watch.0.lock().unwrap().observe(sample(boot, awake));
            assert_eq!(watch.paused_ms((boot - 5_000) as u64), paused);
        }
        assert_eq!(
            watch.intervals(7149).unwrap(),
            [[999, 1999], [2049, 2249], [2299, 5299], [5299, 7099]]
        );
    }

    #[test]
    fn absence_and_pause_share_the_exact_second_boundary() {
        let watch = Watch::new(Reading::read(|_| 900_000), TimeLimit::at(i64::MAX));
        // A gap of 999.1 ms crosses 1,000 millisecond boundaries.
        watch
            .0
            .lock()
            .unwrap()
            .observe(Reading::read(|_| 1_000_000_000));
        assert!(!watch.absent());
        assert_eq!(watch.paused_ms(1_000), 0);
        watch
            .0
            .lock()
            .unwrap()
            .observe(Reading::read(|_| 2_000_000_000));
        assert!(watch.absent());
        assert_eq!(watch.paused_ms(2_000), 1_000);
    }

    #[test]
    fn too_many_pauses_leave_the_timeline_empty_but_keep_the_trial_total() {
        let watch = Watch::scripted(&[], TimeLimit::at(i64::MAX));
        for ms in 1..=10_002 {
            watch.0.lock().unwrap().observe(Reading {
                boot: ms * NS_PER_MS,
                before: 0,
                after: 0,
            });
            if ms == 10_000 {
                assert_eq!(watch.intervals(10_000).unwrap().len(), 10_000);
            }
        }
        assert_eq!(watch.0.lock().unwrap().pauses.len(), 10_001);
        assert!(watch.intervals(10_002).is_none());
        assert_eq!(watch.paused_ms(10_002), 10_002);
        assert!(!watch.absent());
    }

    #[test]
    fn fractional_sleeps_round_once_and_fit_the_duration() {
        let watch = Watch::new(
            Reading {
                boot: 0,
                before: 0,
                after: 0,
            },
            TimeLimit::at(i64::MAX),
        );
        for boot in [400_000, 800_000, 1_200_000] {
            watch.0.lock().unwrap().observe(Reading {
                boot,
                before: 0,
                after: 0,
            });
        }
        assert_eq!(watch.paused_ms(1), 1);
        watch.0.lock().unwrap().observe(Reading {
            boot: 1_600_000,
            before: 0,
            after: 0,
        });
        assert_eq!(watch.paused_ms(1), 1);
        assert_eq!(watch.intervals(1).unwrap(), [[0, 1]]);
        assert!(watch.intervals(0).unwrap().is_empty());
    }

    #[test]
    fn time_between_clock_reads_is_not_sleep() {
        let watch = Watch::new(
            Reading {
                boot: 999_990,
                before: 99_990,
                after: 100_000,
            },
            TimeLimit::at(i64::MAX),
        );
        for reading in [
            Reading {
                boot: 1_000_010,
                before: 100_001,
                after: 100_020,
            },
            // The coordinator lost 60 ms before the boot reading.
            Reading {
                boot: 61_000_010,
                before: 100_020,
                after: 60_100_020,
            },
            Reading {
                boot: 61_000_040,
                before: 60_100_030,
                after: 60_100_050,
            },
            // This time it lost 60 ms after the boot reading.
            Reading {
                boot: 61_000_060,
                before: 60_100_050,
                after: 120_100_070,
            },
            Reading {
                boot: 121_000_090,
                before: 120_100_080,
                after: 120_100_100,
            },
        ] {
            watch.0.lock().unwrap().observe(reading);
        }
        assert_eq!(watch.paused_ms(121), 0);
    }

    const TIMED: TimeLimit = TimeLimit {
        first: 10_000,
        back: Some(5_000),
    };

    #[test]
    fn a_pause_moves_the_deadline_only_while_somebody_is_awake_for_it() {
        // All begin at 1000. Each look gives boot and awake milliseconds.
        type Case<'a> = (i64, &'a [(i64, i64)], u64, i64);
        let cases: [Case<'_>; 7] = [
            (
                3000,
                &[(1900, 1900), (2500, 2500), (3000, 3000)],
                2000,
                3000,
            ),
            // It can end early, and nobody has to wake up in time.
            (3000, &[(1700, 1700)], 700, 1700),
            (1400, &[(1500, 1500)], 400, 1400),
            // The computer sleeps within the pause, or beyond its end.
            (
                3000,
                &[(1900, 1400), (2400, 1900), (3000, 2500)],
                1500,
                3000,
            ),
            (3000, &[(9000, 1500)], 0, 3000),
            // The coordinator stands still, for all of it or for a part.
            (3000, &[(2000, 2000)], 0, 2000),
            (3000, &[(1600, 1600), (2700, 2700), (3000, 3000)], 900, 3000),
        ];
        for (until, looks, waited, end) in cases {
            for limit in [TIMED, TimeLimit::at(10_000)] {
                let looks = [&[(1000, 1000); 2], looks].concat();
                let watch = Watch::scripted(&looks, limit);
                watch.wait(watch.mark(), until, false);
                for _ in 3..looks.len() {
                    watch.look();
                }
                assert_eq!(watch.go_on().1, Some((1000, end)), "{looks:?}");
                assert_eq!(watch.waited_ms(), waited, "{looks:?}");
                // A plan of an earlier version counts the same and moves nothing.
                let back = limit.back.map_or(0, |_| waited as i64);
                assert_eq!(watch.deadline(), 10_000 + back, "{looks:?}");
            }
        }
    }

    #[test]
    fn a_lost_call_gives_its_time_back_without_the_sleep_in_it() {
        // The computer has already slept before the call. Then the reply breaks
        // off after seven seconds, four of them asleep.
        let looks = [
            (1000, 200),
            (1900, 1100),
            (6000, 1200),
            (6900, 2100),
            (7800, 3000),
            (8000, 3200),
            (8500, 3700),
            (9400, 4600),
        ];
        let watch = Watch::scripted(&looks, TIMED);
        let began = watch.mark();
        for _ in 0..4 {
            watch.look();
        }
        assert_eq!(watch.waited_ms(), 0);
        watch.wait(began, 9000, false);
        assert_eq!(watch.waited_ms(), 3000);
        assert_eq!(watch.go_on().1, Some((1000, 8500)));
        // Then the worker goes on.
        watch.look();
        assert_eq!(watch.go_on().1, None);
        assert_eq!((watch.waited_ms(), watch.deadline()), (3500, 13_500));
    }

    #[test]
    fn nobody_gets_time_back_after_the_deadline() {
        for (now, known, waited) in [
            (9_999, false, 799),
            (10_000, false, 0),
            // Here the outage began before the last try.
            (10_000, true, 800),
            (10_100, true, 900),
        ] {
            let watch = Watch::scripted(&[(9200, 9200), (now, now), (now, now)], TIMED);
            watch.wait(watch.mark(), now + 1000, known);
            let deadline = 10_000 + waited as i64;
            assert_eq!(watch.waited_ms(), waited, "{now} {known}");
            assert_eq!(watch.deadline(), deadline, "{now} {known}");
            assert_eq!(watch.over(), now >= deadline, "{now} {known}");
            assert_eq!(watch.go_on().1.is_some(), waited > 0, "{now} {known}");
        }
    }

    #[test]
    fn a_wait_ends_with_the_last_possible_deadline_or_with_the_worker() {
        let old = TimeLimit::at(10_000);
        for (limit, last, waited, deadline) in [
            (TIMED, 15_000, 14_000, 15_000),
            (old, 10_000, 15_500, 10_000),
        ] {
            let looks = (2..=33).map(|n| (500 * n, 500 * n)).collect::<Vec<_>>();
            let watch = Watch::scripted(&looks, limit);
            assert!(watch.fits(last - 1) && !watch.fits(last));
            assert_eq!(watch.gives_back(), limit.back.is_some());
            watch.wait(watch.mark(), 20_000, false);
            for _ in 2..looks.len() {
                watch.look();
            }
            // Only a part of this comes back.
            assert_eq!(watch.waited_ms(), waited);
            assert_eq!(watch.deadline(), deadline);
        }
        // The worker has gone before the next look, or after the last one.
        for (ended, waited) in [(2500, 1500), (1800, 800)] {
            let looks = [(1000, 1000), (1000, 1000), (1900, 1900), (4000, 4000)];
            let watch = Watch::scripted(&looks, TIMED);
            watch.wait(watch.mark(), 9000, false);
            watch.look();
            watch.end(ended);
            watch.look();
            assert_eq!(watch.waited_ms(), waited);
            assert_eq!(watch.go_on().1, Some((1000, ended)));
        }
    }

    #[test]
    fn a_wait_that_goes_on_only_gets_another_end() {
        // It begins at 1000, after 700 ms of an earlier one. Only at 2500
        // somebody says when it ends.
        for (until, waited, end) in [
            (i64::MAX, 2000, Some(3000)),
            (2600, 1600, Some(2600)),
            // That was earlier, or nobody has to wait at all.
            (1400, 400, Some(1400)),
            (1000, 0, None),
            (0, 0, None),
        ] {
            let at = [200, 200, 900, 1000, 1000, 1500, 2000, 2500, 3000, 3500];
            let watch = Watch::scripted(&at.map(|at| (at, at)), TIMED);
            watch.wait(watch.mark(), i64::MAX, false);
            assert_eq!(watch.go_on().1, Some((200, 900)));
            watch.wait(watch.mark(), i64::MAX, false);
            watch.look();
            watch.wait(watch.mark(), until, false);
            let end = end.map(|end| (1000, end));
            assert_eq!(watch.go_on().1, end, "{until}");
            assert_eq!(watch.waited_ms(), 700 + waited, "{until}");
            watch.look();
            assert_eq!(watch.waited_ms(), 700 + waited, "{until}");
        }
    }

    #[test]
    fn a_later_end_counts_if_anybody_hears_of_it_before_the_deadline() {
        // It waits from 9000 to 9500 and has 500 ms after that. Then it lasts
        // until 12,000. Each look gives boot and awake milliseconds.
        for (asked, heard, waited) in [
            ((9200, 9200), (9300, 9300), 3000),
            ((9600, 9600), (10_499, 10_499), 3000),
            // That is too late.
            ((9600, 9600), (10_500, 10_500), 500),
            // The computer has slept for 300 ms in between. Nobody knows on
            // which side of the first end, so neither of them counts it.
            ((9200, 9200), (10_000, 9700), 2400),
        ] {
            for limit in [TIMED, TimeLimit::at(10_000)] {
                // A plan of an earlier version has the same deadline as before.
                if limit.back.is_none() && heard.0 == 10_500 {
                    continue;
                }
                let later = (1..8).map(|n| (heard.0 + 500 * n, heard.1 + 500 * n));
                let looks: Vec<_> = [(9000, 9000), (9000, 9000), asked, heard]
                    .into_iter()
                    .chain(later)
                    .collect();
                let watch = Watch::scripted(&looks, limit);
                watch.wait(watch.mark(), 9500, false);
                watch.wait(watch.mark(), 12_000, false);
                for _ in 1..7 {
                    watch.look();
                }
                if waited > 500 {
                    assert_eq!(watch.go_on().1, Some((9000, 12_000)), "{heard:?}");
                }
                assert_eq!(watch.waited_ms(), waited, "{asked:?} {heard:?}");
            }
        }
    }

    /// The record of an attempt is refused if its times contradict its end. So
    /// whatever happens in which order, time that was over stays over, an answer
    /// in time stays in time, and nobody waits longer than it all takes.
    #[test]
    fn no_order_of_waits_contradicts_how_an_attempt_ends() {
        let mut seed = 1_u64;
        let mut random = |below: i64| {
            seed = seed.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
            (seed >> 33) as i64 % below
        };
        let mut seen = [0; 3];
        for round in 0..20_000 {
            let back = [None, Some(0), Some(1500)][random(3) as usize];
            let limit = TimeLimit { first: 3000, back };
            let watch = Watch::scripted(&[], limit);
            let (mut boot, mut awake, mut ended) = (0, 0, None);
            let mut next = |ms: i64, asleep: i64| {
                awake += ms;
                boot += ms + asleep;
                let mut log = watch.0.lock().unwrap();
                log.readings.push_back(sample((boot, awake)));
                boot
            };
            next(random(50), 0);
            let (mut began, _) = watch.go_on();
            let mut over = false;
            while !over && ended.is_none() {
                // Mostly short, sometimes as long as an absence or asleep.
                let most = [30, 400, 1200][random(3) as usize];
                let ms = random(most);
                let now = next(ms, if random(8) == 0 { random(900) } else { 0 });
                match random(7) {
                    0 => began = watch.go_on().0,
                    1 => watch.wait(began, i64::MAX, false),
                    2 => watch.wait(began, i64::MAX, true),
                    // A pause begins now, or it is known by now when it ends.
                    3 => {
                        next(0, 0);
                        watch.wait(watch.mark(), now + random(900) - 100, false);
                    }
                    4 => over = watch.over(),
                    5 => {
                        // The answer came at a moment after the last look.
                        watch.look();
                        if now < watch.deadline() {
                            watch.end(now);
                            ended = Some(now);
                        }
                    }
                    _ => drop(watch.look()),
                }
                // Each call begins after the wait before it.
                if watch.0.lock().unwrap().wait.is_none() && random(2) == 0 {
                    next(0, 0);
                    began = watch.go_on().0;
                }
            }
            // The call goes on without the worker, and can still fail.
            if ended.is_some() {
                next(random(900), 0);
                watch.wait(began, i64::MAX, true);
            }
            let now = next(random(900), 0);
            watch.go_on();
            let (waited, deadline) = (watch.waited_ms() as i64, watch.deadline());
            assert_eq!(deadline, 3000 + waited.min(back.unwrap_or(0)), "{round}");
            match ended {
                Some(at) => assert!(at < deadline && waited <= at, "{round}"),
                None => assert!(now >= deadline && waited <= now, "{round}"),
            }
            seen[usize::from(over)] += 1;
            seen[2] += i32::from(deadline > 3000);
        }
        assert!(seen.iter().all(|n| *n > 1000), "{seen:?}");
    }

    #[test]
    fn nobody_waits_any_more_after_the_worker_has_gone() {
        for goes_on in [false, true] {
            let at = [1000, 1000, 1500, 2000, 2500, 3000];
            let watch = Watch::scripted(&at.map(|at| (at, at)), TIMED);
            if goes_on {
                watch.wait(watch.mark(), i64::MAX, false);
            }
            watch.end(1400);
            watch.wait(watch.mark(), i64::MAX, true);
            watch.look();
            let waited = if goes_on { 400 } else { 0 };
            assert_eq!(watch.waited_ms(), waited);
            assert_eq!(watch.go_on().1, goes_on.then_some((1000, 1400)));
        }
    }

    #[test]
    fn the_provider_heartbeat_records_a_gap() {
        use crate::trial::{CallMonitor, Calling, Talk};
        use std::{cell::RefCell, os::unix::net::UnixStream, sync::atomic::AtomicBool};

        // Simulate a process stop immediately before the first heartbeat.
        let mut start = Reading::now();
        let gap = ABSENT_MS * NS_PER_MS;
        start.boot -= gap;
        start.before -= gap;
        start.after -= gap;
        let mut quiet = |_| {};
        // Nobody listens to a worker that has gone, so that keeps no time.
        let (stream, worker) = UnixStream::pair().unwrap();
        drop(worker);
        let talk = Talk {
            program: None,
            pool: None,
            db: &rusqlite::Connection::open_in_memory().unwrap(),
            plan: &modernflowbench_core::suite::fixture::locked(),
            stream: &stream,
            session: "session",
            heard: Default::default(),
            halt: &|_| true,
            after: 0,
            offline: Default::default(),
            breaks: Default::default(),
            cancel: &AtomicBool::new(false),
            timing: Default::default(),
            on_wait: RefCell::new(&mut quiet),
            remaining: 0,
            pending: None,
            summary: None,
            operations: 0,
            recorder: None,
            watch: Watch::new(start, TimeLimit::at(i64::MAX)),
        };
        let watch = &talk.watch;
        let call = Calling {
            talk: &talk,
            approval: None,
        };
        call.during_reply(|| {
            // If the provider finishes first, the coordinator can observe
            // the gap itself and hide a heartbeat that lost the pause.
            let until = Instant::now() + Duration::from_secs(5);
            let mut last = start.boot;
            for _ in 0..8 {
                while watch.0.lock().unwrap().last.boot == last {
                    assert!(Instant::now() < until, "no provider heartbeat");
                    sleep(Duration::from_millis(1));
                }
                last = watch.0.lock().unwrap().last.boot;
            }
            crate::broker::Outcome::Late
        });
        assert!(watch.absent());
        let duration = Reading::now().ms() - start.ms();
        assert!(watch.paused_ms(duration as u64) >= ABSENT_MS as u64);
    }

    #[test]
    fn no_moment_is_missing_next_to_a_provider() {
        for takes in [0, 200] {
            // This happened just before the provider was asked.
            let mut earlier = Reading::now();
            earlier.boot -= ABSENT_MS * NS_PER_MS;
            let watch = Watch::new(earlier, TimeLimit::at(i64::MAX));
            watch.during(|| sleep(Duration::from_millis(takes)));
            watch.look();
            assert!(watch.absent(), "{takes}");
            let watch = Watch::new(Reading::now(), TimeLimit::at(i64::MAX));
            watch.during(|| sleep(Duration::from_millis(takes)));
            watch.look();
            assert!(!watch.absent(), "{takes}");
        }
    }
}
