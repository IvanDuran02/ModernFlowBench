# Sending to a real provider

[Sender](../crates/bench-cli/src/remote/curl.rs) · [Sign of life](../crates/bench-cli/src/remote/alive.rs) · [Key](../crates/bench-cli/src/remote/key.rs) · [Tests](../crates/bench-cli/src/remote/tests.rs) · [Lab](../crates/bench-cli/src/remote/lab.rs)

This part of M3.6 sends one request to OpenCode Go and says what is certain afterwards. **No command uses it yet.** So far it has only talked to a fake provider in a sandbox without a way out. What a reply means for the allowance, the question for the key and the connection to the [broker](broker.md) come next.

## One call

1. The coordinator starts `/usr/bin/curl` through `/usr/bin/setpriv`, outside the worker's sandbox. Both files are checked against their content at the start. The environment is empty, and curl reads no settings of the user.
2. curl gets its options and the request through a pipe. Only when it has read them do the key, the time limits and the address follow, in one piece. Without the address curl sends nothing.
3. curl makes one connection over HTTPS and sends one request. It follows no redirect, repeats nothing and uses no proxy.
4. The coordinator reads at most 64 MiB of a reply in pieces, or 512 KiB of the usage page. It asks several times a second whether somebody still waits, and otherwise stops curl. If the coordinator itself dies, the kernel stops curl. Ctrl+C reaches only the coordinator, which then decides about the call.

| Result | When |
| --- | --- |
| `Reply` | curl ended normally. The status can be an error. A reply that did not say its length can still be cut off, so whatever reads it has to look for a proper end. |
| `Unsent` | Proof that no part of the request left. Either curl never got the address, or three signs agree: it ended with code 6, 7, 28, 35 or 60, the encrypted connection was never complete, and it sent 0 bytes. |
| `Late` | Nobody waits any more, the reply is not complete, and there is [proof](#too-slow-or-disconnected) that the connection was alive after the deadline. Never send it again. |
| `Unknown` | Everything else. The provider may have worked on it, so never send it again. This includes a reply that is too large, cut off or contains the key. |

The number of bytes alone proves nothing. curl 8.24.0 also reported 0 when a complete connection was reset during the first write.

Errors have our own names. The provider's text and curl's messages are never shown.

## Too slow or disconnected

If the time runs out during a model call, a slow model is a loss and a dead connection is not. curl can't tell the two apart: it reports nothing about the other side, and it also keeps running after the provider has vanished. So the coordinator looks at the kernel's list of connections. It says `Late` only if all of this holds:

- curl's one connection is open, and the provider has confirmed every byte of the request.
- The kernel asks the other side every 3 seconds while nothing else happens, and no question is without an answer.
- That was seen twice in a row, more than 5 seconds after the deadline and at most 5 seconds before the end. Time in which the computer sleeps does not count.
- curl still runs. A connection that breaks is never `Late`, not even after such a proof.

`Late` also returns what has come so far. If that holds no part of the reply itself, only the provider's front server has answered. That shows a living connection, not a working model.

A connection without any answer for about 30 seconds ends with an error.

**After a sleep:** curl does not count the time in which the computer sleeps, so it would go on connecting after the deadline and then send the request. If the deadline passes while curl's own time for connecting is not over, and nothing of the reply has come, the coordinator stops curl at once. The result is `Unknown`, because the request may have left before the sleep.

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

The lab runs the real curl against a fake provider. In its sandbox `opencode.ai` leads to the fake one, and the system trusts a certificate that openssl made for this test. It covers refused, silent and broken connections, a provider that vanishes without a goodbye, replies in pieces before and after the deadline, a deadline that passes in a sleep while curl connects, wrong certificates, redirects, slow, cut-off and too large replies, a crash of curl and a killed coordinator. The server counts what reaches it. Meanwhile the arguments, the environment and the open files of all processes are searched for the key, and all files afterwards.

It needs a trusted Linux host with Bubblewrap, unprivileged namespaces, GNU timeout, Python and `/usr/bin/openssl`. The system's certificates have to be in `/etc/ssl/certs/ca-certificates.crt`.

```sh
cargo test --locked -p modernflowbench --lib remote::lab:: -- --ignored
```

It passed on Arch Linux with curl 8.24.0 on 2026-12-30. No real provider was contacted, so nothing here shows how the real one replies.
