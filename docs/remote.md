# Sending to a real provider

[Sender](../crates/bench-cli/src/remote/curl.rs) · [Reply](../crates/bench-cli/src/remote/reply.rs) · [Meaning](../crates/bench-cli/src/remote/go.rs) · [Key](../crates/bench-cli/src/remote/key.rs) · [Connection](../crates/bench-cli/src/remote/connection.rs) · [Tests](../crates/bench-cli/src/remote/tests.rs) · [Lab](../crates/bench-cli/src/remote/lab.rs)

`bench run` and `bench resume` send the requests of an agent to OpenCode Go with your key. A request goes out again only if its reply [broke off](trials.md#a-reply-that-breaks-off). After each one this part says what is certain and what the answer means for the [broker](broker.md). **It has worked in [one small real run](#the-first-real-run).** Everything else was only tested with a fake provider, in a sandbox without a way out.

## With bench run

The [agent file](commands.md#the-agent-file-agent-preset-1) needs exactly this address and the provider's own name for the model:

```json
"model": "deepseek-v4.1-flash",
"subscription": {
  "provider": "OpenCode Go",
  "account": "personal",
  "destination": "https://opencode.ai/inference/go"
}
```

1. The question before the first run also says that a key will be asked for, that the usage page is read, and that a call can cost extra if **Use balance** is on. Turn it off on the page of OpenCode Go before you start.
2. After your yes the agent and its tools are checked, which can take a few seconds. Then you are asked for the key and type it. It is not shown. **Until that question comes, everything you type is visible.** The program says so at the start of each command and right after your yes.
3. The usage page is read then, again before each agent starts and once more at the end. If a limit is used up, or the page can't be read within a minute, no agent starts. Each time one line for each limit says how much of it is used.
4. Agents run one after another. As soon as a reply says that its call was paid outside the subscription, nothing more is sent for this account, also not by `bench resume`. **A reply that breaks off or comes too late cannot say who paid.** The run then goes on within the approved number of calls, so several calls can cost extra before it stops. Only turning **Use balance** off prevents that.

**Allowances have no names**, so the [record of the calls](broker.md#declared-subscriptions) counts them. One ends when the provider refuses a call because it is used up. The next one begins once the time that the provider named has passed and the usage page shows that calls are possible.

## One call

1. The coordinator starts `/usr/bin/curl` through `/usr/bin/setpriv`, outside the worker's sandbox. Both files are checked against their content at the start. The environment is empty, and curl reads no settings of the user.
2. curl gets its options and the request through a pipe. Only when it has read them do the key, the time limits and the address follow, in one piece. Without the address curl sends nothing.
3. curl makes one connection over HTTPS and sends one request. It follows no redirect, repeats nothing and uses no proxy.
4. The coordinator reads at most 64 MiB of a reply in pieces, or 512 KiB of the usage page. It asks several times a second whether somebody still waits, and otherwise stops curl. If the coordinator itself dies, the kernel stops curl. Ctrl+C reaches only the coordinator, which then decides about the call.

| Result | When |
| --- | --- |
| `Reply` | curl ended normally. The status can be an error. A reply that did not say its length can still be cut off, so whatever reads it has to look for a proper end. |
| `Unsent` | Proof that no part of the request left. Either curl never got the address, or three signs agree: it ended with code 6, 7, 28, 35 or 60, the encrypted connection was never complete, and it sent 0 bytes. |
| `Unknown` | Everything else. The provider may have worked on it, so this part never sends it again. The [coordinator](trials.md#a-reply-that-breaks-off) decides about that. This includes a reply that is too large, cut off or contains the key. What came of it is only used to find out who paid and whether it contains the key. |
| `Late` | The same, because the reply was not complete when nobody waited any more. It also says [when each part came](#when-the-time-runs-out). |

The number of bytes alone proves nothing. curl 8.24.0 also reported 0 when a complete connection was reset during the first write.

Errors have our own names. The provider's text and curl's messages are never shown, except for [one plain name](#what-an-answer-means).

## When the time runs out

curl stops connecting 20 ms before the deadline, so no request leaves after it. The only known exception is a body with millions of `@` in a row. curl then needs longer for its configuration, and the request left up to 55 ms late in a measurement. A reply to a request that has left can still come until nobody waits any more. Then the result is `Late`, with the time at which each part of the reply came. That time also goes on while the computer sleeps. The [meaning](#what-an-answer-means) decides whether the model was [provably still writing](trials.md#a-reply-that-comes-too-late).

While nothing else happens, the kernel asks the other side every 3 seconds whether it is still there. If the provider vanishes after it has received the whole request, curl ends with an error after about 30 seconds.

**After a sleep:** curl does not count the time in which the computer sleeps, so it would go on connecting after the deadline and then send the request. If the deadline passes while curl's own time for connecting is not over, and nothing of the reply has come, the coordinator stops curl at once. The result is `Unknown`, because the request may have left before the sleep.

## What an answer means

Everything here follows the provider's [public documentation](https://opencode.ai/docs/console/api/inference/) and the [code of its own client](https://github.com/anomalyco/opencode/blob/c4c5d9bcbe1298472b988e47d0a30b73c7fc9da9/packages/ai/src/protocols/openai-chat.ts), read on 2026-12-30. **The [first real run](#the-first-real-run) has confirmed only one row of the table,** the complete reply with its bill. The real provider has not shown any other row yet.

The approved request is sent with two changes: the reply comes in pieces, and the last piece says what it cost. The worker still gets one complete reply, without the cost.

The first row that fits counts:

| Answer | [Outcome](broker.md) | Run |
| --- | --- | --- |
| Any status and any end, also a broken one, if the `usage` of a reply names another `billing_source` or a `cost` above 0 | `Billed` | **stops** |
| The run would go on after it, but what came contains a `billing_source` or `cost` that can't be read, for example because the connection broke in the middle | `Uncertain` | **stops** |
| The run would go on after it, but what came contains the key | `Uncertain` | **stops** |
| 200, complete, `billing_source` is `go` or `go-plus` and `cost` is 0 | `Accepted`, with `allowance` in millionths of a dollar | goes on |
| 200, but it is no stream, or it is complete and does not say who paid, has an unknown form or contains the key | `Uncertain` | **stops** |
| 200 without its end, or with an error in the middle | `Broken` | goes on |
| 429 with `GoUsageLimitError` or `BudgetLimitError`, 402 with `CreditLimitExceeded` | `Refused`, the allowance is used up | waits for the next window |
| Any other 429, any 5xx | `Broken`, with the time from `Retry-After` | goes on |
| 400, 401, 402, 403, 404, 410, 413, 422, a redirect or anything unknown | `Uncertain` | **stops** |
| Connection closed or reset after sending, or dead for about 30 seconds | `Broken` | goes on |
| No complete reply in time, but the model was [still writing](trials.md#a-reply-that-comes-too-late) | `Late` | goes on, the attempt is a loss unless its agent [had already answered](trials.md#how-a-trial-ends) |
| No complete reply in time | `Uncertain` | goes on, the place is lost unless its agent had already answered |
| curl failed, the reply is too large | `Uncertain` | **stops** |
| `Unsent` | `Unsent` | goes on, unless a program has changed or the request does not fit |

- **`Broken`** means that no complete reply can come any more, although the call may have been paid. Only then can the same request be [sent again](trials.md#a-reply-that-breaks-off).
- **Stops** means that no other attempt starts, because the next call would most likely end in the same way or could cost money. The connection itself sends nothing any more either. A new command starts with a new connection, so [`bench resume`](commands.md#run-the-comparison) takes the next place and most likely stops there again. Only a call that was paid outside is remembered.
- **Goes on** is about the connection. If an attempt ends because its last answer did not arrive, for example after the third `Broken` in a row, the next one starts. The same holds if an agent was done but nobody knows what became of its last call. [After two in a row](commands.md#run-the-comparison) `bench run` stops as well, and `bench resume` goes on with the next place and counts from zero. If the command stops for another reason right after one lost answer, that answer still counts after `bench resume`.
- `[DONE]` alone is not the end. The bill can follow it, so curl reads until the connection ends. If only `[DONE]` or `finish_reason` is missing, the form is unknown and the run stops. It would be the same after another try.
- The key can be split over two pieces or written with an escape. So it is searched again in the joined reply and in the decoded arguments of each call.
- **Only the documented form counts.** Each event is one line with one JSON object, `null` or `[DONE]`. Only the last one may be cut off, and only if no empty line follows it. Other fields beside `choices`, `usage` and `error` are ignored, because they only describe the reply, for example with its ID. Any other field that says something in a choice, a piece of text or a call stops the run, and so do a second choice, a call without ID or name and more than 256 calls in one reply. Otherwise something would be lost without a word, and the agent would get an empty or changed answer.
- Pieces are joined as the provider's client does it. Thoughts that come only as `reasoning_details` are left out, because a later request with them would be refused.
- After each attempt the connection says how its calls ended, counted by our own names for each case. A connection that broke and a reply that took too long are always counted apart. If something helps to find the cause, it is added: the status, curl's exit code, or the name of the field that is missing or unknown. A name of a field that is not made of small letters and `_` is shown as `?`.
- **Of a refusal, only `error.type` is ever shown,** for example `status 400, invalid_request_error`. It has to be 1 to 32 letters or `_` and must not contain the key. Otherwise only the status is shown. The message next to it can quote the request or name the account, so it is always dropped.

The [usage page](https://opencode.ai/docs/console/go/#usage) says before a launch whether one of the three limits is used up. It is not a model call. If it can't be read or says anything unknown, nothing starts. The page also says how much of each limit is used, as a whole number of percent. We only show that. If it is missing or not between 0 and 100, we show that it is not known and go on.

## The key

A key has 8 to 512 letters, digits or `-._~+/=`. It is kept in memory and goes to curl through the pipe. It is never in an argument, an environment variable or a file.

**After a crash** the kernel writes no core file of this process or of anything it starts. Some systems hand every crash to a collector, which may store it in spite of that. So before a key is accepted, the kernel is also told to leave all memory out of what it hands over. If either setting fails, no key is accepted. The registers of the processor stay in such a report. Right after curl has received the key, they can briefly hold all of it.

This does not protect the key from other programs of the same user that read the memory of running processes, or from swap space that is not encrypted.

## Requirements and limits

- curl 8.4.0 or newer with HTTPS. Before that, its size limit did not stop a reply of unknown length. Ubuntu 24.04 has 8.5.0.
- `setpriv` from util-linux.
- A direct connection. It does not work behind a proxy that everything has to go through.
- The files of curl and setpriv are checked, the libraries they load are not.
- If the last answer before sending had already arrived when the computer fell asleep, the request can still leave in the moment of waking up.
- OpenCode asks every client for a name of its own. Ours is `modernflowbench/<version>`. Each attempt gets its own session ID.

## Evidence

The [tests](../crates/bench-cli/src/remote/tests.rs) use a script in place of curl. They check the exact configuration, every rule for the result and all limits.

```sh
cargo test --locked -p modernflowbench --lib remote::
```

The lab runs the real curl against a fake provider. In its sandbox `opencode.ai` leads to the fake one, and the system trusts a certificate that openssl made for this test. It covers refused, silent and broken connections, a provider that vanishes without a goodbye, replies in pieces, a deadline that passes in a sleep while curl connects, wrong certificates, redirects, slow, cut-off and too large replies, a crash of curl and a killed coordinator. The server counts what reaches it. Meanwhile the arguments, the environment and the open files of all processes are searched for the key, and all files afterwards.

It needs a trusted Linux host with Bubblewrap, unprivileged namespaces, GNU timeout, Python and `/usr/bin/openssl`. The system's certificates have to be in `/etc/ssl/certs/ca-certificates.crt`.

```sh
cargo test --locked -p modernflowbench --lib remote::lab:: -- --ignored
```

It passed on Arch Linux with curl 8.24.0 on 2026-12-30. The lab never contacts the real provider.

### The first real run

On 2026-12-31 a person ran a small synthetic Rust example through OpenCode Go, with the model `muse-ember-1.1` and effort `low`. There were two runs of the agent, and both passed and were verified. Their results do not count as a comparison.

| Confirmed | How |
| --- | --- |
| Form of a complete reply | All 12 calls were answered. None was sent again, and no unknown field stopped the run. |
| Bill | Every reply had a readable bill from the subscription. Together they used 1,321 millionths of a dollar of the allowance. |
| Tokens | The recorded tokens at Go's [list price](https://opencode.ai/docs/console/models/#pricing) give 1,321.5 millionths. |
| Usage page | Each agent starts only if the page says that calls are possible, and both started. |
| Name of the model | The replies named exactly `muse-ember-1.1`. |
| Models with another API | The model's own API is Responses. We send Chat Completions, and Go [translates](https://opencode.ai/docs/console/go/#endpoints) it, also with tool calls. |

One call took 0.7 to 1.4 seconds.

**Not seen yet:** a reply that breaks off, a used-up allowance or another limit, a refused request (status 4xx), a slow call, and a DeepSeek model. For these, only the documentation and the tests with a fake provider count.
