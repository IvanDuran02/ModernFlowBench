//! What each answer means for the call and for the run.
use super::{HOUR, planted, script, unknown};
use crate::{
    broker::{Call, Id, Outcome, Provider, Refusal, tests::Scratch},
    remote::{
        Case, End, Key, MAX_BODY, OpenCodeGo, Reason, Sender, Sent, Used, Window,
        go::{judge, streamed, window},
    },
    trial::MAX_REQUEST,
};
use serde_json::{Value, json};
use std::fs;

const NOW: i64 = 5_000;

/// Outcomes can't be compared, because nothing else has to.
fn brief(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Accepted { units, reply, .. } => format!("accepted {units:?} {}", reply.len() > 9),
        Outcome::Billed {
            usd_micros, reply, ..
        } => format!("billed {usd_micros} {reply:?}"),
        Outcome::Refused(Refusal::Allowance { reset_boot_ms }) => {
            format!("used up {reset_boot_ms:?}")
        }
        Outcome::Refused(refusal) => format!("{refusal:?}"),
        Outcome::Unsent => "unsent".into(),
        Outcome::NoTime => "no time".into(),
        Outcome::Late => "late".into(),
        Outcome::Broken { retry_at_boot_ms } => format!("broken {retry_at_boot_ms:?}"),
        Outcome::Uncertain { retry_at_boot_ms } => format!("uncertain {retry_at_boot_ms:?}"),
    }
}

fn judged(sent: Sent) -> (Case, String, String) {
    let key = Key::new(&planted()).unwrap();
    let (end, outcome) = judge(sent, &key, Id::of(b"operation"), NOW);
    (end.case, end.detail, brief(&outcome))
}

fn answer(status: u16, retry_after: Option<u32>, body: impl ToString) -> Sent {
    let body = body.to_string().into_bytes();
    Sent::Reply {
        status,
        retry_after,
        body,
    }
}

fn stream(source: &str, text: &str) -> String {
    let usage = json!({"prompt_tokens":1,"cost":0,
        "opencode":{"billing_source":source,"allowance":0.002}});
    let piece =
        json!({"choices":[{"delta":{"content":text},"finish_reason":"stop"}],"usage":usage});
    format!("data: {piece}\n\ndata: [DONE]\n\n")
}

#[test]
fn remote_answer_counts_only_with_proof() {
    let nothing = "uncertain None";
    // Only this may be sent again.
    let broken = "broken None";
    let good = stream("go", "x");
    let limit = |kind: &str| json!({"type":"error","error":{"type":kind,"message":"private"}});
    for (sent, case, outcome) in [
        (
            answer(200, None, &good),
            Case::Answered,
            "accepted Some(2000) true",
        ),
        (
            answer(200, None, stream("balance", "x")),
            Case::PaidOutside,
            "billed 0 \"\"",
        ),
        (
            answer(200, None, stream("go", &planted())),
            Case::KeyReturned,
            nothing,
        ),
        (answer(200, None, ""), Case::CutOff, broken),
        (
            answer(200, None, "data: {\"error\":\"x\"}\n\n"),
            Case::Failed,
            broken,
        ),
        (
            answer(200, None, good.replace("cost", "price")),
            Case::NoBill,
            nothing,
        ),
        (
            answer(
                200,
                None,
                good.replace("\"content\":\"x\"", "\"content\":[5]"),
            ),
            Case::Unreadable,
            nothing,
        ),
        // An error with a good stream in it is still an error.
        (answer(201, None, &good), Case::Unexpected, nothing),
        (answer(307, None, ""), Case::Unexpected, nothing),
        // Proof that no work was done, with the time until the reset.
        (
            answer(429, Some(60), limit("GoUsageLimitError")),
            Case::UsedUp,
            "used up Some(65000)",
        ),
        (
            answer(429, None, limit("GoUsageLimitError")),
            Case::UsedUp,
            "used up None",
        ),
        (
            answer(429, Some(1), limit("BudgetLimitError")),
            Case::UsedUp,
            "used up Some(6000)",
        ),
        (
            answer(402, None, limit("CreditLimitExceeded")),
            Case::UsedUp,
            "used up None",
        ),
        // The same names with another status prove nothing.
        (
            answer(200, None, limit("GoUsageLimitError")),
            Case::Unreadable,
            nothing,
        ),
        (
            answer(500, None, limit("GoUsageLimitError")),
            Case::Overloaded,
            broken,
        ),
        (
            answer(402, None, limit("GoUsageLimitError")),
            Case::NotAllowed,
            nothing,
        ),
        (
            answer(429, None, limit("CreditLimitExceeded")),
            Case::RateLimit,
            broken,
        ),
        (
            answer(429, Some(2), limit("server_error")),
            Case::RateLimit,
            "broken Some(7000)",
        ),
        (
            answer(429, Some(2), "not JSON"),
            Case::RateLimit,
            "broken Some(7000)",
        ),
        (
            answer(503, Some(3), ""),
            Case::Overloaded,
            "broken Some(8000)",
        ),
        (answer(524, None, "<html>"), Case::Overloaded, broken),
        (
            answer(401, Some(3), limit("AuthError")),
            Case::KeyRefused,
            nothing,
        ),
        (answer(403, None, ""), Case::NotAllowed, nothing),
        (answer(404, None, ""), Case::NoModel, nothing),
        (answer(410, None, ""), Case::NoModel, nothing),
        (answer(400, None, ""), Case::BadRequest, nothing),
        (answer(413, None, ""), Case::BadRequest, nothing),
        (answer(408, None, ""), Case::Unexpected, nothing),
        (
            Sent::Unsent(Reason::Curl(Some(7))),
            Case::Unconnected,
            "unsent",
        ),
        (Sent::Unsent(Reason::Stopped), Case::TooLate, "unsent"),
        (Sent::Unsent(Reason::NoTime), Case::TooLate, "no time"),
        (Sent::Unsent(Reason::Tool), Case::Program, "unsent"),
        (Sent::Unsent(Reason::Request), Case::BadRequest, "unsent"),
        (unknown(Reason::Stopped), Case::Slow, nothing),
        (unknown(Reason::Slept), Case::Slow, nothing),
        (unknown(Reason::Curl(Some(28))), Case::Slow, nothing),
        (unknown(Reason::Key), Case::KeyReturned, nothing),
        (unknown(Reason::TooLarge), Case::TooLarge, nothing),
        (unknown(Reason::Report), Case::Program, nothing),
        (unknown(Reason::Curl(None)), Case::Program, nothing),
        (unknown(Reason::Curl(Some(35))), Case::Program, nothing),
    ] {
        let what = format!("{sent:?}");
        // Never the provider's text, only what helps to find the cause.
        let detail = match (&sent, case) {
            (
                Sent::Reply {
                    status: 200, body, ..
                },
                Case::Unreadable,
            ) if !body.starts_with(b"data") => "data",
            (Sent::Reply { status: 200, .. }, Case::PaidOutside) => "usage.opencode.billing_source",
            (Sent::Reply { status: 200, .. }, Case::NoBill) => "usage.cost",
            (Sent::Reply { status: 200, .. }, Case::Unreadable) => "content",
            (Sent::Reply { status: 200, .. }, _) => "",
            (Sent::Reply { status, body, .. }, _) => {
                let error: Value = serde_json::from_slice(body).unwrap_or_default();
                match error["error"]["type"].as_str() {
                    Some(kind) => &format!("status {status}, {kind}"),
                    None => &format!("status {status}"),
                }
            }
            (Sent::Unsent(Reason::Curl(Some(code))), _)
            | (Sent::Unknown(Reason::Curl(Some(code)), _), _) => &format!("curl {code}"),
            _ => "",
        };
        let expected = (case, detail.to_owned(), outcome.to_owned());
        assert_eq!(judged(sent), expected, "{what}");
    }
    for code in [16, 18, 52, 55, 56, 92] {
        let sent = unknown(Reason::Curl(Some(code)));
        let expected = (Case::Closed, format!("curl {code}"), broken.into());
        assert_eq!(judged(sent), expected);
    }
}

/// The time ran out during this reply. The model wrote all the time.
fn late(body: impl ToString) -> Sent {
    let word = |text: &str| json!({"choices":[{"delta":{"content":text}}]});
    let [first, last] = ["a", "b"].map(|text| format!("data: {}\n\n", word(text)));
    let mut body = first + &body.to_string();
    let early = body.len();
    body += &last;
    Sent::Late {
        came: vec![(-1, early), (2_000, body.len())],
        body: body.into(),
    }
}

#[test]
fn remote_model_that_is_still_writing_was_too_slow() {
    let event = |value: Value| format!("data: {value}\n\n");
    let named = |case, detail: &str, outcome: &str| (case, detail.into(), outcome.into());
    let nothing = "uncertain None";
    let slow = named(Case::Slow, "", nothing);
    let usage = |source: &str| {
        let bill = json!({"billing_source":source,"allowance":0.002});
        event(json!({"choices":[],"usage":{"cost":0,"opencode":bill}}))
    };
    let key = planted();
    let halves = <[&str; 2]>::from(key.split_at(9))
        .map(|half| event(json!({"choices":[{"delta":{"refusal":half}}]})));
    let word = event(json!({"choices":[{"delta":{"content":"a"}}]}));
    let silent = Sent::Late {
        came: vec![(-1, word.len())],
        body: word.into(),
    };
    for (sent, expected) in [
        (late(""), named(Case::StillWriting, "", "late")),
        (
            late(": keep-alive\n\n"),
            named(Case::StillWriting, "", "late"),
        ),
        // It had begun to write, but nothing came after the deadline.
        (silent, slow.clone()),
        // The provider has failed, or nobody knows this form.
        (late(event(json!({"error":{"message":"x"}}))), slow.clone()),
        (
            late(event(json!({"choices":[{"delta":{"new":1}}]}))),
            slow.clone(),
        ),
        (late(event(json!({"choices":[5]}))), slow.clone()),
        // These stop the run, whatever else is true.
        (
            late(usage("balance")),
            named(
                Case::PaidOutside,
                "usage.opencode.billing_source",
                "billed 0 \"\"",
            ),
        ),
        (
            late(
                usage("go")
                    .replace("cost", "price")
                    .replace("billing_source", "x")
                    + "data: \"cost\"\n\n",
            ),
            named(Case::NoBill, "usage.cost", nothing),
        ),
        (late(halves.concat()), named(Case::KeyReturned, "", nothing)),
    ] {
        let what = format!("{sent:?}");
        assert_eq!(judged(sent), expected, "{what}");
    }
    // An error in one piece, whose end never came.
    let error = json!({"error":{"type":"overloaded","message":"x"}}).to_string();
    for body in ["", "<html>", &error[..error.len() - 1]] {
        let came = vec![(-1, body.len() / 2), (2_000, body.len())];
        let body = body.into();
        assert_eq!(judged(Sent::Late { body, came }), slow);
    }
    // The same key also ends a reply that broke off.
    let broken = Sent::Unknown(Reason::Curl(Some(56)), halves.concat().into());
    assert_eq!(judged(broken), named(Case::KeyReturned, "", nothing));
}

/// The provider's text can quote the request or name the account.
#[test]
fn remote_refusal_shows_only_a_plain_name_of_the_provider() {
    let key = Key::new("key_of_ann").unwrap();
    let long = "a".repeat(32);
    for (error, shown) in [
        (json!({"type":"invalid_request_error"}), true),
        (json!({"type":"ModelError"}), true),
        (json!({"type":long}), true),
        (json!({"type":format!("{long}a")}), false),
        (json!({"type":""}), false),
        (json!({"type":"no such model"}), false),
        (json!({"type":"ann@example.com"}), false),
        (json!({"type":"error\n"}), false),
        (json!({"type":"error\u{e9}"}), false),
        (json!({"type":"account_5"}), false),
        (json!({"type":"the_key_of_ann"}), false),
        (json!({"type":5}), false),
        (json!({"type":["error"]}), false),
        (json!({"type":{"error":"error"}}), false),
        (json!({}), false),
        (json!("error"), false),
    ] {
        let kind = error["type"].as_str().filter(|_| shown);
        let detail = kind.map_or("status 400".into(), |kind| format!("status 400, {kind}"));
        let mut body = json!({"type":"error","error":error});
        if body["error"].is_object() {
            body["error"]["message"] = json!("private");
            body["error"]["code"] = json!("private");
        }
        let (end, outcome) = judge(answer(400, None, &body), &key, Id::of(b"operation"), NOW);
        let expected = |case| End {
            case,
            detail: detail.clone(),
        };
        assert_eq!(end, expected(Case::BadRequest), "{body}");
        assert_eq!(brief(&outcome), "uncertain None");
        let page = window(answer(400, None, &body), &key);
        assert_eq!(page, Err(expected(Case::Unexpected)), "{body}");
    }
}

/// Money left the balance, so no way of ending badly may hide it.
#[test]
fn remote_bill_from_outside_counts_whatever_happened_to_the_reply() {
    let usage = json!({"cost":0.5,"opencode":{"billing_source":"balance"}});
    let object = json!({"choices":[{"message":{"content":"x"}}],"usage":usage});
    let stream = format!("data: {object}\n\ndata: [DONE]\n\n");
    let expected = |sent: Sent| {
        let what = format!("{sent:?}");
        let billed = "billed 500000 \"\"".to_owned();
        let expected = (Case::PaidOutside, "usage.cost".to_owned(), billed);
        assert_eq!(judged(sent), expected, "{what}");
    };
    for reason in [
        Reason::Curl(Some(56)),
        Reason::Curl(Some(18)),
        Reason::Curl(Some(28)),
        Reason::Curl(None),
        Reason::Stopped,
        Reason::TooLarge,
        Reason::Report,
        Reason::Key,
    ] {
        expected(Sent::Unknown(reason, stream.clone().into()));
    }
    for status in [200, 201, 429, 500] {
        for body in [
            stream.clone(),
            stream.replace('\n', "\r"),
            // Without empty lines, and one object over two lines.
            stream.replace("\n\n", "\n"),
            stream.replace(",\"usage\"", ",\ndata: \"usage\""),
            format!("\u{feff}{stream}"),
            object.to_string(),
            serde_json::to_string_pretty(&object).unwrap(),
            format!("{{\"choices\":[]}}\n{object}\n{{\"cut"),
        ] {
            expected(answer(status, None, body));
        }
    }
    // Cut at every byte, as a stream and in other forms. From the first byte on
    // where the name of such a field is complete, nothing may go on.
    let bill = json!({"choices":[],"usage":usage});
    let text = json!({"choices":[{"delta":{"content":"x \"cost\""},"finish_reason":"stop"}]});
    let cut = format!("data: {text}\n\ndata: {bill}\n\ndata: [DONE]\n\n");
    for whole in [
        cut.clone(),
        cut.replace("\n\n", "\n"),
        cut.replace("\"opencode\"", "\ndata: \"opencode\""),
        object.to_string(),
        serde_json::to_string_pretty(&object).unwrap(),
    ] {
        let named = ["\"cost\":", "\"billing_source\":"]
            .map(|name| whole.find(name).unwrap() + name.len() - 1);
        let named = named.into_iter().min().unwrap();
        for size in 0..=whole.len() {
            let part = &whole.as_bytes()[..size];
            let reply = |status| answer(status, None, String::from_utf8(part.to_vec()).unwrap());
            for sent in [
                reply(200),
                reply(429),
                reply(502),
                Sent::Unknown(Reason::Curl(Some(56)), part.to_vec()),
                Sent::Unknown(Reason::Curl(Some(28)), part.to_vec()),
                Sent::Unknown(Reason::Stopped, part.to_vec()),
                Sent::Late {
                    body: part.to_vec(),
                    came: vec![(-1, size / 2), (2_000, size)],
                },
            ] {
                let what = format!("{size} {sent:?}");
                let (case, _, outcome) = judged(sent);
                let stops = case >= Case::PaidOutside;
                assert!(stops || size < named, "{case:?} {what}");
                assert_ne!(case, Case::Answered);
                assert_eq!(case == Case::PaidOutside, outcome.starts_with("billed"));
                // Never send again past a bill that nobody can read, or for a
                // model that was too slow.
                let again = !stops && case != Case::Slow;
                assert_eq!(again, outcome.starts_with("broken"), "{case:?} {what}");
            }
        }
        // Before that it is an ordinary broken connection.
        let part = whole.as_bytes()[..named - 1].to_vec();
        let broken = Sent::Unknown(Reason::Curl(Some(56)), part);
        assert_eq!(judged(broken).0, Case::Closed);
    }
    // The whole text of a piece can be such a word. It has no escape then.
    for word in ["cost", "billing_source"] {
        for delta in [
            json!({"content":word}),
            json!({"tool_calls":[{"index":0,"id":"a","function":{"name":"write","arguments":word}}]}),
        ] {
            let piece = json!({"choices":[{"delta":delta}]});
            for text in [
                piece.to_string(),
                serde_json::to_string_pretty(&piece).unwrap(),
                piece.to_string().replace("\":", "\" : "),
            ] {
                let text = format!("data: {}\n\n", text.replace('\n', ""));
                let broken = Sent::Unknown(Reason::Curl(Some(56)), text.into());
                assert_eq!(judged(broken).0, Case::Closed, "{word}");
            }
        }
    }
    // A limit that declined the call before any work stays one.
    let limit = json!({"error":{"type":"GoUsageLimitError"},"cost":"0"});
    assert_eq!(judged(answer(429, None, limit)).0, Case::UsedUp);
    // The subscription has paid, so a broken connection is only that.
    let go = stream.replace("0.5", "0").replace("balance", "go");
    let broken = Sent::Unknown(Reason::Curl(Some(56)), go.into());
    assert_eq!(judged(broken).0, Case::Closed);
}

#[test]
fn remote_window_is_open_only_if_the_page_says_so() {
    let key = Key::new(&planted()).unwrap();
    let page = |limits: [Value; 3]| {
        let [rolling, weekly, monthly] = limits;
        answer(
            200,
            None,
            json!({"usage":{"rolling":rolling,"weekly":weekly,"monthly":monthly}}),
        )
    };
    let limit = |status: &str, at: &str| json!({"status":status,"percent":30,"resetsAt":at});
    let bare = |percent: Value| json!({"status":"ok","percent":percent});
    let [one, two] = ["2026-11-21T15:07:00.000Z", "2026-11-23T00:00:00Z"];
    let ok = || limit("ok", one);
    let over = |at| limit("rate-limited", at);
    let known = Used([Some(30); 3]);
    let until = |at: &str| Ok((Window::UsedUp(at.into()), known));
    let open = |used| Ok((Window::Open, Used(used)));
    let stop = |case, detail: &str| {
        let detail = detail.into();
        Err(End { case, detail })
    };
    let unreadable = |field| stop(Case::Unreadable, field);
    for (sent, expected) in [
        (page([ok(), ok(), ok()]), open([Some(30); 3])),
        // A strange number of percent stops nothing.
        (
            page([bare(json!(0)), bare(json!(100)), json!({"status":"ok"})]),
            open([Some(0), Some(100), None]),
        ),
        (
            page([bare(json!(101)), bare(json!("30")), bare(json!(-1))]),
            open([None; 3]),
        ),
        (
            page([bare(json!(0.5)), bare(Value::Null), bare(json!(7))]),
            open([None, None, Some(7)]),
        ),
        (page([over(one), ok(), ok()]), until("2026-11-21 15:07")),
        (
            page([over(two), ok(), over(one)]),
            until("2026-11-23 00:00"),
        ),
        (
            page([ok(), ok(), limit("new", one)]),
            unreadable("usage.monthly.status"),
        ),
        (
            page([ok(), Value::Null, ok()]),
            unreadable("usage.weekly.status"),
        ),
        (
            page([over("soon"), ok(), ok()]),
            unreadable("usage.rolling.resetsAt"),
        ),
        (
            page([over("2026-11-21T15:07:00+01:00"), ok(), ok()]),
            unreadable("usage.rolling.resetsAt"),
        ),
        (
            page([over("2026-11-21 15:07:00.000Z"), ok(), ok()]),
            unreadable("usage.rolling.resetsAt"),
        ),
        (
            page([over("Z"), ok(), ok()]),
            unreadable("usage.rolling.resetsAt"),
        ),
        (answer(200, None, "<html>"), unreadable("JSON")),
        (answer(401, None, ""), stop(Case::KeyRefused, "status 401")),
        (answer(403, None, ""), stop(Case::NotAllowed, "status 403")),
        (answer(429, None, ""), stop(Case::Overloaded, "status 429")),
        (answer(502, None, ""), stop(Case::Overloaded, "status 502")),
        (answer(302, None, ""), stop(Case::Unexpected, "status 302")),
        (
            Sent::Unsent(Reason::Curl(Some(6))),
            stop(Case::Unconnected, ""),
        ),
        (Sent::Unsent(Reason::Tool), stop(Case::Program, "")),
        (unknown(Reason::Curl(Some(56))), stop(Case::Unconnected, "")),
        (unknown(Reason::Key), stop(Case::KeyReturned, "")),
    ] {
        let what = format!("{sent:?}");
        assert_eq!(window(sent, &key), expected, "{what}");
    }
}

#[test]
fn remote_request_only_asks_for_pieces_and_the_bill() {
    let approved = json!({"model":"a-name","max_tokens":9,"stream":false,
        "messages":[{"role":"user","content":"\u{e9} \"x\""}],"tools":[]});
    let mut expected = approved.clone();
    expected["stream"] = json!(true);
    expected["stream_options"] = json!({"include_usage":true});
    let sent = streamed(&approved.to_string()).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&sent).unwrap(), expected);
    for input in ["", "[]", "{", "null"] {
        assert_eq!(streamed(input), None);
    }
    // The largest request that a worker may send still fits.
    let largest = json!({"messages":"x".repeat(MAX_REQUEST - 15)}).to_string();
    assert_eq!(largest.len(), MAX_REQUEST);
    assert!(streamed(&largest).unwrap().len() <= MAX_BODY);
}

#[test]
fn remote_provider_counts_every_end_and_remembers_a_stop() {
    let dir = Scratch::new();
    let log = dir.0.join("log");
    let sender = Sender::with(
        &script(),
        crate::remote::curl::GO,
        Key::new(&planted()).unwrap(),
    );
    let mut provider = OpenCodeGo::new(sender.unwrap());
    let mut keys = Vec::new();
    let mut send = |attempt: &[u8], status: u16, text: String| {
        let left = || Some(HOUR);
        let call = Call::alone(Id::of(text.as_bytes()), Id::of(attempt), &left);
        let input = json!({"answer":text,"log":log,
            "report":format!("mfb-1 {status} 300 0.001 \n")});
        let outcome = provider.send(&input.to_string(), &call);
        if let Outcome::Accepted { provider_key, .. } = outcome {
            keys.push(provider_key);
        }
        let outcome = brief(&outcome);
        (outcome, provider.stopped().cloned())
    };
    let accepted = "accepted Some(2000) true".to_owned();
    assert_eq!(
        send(b"one", 200, stream("go", "x")),
        (accepted.clone(), None)
    );
    assert_eq!(send(b"one", 200, stream("go", "y")), (accepted, None));
    let broken = "broken None".to_owned();
    assert_eq!(send(b"two", 503, String::new()), (broken, None));
    let stop = Some(End {
        case: Case::KeyRefused,
        detail: "status 401".into(),
    });
    let nothing = "uncertain None".to_owned();
    assert_eq!(send(b"two", 401, String::new()), (nothing, stop.clone()));
    // Nothing leaves after that, whoever asks.
    assert_eq!(
        send(b"two", 200, stream("go", "z")),
        ("unsent".into(), stop)
    );

    assert_eq!(
        provider.seen(),
        [
            "Calls: 2 answered",
            "Calls: 1 not answered, because the provider had an error or too much load (status 503)",
            "Calls: 1 refused, because the key is not valid (status 401)",
        ]
    );
    assert_eq!(provider.seen(), Vec::<String>::new());

    // The ledger takes the same key twice for a second bill of one call.
    assert_eq!(keys.len(), 2);
    assert_ne!(keys[0], keys[1]);

    // One session for all calls of an attempt, and another one for the next.
    let log = fs::read_to_string(log).unwrap();
    let sessions: Vec<_> = log.lines().filter(|line| line.contains("ses_")).collect();
    assert_eq!(sessions.len(), 4);
    assert_eq!(sessions[0], sessions[1]);
    assert_ne!(sessions[1], sessions[2]);
    assert_eq!(sessions[2], sessions[3]);
    assert_eq!(log.matches("\\\"stream\\\":true").count(), 4);
}
