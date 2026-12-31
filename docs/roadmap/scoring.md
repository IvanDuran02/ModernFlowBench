# Score a whole setup

[Roadmap](README.md) · [Where the time goes](activity.md) · [How a verdict is reached](../grading.md#how-a-verdict-is-reached)

> **This is a draft, and nothing of it is built.** The design gets a review of its own before anyone builds it, together with the results of the [first comparison](README.md#m3-work-packages). [#225](https://github.com/IvanDuran02/ModernFlowBench/issues/225) collects what is open.

How good and how efficient is a coding setup as a whole? Today a report says whether each change is correct, and shows time and tokens next to it. It does not say whether the code is good or fast, and it does not weigh one against the other. How much each of them matters depends on the project. One team pays for fewer bugs, another wants the lowest cost.

The [plan](../../plan/README.md#open-decisions-and-defaults) mentions a weighted index only for the later website, and [code quality and performance](../../plan/protocol.md#scoring-contract) in one sentence. No milestone builds them. This page gives them a place.

## Plan

| Milestone | What it adds |
| --- | --- |
| M3 | No score. The first comparison keeps what a score needs later: the changes, grades, tokens and times. |
| M4 | The design review. Then the [complete result](#one-result-many-readers) as a file and a first score from correctness and cost. |
| M5 | [Quality and performance](#four-parts), [setups that are made first](#make-the-missing-setup-first) and the experiment with [prompts and agent files](#is-it-the-prompt-or-the-setup). |
| M6 | Decide what evidence a claim from a score needs. No public score before that. |
| M7–M8 | The website shows the parts and the weights with every score. |

Strict success and the `paired-1` reducer stay as they are, and so does the rule that a score alone never decides a release.

## Four parts

| Part | What it measures |
| --- | --- |
| Correctness | Mandatory and optional requirements, edge cases, and nothing that worked before is broken |
| Quality | New warnings, complexity, useful tests, and existing bugs that the agent found and fixed |
| Performance | Speed and memory of the code that was delivered, not of the agent |
| Cost | Tokens, money or allowance, and time |

**These rules are decided:**

- **A wrong solution scores 0 for its task**, however cheap or clean it is. Otherwise a setup that quickly does nothing would collect points for its low cost.
- **A missing or invalid result has no score.** It is not a 0, because nobody knows whether the setup was at fault.
- **Users choose the weights.** There is a balanced default, there are presets such as low cost or quality first, and a project can have its own. Other weights need no new model call.
- **The parts always stand next to the total.** The report also says at which weights another setup would win.
- **Weights that somebody changes after seeing the results are marked**, because they can be picked to fit.

For example, with invented points and without performance, setup A writes a useful test and needs more tokens than setup B. Both solve the task.

| | Correctness | Quality | Cost |
| --- | ---: | ---: | ---: |
| Setup A | 100 | 100 | 70 |
| Setup B | 100 | 50 | 100 |

| Weights (correctness / quality / cost) | Setup A | Setup B |
| --- | ---: | ---: |
| Balanced, 50 / 25 / 25 | **92.5** | 87.5 |
| Low cost, 50 / 10 / 40 | 88 | **95** |

### Useful tests

A test that an agent delivers is worth something only if it finds mistakes. A suite already has [edits that show this](../suite.md#write-a-case):

- The test passes on the `reference` and on the `alternative`.
- It fails on the unchanged project, on the `partial` edit or on the `regression` edit.
- With more planted mistakes the check becomes more thorough. The share that the tests catch then says more than their number.

A failure counts only if the test compiled and ran. A test can use a name that only this agent's change has, so it does not compile anywhere else. Then the result is "cannot tell", not "useless". The tests of an agent never decide whether its own change is correct.

### Bugs that were there before

An agent may fix a bug that the task does not mention. Today that is allowed as long as everything that a check protects still works, but it only costs tokens. It should earn quality points **if an independent check confirms the fix**. For that, a task can contain a known old bug with a hidden check of its own, written before the run. The report lists any other claimed fix as unconfirmed.

### Performance

Compare the delivered code with the unchanged project on the same computer, with a warm-up and several repeated measurements. Only tasks with a check written for this get a value.

## Make the missing setup first

Many projects have no `AGENTS.md`, no skills and no CI. The question is then: **would they help here?** So an agent first makes what is missing, and the comparison follows.

1. An agent makes the files from the unchanged project. It never sees the tasks, the hidden checks or the solutions.
2. A person reads and approves the files. The plan then pins them like any other setup.
3. The same tasks run without and with these files.

**Making them is paid once, so it is not a cost of the runs.** The result shows the tokens, money and time it took, on a line of its own. The score leaves them out and only counts how the setup then works. If the setup saves something per task, the result can also say after how many tasks it has paid for itself. Reading the files in every run still counts as a cost of that run.

One generated setup is one sample. The result can say that *these files* helped. Whether *generating* files helps needs several independent attempts.

A trial has no network, so no hosted CI runs in it. What can be compared is whether the agent has the same commands and gets their result back.

## Is it the prompt or the setup?

An `AGENTS.md` that asks for tests may do no more than a prompt that asks for tests. Four variants of the same tasks can tell them apart.

| | Prompt without tests | Prompt asks for tests |
| --- | --- | --- |
| **No agent file** | Baseline | What the prompt does |
| **Agent file asks for tests** | What the file does | Whether both do more than one |

Model, tool, tasks and limits stay the same. The same comparison works for a skill instead of the file. It belongs to the [experiments on checking](activity.md#from-time-to-correctness) in M5.

## One result, many readers

People should not have to accept one reading of a result. **The idea is that the complete result is the product, and a score is one way to read it.** People can give the result to their own chat bot or agent, ask more, and look for improvements.

The result file therefore has to explain itself:

- What was compared, with which model, settings, tasks and limits.
- Every measurement with its unit and its meaning, for each attempt and not only as an average.
- What is missing or invalid, and which conclusions the result does not support.
- The score with its parts and weights, and how to calculate it with others.

| Rule | Why |
| --- | --- |
| The file has numbers and settings by default. Code, prompts, paths and output need an extra choice after a preview. | A chat bot is another service that receives the data. |
| Text that came from a project or an agent is marked as such. | It could contain instructions for the agent that reads it. |
| It never contains hidden checks or solutions. | They would reach the next setup, and the tasks would be useless for it. |
| Whoever improves a setup with this result tests it on tasks that nobody has used before. | On the same tasks it would only fit them better. |
| What a chat bot concludes never changes a grade or a score. | Both have to be reproducible. |

## Open questions

- Does the report show a total at all by default, or only the parts and the result file?
- What is the cost part measured against? If the cheapest setup is always 100, another setup changes the score of the first two.
- Are money and time one part or two?
- What does the total show if a part was not measured? The plan does not allow [spreading its weight](../../plan/protocol.md#scoring-contract) over the others.
- Which measures of quality are reliable enough? A model as a judge needs the [calibration](../../plan/protocol.md#scoring-contract) that the plan requires.
- How many old bugs and planted mistakes does a task need for a fair value?
- How long are the changes kept? Without them nobody can calculate quality or performance later.
