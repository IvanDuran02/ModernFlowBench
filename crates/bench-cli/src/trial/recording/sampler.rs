//! Only the coordinator pays for a sample. No reply, heartbeat or worker
//! shutdown waits for this thread. Readings close to either edge of a model
//! wait could hide a harness boundary in the same millisecond, so omit them.
use super::{File, LIMIT, Measurement, Reading, Reason, boot_ms, files::sampling::States};
use modernflowbench_core::suite::GeneratedDirs;
use std::{
    collections::BTreeMap,
    sync::mpsc::{self, Receiver, SyncSender},
    thread::{Builder, JoinHandle},
    time::Duration,
};

const MARGIN: u64 = 50;

enum Request {
    /// During this call, until it ends.
    Call(usize, Receiver<()>),
    /// After the stop. Nothing can change or wait any more.
    Left,
}

#[derive(Default)]
struct Samples {
    rows: BTreeMap<usize, (i64, Measurement<u64>)>,
    left: Option<Measurement<u64>>,
    #[cfg(test)]
    costs: Vec<Cost>,
}

#[cfg(test)]
#[derive(Clone, Copy, Default, Debug)]
pub(in crate::trial) struct Cost {
    pub elapsed: Duration,
    pub cpu: Duration,
}

#[cfg(test)]
thread_local! {
    // Keep a reply open through the margin, then end it just before the walk.
    static END_AFTER_MARGIN: std::cell::Cell<Option<mpsc::Sender<()>>> = const { std::cell::Cell::new(None) };
    // Report each finished sample, so that a reply can wait for it.
    pub(in crate::trial) static SAMPLED: std::cell::Cell<Option<mpsc::Sender<()>>> = const { std::cell::Cell::new(None) };
    pub(in crate::trial) static COSTS: std::cell::Cell<Vec<Cost>> = const { std::cell::Cell::new(Vec::new()) };
}

#[cfg(test)]
fn cpu() -> Duration {
    use rustix::time::{ClockId, clock_gettime};
    let t = clock_gettime(ClockId::ThreadCPUTime);
    Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
}

pub(in crate::trial) struct Sampler {
    requests: SyncSender<Request>,
    thread: JoinHandle<Samples>,
}

impl Sampler {
    pub(in crate::trial) fn start(
        root: Option<File>,
        policy: Option<&GeneratedDirs>,
    ) -> Option<Self> {
        let root = root?;
        let policy = policy.cloned();
        let (requests, pending) = mpsc::sync_channel::<Request>(1);
        #[cfg(test)]
        let mut end_after_margin = END_AFTER_MARGIN.take();
        #[cfg(test)]
        let sampled = SAMPLED.take();
        let thread = Builder::new()
            .spawn(move || {
                let mut states = States::default();
                let mut samples = Samples::default();
                for request in pending {
                    if let Request::Call(_, ended) = &request
                        && ended.recv_timeout(Duration::from_millis(MARGIN))
                            != Err(mpsc::RecvTimeoutError::Timeout)
                    {
                        continue;
                    }
                    #[cfg(test)]
                    drop(end_after_margin.take());
                    let cancelled = || match &request {
                        Request::Call(_, ended) => {
                            !matches!(ended.try_recv(), Err(mpsc::TryRecvError::Empty))
                        }
                        Request::Left => false,
                    };
                    #[cfg(test)]
                    let start = (std::time::Instant::now(), cpu());
                    let sample = states.sample(&root, policy.as_ref(), &cancelled);
                    match request {
                        Request::Call(index, _) => {
                            samples.rows.insert(index, (boot_ms(), sample));
                        }
                        Request::Left => samples.left = Some(sample),
                    }
                    #[cfg(test)]
                    {
                        samples.costs.push(Cost {
                            elapsed: start.0.elapsed(),
                            cpu: cpu() - start.1,
                        });
                        if let Some(sampled) = &sampled {
                            let _ = sampled.send(());
                        }
                    }
                }
                samples
            })
            .ok()?;
        Some(Self { thread, requests })
    }

    pub(super) fn request(&self, index: usize) -> Option<mpsc::Sender<()>> {
        if index >= LIMIT {
            return None;
        }
        let (stop, ended) = mpsc::channel();
        // A busy or failed sampler leaves a missing measurement.
        self.requests.try_send(Request::Call(index, ended)).ok()?;
        Some(stop)
    }

    /// Everything has stopped by now, so the last reading is what the worker
    /// left behind. It takes none of the measured time.
    pub(super) fn collect(
        worker: Option<Self>,
        began: i64,
        model: &[[u64; 2]],
        duration: u64,
    ) -> Vec<(u64, Reading<u64>)> {
        let started = worker.is_some();
        let mut samples = worker
            .and_then(|s| {
                let _ = s.requests.send(Request::Left);
                drop(s.requests);
                s.thread.join().ok()
            })
            .unwrap_or_default();
        #[cfg(test)]
        COSTS.set(samples.costs);
        let mut states = vec![];
        for (index, &[start, end]) in model.iter().enumerate() {
            if end - start < 2 * MARGIN {
                continue;
            }
            let earliest = start + MARGIN;
            let latest = end - MARGIN;
            let (at, reading) = match samples.rows.remove(&index) {
                Some((at, Ok(n))) if (earliest..=latest).contains(&((at - began) as u64)) => {
                    ((at - began) as u64, Reading::known(n))
                }
                Some((_, Err(why))) => (earliest, Reading::missing(why)),
                _ => (earliest, Reading::missing(Reason::Unavailable)),
            };
            states.push((at, reading));
        }
        if started {
            let left = samples.left.unwrap_or(Err(Reason::Unavailable));
            states.push((duration, left.map_or_else(Reading::missing, Reading::known)));
        }
        states
    }
}

#[test]
fn a_full_channel_never_holds_up_a_reply() {
    let (requests, pending) = mpsc::sync_channel(1);
    let (done, wait) = mpsc::channel();
    let thread = std::thread::spawn(move || {
        // Do not read a request. Drop the receiver after a timeout so even
        // a regression to a blocking send can finish the test.
        let result = wait.recv_timeout(Duration::from_secs(5));
        drop(pending);
        result.unwrap();
        Samples::default()
    });
    let sampler = Sampler { requests, thread };
    let _first = sampler.request(0).unwrap();
    assert!(sampler.request(1).is_none());
    done.send(()).unwrap();
    sampler.thread.join().unwrap();
}

#[test]
fn a_reply_ending_after_the_margin_cancels_the_walk() {
    let scratch = crate::broker::tests::Scratch::new();
    let root = File::open(&scratch.0).unwrap();
    let (stop, ended) = mpsc::channel();
    END_AFTER_MARGIN.set(Some(stop));
    let sampler = Sampler::start(Some(root), None).unwrap();
    sampler.requests.send(Request::Call(0, ended)).unwrap();
    drop(sampler.requests);
    let samples = sampler.thread.join().unwrap();
    assert_eq!(samples.rows[&0].1, Err(Reason::Unavailable));
}

#[test]
fn the_last_reading_is_what_the_worker_left_behind() {
    let scratch = crate::broker::tests::Scratch::new();
    let file = scratch.0.join("file");
    std::fs::write(&file, "one").unwrap();
    let sampler = Sampler::start(Some(File::open(&scratch.0).unwrap()), None).unwrap();
    let call = sampler.request(0).unwrap();
    std::thread::sleep(Duration::from_millis(4 * MARGIN));
    drop(call);
    std::fs::write(&file, "two").unwrap();
    // It goes into the queue after a walk, and it is not one of a call.
    let rows = Sampler::collect(Some(sampler), boot_ms() - 1000, &[], 1000);
    assert_eq!(rows, vec![(1000, Reading::known(2))]);
}

#[test]
fn only_samples_inside_a_reply_can_supply_a_state() {
    let (requests, _pending) = mpsc::sync_channel(1);
    let thread = std::thread::spawn(|| {
        let mut samples = Samples::default();
        samples.rows.extend([
            (1, (1100, Ok(1))),
            (2, (1300, Ok(2))),
            (3, (1551, Ok(3))),
            (4, (1800, Err(Reason::Limit))),
        ]);
        samples.left = Some(Ok(5));
        samples
    });
    let sampler = Sampler { requests, thread };
    let rows = Sampler::collect(
        Some(sampler),
        1000,
        &[
            [0, 80],
            [80, 200],
            [200, 400],
            [400, 600],
            [600, 900],
            [900, 1100],
        ],
        1100,
    );
    assert_eq!(
        rows,
        vec![
            (130, Reading::missing(Reason::Unavailable)),
            (300, Reading::known(2)),
            (450, Reading::missing(Reason::Unavailable)),
            (650, Reading::missing(Reason::Limit)),
            (950, Reading::missing(Reason::Unavailable)),
            (1100, Reading::known(5)),
        ]
    );
    // Without a thread, nothing was looked at. With a broken one, nobody knows.
    assert_eq!(Sampler::collect(None, 1000, &[], 1100), vec![]);
    let (requests, _) = mpsc::sync_channel(1);
    let thread = std::thread::spawn(Samples::default);
    let rows = Sampler::collect(Some(Sampler { requests, thread }), 1000, &[], 1100);
    assert_eq!(rows, vec![(1100, Reading::missing(Reason::Unavailable))]);
}
