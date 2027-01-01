//! Observation is separate from deciding the outcome or recovering the edit.
//! Only the activity reader ever follows the link from a trial to this data.
pub(super) mod sampler;
use super::{End, File, Refusal, Report, Result, Trial, Watch, boot_ms, files};
use modernflowbench_core::suite::activity::{
    Activity, MAX_REPORT_BYTES, Observed, Reading, Reason,
};
use rustix::fs::{Mode, OFlags, ResolveFlags, openat2};
use sampler::Sampler;
use std::{cell::RefCell, io::Read};

// Only tests can make a comparison run without activity. The watch keeps
// its trial-2 pause total in both cases.
#[cfg(test)]
thread_local! {
    static ENABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

pub(super) fn enabled() -> bool {
    #[cfg(test)]
    {
        ENABLED.get()
    }
    #[cfg(not(test))]
    {
        true
    }
}

#[cfg(test)]
pub(super) fn recording<T>(on: bool, run: impl FnOnce() -> T) -> T {
    let previous = ENABLED.replace(on);
    let value = run();
    ENABLED.set(previous);
    value
}

pub(super) const NAME: &str = "mfb-activity-1.json";
const LIMIT: usize = 10_000;
type Measurement<T> = std::result::Result<T, Reason>;

/// Read once after shutdown. Even syntactically perfect contents are a worker
/// claim. Pin the inode before testing its type, without opening a device.
fn harness(scratch: Option<File>) -> Measurement<Vec<u8>> {
    let dir = scratch.ok_or(Reason::Unavailable)?;
    let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let inside = ResolveFlags::BENEATH | ResolveFlags::NO_XDEV;
    let entry = openat2(dir, NAME, flags, Mode::empty(), inside).map_err(|e| match e {
        rustix::io::Errno::NOENT => Reason::NotReported,
        _ => Reason::Unavailable,
    })?;
    let entry = File::from(entry);
    let meta = entry.metadata().map_err(|_| Reason::Unavailable)?;
    if !meta.is_file() {
        return Err(Reason::InvalidReport);
    }
    if meta.len() > MAX_REPORT_BYTES as u64 {
        return Err(Reason::Limit);
    }
    let file = rustix::fs::open(
        files::path(&entry),
        OFlags::RDONLY | OFlags::NOATIME | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| Reason::Unavailable)?;
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    File::from(file)
        .take(MAX_REPORT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Reason::Unavailable)?;
    if bytes.len() as u64 != meta.len() {
        return Err(Reason::Unavailable);
    }
    Ok(bytes)
}

pub(super) struct Recorder {
    pub sampler: Option<Sampler>,
    began: i64,
    model: RefCell<Vec<[u64; 2]>>,
    between: Vec<[u64; 2]>,
    provider: RefCell<Vec<[u64; 2]>>,
    delivered: Option<u64>,
    in_request: bool,
}

impl Recorder {
    pub(super) fn new(began: i64) -> Self {
        Self {
            sampler: None,
            began,
            model: RefCell::default(),
            between: Vec::new(),
            provider: RefCell::default(),
            delivered: None,
            in_request: false,
        }
    }

    fn offset(&self, at: i64) -> u64 {
        (at - self.began) as u64
    }

    pub(super) fn request(&mut self, at: i64) {
        self.in_request = true;
        if let Some(start) = self.delivered.take()
            && self.between.len() <= LIMIT
        {
            self.between.push([start, self.offset(at)]);
        }
    }

    pub(super) fn delivered(&mut self, at: i64) {
        self.in_request = false;
        self.delivered = Some(self.offset(at));
    }

    // The two boot-clock readings around an actual wait for allowance.
    pub(super) fn allowance_wait(&self, from: i64, to: i64) {
        let mut spans = self.provider.borrow_mut();
        if spans.len() <= LIMIT {
            spans.push([self.offset(from), self.offset(to)]);
        }
    }

    pub(super) fn model<T>(&self, reply: impl FnOnce() -> T) -> T {
        let stop = self
            .sampler
            .as_ref()
            .and_then(|sampler| sampler.request(self.model.borrow().len()));
        let start = self.offset(boot_ms());
        let value = reply();
        let end = self.offset(boot_ms());
        drop(stop);
        let mut spans = self.model.borrow_mut();
        if spans.len() <= LIMIT {
            spans.push([start, end]);
        }
        value
    }

    pub(super) fn finish(
        mut self,
        report: &Report,
        watch: &Watch,
        scratch: Option<File>,
    ) -> Evidence {
        let mut seen = self.observations(report, watch);
        if let Ok(observed) = &mut seen {
            let duration = observed.duration_ms;
            observed.file_states =
                Sampler::collect(self.sampler.take(), self.began, &observed.model, duration);
        }
        Evidence {
            launch_ms: self.began as u64,
            seen,
            report: harness(scratch),
        }
    }

    fn observations(&self, report: &Report, watch: &Watch) -> Measurement<Observed> {
        let duration_ms = report.duration_ms.ok_or(Reason::Unavailable)?;
        let mut model = self.model.borrow().clone();
        // The rest of an open call is only the wait for its bill.
        for [_, end] in &mut model {
            *end = self.offset(watch.within(self.began + *end as i64));
        }
        if [
            self.provider.borrow().len(),
            self.between.len(),
            model.len(),
        ]
        .into_iter()
        .any(|n| n > LIMIT)
        {
            return Err(Reason::Limit);
        }
        let forced = matches!(report.end, End::Timeout | End::Cancelled) && !self.in_request;
        Ok(Observed {
            duration_ms,
            pauses: watch.intervals(duration_ms).ok_or(Reason::Limit)?,
            model,
            provider_limit: self.provider.borrow().clone(),
            between_calls: self.between.clone(),
            cutoff_ms: forced.then_some(duration_ms),
            file_states: vec![],
            // systemd can collect the group before we can prove it empty.
            // Never report a live sample as the final total in any arm.
            cpu_ms: Reading::missing(Reason::Unavailable),
            peak_memory_bytes: Reading::missing(Reason::Unavailable),
        })
    }
}

pub(super) struct Evidence {
    launch_ms: u64,
    seen: Measurement<Observed>,
    report: Measurement<Vec<u8>>,
}

fn absent(report: &Report) -> Reason {
    if report.end == End::NotStarted {
        Reason::NotApplicable
    } else {
        Reason::CoordinatorLost
    }
}

/// The trial is already frozen. Bad measurements leave reasons in the
/// separate document. A rules digest and an attempt digest are trusted here.
pub(super) fn document(trial: &Trial, pin: &str, evidence: Option<Evidence>) -> Result<Activity> {
    let attempt = modernflowbench_core::suite::Sha::try_from(trial.attempt().to_owned())
        .map_err(Refusal::from)?;
    let missing =
        |reason| Activity::record_pinned(attempt.clone(), Reading::missing(reason), None, pin);
    let Some(evidence) = evidence else {
        // A failed handoff spent the launch but never started the worker.
        // The coordinator measured zero work. Recovery has no duration.
        if trial.report().duration_ms == Some(0) {
            let unknown = Reading::missing(Reason::Unavailable);
            let empty = Observed {
                duration_ms: 0,
                pauses: vec![],
                model: vec![],
                provider_limit: vec![],
                between_calls: vec![],
                cutoff_ms: None,
                file_states: vec![],
                cpu_ms: unknown.clone(),
                peak_memory_bytes: unknown,
            };
            return Ok(Activity::record_pinned(
                attempt,
                Reading::known(empty),
                None,
                pin,
            )?);
        }
        return Ok(missing(absent(trial.report()))?);
    };
    let seen = match evidence.seen {
        Ok(seen) => seen,
        Err(reason) => return Ok(missing(reason)?),
    };
    let activity = Activity::from_harness(
        attempt.clone(),
        Reading::known(seen),
        evidence.report.as_deref().map_err(|e| *e),
        pin,
        evidence.launch_ms,
    );
    Ok(activity.or_else(|_| missing(Reason::Unavailable))?)
}

pub(super) fn verify(activity: &Activity, report: &Report) -> Result<()> {
    let valid = match (report.duration_ms, activity.observed().get()) {
        (None, Err(reason)) => reason == absent(report),
        (Some(_), Err(Reason::Limit | Reason::Unavailable)) => true,
        (Some(duration), Ok(seen)) => {
            let paused = seen.pauses.iter().map(|[a, b]| b - a).sum();
            duration == seen.duration_ms && report.paused_ms == Some(paused)
        }
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        Err(Refusal::Mismatch.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use modernflowbench_core::suite::{Proof, activity::rules_digest, fixture::locked};
    use serde_json::json;

    #[test]
    fn inconsistent_observations_become_unavailable() {
        let plan = locked();
        let fake = crate::trial::tests::Fake::new(|inside, _| inside.answer());
        let mut runner = fake.create(&plan).unwrap();
        let turn = runner.turn().unwrap().unwrap();
        let trial = runner
            .run(turn, None, &crate::trial::tests::never())
            .unwrap();
        let recorder = Recorder::new(0);
        let duration = trial.report().duration_ms.unwrap();
        // The model cannot have been busy past the end of this trial.
        recorder.model.borrow_mut().push([0, duration + 1]);
        let evidence = recorder.finish(
            trial.report(),
            &Watch::scripted(&[], crate::trial::TimeLimit::at(i64::MAX)),
            None,
        );
        let activity = document(&trial, &rules_digest(), Some(evidence)).unwrap();
        assert_eq!(activity.observed().get(), Err(Reason::Unavailable));
        assert_eq!(activity.commands().unwrap_err(), Reason::Unavailable);
        verify(&activity, trial.report()).unwrap();
    }

    fn scripted_report() -> Report {
        Report {
            attempt: "b".repeat(32).try_into().unwrap(),
            cell: 0,
            duration_ms: Some(3000),
            paused_ms: Some(1000),
            end: End::Timeout,
            detail: Some("deadline".into()),
            answer: None,
            operations: vec![],
            omitted: None,
            proof: Proof::Emptied,
            exit_code: None,
            oom_kills: Some(0),
            refused_processes: Some(0),
        }
    }

    #[test]
    fn a_scripted_allowance_wait_pause_and_timeout_take_their_own_time() {
        let mut report = scripted_report();
        // Two short sleeps during the check. Any single gap of a second
        // would interrupt the trial instead of timing out.
        let ticks = [
            (500, 500),
            (1000, 500),
            (1550, 550),
            (2200, 1200),
            (3000, 2000),
        ];
        let watch = Watch::scripted(&ticks, crate::trial::TimeLimit::at(i64::MAX));
        for _ in ticks {
            watch.look();
        }
        assert!(!watch.absent());
        let mut recorder = Recorder::new(7000);
        recorder.request(7000);
        recorder.allowance_wait(7000, 7300);
        recorder.model.borrow_mut().push([300, 400]);
        recorder.delivered(7400);
        recorder.request(9000);
        assert_eq!(
            recorder.observations(&report, &watch).unwrap().cutoff_ms,
            None
        );
        recorder.delivered(9100);
        let seen = recorder.observations(&report, &watch).unwrap();
        assert_eq!(seen.cpu_ms.get(), Err(Reason::Unavailable));
        assert_eq!(seen.peak_memory_bytes.get(), Err(Reason::Unavailable));
        assert_eq!(seen.cutoff_ms, Some(3000));
        let bytes=json!({"format":"activity-report-1","commands":[
            {"start_ms":7450,"end_ms":8650,"status":"failed","start_state":1,"end_state":1,"steps":["pytest"],"cwd":"/"},
            {"start_ms":8600,"end_ms":8750,"status":"passed","start_state":1,"end_state":1,"steps":["ls"],"cwd":"/"},
            {"start_ms":9200,"end_ms":null,"status":"running","start_state":1,"end_state":null,"steps":["pytest"],"cwd":"/"}
        ],"final_state":null}).to_string();
        let activity = Activity::from_harness(
            "a".repeat(64).try_into().unwrap(),
            Reading::known(seen),
            Ok(bytes.as_bytes()),
            &rules_digest(),
            7000,
        )
        .unwrap();
        // Python independently checks the same timeline and digest.
        let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!(
            "../../../bench-core/src/suite/activity/examples.json"
        ))
        .unwrap();
        let hand = cases
            .into_iter()
            .find(|case| case["name"] == "scripted allowance, pause, overlap and coordinator stop")
            .unwrap();
        let summary = activity.summary();
        assert_eq!(json!(summary), hand["expected"]);
        assert_eq!(
            format!(
                "{:x}",
                <sha2::Sha256 as sha2::Digest>::digest(activity.bytes())
            ),
            hand["activity_digest"]
        );
        assert_eq!(
            json!(summary.split.get().unwrap()),
            json!({"checks_ms":1000,"model_ms":100,"other_tools_ms":100,"provider_limit_ms":300,"paused_ms":1000,"mixed_ms":0,"unknown_ms":0,"idle_ms":500})
        );
        assert_eq!(summary.between_calls_ms.get(), Ok(&600));
        assert_eq!(summary.checks.get().unwrap().unfinished, 1);
        verify(&activity, &report).unwrap();
        report.paused_ms = Some(0);
        assert!(verify(&activity, &report).is_err());
        report.paused_ms = Some(1000);
        report.duration_ms = Some(3001);
        assert!(verify(&activity, &report).is_err());
        for _ in 0..=LIMIT {
            recorder.allowance_wait(9200, 9201);
        }
        assert_eq!(recorder.observations(&report, &watch), Err(Reason::Limit));
    }

    #[test]
    fn a_missing_duration_must_distinguish_a_lost_coordinator_from_no_launch() {
        let mut report = Report {
            duration_ms: None,
            paused_ms: None,
            end: End::NotStarted,
            detail: None,
            proof: Proof::Absent,
            oom_kills: None,
            refused_processes: None,
            ..scripted_report()
        };
        for reason in [
            Reason::NotApplicable,
            Reason::CoordinatorLost,
            Reason::Unavailable,
        ] {
            let activity = Activity::record(
                "a".repeat(64).try_into().unwrap(),
                Reading::missing(reason),
                None,
            )
            .unwrap();
            report.end = End::NotStarted;
            assert_eq!(
                verify(&activity, &report).is_ok(),
                reason == Reason::NotApplicable
            );
            report.end = End::Interrupted;
            assert_eq!(
                verify(&activity, &report).is_ok(),
                reason == Reason::CoordinatorLost
            );
        }
    }
}
