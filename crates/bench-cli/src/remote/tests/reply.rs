//! Streams as the public documentation shows them, and everything that can be
//! wrong with one.
use super::planted;
use crate::remote::{
    Key,
    reply::{Told, read},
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
        assert!(matches!(told, Told::Complete { .. }), "{text:?} {told:?}");
    }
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
        assert_eq!(told(&pieces), Told::Unreadable(field));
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
        assert_eq!(told(&[good[0].clone(), piece]), Told::Failed);
    }
}

#[test]
fn remote_reply_says_who_paid() {
    let paid = |usage: Value| {
        told(&[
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
        (
            source(json!("balance"), json!(0.00412)),
            Told::Outside(4120, COST),
        ),
        (source(json!("balance"), json!(0)), Told::Outside(0, SOURCE)),
        (source(json!("free"), json!(0)), Told::Outside(0, SOURCE)),
        (source(json!("byok"), Value::Null), Told::Outside(0, SOURCE)),
        (
            source(json!("a new one"), json!(0)),
            Told::Outside(0, SOURCE),
        ),
        // Whatever the source is called, this costs money.
        (
            source(json!("go"), json!(0.01)),
            Told::Outside(10_000, COST),
        ),
        (source(json!("go"), json!(1e-9)), Told::Outside(1, COST)),
        (source(Value::Null, json!(1e-9)), Told::Outside(1, COST)),
        // Never assume that the subscription paid.
        (source(json!("go"), Value::Null), Told::NoBill(COST)),
        (source(json!("go"), json!("0")), Told::NoBill(COST)),
        (source(json!("go"), json!(-1)), Told::NoBill(COST)),
        (source(Value::Null, json!(0)), Told::NoBill(SOURCE)),
        (source(json!(["go"]), json!(0)), Told::NoBill(SOURCE)),
        (
            json!({"prompt_tokens":1,"completion_tokens":2}),
            Told::NoBill(SOURCE),
        ),
        (Value::Null, Told::NoBill("usage")),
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
        assert!(matches!(told, Told::Complete { units: seen, .. } if seen == units));
    }
    // It counts even if the rest is useless or the subscription is named too.
    let outside = bill(source(json!("balance"), json!(0.5)));
    for pieces in [
        vec![outside.clone()],
        vec![outside.clone(), json!("data: {"), end("error"), done()],
        vec![outside, end("stop"), bill(usage()), done()],
    ] {
        assert_eq!(told(&pieces), Told::Outside(500_000, COST));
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
        (delta(json!({"content":["x"]})), "content"),
        (delta(json!({"tool_calls":{}})), "tool_calls"),
        (late, "tool_calls"),
        (delta(json!({"tool_calls":[{"id":1}]})), "tool_calls.id"),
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
        assert_eq!(told(&pieces), Told::Unreadable(field), "{piece}");
    }
    let mut bytes = events(&[end("stop"), bill(usage()), done()]).into_bytes();
    bytes.splice(0..0, *b": \xff\n");
    assert_eq!(read(&bytes, &key()), Told::Unreadable("UTF-8"));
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
}
