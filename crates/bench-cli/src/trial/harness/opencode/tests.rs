//! A stand-in with OpenCode's interface. None of these tests needs OpenCode.
use super::*;
use crate::{
    broker::tests::Scratch,
    trial::{
        harness::{WINDOW, model_id},
        tests::installed::Relay,
        wire::Message,
    },
};
use modernflowbench_core::suite::{
    Request,
    fixture::{Fixture, Parcel, request, setup},
};
use std::fs;

pub(super) fn plan(model: &str, change: impl FnOnce(&mut Fixture, &mut Request)) -> Locked {
    let (mut fixture, mut request) = (Fixture::load(), request());
    request.expected.model_id = Some(model_id(model).unwrap());
    request.expected.effort = Some("high".to_owned().try_into().unwrap());
    change(&mut fixture, &mut request);
    let draft = fixture.propose(request, &mut Parcel).unwrap();
    let digest = draft.digest().to_owned();
    draft.lock(&digest).unwrap()
}

/// The skill of the example project stays out of every arm.
pub(super) fn portable(fixture: &mut Fixture) {
    fixture.component("rates_skill")["state"] = json!("blocked_host");
}

fn accepted() -> Locked {
    plan("gpt-5", |fixture, _| portable(fixture))
}

/// Everything except the digest of the build.
pub(super) fn agent(path: &Path) -> Installed {
    Installed::like_opencode(path, accepted().expected(), "gpt-5", WINDOW).unwrap()
}

/// Run this Python text in a folder with these files.
fn relay(files: &[&str], body: &str) -> Relay {
    let scratch = Scratch::new();
    for name in files {
        fs::write(scratch.0.join(name), "rules").unwrap();
    }
    let program = format!("#!/usr/bin/python3 -IS\nimport json, os, sys\n{body}");
    Relay::of(scratch, &program, &[], agent)
}

#[test]
fn opencode_gets_only_settings_of_the_controller() {
    let body = r#"
config = json.loads(os.environ.pop("OPENCODE_CONFIG_CONTENT"))
settings = config["providers"]["bench"]["settings"]
assert settings.pop("baseURL").startswith("http://127.0.0.1:")
names = [os.path.relpath(path) for path in config.pop("instructions")]
own = {name: value for name, value in os.environ.items() if name.startswith(("OPENCODE", "KEPT"))}
text = json.dumps([sys.argv[1:], own, config, names, sys.stdin.read()])
for name, part in [("step_start", {}), ("text", dict(text=text)), ("step_finish", dict(reason="stop"))]:
    print(json.dumps(dict(type=name, part=dict(part, messageID="a"))))
"#;
    let allow = |action: &str| json!({"action":action,"resource":"*","effect":"allow"});
    let config = json!({
        "model": "bench/gpt-5",
        "providers": {"bench": {
            "package": "@opencode/ai/providers/openai-compatible",
            "settings": {"headerTimeout":false,"chunkTimeout":false},
            "models": {"gpt-5": {
                "capabilities": {"tools":true,"input":["text"],"output":["text"]},
                "compatibility": {"maxTokensField":"max_completion_tokens"},
                "limit": {"context":200_000,"output":32_000},
                "settings": {"reasoningEffort":"high"},
            }},
        }},
        "permissions": [{"action":"*","resource":"*","effect":"deny"},
            allow("read"), allow("glob"), allow("grep"), allow("shell"), allow("edit"),
            allow("external_directory")],
        "compaction": {"auto":true,"background":false,"keep":{"tokens":15_000},"buffer":30_000},
        "update": "disable", "share": "disabled", "snapshots": false, "automations": false,
        "warming": false, "formatter": false, "lsp": false,
        "plugins": [], "skills": [], "mcp": {},
    });
    for (files, instructions) in [
        (
            &["AGENTS.md", "CLAUDE.md", "GEMINI.md"][..],
            json!(["AGENTS.md"]),
        ),
        (&["CLAUDE.md", "README.md"], json!(["CLAUDE.md"])),
        (&["README.md", "opencode.json"], json!([])),
    ] {
        let mut relay = relay(files, body);
        let Some(Message::Answer(text, _)) = relay.message() else {
            panic!("no answer")
        };
        let expected = json!([
            ["run", "--standalone", "--format", "json", "--title", "trial"],
            {"OPENCODE_DISABLE_PROJECT_CONFIG":"1", "OPENCODE_DISABLE_MODELS_FETCH":"1",
             "KEPT":"yes"},
            config, instructions, "prompt"
        ]);
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), expected);
        relay.drops(0);
    }
}

#[test]
fn opencode_gets_the_exact_name_and_no_unset_effort() {
    let name = "deepseek-v4.1-flash";
    let plan = plan(name, |_, request| request.expected.effort = None);
    let start = start(&Policy::new(plan.expected(), name, WINDOW).unwrap());
    let config = &start["config"];
    assert_eq!(config["model"], "bench/deepseek-v4.1-flash");
    let model = &config["providers"]["bench"]["models"][name];
    assert_eq!(model["compatibility"]["maxTokensField"], "max_tokens");
    assert_eq!(model.get("settings"), None);
}

/// As it does by itself: with 15 % of the window left, and from 32,000 tokens on
/// with 16,000 at least.
#[test]
fn opencode_summarizes_before_the_window_is_full() {
    for (context, buffer) in [
        (20_001, 3_000),
        (31_999, 4_799),
        (32_000, 16_000),
        (106_666, 16_000),
        (128_000, 19_200),
        (1_000_000, 150_000),
        (1_200_000, 180_000),
    ] {
        let window = Window {
            context,
            output: 8_000,
        };
        let start = start(&Policy::new(accepted().expected(), "gpt-5", window).unwrap());
        let config = &start["config"];
        assert_eq!(config["compaction"]["buffer"], buffer, "{context}");
        let model = &config["providers"]["bench"]["models"]["gpt-5"];
        assert_eq!(model["limit"]["context"], context);
    }
    // Long requests have 4 to 5 bytes for each token.
    let start = Window::WIDEST - 180_000;
    assert!(start as usize * 8 <= crate::trial::MAX_REQUEST);
    for (context, output) in [
        (32_000, 32_000),
        (31_999, 32_000),
        (200_000, 0),
        (0, 0),
        (1_200_001, 32_000),
        (u32::MAX, u32::MAX),
    ] {
        let window = Window { context, output };
        let refused = Policy::new(accepted().expected(), "gpt-5", window).err();
        let reason = Refusal::Config("context or output tokens");
        assert_eq!(refused, Some(reason.into()), "{context} {output}");
    }
}

/// The start of what the tested build sends, copied from its requests.
const ASKS: [&str; 3] = [
    "You MUST summarize the conversation above into a structured summary that will be given to another agent to resume the work.\n\nDo not",
    "Update the existing checkpoint in the conversation above into one consolidated summary.\n\nPreserve",
    "The previous response did not fill in the required summary template. Do not call tools.",
];

#[test]
fn a_summary_is_known_by_the_words_of_opencode_after_the_task() {
    let agent = agent(Path::new("/usr/bin/true"));
    let other = Installed::labelled(Path::new("/usr/bin/true"), accepted().expected(), None);
    let other = other.unwrap();
    let said = |role: &str, text: &str| json!({"role":role,"content":text});
    let system = said("system", "You are OpenCode.");
    for ask in ASKS {
        let quoted = format!("Explain this: {ask}");
        let result = json!({"role":"tool","content":ask,"tool_call_id":"a"});
        for (messages, expected) in [
            (
                vec![
                    said("user", "task"),
                    said("assistant", "ok"),
                    said("user", ask),
                ],
                true,
            ),
            (vec![said("user", ask), said("user", ask)], true),
            // The same words in a task, a result, an answer or a quotation.
            (vec![said("user", ask)], false),
            (vec![said("user", ask), said("assistant", "ok")], false),
            (vec![said("user", "task"), said("assistant", ask)], false),
            (vec![said("user", "task"), result], false),
            (vec![said("user", "task"), said("user", &quoted)], false),
            // Everything after a summary starts again.
            (
                vec![
                    said("user", "task"),
                    said("user", ask),
                    said("user", "next"),
                ],
                false,
            ),
            (vec![], false),
        ] {
            let messages: Vec<_> = [vec![system.clone()], messages].concat();
            let body = json!({"messages":messages}).to_string();
            assert_eq!(agent.summarizes(&body), Some(expected), "{body}");
            assert_eq!(other.summarizes(&body), None);
        }
    }
}

#[test]
fn opencode_answers_with_its_last_step() {
    let start = |id: &str| json!({"type":"step_start","part":{"messageID":id}});
    let text = |id: &str, text: &str| json!({"type":"text","part":{"messageID":id,"text":text}});
    let finish = |id: &str, reason: &str| json!({"type":"step_finish","part":{"messageID":id,"reason":reason}});
    let tool = json!({"type":"tool_use","part":{"messageID":"a","tool":"shell"}});
    let first = [
        start("a"),
        text("a", "I look."),
        tool,
        finish("a", "tool-calls"),
    ];
    let last = [
        start("b"),
        text("b", "It "),
        text("b", "wörks."),
        finish("b", "stop"),
    ];
    let broken = Some(Message::BrokenExchange);
    let print = |events: &[&[Value]], rest: &str| {
        let lines: String = events.concat().iter().map(|e| format!("{e}\n")).collect();
        let text = json!(format!("{lines}{rest}"));
        let mut relay = relay(&[], &format!("sys.stdout.write({text})"));
        relay.message()
    };
    let answer = Some(Message::Answer("It wörks.".into(), String::new()));
    assert_eq!(print(&[&first, &last], ""), answer);
    // Any other event is only a report.
    let wait = [json!({"type":"background_wait"})];
    assert_eq!(print(&[&first, &wait, &last, &wait], ""), answer);
    // OpenCode tried again after a reply that it could not use.
    let failed = [start("a"), text("a", "It fails."), json!({"type":"retry"})];
    let late = [text("a", "It fails."), finish("a", "error")];
    assert_eq!(print(&[&failed, &last, &late], ""), answer);
    // It stopped for a call that the reply did not have.
    let nothing = [
        start("b"),
        text("b", "It wörks."),
        finish("b", "tool-calls"),
    ];
    assert_eq!(print(&[&nothing], ""), answer);
    assert_eq!(print(&[&first, &nothing], ""), answer);
    let late = [start("a"), finish("a", "tool-calls"), first[2].clone()];
    assert_eq!(print(&[&late], ""), broken);
    // This call belongs to an earlier step.
    assert_eq!(print(&[&first, &nothing, &first[2..3]], ""), answer);
    // It ended well but never finished, or nobody can tell.
    assert_eq!(print(&[&[start("a"), finish("a", "length")]], ""), broken);
    assert_eq!(print(&[], ""), broken);
    assert_eq!(print(&[&first], ""), broken);
    assert_eq!(print(&[&last, &[start("c")]], ""), broken);
    assert_eq!(
        print(&[&last, &[start("c"), finish("b", "stop")]], ""),
        broken
    );
    assert_eq!(print(&[&last], "{\"type\""), broken);
    assert_eq!(print(&[&last], "text\n"), broken);
    assert_eq!(print(&[&last], "{\"type\":\"text\"}\n"), broken);

    let failed = relay(
        &[],
        "print(json.dumps(dict(type='error', error='it failed')), flush=True)\nos._exit(1)",
    );
    assert!(failed.drops(1).contains("it failed"));
}

#[test]
fn opencode_needs_the_tested_build() {
    let error = Installed::opencode(
        Path::new("/usr/bin/true"),
        accepted().expected(),
        "gpt-5",
        WINDOW,
    )
    .err();
    let needs = Error::Sandbox("needs OpenCode 2.6.7 for Linux x86-64");
    assert_eq!(error, Some(needs));

    assert!(needs_search(Path::new("/usr/bin/true")).is_ok());
    let needs = Error::Sandbox("needs ripgrep in /usr/bin");
    assert_eq!(
        needs_search(Path::new("/usr/bin/not-installed")),
        Err(needs)
    );
}

#[test]
fn opencode_refuses_arms_that_it_would_change() {
    let agent = agent(Path::new("/usr/bin/true"));
    assert!(agent.verify(&accepted()).is_ok());
    let refusal = Refusal::Config("OpenCode settings or skills in an arm");
    let with_skill = plan("gpt-5", |_, _| ());
    assert_eq!(agent.verify(&with_skill), Err(refusal.into()));
    // Other programs take any arm, and their approval is another one.
    let other = Installed::labelled(Path::new("/usr/bin/true"), with_skill.expected(), None);
    let other = other.unwrap();
    assert!(other.verify(&with_skill).is_ok());
    assert_ne!(other.settings_digest(), agent.settings_digest());

    // The same before anybody locks the plan, together with the memory.
    let mut limits = setup().limits;
    let arms = |plan: &Locked| plan.draft().starts().cloned().collect::<Vec<_>>();
    assert_eq!(agent.fits(&arms(&accepted()), &limits), Ok(()));
    let refusal = Refusal::Config("OpenCode settings or skills in an arm");
    assert_eq!(agent.fits(&arms(&with_skill), &limits), Err(refusal.into()));
    assert_eq!(other.fits(&arms(&with_skill), &limits), Ok(()));
    limits.memory_bytes = 16 << 20;
    let refusal = Refusal::Config("limits");
    assert_eq!(other.fits(&arms(&with_skill), &limits), Err(refusal.into()));
}

#[test]
fn opencode_accepts_only_instructions_from_an_arm() {
    for path in [
        "AGENTS.md",
        "CLAUDE.md",
        "web/AGENTS.md",
        ".claude/CLAUDE.md",
        "docs/skills/list.md",
        "src/opencode.rs",
    ] {
        assert!(!configures(path, false), "{path}");
        assert!(!configures(path, true), "{path}");
    }
    assert!(!configures(".config/opencode/AGENTS.md", true));
    assert!(!configures(".config/opencode/tool.json", false));
    for path in [
        "opencode.json",
        "web/opencode.jsonc",
        ".opencode/agents/review.md",
        ".opencode/AGENTS.md",
        ".claude/skills/check/SKILL.md",
        "web/.agents/skills/check/SKILL.md",
    ] {
        assert!(configures(path, false) && configures(path, true), "{path}");
    }
    for path in [
        ".config/opencode/commands/check.md",
        ".config/opencode/skills/check/SKILL.md",
        ".local/share/opencode/auth.json",
    ] {
        assert!(configures(path, true), "{path}");
    }
}
