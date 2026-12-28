# M0 · Specification freeze 1.0

**28 December 2026 · Design complete for the offline M1 slice.** This is a specification package. No Rust runtime, provider integration, hosted endpoint or public ranking is released. The four documents below supersede conflicting examples in the [earlier roadmap](../README.md). The prior audits remain design history. This release pins the behavior we can define before observing a real provider or a real repository.

| Read | Binding deliverable | First implementation checkpoint |
|---|---|---|
| [01 · Data and scoring](01-data.md) | [Field dictionary](field-dictionary.csv), six closed schema documents and linked examples | Decode and validate the [local example](examples/local.jsonl) without ambient authority |
| [02 · Rust contracts and laws](02-laws.md) | Threat model, 12 boundary contracts, 12 behavioral laws and nine release gates | Turn C01–C07, L01–L08 and G01–G02 into tests before optimizing |
| [03 · Fixture suite](03-fixtures.md) | [Inventory task](fixtures/inventory-v1/fixture.json), 11 controls, [10 numerical vectors and two accounting cases](fixtures/scoring.json) | Compute the frozen answers independently, then fail a deliberately incorrect reducer |
| [04 · CLI and CI](04-cli.md) | Commands, advisory configuration, installation, consents, errors, output and protected CI behavior | Match the [CLI envelope](examples/cli-result.json) separately from the [report](examples/report.json) |

## The first vertical slice

The first user-visible command is planned as `bench demo --fixture inventory-v1`. It must run offline with an empty home, one worker and no repository, Docker, provider or publication access. The two fake workflows deliver 1/2 and 2/2, respectively. The correct effect is +50 percentage points. A correct demo returns 0, contains one deliberate failed testcase and makes no winner claim. Treat fixtures as read-only inputs. The grading process cannot look up expected verdicts. Repeated ingestion, reversed rows and replay must agree.

1. Implement the checked record types and immutable storage. Prove invalid transitions fail at compile time and forged serialized states fail during checked decoding.
2. Materialize the synthetic source, collect the scripted edit, evaluate through the independent driver and append verdicts. Exercise failure controls separately.
3. Implement the exact reducer and compare against frozen outputs. Confirm last-result-only aggregation fails the order vector. Write inert reports and CLI status, then exercise recovery.
4. Only after the M1 checks pass should M2 run real repositories. Keep untrusted code away from the oracle and host. M3 adds the first personal three-profile audit. M6 calibrates inferential claims. M8 enables explicitly approved sharing. No later gate is satisfied by these examples.

## Decisions from the last review

- A report compares exactly two arms. Multi-arm runs keep every scheduled cell and the full-run CI verdict. Produce separate baseline comparisons on request.
- A scheduling stop, a failed delivery, an invalid grade and a measured success under the wrong model have different effects. Publish raw counts and withhold matched estimates when the comparison is incomplete. [The public example](examples/submission.json) has equal observed spend and one delivery per arm, yet supports only a 0 to +25 percentage point bound because one episode step never ran.
- Trusted synthetic M1 data and real Docker M2 execution have different assurance. The local CLI never uploads demo data. No CI configuration inside a selected repository can grant itself permission to install or send anything.
- Field and protocol extensions need a version change. Server-only rollups are distinct from contributor input. Retained secret grants are never part of the JSON examples. Additional plugin formats, M6 inferential settings and M8 live catalog values need their own versioned reviews before those capabilities ship.

## Recheck the package

[check-spec.py](check-spec.py) is optional offline documentation QA. It is separate from the planned Rust product. Run from this directory with Python 3.10+ and the `jsonschema` and `PyYAML` packages already installed. This revision was checked with Python 3.14, jsonschema 4.26.0 and PyYAML 6.0.5.

```sh
python3 check-spec.py
```

The check validates schemas and matching samples, rejects extra fields and selected malformed values, checks key digest links, verifies the scheduled cells, compares exact arithmetic with the answer key and checks local documentation links. It does not constitute the future implementation's law tests, operating-system isolation tests, a live billing reconciliation or a scientific validation. Do not teach a reducer the answers from this checker.

Any change to the frozen fixtures must include an independently calculated answer, an explicit revision and a rationale. Preserve historical versions. Do not regenerate expected scores from the implementation being tested.
