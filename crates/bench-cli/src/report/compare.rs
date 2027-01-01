use super::{Disturbed, Limited, Place, Refusal, Result, Time, Usage};
use modernflowbench_core::{
    Outcome,
    score::{self, Task},
    suite::activity::FinalVersion,
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Serialize)]
pub(super) struct Arm {
    pub name: String,
    pub scheduled: usize,
    pub passed: usize,
    pub failed: usize,
    pub invalid: usize,
    pub unrun: usize,
    pub not_run_yet: usize,
    pub valid_rate_ppm: Option<i64>,
    pub scheduled_rate_ppm: i64,
    pub weighted_rate_ppm: Option<i64>,
    pub total_usd_micros: Option<u64>,
    pub observed_per_delivery_usd_micros: Option<i64>,
    pub weighted_per_delivery_usd_micros: Option<i64>,
    // Take the pause from the place at the requested rank, even in a tie.
    pub p50: Time,
    pub p95: Time,
    pub paired: Paired,
    pub final_checks: BTreeMap<&'static str, [usize; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<Usage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grading: Option<Disturbed>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limits: Option<Limited>,
}

#[derive(Serialize)]
pub(super) struct Paired {
    pub total_ms: Option<u64>,
    pub weighted_mean_ms: Option<u64>,
    pub reason: Option<&'static str>,
    pub includes_pause: Option<bool>,
    pub pause_reason: Option<&'static str>,
    pub reported_share_ppm: Option<u64>,
    pub share_reason: Option<&'static str>,
}

pub(super) struct Comparison {
    pub arms: [Arm; 2],
    pub score: score::Comparison,
    pub paired_tasks: usize,
    pub paired_rounds: usize,
    pub reported_rounds: usize,
}

type Pair<'a> = [&'a Place; 2];

pub(super) fn reduce(places: &[Place], arms: [&str; 2]) -> Result<Comparison> {
    let mut matrix = BTreeMap::new();
    for p in places {
        let pair = matrix.entry((p.task, p.round)).or_insert([None; 2]);
        pair[usize::from(p.arm == arms[1])] = Some(p);
    }
    let mut tasks = BTreeMap::new();
    let mut paired = Vec::new();
    let mut reported = Vec::new();
    for ((task, _), pair) in matrix {
        let [Some(a), Some(b)] = pair else {
            return Err(Refusal::Mismatch.into());
        };
        let row = [a, b].map(Place::observation);
        tasks
            .entry(task)
            .or_insert_with(|| Task {
                weight: a.weight,
                repetitions: Vec::new(),
            })
            .repetitions
            .push(row);
        if row.iter().all(|c| c.outcome.strict_pass().is_some()) {
            paired.push([a, b]);
            if [a, b]
                .iter()
                .all(|p| p.checks().is_some_and(|c| c.share.get().is_ok()))
            {
                reported.push([a, b]);
            }
        }
    }
    let tasks: Vec<_> = tasks.into_values().collect();
    let score = score::compare(&tasks).map_err(|_| Refusal::Limit("comparison"))?;
    let make = |i: usize| -> Result<Arm> {
        let rows = places.iter().filter(|p| p.arm == arms[i]);
        let mut counts = BTreeMap::from(
            ["passed", "failed", "changed", "never_checked", "unknown"].map(|k| (k, [0; 3])),
        );
        let mut times = Vec::new();
        let mut pending = 0;
        for p in rows {
            pending += usize::from(p.status == "not_run_yet");
            times.push(p.elapsed);
            let column = match p.observation().outcome {
                Outcome::Pass => 0,
                Outcome::Fail => 1,
                Outcome::Invalid => 2,
                Outcome::Unrun => continue,
            };
            let state = match p.checks().and_then(|c| c.final_version.get().ok()) {
                Some(FinalVersion::Passed) => "passed",
                Some(FinalVersion::Failed) => "failed",
                Some(FinalVersion::Changed) => "changed",
                Some(FinalVersion::NeverChecked) => "never_checked",
                None => "unknown",
            };
            counts.get_mut(state).unwrap()[column] += 1;
        }
        times.sort_by_key(|t| t.ms);
        let percentile = |p: usize| {
            if times[0].ms.is_none() {
                times[0]
            } else {
                times[(times.len() * p).div_ceil(100) - 1]
            }
        };
        let summary = &score.arms[i];
        let (p50, p95) = (percentile(50), percentile(95));
        if (p50.ms, p95.ms) != (summary.p50_ms, summary.p95_ms) {
            return Err(Refusal::Mismatch.into());
        }
        Ok(Arm {
            name: arms[i].into(),
            scheduled: summary.scheduled,
            passed: summary.passed,
            failed: summary.failed,
            invalid: summary.invalid,
            unrun: summary.unrun - pending,
            not_run_yet: pending,
            valid_rate_ppm: summary.valid_rate_ppm,
            scheduled_rate_ppm: summary.scheduled_rate_ppm,
            weighted_rate_ppm: summary.weighted_rate_ppm,
            total_usd_micros: summary.total_usd_micros,
            observed_per_delivery_usd_micros: summary.observed_per_delivery_usd_micros,
            weighted_per_delivery_usd_micros: summary.weighted_per_delivery_usd_micros,
            p50,
            p95,
            paired: compare_time(&paired, &reported, i)?,
            final_checks: counts,
            provider: None,
            grading: None,
            limits: None,
        })
    };
    Ok(Comparison {
        arms: [make(0)?, make(1)?],
        score,
        paired_tasks: paired
            .iter()
            .map(|p| p[0].task)
            .collect::<BTreeSet<_>>()
            .len(),
        paired_rounds: paired.len(),
        reported_rounds: reported.len(),
    })
}

// Each task contributes its mean, even if it has fewer surviving rounds.
// For the check share take the ratio of the weighted means of check and
// active time. Keep both sums exact until the final rounding.
fn weighted(
    pairs: &[Pair<'_>],
    i: usize,
    measure: impl Fn(&Place) -> [u64; 2],
    scale: u64,
    upper: u64,
) -> u64 {
    // reduce() visits pairs in task and round order. Tasks with the same
    // number of rounds have a common divisor, so combine their terms.
    let mut sums = BTreeMap::<usize, [i128; 2]>::new();
    for rounds in pairs.chunk_by(|a, b| a[0].task == b[0].task) {
        let sum = sums.entry(rounds.len()).or_default();
        for pair in rounds {
            let p = pair[i];
            let [n, d] = measure(p);
            let weight = i128::from(p.weight);
            sum[0] += weight * i128::from(n);
            sum[1] += weight * i128::from(d);
        }
    }

    // Compare the result with q + 1/2. Weight and total elapsed time
    // each fit in 53 bits. Even scaling by 2,000,001 fits in i128.
    let (mut lo, mut hi) = (0, upper);
    while lo < hi {
        let q = (lo + hi) / 2;
        let mut terms: Vec<_> = sums
            .iter()
            .map(|(&k, &[n, d])| {
                (
                    2 * i128::from(scale) * n - i128::from(2 * q + 1) * d,
                    k as i128,
                )
            })
            .collect();
        let order = sum_sign(&mut terms);
        if order.is_gt() || (order.is_eq() && q % 2 == 1) {
            lo = q + 1;
        } else {
            hi = q;
        }
    }
    lo
}

// The common denominator for 1..=100 rounds can exceed 128 bits.
// Split off the whole part, leaving each remainder in [0, divisor).
// Scale by successive integers until the sign is clear. Each fraction
// becomes integral by the time we multiply by its own divisor.
fn sum_sign(terms: &mut [(i128, i128)]) -> std::cmp::Ordering {
    let mut whole = 0;
    for factor in 1..=100 {
        whole *= factor;
        for (n, d) in &mut *terms {
            let scaled = *n * factor;
            whole += scaled.div_euclid(*d);
            *n = scaled.rem_euclid(*d);
        }
        if whole > 0 || whole <= -(terms.len() as i128) || terms.iter().all(|&(n, _)| n == 0) {
            break;
        }
    }
    whole.cmp(&0)
}

fn compare_time(pairs: &[Pair<'_>], reported: &[Pair<'_>], i: usize) -> Result<Paired> {
    let mut reason = pairs.is_empty().then_some("no_pairs");
    let mut pause_reason = None;
    let mut paused = false;
    for pair in pairs {
        let p = pair[i];
        if p.elapsed.ms.is_none() {
            reason = p.elapsed.reason;
        }
        paused |= p.elapsed.paused_ms.is_some_and(|ms| ms > 0);
        pause_reason = pause_reason.or(p.elapsed.pause_reason);
    }
    let total = score::total(pairs.iter().map(|p| p[i].elapsed.ms))
        .map_err(|_| Refusal::Limit("elapsed total"))?
        .filter(|_| reason.is_none());
    Ok(Paired {
        total_ms: total,
        weighted_mean_ms: total
            .map(|limit| weighted(pairs, i, |p| [p.elapsed.ms.unwrap(), 1], 1, limit)),
        reason,
        includes_pause: (reason.is_none() && (paused || pause_reason.is_none())).then_some(paused),
        pause_reason: pause_reason.or(reason),
        reported_share_ppm: (!reported.is_empty()).then(|| {
            weighted(
                reported,
                i,
                |p| *p.checks().unwrap().share.get().unwrap(),
                1_000_000,
                1_000_000,
            )
        }),
        share_reason: reported.is_empty().then_some("no_paired_reports"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn place(arm: &str, round: u64, ms: Option<u64>, paused: Option<u64>) -> Place {
        Place {
            position: 1,
            task: 1,
            weight: 1,
            round,
            arm: arm.into(),
            status: if ms.is_some() { "pass" } else { "invalid" }.into(),
            reason: "verified".into(),
            drift: "unknown".into(),
            regression: "none".into(),
            elapsed: Time {
                ms,
                reason: ms.is_none().then_some("coordinator_lost"),
                paused_ms: paused,
                pause_reason: paused.is_none().then_some("not_recorded"),
            },
            cost_usd_micros: Value::Null,
            tokens: None,
            provisional: None,
            attempts: Vec::new(),
        }
    }

    #[test]
    fn matched_grades_and_fractional_task_means() {
        let mut places = [
            place("ordinary", 1, Some(0), Some(0)),
            place("current", 1, Some(0), Some(0)),
        ];
        for p in &mut places {
            p.drift = "matched".into();
        }
        places[0].status = "fail".into();
        let result = reduce(&places, ["ordinary", "current"]).unwrap();
        assert_eq!(result.score.delta_ppm, Some(1_000_000));
        assert_eq!(result.arms[0].paired.weighted_mean_ms, Some(0));

        // 1/2 - 1/3 - 1/6 is an exact tie. A single round out of 97
        // decides either side. All divisors in a full plan must work.
        for n in -1..=1 {
            let mut terms = [(1, 2), (-1, 3), (-1, 6), (n, 97)];
            assert_eq!(sum_sign(&mut terms), n.cmp(&0));
        }
        let mut terms: Vec<_> = (1..=100).flat_map(|k| [(1, k), (-1, k)]).collect();
        assert!(sum_sign(&mut terms).is_eq());
    }

    #[test]
    fn pair_by_task_and_round_and_keep_legacy_pauses_unknown() {
        let mut places = [
            place("ordinary", 2, Some(5), None),
            place("current", 1, Some(110), Some(0)),
            place("ordinary", 1, Some(6), Some(2)),
            place("current", 2, Some(111), Some(0)),
        ];
        let calculate = |rows: &[Place]| reduce(rows, ["ordinary", "current"]).unwrap();
        let comparison = calculate(&places);
        assert_eq!(comparison.paired_tasks, 1);
        assert_eq!(comparison.paired_rounds, 2);
        let ordinary = &comparison.arms[0];
        assert_eq!(ordinary.p50.pause_reason, Some("not_recorded"));
        assert_eq!(ordinary.p95.paused_ms, Some(2));
        assert_eq!(ordinary.paired.weighted_mean_ms, Some(6));
        assert_eq!(ordinary.paired.includes_pause, Some(true));
        assert_eq!(ordinary.paired.pause_reason, Some("not_recorded"));
        assert_eq!(comparison.arms[1].paired.weighted_mean_ms, Some(110));
        places[1] = place("current", 1, None, None);
        let comparison = calculate(&places);
        assert_eq!(comparison.paired_rounds, 1);
        assert_eq!(comparison.arms[0].paired.total_ms, Some(5));
        assert_eq!(comparison.arms[0].paired.includes_pause, None);
        assert_eq!(comparison.arms[1].p50.ms, None);
        assert_eq!(comparison.arms[1].p95.reason, Some("coordinator_lost"));
        assert_eq!(comparison.arms[1].final_checks["unknown"], [1, 0, 1]);
        places[0].elapsed.ms = Some((1 << 53) - 1);
        places[1] = place("current", 1, Some(0), Some(0));
        assert!(reduce(&places, ["ordinary", "current"]).is_err());
    }
}
