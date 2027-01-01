use super::*;
use modernflowbench_core::suite::{
    Request,
    fixture::{Fixture, Parcel, earlier_subscription_plan, request},
};
use serde_json::Value;

pub(crate) fn example() -> Value {
    serde_json::from_str(include_str!("../preset.example.json")).unwrap()
}

pub(crate) fn preset() -> Preset {
    Preset::read(example().to_string().as_bytes()).unwrap()
}

/// A plan for the synthetic project with this agent.
pub(crate) fn plan(agent: &Preset) -> Locked {
    planned(agent, |_| ())
}

fn asking(agent: &Preset, change: impl FnOnce(&mut Subscription)) -> Request {
    let pin = |text: &str| Sha::try_from(digest(&json!(text))).unwrap();
    let mut request = request();
    request.config.config_version = "subscription-1".into();
    request.config.max_spend_usd_micros = None;
    let mut route = agent.subscription(&pin("build"), &pin("settings"));
    change(&mut route);
    request.config.subscription = Some(route);
    request.expected = agent.identity();
    request
}

fn planned(agent: &Preset, change: impl FnOnce(&mut Subscription)) -> Locked {
    let draft = Fixture::load().propose(asking(agent, change), &mut Parcel);
    let draft = draft.unwrap();
    let digest = draft.digest().to_owned();
    draft.lock(&digest).unwrap()
}

fn faults(change: impl FnOnce(&mut Value)) -> Vec<&'static str> {
    let mut value = example();
    change(&mut value);
    let read = Preset::read(value.to_string().as_bytes());
    let faults = read.err().unwrap_or_default();
    faults.into_iter().map(|fault| fault.reason).collect()
}

#[test]
fn a_person_learns_of_every_wrong_field_at_once() {
    assert_eq!(faults(|_| ()), Vec::<&str>::new());
    type Row = (&'static str, Value, &'static str);
    let table: [Row; 46] = [
        ("/format", json!("agent-preset-2"), "format"),
        ("/harness", json!("codex"), "format"),
        ("/program", json!("opencode"), "program"),
        ("/program", json!("/usr/bin/open\0code"), "program"),
        ("/model", json!(""), "model"),
        ("/model", json!("two words"), "model"),
        ("/model", json!("modèle"), "model"),
        ("/model", json!("name#high"), "model"),
        ("/model", json!(".5"), "model"),
        ("/model", json!("a".repeat(65)), "model"),
        ("/effort", json!("very high"), "format"),
        ("/output_tokens", json!(0), "output_tokens"),
        ("/output_tokens", json!(1_u64 << 32), "format"),
        // No room for anything but the answer.
        ("/context_tokens", json!(32_000), "context_tokens"),
        ("/context_tokens", json!(0), "context_tokens"),
        ("/context_tokens", json!(1_200_001), "context_tokens"),
        ("/context_tokens", json!(1_u64 << 32), "format"),
        ("/context_tokens", Value::Null, "format"),
        ("/subscription/provider", json!(""), "provider"),
        ("/subscription/account", json!("a\nb"), "account"),
        ("/subscription/account", json!(" a"), "account"),
        ("/subscription/account", json!("a".repeat(65)), "account"),
        (
            "/subscription/destination",
            json!("http://a.example"),
            "destination",
        ),
        (
            "/subscription/destination",
            json!("https://"),
            "destination",
        ),
        (
            "/subscription/destination",
            json!("https:///v1"),
            "destination",
        ),
        (
            "/subscription/destination",
            json!("https://key@a.example"),
            "destination",
        ),
        (
            "/subscription/destination",
            json!("https://a.example/?k=1"),
            "destination",
        ),
        (
            "/subscription/destination",
            json!("https://a.example/#k"),
            "destination",
        ),
        (
            "/subscription/destination",
            json!("https://a.example/ b"),
            "destination",
        ),
        ("/calls_per_attempt", json!(0), "calls_per_attempt"),
        ("/calls_per_attempt", json!(10_001), "calls_per_attempt"),
        ("/max_retries", json!(2), "max_retries"),
        ("/limits/memory_mib", json!(0), "limits"),
        ("/limits/memory_mib", json!(65_537), "limits"),
        ("/limits/project_mib", json!(0), "limits"),
        ("/limits/home_mib", json!(0), "limits"),
        ("/limits/scratch_mib", json!(0), "limits"),
        ("/limits/cpu_percent", json!(0), "limits"),
        ("/limits/cpu_percent", json!(6401), "limits"),
        ("/limits/processes", json!(0), "limits"),
        ("/limits/processes", json!(65_537), "limits"),
        ("/limits", json!([1, 1, 1, 1, 1, 1]), "format"),
        (
            "/subscription",
            json!(["a", "b", "https://a.example"]),
            "format",
        ),
        ("/calls_per_attempt", json!(1.0), "format"),
        ("/max_retries", Value::Null, "format"),
        ("/subscription/account", json!(1), "format"),
    ];
    for (path, value, field) in table {
        let set = |v: &mut Value| *v.pointer_mut(path).unwrap() = value.clone();
        assert_eq!(faults(set), [field], "{path} {value}");
    }
    let several = |v: &mut Value| {
        v["program"] = json!("opencode");
        v["max_retries"] = json!(9);
        v["limits"]["home_mib"] = json!(0);
    };
    assert_eq!(faults(several), ["program", "max_retries", "limits"]);

    // Nothing is guessed, and a key has no place here.
    let without =
        |name: &'static str| faults(move |v| drop(v.as_object_mut().unwrap().remove(name)));
    for name in ["effort", "limits", "max_retries", "output_tokens"] {
        assert_eq!(without(name), ["format"], "{name}");
    }
    // The advice for this line says where to find the number.
    assert_eq!(without("context_tokens"), ["context_tokens"]);
    let mut unsaid = example();
    unsaid.as_object_mut().unwrap().remove("effort");
    let unsaid = Preset::read(unsaid.to_string().as_bytes()).unwrap_err();
    assert!(unsaid[0].detail.contains("`effort`"), "{unsaid:?}");
    assert_eq!(faults(|v| v["api_key"] = json!("secret")), ["format"]);
    let twice = example()
        .to_string()
        .replacen('{', "{\"model\":\"other\",", 1);
    assert_eq!(
        Preset::read(twice.as_bytes()).unwrap_err()[0].reason,
        "format"
    );
    let broken = Preset::read(b"{\n\"format\" 1}").unwrap_err();
    assert!(broken[0].detail.contains("line 2"), "{broken:?}");
}

#[test]
fn a_model_keeps_its_spelling_and_gets_a_short_name() {
    for (model, name) in [
        ("example-5", "example-5"),
        ("vendor/Model-4.1_x", "vendor-model-4-1_x"),
        ("a:b", "a-b"),
    ] {
        let mut agent = preset();
        agent.model = model.into();
        assert_eq!(agent.faults(), Vec::<&str>::new());
        assert_eq!(agent.identity().model_id.as_deref(), Some(name));
        assert_eq!(json!(agent)["model"], model);
    }
}

/// Both names look the same in a plan, so its settings have to differ.
#[test]
fn the_program_gets_the_exact_name_and_limit() {
    let settings = |change: fn(&mut Preset)| {
        let mut agent = preset();
        agent.program = "/usr/bin/true".into();
        change(&mut agent);
        let program = agent.open(Installed::inspect).unwrap();
        (agent.identity(), program.settings_digest().clone())
    };
    let (label, exact) = settings(|_| ());
    let (same, other) = settings(|agent| agent.model = "example-model-1.5".into());
    assert_eq!(label, same);
    assert_ne!(exact, other);
    assert_ne!(exact, settings(|agent| agent.output_tokens = 1000).1);
    assert_ne!(exact, settings(|agent| agent.effort = None).1);
    assert_ne!(exact, settings(|a| a.context_tokens = Some(200_001)).1);
}

#[test]
fn a_plan_belongs_to_the_file_it_was_made_with() {
    let agent = preset();
    let plan = plan(&agent);
    assert!(agent.belongs(&plan));
    type Change = fn(&mut Preset);
    let table: [Change; 7] = [
        |a| a.subscription.provider = "Other".into(),
        |a| a.subscription.account = "work".into(),
        |a| a.subscription.destination = "https://other.example".into(),
        |a| a.calls_per_attempt = 41,
        |a| a.max_retries = 0,
        |a| a.model = "other".into(),
        |a| a.effort = None,
    ];
    for (n, change) in table.into_iter().enumerate() {
        let mut other = agent.clone();
        change(&mut other);
        assert!(!other.belongs(&plan), "{n}");
    }
    let limits = Worker {
        memory_bytes: 2048 << 20,
        project_bytes: 512 << 20,
        home_bytes: 64 << 20,
        scratch_bytes: 256 << 20,
        cpu_percent: 200,
        tasks: 1024,
        inference: Some(Quota::calls(40)),
    };
    assert_eq!(agent.limits(), limits);
}

/// Its run is finished with the version that started it.
#[test]
fn an_agent_of_an_earlier_version_can_be_read_but_not_started() {
    let mut old = example();
    old.as_object_mut().unwrap().remove("context_tokens");
    let agent: Preset = serde_json::from_value(old.clone()).unwrap();
    assert_eq!(agent.faults(), Vec::<&str>::new());
    assert_eq!(json!(agent), old);
    let started = agent.open(|_, _, _, _| panic!("started")).err();
    assert_eq!(started, Some(Refusal::Config("installed settings").into()));
}

/// Without the exact name a plan cannot tell another model, but it still works.
#[test]
fn a_plan_of_an_earlier_version_still_has_its_agent() {
    let agent = preset();
    let asked = |plan: &Locked| plan.subscription().unwrap().model.clone();
    assert_eq!(asked(&plan(&agent)), Some(agent.model.clone()));
    let old = planned(&agent, |route| route.model = None);
    assert!(agent.belongs(&old) && asked(&old).is_none());
    // Nor did they say what a wait does to the time of an attempt.
    let old = earlier_subscription_plan(asking(&agent, |_| ()));
    assert_eq!(old.subscription().unwrap().provider_wait_seconds, None);
    assert!(agent.belongs(&old));
    // The short names are the same, the exact ones are not.
    let respelled = agent.model.to_uppercase();
    let other = planned(&agent, |route| route.model = Some(respelled));
    assert!(!agent.belongs(&other));
}
