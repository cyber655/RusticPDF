# Notes for coding agents

This is a free project. Keep the effort in proportion.

- Do not run tests, Clippy or extra builds on your own, neither after a change nor before a commit. Everything is tested at
  deployment, by the [Deploy workflow on GitHub](.github/workflows/deploy.yml). Run them only when asked to.
- This also goes for checking intermediate states, such as every single commit when a change is split up.
- Say in one sentence what was not tested, and leave it at that.
