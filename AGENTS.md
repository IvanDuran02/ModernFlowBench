# Working on ModernFlowBench

- Start changes on a named branch from current `main`. Keep commits focused and independently verified. Preserve existing history.
- Use a pull request into `main`. Wait for checks and required reviews, then squash merge when authorized. Never push directly to `main`.
- Run `./setup` before handing off. See [CONTRIBUTING.md](CONTRIBUTING.md) for the individual checks and browser test.
- Preserve the frozen `plan/` snapshot. Test against the independent M0 answers and keep them out of the worker and grading logic.
- Keep PRs and ordinary CI free of credentials, paid model calls, private repository data and generated reports.
