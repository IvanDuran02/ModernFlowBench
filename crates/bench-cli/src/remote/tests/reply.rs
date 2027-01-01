//! Streams as the public documentation shows them, and everything that can be
//! wrong with one.
use super::planted;
use crate::remote::{
    Key,
    reply::{Told, Trace, contains, read, still_writing, trace},
};
use serde_json::{Value, json};

fn key() -> Key {
    Key::new(&planted()).unwrap()
}

fn events(pieces: &[Value]) -> String {
    pieces
        .iter()
        .map(|piece| match piece {
            Value::String(text) => format!("{text}\n\n"),
            piece => format!("data: {piece}\n\n"),
        })
        .collect()
}

fn told(pieces: &[Value]) -> Told {
    read(events(pieces).as_bytes(), &key())
}

fn unreadable(field: &str) -> Told {
    Told::Unreadable(field.into())
}

fn delta(delta: Value) -> Value {
    json!({"id":"chatcmpl-1","object":"chat.completion.chunk","created":1,"model":"a-name",
        "choices":[{"index":0,"delta":delta,"finish_reason":null}],"usage":null})
}

fn end(reason: &str) -> Value {
    json!({"model":"a-name","choices":[{"index":0,"delta":{},"finish_reason":reason}]})
}

/// The bill that the documentation shows, with the subscription as its source.
fn usage() -> Value {
    json!({"prompt_tokens":1200,"completion_tokens":300,"cost":0,
        "opencode":{"billing_source":"go","list_cost":0.00412,"allowance":0.00412}})
}

fn bill(usage: Value) -> Value {
    json!({"choices":[],"usage":usage})
}

fn done() -> Value {
    json!("data: [DONE]")
}

fn complete(pieces: &[Value]) -> (Value, Option<u64>) {
    let Told::Complete { text, units } = told(pieces) else {
        panic!("{:?}", told(pieces))
    };
    (serde_json::from_str(&text).unwrap(), units)
}

#[test]
fn remote_reply_is_joined_as_the_client_does_it() {
    let call = |part: Value| delta(json!({"tool_calls":[part]}));
    let (whole, units) = complete(&[
        json!(": keep-alive"),
        json!("data: null"),
        json!("data: : keepalive"),
        json!("event: message\nid: 7"),
        delta(json!({"role":"assistant","content":""})),
        delta(json!({"reasoning_content":"Thi"})),
        delta(json!({"reasoning_content":"nk","content":null})),
        delta(json!({"content":"Gr\u{fc}"})),
        delta(json!({"content":"\u{df}e\n"})),
        call(json!({"index":0,"id":"a","type":"function",
            "function":{"name":"read","arguments":""}})),
        call(json!({"index":0,"function":{"arguments":"{\"path\":"}})),
        call(json!({"index":1,"id":"b","function":{"name":"shell","arguments":"{}"}})),
        call(json!({"index":0,"function":{"arguments":"\"x\""}})),
        call(json!({"index":0,"id":"a","function":{"name":"read","arguments":"}"}})),
        end("tool_calls"),
        bill(usage()),
        done(),
    ]);
    let function = |name, arguments| json!({"name":name,"arguments":arguments});
    assert_eq!(
        whole,
        json!({"object":"chat.completion","model":"a-name","choices":[{"index":0,
            "message":{"role":"assistant","content":"Gr\u{fc}\u{df}e\n","reasoning_content":"Think",
                "tool_calls":[
                    {"id":"a","type":"function","function":function("read", "{\"path\":\"x\"}")},
                    {"id":"b","type":"function","function":function("shell", "{}")}]},
            "finish_reason":"tool_calls"}],
            "usage":{"prompt_tokens":1200,"completion_tokens":300}})
    );
    assert_eq!(units, Some(4120));

    // One index for two calls, and none at all.
    for index in [json!(0), Value::Null] {
        let part = |id: &str, text: &str| {
            call(json!({"index":index,"id":id,"function":{"name":"read","arguments":text}}))
        };
        let (whole, _) = complete(&[
            part("a", "{"),
            part("", "}"),
            part("b", "[]"),
            end("tool_calls"),
            bill(usage()),
            done(),
        ]);
        let calls = &whole["choices"][0]["message"]["tool_calls"];
        assert_eq!(calls[0]["function"]["arguments"], "{}");
        assert_eq!(calls[1]["function"]["arguments"], "[]");
        assert_eq!(calls.as_array().unwrap().len(), 2);
    }

    // DeepSeek counts on the last piece with text, and Go's old server came
    // after the end mark. Lines can also end as in HTTP.
    let mut last = end("stop");
    last["usage"] = usage();
    let text = events(&[delta(json!({"content":"x"})), last, done()]);
    let both = [
        text.replace('\n', "\r\n"),
        text.replace('\n', "\r"),
        format!("\u{feff}{text}"),
        // A stream may have fields of its own.
        format!("other: 1\n{text}"),
        text.trim_end().to_owned(),
        events(&[
            delta(json!({"content":"x"})),
            end("stop"),
            done(),
            bill(usage()),
        ]),
    ];
    for text in both {
        let told = read(text.as_bytes(), &key());
        let whole = |reply: &str| reply.contains("\"content\":\"x\"");
        assert!(
            matches!(&told, Told::Complete { text, .. } if whole(text)),
            "{text:?} {told:?}"
        );
    }
    // Empty fields, thoughts in another form and other words for the end change
    // nothing.
    let mut last = end("stop");
    last["choices"][0]["native_finish_reason"] = json!("STOP");
    last["choices"][0]["message"] = Value::Null;
    let empty = json!({"content":"x","function_call":null,"annotations":[],"audio":{},"name":"",
        "reasoning_details":[{"type":"reasoning.text","text":"y"}]});
    let (whole, _) = complete(&[delta(empty), last, bill(usage()), done()]);
    let message = json!({"role":"assistant","content":"x"});
    assert_eq!(whole["choices"][0]["message"], message);
    // Nothing but an end is a reply without text.
    let (whole, _) = complete(&[end("length"), bill(usage()), done()]);
    let message = json!({"role":"assistant","content":null});
    assert_eq!(whole["choices"][0]["message"], message);
}

#[test]
fn remote_reply_without_its_proper_end_is_cut_off() {
    let good = [
        delta(json!({"content":"x"})),
        end("stop"),
        bill(usage()),
        done(),
    ];
    assert!(matches!(told(&good), Told::Complete { .. }));
    for size in 0..3 {
        assert_eq!(told(&good[..size]), Told::CutOff);
    }
    // Everything but one part is there. Another try would end in the same way.
    for (missing, field) in [(1, "finish_reason"), (3, "[DONE]")] {
        let mut pieces = good.to_vec();
        pieces.remove(missing);
        assert_eq!(told(&pieces), unreadable(field));
    }
    // Cut at every byte, also within a letter.
    let whole = events(&[
        delta(json!({"content":"\u{20ac}"})),
        end("stop"),
        bill(usage()),
        done(),
    ]);
    let mark = whole.find("\n\ndata: [DONE]").unwrap();
    for size in 0..mark + "\n\ndata: [DONE]".len() {
        let told = read(&whole.as_bytes()[..size], &key());
        if size < mark {
            assert_eq!(told, Told::CutOff, "{size}");
        } else {
            assert!(matches!(told, Told::Unreadable(_)), "{size}");
        }
    }

    for piece in [
        json!({"error":"overloaded"}),
        json!({"error":{"code":502,"message":"private"},"choices":[]}),
        end("error"),
        end("network_error"),
        end("insufficient_system_resource"),
        end("aborted"),
    ] {
        for place in [0, 1, 4] {
            let mut pieces = good.to_vec();
            pieces.insert(place, piece.clone());
            assert_eq!(told(&pieces), Told::Failed, "{piece} {place}");
        }
        // Mostly nothing comes after it.
        assert_eq!(told(&[good[0].clone(), piece.clone()]), Told::Failed);
        // In doubt it does not count as broken.
        for pieces in [[json!({}), piece.clone()], [piece, json!({})]] {
            assert_eq!(told(&pieces), unreadable("choices"));
        }
    }
}

#[test]
fn remote_reply_says_who_paid() {
    let who = |pieces: &[Value]| match trace(events(pieces).as_bytes()) {
        Trace::Outside(cost, field) => Err((cost, field)),
        _ => Ok(told(pieces)),
    };
    let paid = |usage: Value| {
        who(&[
            delta(json!({"content":"x"})),
            end("stop"),
            bill(usage),
            done(),
        ])
    };
    let source = |source: Value, cost: Value| json!({"prompt_tokens":1,"cost":cost,"opencode":{"billing_source":source}});
    const SOURCE: &str = "usage.opencode.billing_source";
    const COST: &str = "usage.cost";
    for (usage, expected) in [
        (source(json!("balance"), json!(0.00412)), Err((4120, COST))),
        (source(json!("balance"), json!(0)), Err((0, SOURCE))),
        (source(json!("free"), json!(0)), Err((0, SOURCE))),
        (source(json!("byok"), Value::Null), Err((0, SOURCE))),
        (source(json!("a new one"), json!(0)), Err((0, SOURCE))),
        // Whatever the source is called, this costs money.
        (source(json!("go"), json!(0.01)), Err((10_000, COST))),
        (source(json!("go"), json!(1e-9)), Err((1, COST))),
        (source(Value::Null, json!(1e-9)), Err((1, COST))),
        // Never assume that the subscription paid.
        (source(json!("go"), Value::Null), Ok(Told::NoBill(COST))),
        (source(json!("go"), json!("0")), Ok(Told::NoBill(COST))),
        (source(json!("go"), json!(-1)), Ok(Told::NoBill(COST))),
        (source(Value::Null, json!(0)), Ok(Told::NoBill(SOURCE))),
        (source(json!(["go"]), json!(0)), Ok(Told::NoBill(SOURCE))),
        (
            json!({"prompt_tokens":1,"completion_tokens":2}),
            Ok(Told::NoBill(SOURCE)),
        ),
        (Value::Null, Ok(Told::NoBill("usage"))),
    ] {
        assert_eq!(paid(usage.clone()), expected, "{usage}");
    }
    for (allowance, units) in [
        (json!(0.00412), Some(4120)),
        (json!(0), Some(0)),
        (json!(1e-9), Some(1)),
        (json!(-1), None),
        (json!("1"), None),
        (Value::Null, None),
    ] {
        let mut usage = usage();
        usage["opencode"]["billing_source"] = json!("go-plus");
        usage["opencode"]["allowance"] = allowance;
        let told = paid(usage);
        assert!(matches!(told, Ok(Told::Complete { units: seen, .. }) if seen == units));
    }
    // Counts without a bill, before it or after it, change nothing.
    let counts = json!({"prompt_tokens":7});
    for pieces in [
        [bill(counts.clone()), bill(usage())],
        [bill(usage()), bill(json!({"completion_tokens":2}))],
    ] {
        let mut all = vec![delta(json!({"content":"x"})), end("stop")];
        all.extend(pieces);
        all.push(done());
        let (whole, units) = complete(&all);
        assert_eq!(
            (units, &whole["usage"]["prompt_tokens"]),
            (Some(4120), &json!(1200))
        );
    }
    // A second bill that nobody can read is no proof.
    for (other, field) in [
        (source(json!("go"), json!("0.5")), COST),
        (json!({"cost":0}), SOURCE),
        (json!({"opencode":{"list_cost":0.5}}), SOURCE),
    ] {
        for pieces in [[usage(), other.clone()], [other, usage()]] {
            let mut all = vec![end("stop")];
            all.extend(pieces.map(bill));
            all.push(done());
            assert_eq!(told(&all), Told::NoBill(field));
        }
    }
    // It counts even if the rest is useless or the subscription is named too.
    let balance = bill(source(json!("balance"), json!(0.5)));
    for pieces in [
        vec![balance.clone()],
        vec![balance.clone(), json!("data: {"), end("error"), done()],
        vec![balance.clone(), end("stop"), bill(usage()), done()],
        // Together with an error, and next to a smaller sign.
        vec![json!({"error":"x","usage":balance["usage"]}), done()],
        vec![
            bill(source(json!("balance"), json!(0))),
            balance.clone(),
            bill(source(json!("balance"), json!(0))),
        ],
    ] {
        assert_eq!(who(&pieces), Err((500_000, COST)));
    }
}

#[test]
fn remote_reply_in_an_unknown_form_is_not_passed_on() {
    let call = json!({"index":0,"id":"a","function":{"name":"read","arguments":"{}"}});
    let late = delta(json!({"tool_calls":[call]}));
    for (piece, field) in [
        (json!("data: {"), "data"),
        (json!("data: \u{fffd}"), "data"),
        (json!({"choices":{}}), "choices"),
        (json!({"choices":[{"delta":{}},{"delta":{}}]}), "choices"),
        // Before a piece names the model, too.
        (json!("data: \"ping\""), "data"),
        (json!("data: []"), "data"),
        (json!("data: 5"), "data"),
        (json!({"choices":[5]}), "choices"),
        (json!({"choices":[null]}), "choices"),
        (json!({"choices":[{"delta":"x"}]}), "delta"),
        (json!({"type":"ping"}), "choices"),
        (json!({}), "choices"),
        (
            json!({"choices":[{"message":{"content":"x"}}]}),
            "choices.message",
        ),
        (
            json!({"choices":[{"delta":{"content":""},"message":{"content":"x"}}]}),
            "choices.message",
        ),
        (json!({"choices":[{"text":"x"}]}), "choices.text"),
        (delta(json!({"text":"x"})), "delta.text"),
        (delta(json!({"audio":{"id":"x"}})), "delta.audio"),
        (delta(json!({"annotations":[1]})), "delta.annotations"),
        (
            json!({"choices":[{"index":1,"delta":{"content":"x"}}]}),
            "choices.index",
        ),
        (
            json!({"choices":[{"index":"0","delta":{"content":"x"}}]}),
            "choices.index",
        ),
        (delta(json!({"count":0})), "delta.count"),
        // It could be anything.
        (delta(json!({"<b>":"x"})), "delta.?"),
        (
            delta(json!({"a_name_of_more_than_thirty_letters":"x"})),
            "delta.?",
        ),
        (
            delta(json!({"function_call":{"name":"read","arguments":"{}"}})),
            "delta.function_call",
        ),
        (delta(json!({"content":["x"]})), "content"),
        (delta(json!({"tool_calls":{}})), "tool_calls"),
        (late, "tool_calls"),
        (delta(json!({"tool_calls":[{"id":1}]})), "tool_calls.id"),
        (
            delta(json!({"tool_calls":[{"function":{"name":"read"}}]})),
            "tool_calls.id",
        ),
        (
            delta(json!({"tool_calls":[{"id":"a","function":"x"}]})),
            "tool_calls.function",
        ),
        (
            delta(json!({"tool_calls":[{"id":"a"}]})),
            "tool_calls.function.name",
        ),
        (
            delta(json!({"tool_calls":[{"function":{"name":1}}]})),
            "tool_calls.function.name",
        ),
        (
            delta(json!({"tool_calls":[{"function":{"arguments":{}}}]})),
            "tool_calls.function.arguments",
        ),
        (end("length"), "finish_reason"),
    ] {
        // The calls come before the end, the rest after it.
        let place = if field.starts_with("tool_calls.") {
            1
        } else {
            2
        };
        let mut pieces = vec![
            delta(json!({"content":"x"})),
            end("stop"),
            bill(usage()),
            done(),
        ];
        pieces.insert(place, piece.clone());
        assert_eq!(told(&pieces), unreadable(field), "{piece}");
        if field == "data" {
            pieces.swap(0, 2);
            assert_eq!(told(&pieces), unreadable(field), "{piece}");
        }
    }
    let calls = |count: usize| {
        let call = |n| json!({"index":n,"id":format!("{n}"),"function":{"name":"read"}});
        let calls: Vec<_> = (0..count).map(call).collect();
        told(&[
            delta(json!({"tool_calls":calls})),
            end("tool_calls"),
            bill(usage()),
            done(),
        ])
    };
    assert!(matches!(calls(256), Told::Complete { .. }));
    assert_eq!(calls(257), unreadable("tool_calls"));
    assert_eq!(calls(0), unreadable("tool_calls"));
    // One name in two parts would become another one.
    let name =
        |text: &str| delta(json!({"tool_calls":[{"index":0,"id":"a","function":{"name":text}}]}));
    let parts = [
        name("re"),
        name("ad"),
        end("tool_calls"),
        bill(usage()),
        done(),
    ];
    assert_eq!(told(&parts), unreadable("tool_calls.function.name"));
    let part = delta(json!({"tool_calls":[5]}));
    assert_eq!(
        told(&[part, end("stop"), bill(usage()), done()]),
        unreadable("tool_calls")
    );

    // No stream at all, but complete. It would come like this again.
    let mut object = end("stop");
    object["usage"] = usage();
    for text in [
        object.to_string(),
        format!("{object}\n{object}\n"),
        "<html>\n<p>data: x</p>".into(),
        "[DONE]".into(),
    ] {
        assert_eq!(read(text.as_bytes(), &key()), unreadable("data"));
    }
    for text in ["", "\n", ": wait\n\n", "event: x\nid: 7\nretry: 5\nda"] {
        assert_eq!(read(text.as_bytes(), &key()), Told::CutOff, "{text:?}");
    }
    // Only the last event can be the beginning of one, and only without an
    // empty line behind it.
    let good = events(&[delta(json!({"content":"x"}))]);
    let other = events(&[delta(json!({"text":"x"}))]);
    let line = good.trim_end();
    let whole = events(&[
        delta(json!({"content":"x"})),
        end("stop"),
        bill(usage()),
        done(),
    ]);
    for (text, expected) in [
        (format!("{good}data: {{\"cho"), Told::CutOff),
        (format!("{good}data: {{\"cho\n"), Told::CutOff),
        (format!("{good}data: {{\"cho\n\n"), unreadable("data")),
        // The empty line counts, whatever begins after it.
        (format!("{good}data: {{\"cho\n\ndat"), unreadable("data")),
        (format!("{good}data: {{\"cho\n\n: x"), unreadable("data")),
        (format!("{good}data: {{\"cho\n\n\n"), unreadable("data")),
        (format!("{good}{}", other.trim_end()), Told::CutOff),
        (format!("{good}{other}"), unreadable("delta.text")),
        // What follows says nothing yet.
        (format!("{other}data:"), unreadable("delta.text")),
        (format!("{other}data: "), unreadable("delta.text")),
        (format!("{other}data: :\n"), unreadable("delta.text")),
        (format!("{good}data: :\n"), Told::CutOff),
        (format!("{other}{good}"), unreadable("delta.text")),
        (format!("{good}{line}\n{line}"), unreadable("data")),
        // One object in two lines, and everything without empty lines.
        (whole.replacen(",\"", ",\ndata: \"", 1), unreadable("data")),
        (whole.replace("\n\n", "\n"), unreadable("data")),
        // More after a proper end.
        (format!("{whole}data: {{\"cho"), unreadable("data")),
    ] {
        assert_eq!(read(text.as_bytes(), &key()), expected, "{text}");
    }
    let mut bytes = events(&[end("stop"), bill(usage()), done()]).into_bytes();
    bytes.splice(0..0, *b": \xff\n");
    assert_eq!(read(&bytes, &key()), unreadable("UTF-8"));
}

#[test]
fn remote_reply_hides_no_key_in_its_pieces() {
    let key = planted();
    let (one, two) = key.split_at(9);
    let call = |text: String| {
        delta(
            json!({"tool_calls":[{"index":0,"id":"a","function":{"name":"read","arguments":text}}]}),
        )
    };
    let escaped = format!("\\u{:04x}{}", key.as_bytes()[0], &key[1..]);
    for pieces in [
        vec![delta(json!({"content":one})), delta(json!({"content":two}))],
        vec![call(format!("{{\"a\":\"{one}")), call(format!("{two}\"}}"))],
        vec![json!(format!(
            "data: {{\"choices\":[{{\"delta\":{{\"reasoning\":\"{escaped}\"}}}}]}}"
        ))],
        vec![call(format!("{{\"a\":\"{escaped}\"}}"))],
        vec![json!({"model":key,"choices":[]})],
    ] {
        let mut all = pieces.clone();
        all.extend([end("stop"), bill(usage()), done()]);
        assert_eq!(told(&all), Told::Key, "{pieces:?}");
    }
    // One that looks like the name of a field.
    let key = Key::new("only_letters").unwrap();
    let text = events(&[delta(json!({"only_letters":"x"})), done()]);
    assert_eq!(read(text.as_bytes(), &key), Told::Key);
}

/// Whether a model was still writing, if these bytes came at these times, in
/// milliseconds after the deadline.
fn late(came: &[(i64, &str)]) -> bool {
    let (mut bytes, mut times) = (Vec::new(), Vec::new());
    for (at, text) in came {
        bytes.extend(text.bytes());
        times.push((*at, bytes.len()));
    }
    still_writing(&bytes, &times)
}

#[test]
fn remote_model_is_too_slow_only_if_it_wrote_across_the_deadline() {
    let word = events(&[delta(json!({"content":" word"}))]);
    for (times, slow) in [
        (&[-1, 2_000][..], true),
        // Only this can come from before the deadline.
        (&[-1, 1_999], false),
        (&[-1, 10, 20, 1_999], false),
        (&[-1], false),
        (&[], false),
        // The connection or the model was gone before the deadline.
        (&[0, 2_000, 9_000], false),
        (&[1, 2_000, 9_000], false),
        (&[-30_000, 3_000, 3_001, 3_100], false),
        (&[-30_000, -4_000, 500, 2_500], true),
        // At most five seconds between two pieces, until there is proof.
        (&[-3_000, 2_000], true),
        (&[-3_001, 2_000], false),
        (&[-4_000, 1_001, 2_500], false),
        (&[-1, 1_000, 6_000], true),
        (&[-1, 1_000, 6_001], false),
        (&[-1, 2_000, 19_000], true),
    ] {
        let came: Vec<_> = times.iter().map(|at| (*at, &word[..])).collect();
        assert_eq!(late(&came), slow, "{times:?}");
    }
    // Two at once, and one that takes two reads.
    let two = word.repeat(2);
    assert!(late(&[(-1, &two), (2_000, &two)]));
    let (first, second) = word.split_at(word.len() / 2);
    assert!(late(&[(-1, &word), (1_000, first), (2_000, second)]));
    assert!(!late(&[(-1, first), (1, second), (2_000, &word)]));
    for end in ["\r\n", "\r"] {
        let old = word.replace('\n', end);
        assert!(late(&[(-1, &old), (2_000, &old)]), "{end:?}");
        assert!(late(&[(-1, &old), (1_000, &old), (2_000, &word)]));
        // Not complete without the empty line.
        let line = &old[..old.len() - end.len()];
        assert!(!late(&[(-1, &old), (2_000, line)]), "{end:?}");
        assert!(!late(&[(-1, &old.repeat(2)), (2_000, ": keep-alive\n\n")]));
    }
}

#[test]
fn remote_signs_of_life_are_no_work_of_the_model() {
    let call = |part: Value| delta(json!({"tool_calls":[part]}));
    let begun = call(json!({"index":0,"id":"call_1","type":"function",
        "function":{"name":"shell","arguments":""}}));
    let start = events(std::slice::from_ref(&begun));
    let word = events(&[delta(json!({"content":"x"}))]);
    let around = |text: &str| {
        // Long before the deadline, so it proves nothing on its own.
        let after = late(&[(-60_000, &start), (-1, &word), (2_000, text)]);
        let before = late(&[(-60_000, &start), (-1, text), (2_000, &word)]);
        assert_eq!(after, before, "{text}");
        after
    };
    let texts = [
        "content",
        "refusal",
        "reasoning_content",
        "reasoning",
        "reasoning_text",
    ];
    for name in texts {
        assert!(around(&events(&[delta(json!({name:" "}))])), "{name}");
    }
    let more = call(json!({"index":0,"function":{"arguments":"{"}}));
    let other = call(json!({"index":1,"id":"call_2"}));
    assert!(around(&events(&[more])) && around(&events(&[other])));
    for nothing in [
        delta(json!({})),
        delta(json!({"role":"assistant"})),
        delta(json!({"role":"assistant","content":"","reasoning_content":null})),
        delta(json!({"tool_calls":[]})),
        delta(json!({"reasoning_details":[{"text":"x"}]})),
        // A server may repeat it.
        begun,
        end("stop"),
        bill(usage()),
        done(),
        json!(null),
        json!({"choices":[]}),
        json!(": keep-alive"),
        json!("data: : keep-alive"),
        json!("event: ping"),
        json!("data:"),
        json!(""),
    ] {
        let text = events(&[nothing]);
        assert!(!around(&text) && !around(&text.repeat(3)), "{text}");
    }
    // A comment can bring the end of the line or the empty line that the model
    // never sent.
    let (line, data) = (&word[..word.len() - 1], &word[..word.len() - 2]);
    for (begun, comment) in [
        (line, ": keep-alive\n\n"),
        (line, "\n: keep-alive\n\n"),
        (data, "\n: keep-alive\n\n"),
        (data, " \n\n: keep-alive\n\n"),
        (data, "\r\n: keep-alive\r\n\r\n"),
    ] {
        assert!(
            !late(&[(-1, &word), (-1, begun), (2_000, comment)]),
            "{comment:?}"
        );
        assert!(
            late(&[(-1, begun), (1, comment), (2_000, &word)]),
            "{comment:?}"
        );
    }
    // Not complete without the empty line.
    assert!(!around(&word[..word.len() - 1]) && !around(&word[..word.len() - 2]));
}

#[test]
fn remote_key_is_found_in_an_unfinished_reply() {
    let key = planted();
    let (first, second) = key.split_at(9);
    let escaped = key.replacen('o', "\\u006f", 1);
    let call = |text: &str| json!({"tool_calls":[{"index":0,"function":{"arguments":text}}]});
    for text in [
        format!("x{key}"),
        events(&[json!({ "error": key })]),
        events(&[
            delta(json!({ "content": first })),
            delta(json!({ "content": second })),
        ]),
        events(&[delta(call(first)), delta(call(second))]),
        events(&[delta(json!({"content":"KEY"}))]).replace("KEY", &escaped),
        events(&[delta(call(&format!("{{\"a\":\"{escaped}\"}}")))]),
    ] {
        let unfinished = format!("{text}data: {{\"cho");
        assert!(contains(unfinished.as_bytes(), &self::key()), "{text}");
        assert!(!contains(&unfinished.as_bytes()[..12], &self::key()));
    }
    let halves = [first, second].map(|half| delta(json!({ "content": half })));
    assert!(!contains(events(&halves[..1]).as_bytes(), &self::key()));
}
