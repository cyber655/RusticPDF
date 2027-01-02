# Notes for coding agents

This is a free project. Keep the effort in proportion.

- Do not run tests, Clippy or extra builds on your own, neither after a change nor before a commit. Everything is tested at
  deployment, by the [Deploy workflow on GitHub](.github/workflows/deploy.yml). Run them only when asked to.
- This also goes for checking intermediate states, such as every single commit when a change is split up.
- Say in one sentence what was not tested, and leave it at that.
- We do trunk-based development. When you are on `main`, stay there and commit directly to it, in small commits that each
  cover one topic. Create a branch only when asked to.
- Keep the history linear: rebase, no merge commits.
- Never add a co-author to a commit, so no `Co-Authored-By` lines, whoever or whatever helped with it.
