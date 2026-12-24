# Security

## Reporting a vulnerability

Report a vulnerability privately through GitHub's private vulnerability reporting on this
repository: open the **Security** tab and choose **Report a vulnerability**. Do not open a public
issue, pull request or discussion about it, and do not test against any running deployment.

Include:

- what an attacker can do, and what they need first (an account, a key, network access);
- the affected part (crate, file and function, or the API route) and the commit you tested;
- the steps to reproduce it, ideally as a failing test or a short script against the local stack
  that `check/docker_smoke.sh` starts;
- any logs, journal records or requests that show it, with secrets removed;
- whether you want to be credited, and under which name.

You will get an answer in the report itself. Please keep the details private until a fix is
released and the advisory is published.
