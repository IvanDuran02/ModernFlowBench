//! The boot clock keeps running through suspend. The monotonic clock stops.
//! Only differences within this trial count, including between provider ticks.
use super::{ABSENT_MS, sandbox};
use rustix::time::{ClockId, clock_gettime};
use std::{
    sync::{
        Mutex,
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

struct Observations {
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
        self.paused_ns += if elapsed - asleep >= ABSENT_MS * NS_PER_MS {
            elapsed
        } else {
            asleep
        };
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

/// The coordinator and the provider heartbeat share one ordered timeline.
pub(super) struct Watch(Mutex<Observations>);

impl Watch {
    pub(super) fn new(start: Reading) -> Self {
        Self(Mutex::new(Observations {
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
    pub(super) fn scripted(times: &[(i64, i64)]) -> Self {
        let sample = |(boot, awake)| Reading {
            boot: boot * NS_PER_MS,
            before: awake * NS_PER_MS,
            after: awake * NS_PER_MS,
        };
        let watch = Self::new(sample((0, 0)));
        watch.0.lock().unwrap().readings = times.iter().copied().map(sample).collect();
        watch
    }

    pub(super) fn look(&self) -> i64 {
        let mut log = self.0.lock().unwrap();
        let now = Reading::now();
        #[cfg(test)]
        let now = log.readings.pop_front().unwrap_or(now);
        log.observe(now);
        now.ms()
    }

    /// The time of the worker is over, although the coordinator may still wait
    /// for something.
    pub(super) fn end(&self, at: i64) {
        self.0.lock().unwrap().ended = Some(at);
    }

    /// The end of that time, if it came before this one.
    pub(super) fn within(&self, at: i64) -> i64 {
        let ended = self.0.lock().unwrap().ended;
        ended.map_or(at, |ended| at.min(ended))
    }

    pub(super) fn absent(&self) -> bool {
        self.0.lock().unwrap().absent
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
        let watch = Watch::new(sample(5_000, 200));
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
        let watch = Watch::new(Reading::read(|_| 900_000));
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
        let watch = Watch::scripted(&[]);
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
        let watch = Watch::new(Reading {
            boot: 0,
            before: 0,
            after: 0,
        });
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
        let watch = Watch::new(Reading {
            boot: 999_990,
            before: 99_990,
            after: 100_000,
        });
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
            deadline: i64::MAX,
            last_reply: i64::MAX,
            offline: None,
            breaks: Default::default(),
            cancel: &AtomicBool::new(false),
            timing: Default::default(),
            on_wait: RefCell::new(&mut quiet),
            remaining: 0,
            pending: None,
            summary: None,
            operations: 0,
            recorder: None,
            watch: Watch::new(start),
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
            let watch = Watch::new(earlier);
            watch.during(|| sleep(Duration::from_millis(takes)));
            watch.look();
            assert!(watch.absent(), "{takes}");
            let watch = Watch::new(Reading::now());
            watch.during(|| sleep(Duration::from_millis(takes)));
            watch.look();
            assert!(!watch.absent(), "{takes}");
        }
    }
}
