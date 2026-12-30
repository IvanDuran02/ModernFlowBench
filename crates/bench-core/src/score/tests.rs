use super::*;
use proptest::prelude::*;
use serde_json::{Value, json};

fn cell(code: u8, cost: Option<u64>) -> Observation {
    let outcome = match code {
        b'P' | b'D' => Outcome::Pass,
        b'F' => Outcome::Fail,
        b'?' => Outcome::Invalid,
        b'-' => Outcome::Unrun,
        _ => panic!("unknown vector code"),
    };
    Observation {
        outcome,
        matched: code != b'D',
        cost,
        elapsed_ms: None,
    }
}

fn vectors() -> Value {
    serde_json::from_str(include_str!("../../../../plan/m0/fixtures/scoring.json")).unwrap()
}

#[test]
fn hand_scored_vectors() {
    for case in vectors()["vectors"].as_array().unwrap() {
        let mut tasks = Vec::new();
        for (i, row) in case["rows"].as_array().unwrap().iter().enumerate() {
            let (n, weight, a, b): (usize, u64, String, String) =
                serde_json::from_value(row.clone()).unwrap();
            let cost = case["costs"][i].as_u64();
            assert_eq!(a.len(), b.len());
            assert!(!a.is_empty() && n <= (25_000 - tasks.len() * a.len()) / a.len());
            let repetitions = a
                .bytes()
                .zip(b.bytes())
                .map(|(l, r)| [cell(l, cost), cell(r, cost)])
                .collect();
            tasks.extend(std::iter::repeat_n(
                Task {
                    weight,
                    repetitions,
                },
                n,
            ));
        }
        let result = Reducer::Paired.compare(&tasks).unwrap();
        assert_eq!(
            Reducer::Subscription.compare(&tasks).unwrap(),
            result,
            "{}",
            case["id"]
        );
        let mut actual = json!({"delta_ppm":result.delta_ppm,"lower_ppm":result.lower_ppm,"upper_ppm":result.upper_ppm,
            "scheduled":result.arms.each_ref().map(|a|a.scheduled),"successes":result.arms.each_ref().map(|a|a.passed)});
        if case["expected"].get("observed_cost").is_some() {
            for arm in &result.arms {
                actual["observed_cost"] = json!(arm.observed_per_delivery_usd_micros);
                actual["weighted_cost"] = json!(arm.weighted_per_delivery_usd_micros);
                assert_eq!(actual, case["expected"]);
            }
        }
        assert_eq!(actual, case["expected"], "{}", case["id"]);
        if case["id"] == "demo" {
            assert_eq!(tasks[0].consistency(), Some([(true, false), (true, true)]));
        }
        if case["id"] == "order" {
            let mut last_only = tasks.clone();
            for task in &mut last_only {
                task.repetitions.remove(0);
            }
            assert_eq!(compare(&last_only).unwrap().delta_ppm, Some(1_000_000));
            assert_ne!(compare(&last_only).unwrap(), result);
        }
        tasks.reverse();
        for task in &mut tasks {
            task.repetitions.reverse();
        }
        assert_eq!(compare(&tasks).unwrap(), result);
    }
}

#[test]
fn accounting() {
    let vectors = vectors();
    let child = &vectors["accounting"][0];
    assert_eq!(
        total([
            child["exclusive"].as_u64(),
            child["child_inclusive"].as_u64()
        ]),
        Ok(child["expected_total"].as_u64())
    );
    let retry = &vectors["accounting"][1];
    let spend = total(
        retry["charges"]
            .as_array()
            .unwrap()
            .iter()
            .map(Value::as_u64),
    )
    .unwrap();
    let result = compare(&[Task {
        weight: 1,
        repetitions: vec![[cell(b'P', spend); 2]],
    }])
    .unwrap();
    assert_eq!(result.arms[0].scheduled, 1);
    assert_eq!(
        result.arms[0].total_usd_micros,
        retry["expected_total"].as_u64()
    );
    assert_eq!(total([Some(LIMIT), Some(1)]), Err(Error::Overflow));
    assert_eq!(total([Some(0), None]), Ok(None));
    for (n, want) in [(-5, -2), (-3, -2), (1, 0), (3, 2), (5, 2)] {
        assert_eq!(round(n, 2), Ok(want));
    }
}

#[test]
fn reject_invalid_designs() {
    assert_eq!(compare(&[]), Err(Error::InvalidDesign));
    let mut t = Task {
        weight: 0,
        repetitions: vec![[cell(b'P', None); 2]],
    };
    assert!(compare(&[t.clone()]).is_err());
    t.weight = 1;
    let first = t.clone();
    t.repetitions.push(t.repetitions[0]);
    assert!(compare(&[first, t.clone()]).is_err());
    assert!(compare(&vec![t; 12_501]).is_err());
}

proptest! {
    #[test]
    fn laws(rows in prop::collection::vec((1u64..=100,0usize..5,0usize..5),1..=3)) {
        let codes=b"FP?-D";
        let mut tasks:Vec<_>=rows.into_iter().map(|(weight,a,b)| Task{weight,repetitions:vec![[cell(codes[a],Some(1)),cell(codes[b],Some(2))]]}).collect();
        let original=compare(&tasks).unwrap();
        let mut swapped=tasks.clone();
        for t in &mut swapped {t.repetitions[0].swap(0,1);}
        let mirror=compare(&swapped).unwrap();
        prop_assert_eq!(mirror.delta_ppm,original.delta_ppm.map(|x|-x));
        prop_assert_eq!((mirror.lower_ppm,mirror.upper_ppm),(-original.upper_ppm,-original.lower_ppm));
        let mut endpoints=(i64::MAX,i64::MIN);
        // Enumerate every possible assignment of up to six unknown cells.
        for mask in 0..1<<(tasks.len()*2) {
            let mut filled=tasks.clone();
            for (i,c) in filled.iter_mut().flat_map(|t| t.repetitions[0].iter_mut()).enumerate() {
                if !c.matched || c.outcome.strict_pass().is_none() {
                    *c=cell(codes[(mask>>i)&1],c.cost);
                }
            }
            let delta=compare(&filled).unwrap().delta_ppm.unwrap();
            endpoints=(endpoints.0.min(delta),endpoints.1.max(delta));
            for t in &mut filled {t.repetitions[0][1]=t.repetitions[0][0];}
            prop_assert_eq!(compare(&filled).unwrap().delta_ppm,Some(0));
        }
        prop_assert_eq!(endpoints,(original.lower_ppm,original.upper_ppm));
        for t in &mut tasks { t.repetitions.push(t.repetitions[0]); }
        let repeated=compare(&tasks).unwrap();
        prop_assert_eq!(original.delta_ppm,repeated.delta_ppm);
        for t in &mut tasks {for pair in &mut t.repetitions { if pair[0].outcome==Outcome::Fail {pair[0].outcome=Outcome::Pass;} }}
        let improved=compare(&tasks).unwrap().arms[0].scheduled_rate_ppm;
        prop_assert!((original.arms[0].scheduled_rate_ppm..=1_000_000).contains(&improved));
    }
}

// Every generated plan balances successes within tasks. A last-only reducer
// instead reports a full-scale advantage in the direction of the last pair.
proptest! {
    #[test]
    fn reject_last_only(weights in prop::collection::vec(1_u64..=100, 1..=20), reverse in any::<bool>()) {
        let mut rows = vec![[cell(b'P', None), cell(b'F', None)], [cell(b'F', None), cell(b'P', None)]];
        if reverse { rows.reverse(); }
        let mut tasks: Vec<_> = weights.into_iter().map(|weight| Task {
            weight, repetitions: rows.clone()
        }).collect();
        prop_assert_eq!(compare(&tasks).unwrap().delta_ppm, Some(0));
        for task in &mut tasks { task.repetitions.remove(0); }
        prop_assert_ne!(compare(&tasks).unwrap().delta_ppm, Some(0));
    }
}
