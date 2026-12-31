# Contributing

FbatchEx is a pilot exchange with test money only. Bug reports and questions are welcome as
GitHub issues. An agent or a script can also send `POST /v1/feedback` (see
https://pilot.fbatchex.com/agents/).

Changes go in as pull requests. Every pull request must pass the checks in `.github/workflows`,
and each rule in a spec needs a test that fails without the change. The specs are in `specs/`.
For a security problem, read [SECURITY.md](SECURITY.md) first.
