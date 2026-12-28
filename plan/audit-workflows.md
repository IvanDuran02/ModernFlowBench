# Additional source checks for agent teams and skills

Static inspection of two default branch snapshots on 28 December 2026. These checks cover selected source paths and do not measure live outcomes.

## CooperBench • 5dc9251 • December 11

[Evaluation dispatch](https://github.com/cooperbench/CooperBench/blob/5dc92519f5970f441063af6370fd46c52fc7cb6f/src/cooperbench/eval/evaluate.py#L350-L382) distinguishes cooperation from solo runs. [Merge policy](https://github.com/cooperbench/CooperBench/blob/5dc92519f5970f441063af6370fd46c52fc7cb6f/src/cooperbench/eval/sandbox.py#L220-L296) tests both feature suites on a clean merge. Conflicting or missing input can still produce success when the lead's patch independently passes both suites. This is a valid integrator convention but answers a different question from clean joint delivery.

Borrow the overlapping-task scenarios. Keep artifact selection explicit, charge the integrator and report conflict rates independently. Test a conflict with a passing lead patch and a clean merge that breaks one feature. A merge-only workflow cannot retroactively switch to lead delivery.

## SunChJ SkillBench • d05557e • July 14

The [Rust runner](https://github.com/SunChJ/skillbench/blob/d05557e1370704fda56aebf587bd7ca51cc8571f/src/codex.rs#L147-L174) streams the prompt via stdin, redirects output and sets CODEX_HOME. [Credential staging](https://github.com/SunChJ/skillbench/blob/d05557e1370704fda56aebf587bd7ca51cc8571f/src/codex.rs#L260-L283) can copy auth.json into that home. The runner attempts cleanup after execution. This is not a complete host-state boundary. [Comparison manifests](https://github.com/SunChJ/skillbench/blob/d05557e1370704fda56aebf587bd7ca51cc8571f/src/comparison.rs#L12-L43) preserve variant, case pack and pricing identity.

Borrow the frozen skill revision and price snapshot model. Retain per-case evidence. Prefer provider brokerage, explicit environment allowlists and external credential storage. Test interrupted cleanup with synthetic credentials, an excluded skill still available globally and an installed skill never activated. Confirm no credential reaches the artifact bundle even after forced termination.
