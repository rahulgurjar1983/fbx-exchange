# fbx-exchange

## Purpose

A frequent batch auction exchange. Orders collect in a batch and clear together at one price on a
fixed clock, so being faster within a batch wins nothing. Every order, modify, cancel, seal and
outcome is journaled, hash-chained and archived write-once before it is acknowledged, so the
records alone prove what happened. Spec 1 (`specs/001-crypto-batch-demo.md`) opens it with one market,
BTC/USDT, for market makers and retail traders, in a certification environment with test assets.

Built so far: the matching core, the journal and its archive, the writer, the signed REST API and
the server, the image, a local Compose stack and, in that stack only, the web page's first phase
(sign up, a second factor, the faucet, orders and history; `specs/001h-web-page.md`). Not built
yet: the page's API keys and market data, the backup bucket in a second region and its replication watcher, the access log, and the
alarms that page the operator (spec 1, later milestones).

- `specs/` holds the product specs and the production needs they build toward.
- `crates/` holds the Rust workspace; `deploy/` the image and the Compose stack.
- `check/` holds the Python ground truth for the clearing rules, the seal commitment and the
  journal's record lines, the test environment, the Docker smoke and `repodocs.py`.
- `docs/` holds the architecture model and the RACI that the sections below are made from.

## Use it

- **Build and test:** `env=$(check/test_env.sh) && eval "$env"` starts PostgreSQL 17 and MinIO in
  memory; then `cargo test --workspace --locked`. Each claim and its command is under Verify.
- **Run a local shard:** `check/docker_smoke.sh` builds the image, makes the secrets, starts the
  Compose stack in `deploy/` and checks it; read it for the exact commands and settings.
- **Identity (spec 1 part 2):** `-f deploy/compose.identity.yaml` added to the Compose command
  runs Ory Kratos and Mailpit beside the shard; verification codes land in Mailpit at
  `http://127.0.0.1:8025`. Kratos is reached only through the exchange's `/auth/` proxy, on the
  stack's own port. The try host does not run Kratos until spec 2. For invite-only registration, add
  `-f deploy/compose.invites.yaml` after the identity overlay and set `FBX_INVITES_DIR` to a host
  directory containing `invites`, one email per line; the overlay sets `FBX_REGISTRATION_INVITES`
  and changes to the file take effect without a restart. Write the new list to a second file in the
  same directory and rename it over `invites`; the overlay mounts the directory for this purpose.
- **Use the web page:** with the identity overlay, open the stack's port in a browser
  (`http://127.0.0.1:8080/` by default): sign up, enter the emailed code from Mailpit, sign in,
  add the shown key to an authenticator app, then claim the faucet and trade. The page lives in
  `deploy/front/site/`, served by the front with no build step.
- **Get a key:** outside production, `fbx-exchange key create --account new --scope trade` prints one
  JSON line with the key's secret, shown once (spec 1b).
- **Call the API:** sign each request as `crates/fbx-api/src/signing.rs` does; its two published
  vectors are tested by `cargo test --locked -p fbx-api --test signing`. A maker can use fbx-ccxt
  instead.
- **Trust the clock:** the server seals only when chrony's error is at most 1 ms. A laptop on the
  public NTP pool usually is not, so the local stack mostly journals clock skips; real sealing
  needs Amazon Time Sync in the AWS certification environment.

## How it works

The diagrams and tables below are generated from `docs/workspace.dsl` and `docs/raci.toml`; edit
those and run `python3 check/repodocs.py gen` (it needs Docker, `pip install cogapp==3.6.0
PyYAML==6.0.3 markdown-it-py==4.0.0`, and fbx-common spec 2).

<!-- [[[cog import repodocs; cog.out(repodocs.diagrams()) ]]] -->
### System Context View: fbx-exchange

Who uses the exchange, what it relies on, and who builds it

```mermaid
graph LR
  linkStyle default fill:#ffffff

  subgraph diagram ["System Context View: fbx-exchange"]
    style diagram fill:#ffffff,stroke:#ffffff

    1["<div style='font-weight: bold'>Retail trader</div><div style='font-size: 70%; margin-top: 0px'>[Person]</div><div style='font-size: 80%; margin-top:10px'>Trades BTC/USDT through the<br />signed REST API with test<br />assets</div>"]
    style 1 fill:#ffffff,stroke:#444444,color:#444444
    10["<div style='font-weight: bold'>fbx-ccxt</div><div style='font-size: 70%; margin-top: 0px'>[Software System]</div><div style='font-size: 80%; margin-top:10px'>The Python ccxt package for<br />this exchange, and a sample<br />maker bot</div>"]
    style 10 fill:#eeeeee,stroke:#a6a6a6,color:#444444
    11["<div style='font-weight: bold'>fbx-common</div><div style='font-size: 70%; margin-top: 0px'>[Software System]</div><div style='font-size: 80%; margin-top:10px'>Shared crates and tools; this<br />repo copies its repodocs tool<br />from there</div>"]
    style 11 fill:#eeeeee,stroke:#a6a6a6,color:#444444
    12["<div style='font-weight: bold'>GitHub</div><div style='font-size: 70%; margin-top: 0px'>[Software System]</div><div style='font-size: 80%; margin-top:10px'>Hosts the repo, its pull<br />requests and CI</div>"]
    style 12 fill:#eeeeee,stroke:#a6a6a6,color:#444444
    13["<div style='font-weight: bold'>fbx-exchange</div><div style='font-size: 70%; margin-top: 0px'>[Software System]</div><div style='font-size: 80%; margin-top:10px'>One market per shard, cleared<br />in sealed batches on a fixed<br />clock, with write-once<br />records</div>"]
    style 13 fill:#ffffff,stroke:#444444,color:#444444
    2["<div style='font-weight: bold'>Market maker</div><div style='font-size: 70%; margin-top: 0px'>[Person]</div><div style='font-size: 80%; margin-top:10px'>Quotes both sides through<br />fbx-ccxt or its own client</div>"]
    style 2 fill:#ffffff,stroke:#444444,color:#444444
    3["<div style='font-weight: bold'>Operator</div><div style='font-size: 70%; margin-top: 0px'>[Person]</div><div style='font-size: 80%; margin-top:10px'>Runs the venue: sets up each<br />shard, watches health and the<br />clock, answers pages</div>"]
    style 3 fill:#ffffff,stroke:#444444,color:#444444
    4["<div style='font-weight: bold'>Auditor</div><div style='font-size: 70%; margin-top: 0px'>[Person]</div><div style='font-size: 80%; margin-top:10px'>Checks the records: the hash<br />chain, the seals and the<br />outcomes, from the bucket<br />alone</div>"]
    style 4 fill:#ffffff,stroke:#444444,color:#444444
    5["<div style='font-weight: bold'>Owner</div><div style='font-size: 70%; margin-top: 0px'>[Person]</div><div style='font-size: 80%; margin-top:10px'>Rahul: sets direction,<br />approves specs, reviews each<br />milestone</div>"]
    style 5 fill:#ffffff,stroke:#444444,color:#444444
    6["<div style='font-weight: bold'>Builder</div><div style='font-size: 70%; margin-top: 0px'>[Person]</div><div style='font-size: 80%; margin-top:10px'>Claude Code: writes the<br />specs, tests and code, and<br />runs the checks</div>"]
    style 6 fill:#ffffff,stroke:#444444,color:#444444
    7["<div style='font-weight: bold'>Reviewer</div><div style='font-size: 70%; margin-top: 0px'>[Person]</div><div style='font-size: 80%; margin-top:10px'>Codex or DeepSeek: reviews<br />every push adversarially,<br />read-only</div>"]
    style 7 fill:#ffffff,stroke:#444444,color:#444444
    8["<div style='font-weight: bold'>Coinbase</div><div style='font-size: 70%; margin-top: 0px'>[Software System]</div><div style='font-size: 80%; margin-top:10px'>Public BTC-USDT level-1 order<br />book, the reference price<br />when no batch has cleared<br />lately</div>"]
    style 8 fill:#eeeeee,stroke:#a6a6a6,color:#444444
    9["<div style='font-weight: bold'>Time source</div><div style='font-size: 70%; margin-top: 0px'>[Software System]</div><div style='font-size: 80%; margin-top:10px'>Amazon Time Sync over NTP in<br />AWS; the public NTP pool in<br />the local stack</div>"]
    style 9 fill:#eeeeee,stroke:#a6a6a6,color:#444444

    1-. "<div>Signs up and trades on the<br />web page, or places, modifies<br />and cancels orders with a<br />key; reads history</div><div style='font-size: 70%'>[HTTP, a session or signed requests; TLS at the edge is not built]</div>" .->13
    2-. "<div>Runs its bot on</div><div style='font-size: 70%'>[Python]</div>" .->10
    10-. "<div>Sends signed requests</div><div style='font-size: 70%'>[HTTP; TLS at the edge is not built]</div>" .->13
    13-. "<div>Fetches the level-1 book for<br />the reference</div><div style='font-size: 70%'>[HTTPS]</div>" .->8
    13-. "<div>Synchronises with</div><div style='font-size: 70%'>[NTP]</div>" .->9
    3-. "<div>Runs once per shard</div><div style='font-size: 70%'>[Docker Compose]</div>" .->13
    4-. "<div>Reads the archived records<br />and checks the chain</div><div style='font-size: 70%'>[S3]</div>" .->13
    6-. "<div>Copies check/repodocs.py from</div><div style='font-size: 70%'>[git]</div>" .->11
    6-. "<div>Pushes branches and opens<br />draft pull requests</div><div style='font-size: 70%'>[git, gh]</div>" .->12
    7-. "<div>Reads each push and reports<br />findings</div><div style='font-size: 70%'>[read-only]</div>" .->12
    5-. "<div>Reviews milestones, steers<br />through the Claude Doc</div><div style='font-size: 70%'>[web]</div>" .->12
    12-. "<div>Runs on each push</div><div style='font-size: 70%'>[GitHub Actions]</div>" .->13

  end
```

### Container View: fbx-exchange

What runs in a shard, what it relies on outside, and how data moves

```mermaid
graph LR
  linkStyle default fill:#ffffff

  subgraph diagram ["Container View: fbx-exchange"]
    style diagram fill:#ffffff,stroke:#ffffff

    1["<div style='font-weight: bold'>Retail trader</div><div style='font-size: 70%; margin-top: 0px'>[Person]</div><div style='font-size: 80%; margin-top:10px'>Trades BTC/USDT through the<br />signed REST API with test<br />assets</div>"]
    style 1 fill:#ffffff,stroke:#444444,color:#444444
    3["<div style='font-weight: bold'>Operator</div><div style='font-size: 70%; margin-top: 0px'>[Person]</div><div style='font-size: 80%; margin-top:10px'>Runs the venue: sets up each<br />shard, watches health and the<br />clock, answers pages</div>"]
    style 3 fill:#ffffff,stroke:#444444,color:#444444
    4["<div style='font-weight: bold'>Auditor</div><div style='font-size: 70%; margin-top: 0px'>[Person]</div><div style='font-size: 80%; margin-top:10px'>Checks the records: the hash<br />chain, the seals and the<br />outcomes, from the bucket<br />alone</div>"]
    style 4 fill:#ffffff,stroke:#444444,color:#444444
    8["<div style='font-weight: bold'>Coinbase</div><div style='font-size: 70%; margin-top: 0px'>[Software System]</div><div style='font-size: 80%; margin-top:10px'>Public BTC-USDT level-1 order<br />book, the reference price<br />when no batch has cleared<br />lately</div>"]
    style 8 fill:#eeeeee,stroke:#a6a6a6,color:#444444
    9["<div style='font-weight: bold'>Time source</div><div style='font-size: 70%; margin-top: 0px'>[Software System]</div><div style='font-size: 80%; margin-top:10px'>Amazon Time Sync over NTP in<br />AWS; the public NTP pool in<br />the local stack</div>"]
    style 9 fill:#eeeeee,stroke:#a6a6a6,color:#444444
    10["<div style='font-weight: bold'>fbx-ccxt</div><div style='font-size: 70%; margin-top: 0px'>[Software System]</div><div style='font-size: 80%; margin-top:10px'>The Python ccxt package for<br />this exchange, and a sample<br />maker bot</div>"]
    style 10 fill:#eeeeee,stroke:#a6a6a6,color:#444444
    12["<div style='font-weight: bold'>GitHub</div><div style='font-size: 70%; margin-top: 0px'>[Software System]</div><div style='font-size: 80%; margin-top:10px'>Hosts the repo, its pull<br />requests and CI</div>"]
    style 12 fill:#eeeeee,stroke:#a6a6a6,color:#444444

    subgraph 13 ["fbx-exchange"]
      style 13 fill:#ffffff,stroke:#444444,color:#444444

      14["<div style='font-weight: bold'>Front</div><div style='font-size: 70%; margin-top: 0px'>[Container: Caddy]</div><div style='font-size: 80%; margin-top:10px'>Caddy: the public edge, and<br />the web page's static files;<br />the exchange itself listens<br />on loopback only</div>"]
      style 14 fill:#ffffff,stroke:#444444,color:#444444
      15["<div style='font-weight: bold'>Exchange server</div><div style='font-size: 70%; margin-top: 0px'>[Container: Rust, tokio, hyper]</div><div style='font-size: 80%; margin-top:10px'>The fbx-exchange binary: API,<br />service loop, writer, clock<br />and feed</div>"]
      style 15 fill:#ffffff,stroke:#444444,color:#444444
      23["<div style='font-weight: bold'>Operator tool</div><div style='font-size: 70%; margin-top: 0px'>[Container: Rust]</div><div style='font-size: 80%; margin-top:10px'>The fbx-operator command line<br />on an operator's own device:<br />builds a signed pilot record,<br />shows it in plain words,<br />signs it through ssh-agent<br />and submits it; it holds no<br />server setting and never<br />reads a private key</div>"]
      style 23 fill:#ffffff,stroke:#444444,color:#444444
      25["<div style='font-weight: bold'>Shard setup</div><div style='font-size: 70%; margin-top: 0px'>[Container: Rust, psql, mc]</div><div style='font-size: 80%; margin-top:10px'>One-shot jobs: the databases<br />and key-store role, the<br />journal, writer role and<br />bucket, the exchange's bucket<br />user, and in the local stack<br />the Kratos role and database</div>"]
      style 25 fill:#ffffff,stroke:#444444,color:#444444
      26["<div style='font-weight: bold'>Journal database</div><div style='font-size: 70%; margin-top: 0px'>[Container: PostgreSQL 17]</div><div style='font-size: 80%; margin-top:10px'>PostgreSQL: the journal with<br />its lease, and the key store</div>"]
      style 26 fill:#ffffff,stroke:#444444,color:#444444
      27["<div style='font-weight: bold'>Records bucket</div><div style='font-size: 70%; margin-top: 0px'>[Container: S3, MinIO]</div><div style='font-size: 80%; margin-top:10px'>S3 with Object Lock (MinIO in<br />the local stack): segments<br />and snapshots, write-once</div>"]
      style 27 fill:#ffffff,stroke:#444444,color:#444444
      28["<div style='font-weight: bold'>Identity</div><div style='font-size: 70%; margin-top: 0px'>[Container: Ory Kratos]</div><div style='font-size: 80%; margin-top:10px'>Ory Kratos v26.2.0, in the<br />local stack only until spec<br />2: sign-up with a verified<br />email, password and TOTP;<br />headless, on private networks</div>"]
      style 28 fill:#ffffff,stroke:#444444,color:#444444
      29["<div style='font-weight: bold'>Mail sink</div><div style='font-size: 70%; margin-top: 0px'>[Container: Mailpit]</div><div style='font-size: 80%; margin-top:10px'>Mailpit: holds the local<br />stack's emails, such as<br />verification codes, for the<br />developer and the tests</div>"]
      style 29 fill:#ffffff,stroke:#444444,color:#444444
      30["<div style='font-weight: bold'>Clock</div><div style='font-size: 70%; margin-top: 0px'>[Container: chrony]</div><div style='font-size: 80%; margin-top:10px'>chronyd: measures the clock<br />and reports its error; it<br />does not set it</div>"]
      style 30 fill:#ffffff,stroke:#444444,color:#444444
      31["<div style='font-weight: bold'>Staging Bitcoin node</div><div style='font-size: 70%; margin-top: 0px'>[Container: Bitcoin Core]</div><div style='font-size: 80%; margin-top:10px'>Bitcoin Core 30.2 in the<br />staging stack only (plan<br />1zza): testnet4, pruned, with<br />the filter index; its chain<br />volume outlives a wipe</div>"]
      style 31 fill:#ffffff,stroke:#444444,color:#444444
      32["<div style='font-weight: bold'>Staging custody</div><div style='font-size: 70%; margin-top: 0px'>[Container: Rust]</div><div style='font-size: 80%; margin-top:10px'>The real fbx-custody service<br />in test mode, in the staging<br />stack only (plan 1zza): it<br />holds the custody lease and<br />answers deposits and<br />withdrawals through the<br />custody listener</div>"]
      style 32 fill:#ffffff,stroke:#444444,color:#444444
      33["<div style='font-weight: bold'>CI</div><div style='font-size: 70%; margin-top: 0px'>[Container: GitHub Actions]</div><div style='font-size: 80%; margin-top:10px'>On a pull request only the<br />jobs its change class needs<br />(format, lints, tests against<br />real PostgreSQL and MinIO,<br />spec checks, the browser<br />suite, the Docker smoke, the<br />offline deployment suites, a<br />seeded journal fuzz smoke); a<br />quick job on each push to<br />main; everything nightly,<br />including the pilot release<br />upgraded to the candidate on<br />its own volumes; the daily<br />dependency audit and journal<br />fuzzing on the DL380 runner,<br />one issue per advisory or<br />crash</div>"]
      style 33 fill:#ffffff,stroke:#444444,color:#444444
    end

    1-. "<div>Signs up and trades on the<br />web page, or places, modifies<br />and cancels orders with a<br />key; reads history</div><div style='font-size: 70%'>[HTTP, a session or signed requests; TLS at the edge is not built]</div>" .->14
    10-. "<div>Sends signed requests</div><div style='font-size: 70%'>[HTTP; TLS at the edge is not built]</div>" .->14
    14-. "<div>Passes requests on</div><div style='font-size: 70%'>[HTTP on loopback]</div>" .->15
    15-. "<div>Reads keys and history</div><div style='font-size: 70%'>[SQL]</div>" .->26
    15-. "<div>Reads the clock's error<br />before every seal</div><div style='font-size: 70%'>[chronyc]</div>" .->30
    32-. "<div>Holds the custody lease and<br />reports deposits and<br />withdrawals</div><div style='font-size: 70%'>[HTTPS, mutual TLS]</div>" .->15
    32-. "<div>Makes addresses, watches the<br />chain and sends withdrawals</div><div style='font-size: 70%'>[JSON-RPC on 127.0.0.1]</div>" .->31
    15-. "<div>Fetches the level-1 book for<br />the reference</div><div style='font-size: 70%'>[HTTPS]</div>" .->8
    15-. "<div>Reads segments and their<br />versions for its checks</div><div style='font-size: 70%'>[S3]</div>" .->27
    30-. "<div>Synchronises with</div><div style='font-size: 70%'>[NTP]</div>" .->9
    25-. "<div>Creates the databases, roles<br />and journal</div><div style='font-size: 70%'>[SQL]</div>" .->26
    25-. "<div>Creates the locked bucket and<br />the exchange's user</div><div style='font-size: 70%'>[S3]</div>" .->27
    28-. "<div>Keeps identities and sessions<br />in its own database</div><div style='font-size: 70%'>[SQL]</div>" .->26
    15-. "<div>Proxies sign-up and sign-in<br />under /auth/, and reads an<br />identity's factors</div><div style='font-size: 70%'>[HTTP on identity-admin]</div>" .->28
    28-. "<div>Sends verification codes,<br />never links</div><div style='font-size: 70%'>[SMTP]</div>" .->29
    3-. "<div>Runs once per shard</div><div style='font-size: 70%'>[Docker Compose]</div>" .->25
    3-. "<div>Watches health, the clock and<br />the logs</div><div style='font-size: 70%'>[logs, /v1/markets]</div>" .->15
    3-. "<div>Reads, signs and submits<br />signed pilot records</div><div style='font-size: 70%'>[command line, ssh-agent]</div>" .->23
    23-. "<div>Submits signed pilot records<br />and reads the journal's<br />identity</div><div style='font-size: 70%'>[HTTPS, mutual TLS, operator listener]</div>" .->15
    4-. "<div>Reads the archived records<br />and checks the chain</div><div style='font-size: 70%'>[S3]</div>" .->27
    12-. "<div>Runs on each push</div><div style='font-size: 70%'>[GitHub Actions]</div>" .->33
    33-. "<div>Builds and tests</div><div style='font-size: 70%'>[cargo, Docker]</div>" .->15
    33-. "<div>Drops each test's database on<br />the throwaway test server, a<br />PostgreSQL like the journal's</div><div style='font-size: 70%'>[SQL]</div>" .->26

  end
```

### Component View: fbx-exchange - Exchange server

Inside the exchange server: the crates and the order a request takes

```mermaid
graph LR
  linkStyle default fill:#ffffff

  subgraph diagram ["Component View: fbx-exchange - Exchange server"]
    style diagram fill:#ffffff,stroke:#ffffff

    8["<div style='font-weight: bold'>Coinbase</div><div style='font-size: 70%; margin-top: 0px'>[Software System]</div><div style='font-size: 80%; margin-top:10px'>Public BTC-USDT level-1 order<br />book, the reference price<br />when no batch has cleared<br />lately</div>"]
    style 8 fill:#eeeeee,stroke:#a6a6a6,color:#444444

    subgraph 13 ["fbx-exchange"]
      style 13 fill:#ffffff,stroke:#444444,color:#444444

      subgraph 15 ["Exchange server"]
        style 15 fill:#ffffff,stroke:#444444,color:#444444

        16["<div style='font-weight: bold'>fbx-api</div><div style='font-size: 70%; margin-top: 0px'>[Component: Rust]</div><div style='font-size: 80%; margin-top:10px'>Signed HTTP API, keys, the<br />service loop that seals on<br />the clock, the chrony reader<br />and the Coinbase feed</div>"]
        style 16 fill:#ffffff,stroke:#444444,color:#444444
        17["<div style='font-weight: bold'>fbx-server</div><div style='font-size: 70%; margin-top: 0px'>[Component: Rust]</div><div style='font-size: 80%; margin-top:10px'>The writer: one sequence<br />through the engine, the<br />journal, the database and the<br />bucket; replay and snapshots</div>"]
        style 17 fill:#ffffff,stroke:#444444,color:#444444
        18["<div style='font-weight: bold'>fbx-core</div><div style='font-size: 70%; margin-top: 0px'>[Component: Rust]</div><div style='font-size: 80%; margin-top:10px'>The matching core: clearing<br />price, allocation and tie<br />rotation</div>"]
        style 18 fill:#ffffff,stroke:#444444,color:#444444
        19["<div style='font-weight: bold'>fbx-journal</div><div style='font-size: 70%; margin-top: 0px'>[Component: Rust]</div><div style='font-size: 80%; margin-top:10px'>Records, the hash chain, the<br />sealed-state commitment and<br />segments</div>"]
        style 19 fill:#ffffff,stroke:#444444,color:#444444
        20["<div style='font-weight: bold'>fbx-io</div><div style='font-size: 70%; margin-top: 0px'>[Component: Rust]</div><div style='font-size: 80%; margin-top:10px'>PostgreSQL journal with the<br />lease, the archive to the<br />bucket, and the store</div>"]
        style 20 fill:#ffffff,stroke:#444444,color:#444444
        21["<div style='font-weight: bold'>fbx-budget</div><div style='font-size: 70%; margin-top: 0px'>[Component: Rust]</div><div style='font-size: 80%; margin-top:10px'>Every timing with its rule,<br />and the model that proves<br />each lease-held path fits in<br />the lease</div>"]
        style 21 fill:#ffffff,stroke:#444444,color:#444444
        22["<div style='font-weight: bold'>fbx-verifier</div><div style='font-size: 70%; margin-top: 0px'>[Component: Rust]</div><div style='font-size: 80%; margin-top:10px'>The records verifier: walks<br />the active chain, checks the<br />backup segments' bytes,<br />records, hashes, versions and<br />retention, and lists both<br />buckets hourly</div>"]
        style 22 fill:#ffffff,stroke:#444444,color:#444444
      end

      14["<div style='font-weight: bold'>Front</div><div style='font-size: 70%; margin-top: 0px'>[Container: Caddy]</div><div style='font-size: 80%; margin-top:10px'>Caddy: the public edge, and<br />the web page's static files;<br />the exchange itself listens<br />on loopback only</div>"]
      style 14 fill:#ffffff,stroke:#444444,color:#444444
      23["<div style='font-weight: bold'>Operator tool</div><div style='font-size: 70%; margin-top: 0px'>[Container: Rust]</div><div style='font-size: 80%; margin-top:10px'>The fbx-operator command line<br />on an operator's own device:<br />builds a signed pilot record,<br />shows it in plain words,<br />signs it through ssh-agent<br />and submits it; it holds no<br />server setting and never<br />reads a private key</div>"]
      style 23 fill:#ffffff,stroke:#444444,color:#444444
      26["<div style='font-weight: bold'>Journal database</div><div style='font-size: 70%; margin-top: 0px'>[Container: PostgreSQL 17]</div><div style='font-size: 80%; margin-top:10px'>PostgreSQL: the journal with<br />its lease, and the key store</div>"]
      style 26 fill:#ffffff,stroke:#444444,color:#444444
      27["<div style='font-weight: bold'>Records bucket</div><div style='font-size: 70%; margin-top: 0px'>[Container: S3, MinIO]</div><div style='font-size: 80%; margin-top:10px'>S3 with Object Lock (MinIO in<br />the local stack): segments<br />and snapshots, write-once</div>"]
      style 27 fill:#ffffff,stroke:#444444,color:#444444
      28["<div style='font-weight: bold'>Identity</div><div style='font-size: 70%; margin-top: 0px'>[Container: Ory Kratos]</div><div style='font-size: 80%; margin-top:10px'>Ory Kratos v26.2.0, in the<br />local stack only until spec<br />2: sign-up with a verified<br />email, password and TOTP;<br />headless, on private networks</div>"]
      style 28 fill:#ffffff,stroke:#444444,color:#444444
      30["<div style='font-weight: bold'>Clock</div><div style='font-size: 70%; margin-top: 0px'>[Container: chrony]</div><div style='font-size: 80%; margin-top:10px'>chronyd: measures the clock<br />and reports its error; it<br />does not set it</div>"]
      style 30 fill:#ffffff,stroke:#444444,color:#444444
      32["<div style='font-weight: bold'>Staging custody</div><div style='font-size: 70%; margin-top: 0px'>[Container: Rust]</div><div style='font-size: 80%; margin-top:10px'>The real fbx-custody service<br />in test mode, in the staging<br />stack only (plan 1zza): it<br />holds the custody lease and<br />answers deposits and<br />withdrawals through the<br />custody listener</div>"]
      style 32 fill:#ffffff,stroke:#444444,color:#444444
    end

    14-. "<div>Passes requests on</div><div style='font-size: 70%'>[HTTP on loopback]</div>" .->16
    16-. "<div>Submits each request in order<br />and drives the seals</div><div style='font-size: 70%'>[Rust]</div>" .->17
    16-. "<div>Reads keys and history</div><div style='font-size: 70%'>[SQL]</div>" .->26
    16-. "<div>Reads the clock's error<br />before every seal</div><div style='font-size: 70%'>[chronyc]</div>" .->30
    32-. "<div>Holds the custody lease and<br />reports deposits and<br />withdrawals</div><div style='font-size: 70%'>[HTTPS, mutual TLS]</div>" .->16
    16-. "<div>Fetches the level-1 book for<br />the reference</div><div style='font-size: 70%'>[HTTPS]</div>" .->8
    17-. "<div>Clears each batch</div><div style='font-size: 70%'>[Rust]</div>" .->18
    17-. "<div>Builds and chains each record</div><div style='font-size: 70%'>[Rust]</div>" .->19
    17-. "<div>Appends, archives and<br />snapshots</div><div style='font-size: 70%'>[Rust]</div>" .->20
    20-. "<div>Encodes records and segments</div><div style='font-size: 70%'>[Rust]</div>" .->19
    16-. "<div>Reads its timings and the<br />lease range from</div><div style='font-size: 70%'>[Rust]</div>" .->21
    20-. "<div>Reads its statement, bucket<br />and lease bounds from</div><div style='font-size: 70%'>[Rust]</div>" .->21
    22-. "<div>Parses records and segments<br />and walks the chain</div><div style='font-size: 70%'>[Rust]</div>" .->19
    22-. "<div>Reads its timing bounds from</div><div style='font-size: 70%'>[Rust]</div>" .->21
    22-. "<div>Reads segments and their<br />versions for its checks</div><div style='font-size: 70%'>[S3]</div>" .->27
    20-. "<div>Appends records and renews<br />the lease</div><div style='font-size: 70%'>[SQL]</div>" .->26
    20-. "<div>Puts segments and snapshots<br />create-only</div><div style='font-size: 70%'>[S3]</div>" .->27
    19-. "<div>Uses the order and outcome<br />types</div><div style='font-size: 70%'>[Rust]</div>" .->18
    28-. "<div>Keeps identities and sessions<br />in its own database</div><div style='font-size: 70%'>[SQL]</div>" .->26
    16-. "<div>Proxies sign-up and sign-in<br />under /auth/, and reads an<br />identity's factors</div><div style='font-size: 70%'>[HTTP on identity-admin]</div>" .->28
    23-. "<div>Submits signed pilot records<br />and reads the journal's<br />identity</div><div style='font-size: 70%'>[HTTPS, mutual TLS, operator listener]</div>" .->16
    23-. "<div>Builds each record's signed<br />message and checks its<br />signatures</div><div style='font-size: 70%'>[Rust]</div>" .->19

  end
```

### Component View: fbx-exchange - Operator tool

Inside the operator tool: how a signed pilot record is built, signed and submitted

```mermaid
graph LR
  linkStyle default fill:#ffffff

  subgraph diagram ["Component View: fbx-exchange - Operator tool"]
    style diagram fill:#ffffff,stroke:#ffffff

    3["<div style='font-weight: bold'>Operator</div><div style='font-size: 70%; margin-top: 0px'>[Person]</div><div style='font-size: 80%; margin-top:10px'>Runs the venue: sets up each<br />shard, watches health and the<br />clock, answers pages</div>"]
    style 3 fill:#ffffff,stroke:#444444,color:#444444

    subgraph 13 ["fbx-exchange"]
      style 13 fill:#ffffff,stroke:#444444,color:#444444

      subgraph 23 ["Operator tool"]
        style 23 fill:#ffffff,stroke:#444444,color:#444444

        24["<div style='font-weight: bold'>fbx-operator</div><div style='font-size: 70%; margin-top: 0px'>[Component: Rust]</div><div style='font-size: 80%; margin-top:10px'>Drafts each operator-signed<br />pilot record, checks it<br />against the operator's pinned<br />journal, signs it through<br />ssh-agent and posts it to the<br />operator listener</div>"]
        style 24 fill:#ffffff,stroke:#444444,color:#444444
      end

      15["<div style='font-weight: bold'>Exchange server</div><div style='font-size: 70%; margin-top: 0px'>[Container: Rust, tokio, hyper]</div><div style='font-size: 80%; margin-top:10px'>The fbx-exchange binary: API,<br />service loop, writer, clock<br />and feed</div>"]
      style 15 fill:#ffffff,stroke:#444444,color:#444444
    end

    3-. "<div>Watches health, the clock and<br />the logs</div><div style='font-size: 70%'>[logs, /v1/markets]</div>" .->15
    3-. "<div>Reads, signs and submits<br />signed pilot records</div><div style='font-size: 70%'>[command line, ssh-agent]</div>" .->24
    24-. "<div>Submits signed pilot records<br />and reads the journal's<br />identity</div><div style='font-size: 70%'>[HTTPS, mutual TLS, operator listener]</div>" .->15

  end
```

### Component View: fbx-exchange - CI

Inside CI: the tests' databases, each dropped when its test ends

```mermaid
graph LR
  linkStyle default fill:#ffffff

  subgraph diagram ["Component View: fbx-exchange - CI"]
    style diagram fill:#ffffff,stroke:#ffffff

    subgraph 13 ["fbx-exchange"]
      style 13 fill:#ffffff,stroke:#444444,color:#444444

      subgraph 33 ["CI"]
        style 33 fill:#ffffff,stroke:#444444,color:#444444

        34["<div style='font-weight: bold'>fbx-test-db</div><div style='font-size: 70%; margin-top: 0px'>[Component: Rust]</div><div style='font-size: 80%; margin-top:10px'>The tests' databases, each<br />dropped when its test ends,<br />so the test server's data<br />fits in memory</div>"]
        style 34 fill:#ffffff,stroke:#444444,color:#444444
      end

      26["<div style='font-weight: bold'>Journal database</div><div style='font-size: 70%; margin-top: 0px'>[Container: PostgreSQL 17]</div><div style='font-size: 80%; margin-top:10px'>PostgreSQL: the journal with<br />its lease, and the key store</div>"]
      style 26 fill:#ffffff,stroke:#444444,color:#444444
    end

    34-. "<div>Drops each test's database on<br />the throwaway test server, a<br />PostgreSQL like the journal's</div><div style='font-size: 70%'>[SQL]</div>" .->26

  end
```

### Dynamic View: fbx-exchange - Exchange server

One order through one batch

```mermaid
graph LR
  linkStyle default fill:#ffffff

  subgraph diagram ["Dynamic View: fbx-exchange - Exchange server"]
    style diagram fill:#ffffff,stroke:#ffffff

    1["<div style='font-weight: bold'>Retail trader</div><div style='font-size: 70%; margin-top: 0px'>[Person]</div><div style='font-size: 80%; margin-top:10px'>Trades BTC/USDT through the<br />signed REST API with test<br />assets</div>"]
    style 1 fill:#ffffff,stroke:#444444,color:#444444

    subgraph 13 ["fbx-exchange"]
      style 13 fill:#ffffff,stroke:#444444,color:#444444

      subgraph 15 ["Exchange server"]
        style 15 fill:#ffffff,stroke:#444444,color:#444444

        16["<div style='font-weight: bold'>fbx-api</div><div style='font-size: 70%; margin-top: 0px'>[Component: Rust]</div><div style='font-size: 80%; margin-top:10px'>Signed HTTP API, keys, the<br />service loop that seals on<br />the clock, the chrony reader<br />and the Coinbase feed</div>"]
        style 16 fill:#ffffff,stroke:#444444,color:#444444
        17["<div style='font-weight: bold'>fbx-server</div><div style='font-size: 70%; margin-top: 0px'>[Component: Rust]</div><div style='font-size: 80%; margin-top:10px'>The writer: one sequence<br />through the engine, the<br />journal, the database and the<br />bucket; replay and snapshots</div>"]
        style 17 fill:#ffffff,stroke:#444444,color:#444444
        18["<div style='font-weight: bold'>fbx-core</div><div style='font-size: 70%; margin-top: 0px'>[Component: Rust]</div><div style='font-size: 80%; margin-top:10px'>The matching core: clearing<br />price, allocation and tie<br />rotation</div>"]
        style 18 fill:#ffffff,stroke:#444444,color:#444444
        20["<div style='font-weight: bold'>fbx-io</div><div style='font-size: 70%; margin-top: 0px'>[Component: Rust]</div><div style='font-size: 80%; margin-top:10px'>PostgreSQL journal with the<br />lease, the archive to the<br />bucket, and the store</div>"]
        style 20 fill:#ffffff,stroke:#444444,color:#444444
      end

      14["<div style='font-weight: bold'>Front</div><div style='font-size: 70%; margin-top: 0px'>[Container: Caddy]</div><div style='font-size: 80%; margin-top:10px'>Caddy: the public edge, and<br />the web page's static files;<br />the exchange itself listens<br />on loopback only</div>"]
      style 14 fill:#ffffff,stroke:#444444,color:#444444
      26["<div style='font-weight: bold'>Journal database</div><div style='font-size: 70%; margin-top: 0px'>[Container: PostgreSQL 17]</div><div style='font-size: 80%; margin-top:10px'>PostgreSQL: the journal with<br />its lease, and the key store</div>"]
      style 26 fill:#ffffff,stroke:#444444,color:#444444
      27["<div style='font-weight: bold'>Records bucket</div><div style='font-size: 70%; margin-top: 0px'>[Container: S3, MinIO]</div><div style='font-size: 80%; margin-top:10px'>S3 with Object Lock (MinIO in<br />the local stack): segments<br />and snapshots, write-once</div>"]
      style 27 fill:#ffffff,stroke:#444444,color:#444444
      30["<div style='font-weight: bold'>Clock</div><div style='font-size: 70%; margin-top: 0px'>[Container: chrony]</div><div style='font-size: 80%; margin-top:10px'>chronyd: measures the clock<br />and reports its error; it<br />does not set it</div>"]
      style 30 fill:#ffffff,stroke:#444444,color:#444444
    end

    1["<div style='font-weight: bold'>Retail trader</div><div style='font-size: 70%; margin-top: 0px'>[Person]</div><div style='font-size: 80%; margin-top:10px'>Trades BTC/USDT through the<br />signed REST API with test<br />assets</div>"]
    style 1 fill:#ffffff,stroke:#444444,color:#444444
    14["<div style='font-weight: bold'>Front</div><div style='font-size: 70%; margin-top: 0px'>[Container: Caddy]</div><div style='font-size: 80%; margin-top:10px'>Caddy: the public edge, and<br />the web page's static files;<br />the exchange itself listens<br />on loopback only</div>"]
    style 14 fill:#ffffff,stroke:#444444,color:#444444
    26["<div style='font-weight: bold'>Journal database</div><div style='font-size: 70%; margin-top: 0px'>[Container: PostgreSQL 17]</div><div style='font-size: 80%; margin-top:10px'>PostgreSQL: the journal with<br />its lease, and the key store</div>"]
    style 26 fill:#ffffff,stroke:#444444,color:#444444
    27["<div style='font-weight: bold'>Records bucket</div><div style='font-size: 70%; margin-top: 0px'>[Container: S3, MinIO]</div><div style='font-size: 80%; margin-top:10px'>S3 with Object Lock (MinIO in<br />the local stack): segments<br />and snapshots, write-once</div>"]
    style 27 fill:#ffffff,stroke:#444444,color:#444444
    30["<div style='font-weight: bold'>Clock</div><div style='font-size: 70%; margin-top: 0px'>[Container: chrony]</div><div style='font-size: 80%; margin-top:10px'>chronyd: measures the clock<br />and reports its error; it<br />does not set it</div>"]
    style 30 fill:#ffffff,stroke:#444444,color:#444444

    1-. "<div>1. Sends a signed place</div><div style='font-size: 70%'>[HTTP, a session or signed requests; TLS at the edge is not built]</div>" .->14
    14-. "<div>2. Passes it on</div><div style='font-size: 70%'>[HTTP on loopback]</div>" .->16
    16-. "<div>3. Submits it; it joins the<br />open batch</div><div style='font-size: 70%'>[Rust]</div>" .->17
    17-. "<div>4. Appends its record under<br />the lease</div><div style='font-size: 70%'>[Rust]</div>" .->20
    20-. "<div>5. Commits the record</div><div style='font-size: 70%'>[SQL]</div>" .->26
    20-. "<div>6. Archives the segment; only<br />then is the order<br />acknowledged</div><div style='font-size: 70%'>[S3]</div>" .->27
    16-. "<div>7. Reads the clock's error at<br />the scheduled time</div><div style='font-size: 70%'>[chronyc]</div>" .->30
    16-. "<div>8. Seals the batch</div><div style='font-size: 70%'>[Rust]</div>" .->17
    17-. "<div>9. Clears it: one price,<br />allocation, tie rotation</div><div style='font-size: 70%'>[Rust]</div>" .->18
    17-. "<div>10. Appends the seal and the<br />outcome, then archives them</div><div style='font-size: 70%'>[Rust]</div>" .->20

  end
```
<!-- [[[end]]] -->

<!-- [[[cog import repodocs; cog.out(repodocs.crates()) ]]] -->
### Crates

Each crate and the crates it uses by path; grey ones come from another repo.

```mermaid
graph LR
  c0["fbx-api"]
  c1["fbx-budget"]
  c2["fbx-core"]
  c3["fbx-io"]
  c4["fbx-journal"]
  c5["fbx-operator"]
  c6["fbx-server"]
  c7["fbx-test-db"]
  c8["fbx-verifier"]
  c0 --> c1
  c0 --> c2
  c0 --> c3
  c0 --> c4
  c0 --> c6
  c0 -.->|tests| c0
  c0 -.->|tests| c3
  c0 -.->|tests| c5
  c0 -.->|tests| c7
  c3 --> c1
  c3 --> c2
  c3 --> c4
  c3 -.->|tests| c3
  c3 -.->|tests| c7
  c4 --> c2
  c5 --> c2
  c5 --> c4
  c6 --> c1
  c6 --> c2
  c6 --> c3
  c6 --> c4
  c6 -.->|tests| c3
  c6 -.->|tests| c5
  c6 -.->|tests| c7
  c8 --> c1
  c8 --> c4
  c8 -.->|tests| c2
  c8 -.->|tests| c3
  c8 -.->|tests| c7
```
<!-- [[[end]]] -->

<!-- [[[cog import repodocs; cog.out(repodocs.patterns()) ]]] -->
### Patterns

| Where | Pattern | Why |
|---|---|---|
| Front | Reverse proxy at the edge | only the front faces the network, so the server binds loopback |
| Front | Namespace holder | on the AWS try host a container that only sleeps (net) owns the network namespace the front and server share, as a Kubernetes pod's pause container does, so a restarted server rejoins it |
| fbx-api | Acknowledge after archive | a write's reply waits until its record is in the bucket |
| fbx-api | Watchdog gate | every request is answered within 6 s even if the loop wedges |
| fbx-api | Trusted clock | nothing is written until chrony is trusted, and chrony is read before every seal |
| fbx-server | Single writer with a lease and fencing | one writer per shard, and an old writer's appends are refused by epoch |
| fbx-server | Event sourcing | the journal is the state, and replay or a snapshot rebuilds it |
| fbx-core | Frequent batch auction | orders in a batch clear together at one price, so speed within a batch wins nothing |
| fbx-core | Sans-I/O core | no I/O and no clock, so time, the schedule and the reference come in as inputs and replay is exact |
| fbx-core | Deterministic core | the same inputs give the same outcome, checked against a Python model |
| fbx-journal | Hash chain | each record carries the previous one's hash, so a change shows |
| fbx-journal | Commitment | each seal commits to the sealed orders before the outcome |
| fbx-io | Write-once archive (S3 Object Lock) | segments are put create-only and kept for the retention period |
| fbx-io | Bounded calls | every statement and bucket call has a limit |
| fbx-budget | Timing budget | every timing lives in one table, and a gap model proves each lease-held path's worst gap is under the lease for every allowed lease |
| fbx-verifier | Bounded pages | segment definitions and version listings are read a bounded page at a time |
| fbx-verifier | Contiguous advance | the checkpoint moves only through a matching run, and stops at the first gap or mismatch |
| fbx-operator | Keys stay with their holder | signatures come from the operator's ssh-agent, so the tool never sees a private key |
| fbx-operator | Pin before sign | a record for another journal, generation or network is refused before anything is signed |
| fbx-operator | Stop is easier than start | either key alone pauses a rail, resuming needs both |
| Shard setup | Least privilege | the writer role writes only through the journal's functions, and the exchange's bucket user holds one bucket's policy |
| Identity | Private admin API | Kratos binds its ports to its alias kratos-admin on an internal network that only it and the exchange (with the front in its namespace) join |
| Staging custody | Shared namespace | custody runs in the node container's network namespace, so its node is on 127.0.0.1 as the service requires |
| fbx-test-db | Clean room | every test drops the database it made, passing or failing, and a check after the run finds none left |
<!-- [[[end]]] -->

## Who does what

<!-- [[[cog import repodocs; cog.out(repodocs.roles()) ]]] -->
### Roles

| Who | Kind | What it is | What is expected of it |
|---|---|---|---|
| Retail trader | Person | Trades BTC/USDT through the signed REST API with test assets | Signs every request with its own API key and a fresh nonce; Keeps to 20 requests a second; Reads its fills and history from the API, not from the screen alone |
| Market maker | Person | Quotes both sides through fbx-ccxt or its own client | Quotes through signed requests, as a trader does; Pulls its quotes with cancel or cancel-all, which work even in a clock fault |
| Operator | Person | Runs the venue: sets up each shard, watches health and the clock, answers pages | Sets up each shard once, with its own secrets; Watches the clock, the records outage and the writer's lease, and answers pages; Never edits the journal or the bucket by hand |
| Auditor | Person | Checks the records: the hash chain, the seals and the outcomes, from the bucket alone | Checks the chain, seals and outcomes from the bucket alone; Reports any gap or broken link |
| Owner | Person | Rahul: sets direction, approves specs, reviews each milestone | Approves each spec before it is built; Reviews the work at each milestone; Answers the decisions raised in the Claude Doc |
| Builder | Person | Claude Code: writes the specs, tests and code, and runs the checks | Writes a spec for each request, then failing tests, then the code; Keeps every check green, and the README current; Fixes or rebuts each review finding, and shows both |
| Reviewer | Person | Codex or DeepSeek: reviews every push adversarially, read-only | Reviews every push, adversarially and read-only; Cites file and line, says how it fails, and gives a fix; Ends with READY or NOT READY |
| Front | Container | Caddy: the public edge, and the web page's static files; the exchange itself listens on loopback only | Is the only part that faces the network; Passes requests to the server on loopback, and passes nothing else |
| Exchange server | Container | The fbx-exchange binary: API, service loop, writer, clock and feed | Seals each batch on the clock, or journals why it skipped; Writes nothing until the clock is trusted, and nothing without the lease; Acknowledges a write only once its record is in the bucket; Answers every request within 6 s |
| Shard setup | Container | One-shot jobs: the databases and key-store role, the journal, writer role and bucket, the exchange's bucket user, and in the local stack the Kratos role and database | Makes the databases, roles, journal and locked bucket; Gives the server only the rights it needs; Can be run again without harm |
| Journal database | Container | PostgreSQL: the journal with its lease, and the key store | Refuses an append from a writer whose lease has passed; Keeps the journal's order and hash chain |
| Records bucket | Container | S3 with Object Lock (MinIO in the local stack): segments and snapshots, write-once | Refuses to overwrite or delete a record inside its retention; Holds every acknowledged record |
| Identity | Container | Ory Kratos v26.2.0, in the local stack only until spec 2: sign-up with a verified email, password and TOTP; headless, on private networks | Gives no session until the email is verified; Asks for TOTP once an identity has it; Keeps its ports off every network but the one it shares with the exchange (and the front in its namespace) |
| Mail sink | Container | Mailpit: holds the local stack's emails, such as verification codes, for the developer and the tests | Holds every email the local stack sends, and sends nothing on |
| Clock | Container | chronyd: measures the clock and reports its error; it does not set it | Selects a trusted source from its configured NTP servers; Reports its error bound truthfully |
| Staging Bitcoin node | Container | Bitcoin Core 30.2 in the staging stack only (plan 1zza): testnet4, pruned, with the filter index; its chain volume outlives a wipe | Runs only in the staging stack, on testnet4 or regtest, never on mainnet; Answers RPC on 127.0.0.1 alone; Keeps its chain through a wipe |
| Staging custody | Container | The real fbx-custody service in test mode, in the staging stack only (plan 1zza): it holds the custody lease and answers deposits and withdrawals through the custody listener | Runs only in the staging stack, in test mode, with a wallet of its own for each journal; Refuses a journal other than the one up.sh read; Reaches its node on 127.0.0.1 and the exchange only through mutual TLS |
| Operator tool | Container | The fbx-operator command line on an operator's own device: builds a signed pilot record, shows it in plain words, signs it through ssh-agent and submits it; it holds no server setting and never reads a private key | Refuses a record for another journal, generation or network before anything is signed; Never reads a private key: signatures come from the operator's ssh-agent; Shows every signed field in plain words, and changes nothing on a dry run |
| CI | Container | On a pull request only the jobs its change class needs (format, lints, tests against real PostgreSQL and MinIO, spec checks, the browser suite, the Docker smoke, the offline deployment suites, a seeded journal fuzz smoke); a quick job on each push to main; everything nightly, including the pilot release upgraded to the candidate on its own volumes; the daily dependency audit and journal fuzzing on the DL380 runner, one issue per advisory or crash | Runs every check a change class can break on its pull request, and every check nightly, against real PostgreSQL and MinIO; Fails hard when a tool is missing |
<!-- [[[end]]] -->

<!-- [[[cog import repodocs; cog.out(repodocs.raci()) ]]] -->
### RACI

R does the work, A answers for it (one per activity), C is asked first, I is told after.

| Activity | Responsible | Accountable | Consulted | Informed |
|---|---|---|---|---|
| Trade on the market | Retail trader | Retail trader |  | Auditor |
| Quote both sides | Market maker | Market maker |  | Auditor |
| Answer every request within 6 s | Front, Exchange server | Operator |  | Retail trader, Market maker |
| Seal each batch on the clock, or journal the skip | Exchange server | Operator | Clock | Retail trader, Market maker, Auditor |
| Keep the journal's order and hash chain | Exchange server, Journal database | Operator |  | Auditor |
| Archive every record write-once | Exchange server, Records bucket | Operator |  | Auditor |
| Set up a shard | Operator, Shard setup | Operator | Builder | Owner |
| Audit the records | Auditor | Auditor | Operator | Owner |
| Approve a spec | Owner | Owner | Builder, Reviewer | Operator |
| Change the exchange | Builder | Builder | Reviewer | Owner, Operator |
| Review each push | Reviewer | Builder |  | Owner |
| Check a pull request | CI | Builder |  | Reviewer |
| Merge to main, on green CI and a READY review | Builder | Owner | Reviewer | Operator |
| Sign up and sign in with a verified email, password and TOTP (local stack) | Identity, Mail sink | Builder |  | Owner |
| Sign and submit an operator record (plan 1zq) | Operator, Operator tool | Owner | Exchange server | Auditor |
| Bring the staging stack up for a deposit and withdrawal session, and wipe it after (plan 1zza) | Builder, Staging Bitcoin node, Staging custody | Owner |  | Operator |
<!-- [[[end]]] -->

## Verify

Each check fails hard when a tool it needs is missing. CI runs every job of `ci.yml` and `daily-audit.yml`
on GitHub-hosted `ubuntu-24.04` runners, and `upgrade-snapshots.yml` too; only `deploy-pilot.yml` and `infra-pilot.yml` stay on the
self-hosted `fbx-deploy` runner, and `fuzz-journal.yml` on `fbx-aux`. The
journal fuzz moves to hosted runners only once its corpus and crash inputs have a store that outlives the runner.
The rows that need AWS still run outside CI, and its job summary lists each test binary and how many tests passed.

| What | Command | Expected |
| --- | --- | --- |
| Every migration is additive for one release, so the previous release starts on the newer schema (plan 1zn) | `python3 -I check/migrations_additive.py && python3 -I check/migrations_additive_selftest.py` | two lines starting `PASS` |
| No migration takes a long lock or rewrites a table on a live database, linted by Squawk (pinned by version and SHA-256) | `SQUAWK_BIN=<squawk> SQUAWK_VERSION=2.77.0 python3 -I check/migrations_squawk.py && python3 -I check/migrations_squawk_selftest.py` | two lines starting `PASS` |
| A timed-out journal transaction reports the database timeout, and a timeout stops the writer during settlement or archive work (plan 1zy S0) | `env=$(check/test_env.sh) && eval "$env"`, then `cargo test -p fbx-io --locked --test db -- an_append_past_the_transaction_bound an_append_by_that_times_out a_takeover_leaves_a_blocking_session` and `cargo test -p fbx-server --locked --test writer -- a_writer_whose_outcome_times_out a_writer_whose_transaction_bound_fires` | exit 0, no rows from the failed transactions |
| Set append preserves V21's verdicts, error codes and messages, array order and chain, serializes appends behind the lease, and runs one plan for every array size (plan 1zy S1) | `env=$(check/test_env.sh) && eval "$env"`, then `cargo test -p fbx-io --locked --test db -- v22_and_v21 a_set_append two_appends_under_one_epoch a_takeover_waits_for_an_append a_bad_line_in_the_middle the_installed_append_is_planned a_small_and_a_large_append an_array_v21_refuses --nocapture` | exit 0, no differences in the seeded differential run |
| A release starts on a key store and a journal the next release migrated, and refuses a changed or missing older migration before the lease (plan 1zn), with the test PostgreSQL and MinIO | `env=$(check/test_env.sh) && eval "$env"`, then `cargo test -p fbx-io --locked --test db -- install_ && cargo test -p fbx-api --features test-util --locked --test binary -- key_store` | exit 0 |
| A records snapshot is checked in one pass and stored compressed (plan 1zz S0, S1): the consistency checks give the scans' answers on 5,000 generated states and take linear time; a start and the drill read a position's `.z` object first (zstd, at most `SNAPSHOT_BYTES_MAX` decompressed, the named digest over the decompressed bytes) and pass an unusable one over by its key to the old key, then to the older snapshot; `FBX_COMPRESSED_SNAPSHOTS=true` writes the `.z` key with the same journal record; a restore from each snapshot of either form equals a full replay (seed pinned); with the test PostgreSQL and MinIO | `env=$(check/test_env.sh) && eval "$env"`, then `cargo test -p fbx-server --locked --lib -- the_indexed_checks many_finished_orders snapshot::tests && cargo test -p fbx-io --locked --test archive -- compressed snapshot_position && cargo test -p fbx-server --locked --test writer -- compressed every_snapshot_unusable only_the_old_key either_form && cargo test -p fbx-api --features test-util --locked --test binary -- compressed_snapshots_setting which_snapshot_it_started_from && cargo test -p fbx-api --features test-util --locked --test budget -- a_start_from_a_sealed_snapshot` | exit 0 |
| The hourly snapshot inside the server loop's step (plan 1zz S1b, "Format 2 finding 2026-12-12"): encoding 3, the pilot's, at 2,090,000 batch entries and 1,000 finished orders, encoded, digested and compressed at zstd level 3 inside `WEDGED`; encoding 4, a format-2 journal's, at its supported limit of 200,000 batch entries inside half of `WEDGED`; encoding 5 at 2,090,000 batch entries, the switch of a book not yet pruned (plan 1zz S2b row 2: the batches are cut to K before the tree is built) and a pruned book, each inside half of `WEDGED`; each run's peak memory at most half of the pilot host's 2 GiB; each object decompressed under `SNAPSHOT_BYTES_MAX` to the same bytes | `cargo run --release --locked -p fbx-server --example snapshot_speed` | a `SNAPSHOT` line and a `PASS` line for encoding 4, then for `5-switch`, `5-pruned` and encoding 3; exit 0 |
| The switch made by the writer (plan 1zz S2b rows 1, 3, 4, 8): with `FBX_PRUNED_SNAPSHOTS=true` the first snapshot of a format-2 book not yet pruned is encoding 5, naming the projection of encoding 4 to K, and the live book keeps K's batches alone once its record commits; a full replay meets the live writer's engine and batch map across the switch; S2a (the setting off) restarted after it writes encoding 5, never 4; a writer that dies half way through the sweep (`Writer::snapshot_with`, whose sweep hook the exchange passes as a no-op through `Writer::snapshot`) leaves a journal that a successor, with the setting on or off, restores as a full replay; any other value of the setting stops the start, and the exchange prints `snapshots: pruned on|off`; with the test PostgreSQL and MinIO | `env=$(check/test_env.sh) && eval "$env"`, then `cargo test -p fbx-server --locked --test writer -- s2b_makes the_live_writers_book a_rollback_from_s2b a_writer_that_dies_inside the_sweep_keeps && cargo test -p fbx-api --features test-util --locked --test binary -- pruned_snapshots_setting whether_it_prunes` | exit 0 |
| A committed segment of the maximum size reads back inside half of `SEGMENT_READ_BOUND` in a release build (plan 1j section 4.2): five read-backs of a body within a tenth of `SEGMENT_BODY_MAX` each rebuild the committed bytes, with the test PostgreSQL | `env=$(check/test_env.sh) && eval "$env"`, then `cargo run --release --locked -p fbx-io --example readback_speed` | a `READBACK` line and a `PASS` line; exit 0 |
| The switch across releases (plan 1zz S2b row 7, U28-U32): the from release launches a record format 2 journal with launch terms and writes its hourly encoding-4 snapshot; this commit with `FBX_PRUNED_SNAPSHOTS` off starts from it, set to true writes the switch (encoding 5) at the next hour and a restart starts from it, and the rollback to the setting unset starts from it within `START_BOUND` and writes encoding 5, never 4, at the next hour; every user's orders and balance kept; about 3 h of elapsed time; by hand on an idle box, and no workflow runs it until `deploy/aws/pilot-settings.json` names `pruned_snapshots`, when `upgrade-snapshots.yml` must | `python3 -I check/upgrade_rehearsal_selftest.py && python3 -I check/upgrade_rehearsal.py --prune` | the selftest's `PASS` line, then `PASS prune U28` to `U32` and `RESULT PASS` |
| Format, lints and docs | `cargo fmt --all --check && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo doc --workspace --no-deps --locked` | exit 0 |
| Every Rust test, with the test PostgreSQL and MinIO | `env=$(check/test_env.sh) && eval "$env"`, then `cargo test --workspace --locked > test.log 2>&1 && python3 check/test_inventory.py test.log` | `PASS`: no test failed, ignored or filtered out, and every binary reported |
| The recovery test fixture `fbx-recover-at` (spec 1y), with the test PostgreSQL and MinIO | `env=$(check/test_env.sh) && eval "$env"`, then `cargo test -p fbx-api --features test-util --locked --test recover_at && cargo test -p fbx-api --features test-util --locked --lib recover_at` | exit 0 |
| A restored exchange waits for fresh acknowledged operator pauses on every rail (plan 1zp, sections 17 and 18), with the test PostgreSQL and MinIO | `env=$(check/test_env.sh) && eval "$env"`, then `cargo test -p fbx-api --features test-util --locked --test http -- recovering recovery_gate operator_listener_serves_no_test_only && cargo test -p fbx-api --features test-util --locked --test binary -- every_restore_step a_restored_` | exit 0; even with preexisting pauses, the binary answers 503 `recovering` on all three listeners until the fresh signed pauses, and custody authorize answers the same while a rail runs. A certification journal serves and removes its marker. |
| The recovery rehearsal's checks can fail (plan 1zp sections 17 and 18): each verifier of the drill and of the restore steps stops on a planted failure, the operator keys the drill hands to `ssh-agent` are the ones `ssh-keygen` reads, `restore-database.sh` marks the data volume before pgBackRest runs and stops if it cannot, and the production binary holds no test-build hook | `python3 -I check/recovery/rehearsal_selftest.py && check/recovery/restore_database_selftest.sh && check/production_binary_selftest.sh` | exit 0; the drill's evidence comes from `FBX_RIG_DIR=<empty dir> FBX_RIG_GROW_TO=150000 FBX_RIG_TRAFFIC_S=120 check/recovery/rehearse.sh` on a DL380 and `FBX_RIG_GROW_TO=1000 FBX_RIG_CORRUPT_PREFIX=1` for the planted prefix |
| The recovery procedure's scripts (plan 1zp section 19): `fence.sh` fences only the pilot account's exchange instance and refuses a second fence; `new-host.sh` applies only a plan of exactly the new exchange instance and its kept Elastic IP; `recover.sh` runs R4 to R8 once each, records every step's evidence, stops at every failed stop line and resumes only through `retry`, compares owners with the list kept before the disaster, and refuses an image or script holding `fbx-recover-at`; `verify-approvals.sh` needs two signatures by two listed keys; each refuses its planted failures | `python3 -I check/recovery_scripts_selftest.py` | exit 0; its last line starts `PASS` |
| The recovery gate holds feedback expiry, archive-walk progress and scheduled seal, clock-sample and snapshot writes, the feedback schema upgrade and unfinished key changes until fresh pauses open the gate | After loading the test environment from `check/test_env.sh`, run `cargo test -p fbx-api --locked --test binary recovery_holds_` and `cargo test -p fbx-api --locked --test http recovery_holds_scheduled_snapshots_until_the_gate_opens` | exit 0, with each planted write observed only after opening |
| A bounded start and the background archive walk (plan 1j slice 1), with the test PostgreSQL and MinIO | `env=$(check/test_env.sh) && eval "$env"`, then `cargo test -p fbx-io --locked --test bounded_start -- --nocapture && cargo test -p fbx-api --features test-util --locked --test binary the_binary_serves_within_the_start_bound_over_an_old_journal` | exit 0; each `PROBE` line shows `bucket_gets=2` and the same `statements` at 10, 1,000 and 5,000 segments; the binary's start over 5,000 segments makes at most 2 segment reads. On `main`'s start it goes red by that read count (5,001 reads), not by the time bound |
| No start or takeover transaction reads or writes an unbounded part of the journal (plan 1zm, #291, #303): the generations before a snapshot, a new-generation check, a generation's first record and the snapshot restore read only the records that start a generation and the newest snapshot record; the tail is read in pages of `RECORDS_PAGE` rows (recent snapshot, snapshot far behind, no snapshot); a long outage's missed seals are journaled `SKIPS_PER_TRANSACTION` at a time; with the test PostgreSQL and MinIO | `env=$(check/test_env.sh) && eval "$env"`, then `cargo test -p fbx-io --locked --test db -- bounded_read && cargo test -p fbx-server --locked --test writer -- bounded_` | exit 0; rows are counted by Postgres (read counters, rows per writing transaction by `xmin`) and at the protocol (rows each transaction returns), not timed; on `main` each test is red by its row count |
| A mainnet order is checked for enrolment and closing before the engine (plan 1zn part 2): an account not enrolled gets no order record, even for an order it cannot pay for or outside the collar; a closing rail answers `rail_closing` to a valid order, an unpaid one and one outside the collar, writing nothing; an enrolled account's rejections are still journaled | `cargo test -p fbx-server --locked --lib -- book::place_tests` | exit 0; on `main` both tests are red with the engine's rejection journaled |
| The page in real-money mode (plan 1zp, G17): `/v1/markets` names the mode, the faucet and each rail's state, minimum and finality, nothing about an account; `/v1/rails` says what the account and the exchange can still withdraw that UTC day; a withdrawal off the owner list is answered `owner_wallet`; on a mainnet-mode stack (a mainnet journal from the oracle's generator, the verifier's checkpoint posted) the page says REAL MONEY, shows no faucet and no test-money, testnet or faucet word on any view, names each rail in words, shows the address with 6 confirmations, the day's remainder and the fee, an unknown sender as received and not credited, refuses testnet, legacy and mistyped addresses, asks for a new address's last 4 characters, sends to a known owner address, and shows a paused rail; certification shows no real-money word | `env=$(check/test_env.sh) && eval "$env"`, then `cargo test -p fbx-api --locked --test http -- markets_on_a markets_name_a rails_tell a_mainnet_withdrawal_to_an_address_off`; `python3 -I check/page_e2e.py mainnet-check` | exit 0; the browser run prints `PASS` for each check and saves the screenshots to `FBX_MAINNET_SHOTS` |
| The book's open orders are bounded so an outcome always fits an archive segment, and `FBX_ACCOUNT_OPEN_MAX` caps one account's (plan 1zu, #295): the writer refuses a new order with `book_full` at `BOOK_OPEN_MAX` open orders and takes one below it, writing nothing; an account at its cap is refused `too_many_open`, writing nothing, and still cancels, cancels all, modifies and places again below it; a frozen, not enrolled or closing answer comes first; a journal past either limit replays unchanged, also after a restart without the setting; the widest outcome at the limit is at most an eighth of a segment, and nine times the limit overflows one; a full book seals, clears, archives and restarts; a cancel, modify or cancel-all that would queue past `QUEUED_MAX` waiting requests is refused `queue_full`, writing nothing, after `not_enrolled` and `mainnet_unavailable`, and a journal with a longer queue drains it at start; the API answers 409 `book_full` and `too_many_open` and `/v1/markets` shows the cap; `0`, `201` or text stops the start; the book limit takes 1 to `BOOK_OPEN_MAX` only; `FBX_BOOK_OPEN_MAX` outside 1 to 10,000 stops the start and `1` refuses a second order `book_full`; `pilot-play.sh` takes `book_open_max` 1 to 10,000 only and the rollout compares `SET FBX_BOOK_OPEN_MAX`; a play with no `book_open_max` writes `FBX_BOOK_OPEN_MAX=190` to host.env (check 3.5b); U7 stops with 34 when the exchange's `FBX_BOOK_OPEN_MAX` is not the input's or the play's value, or an input-named `FBX_ACCOUNT_OPEN_MAX` is not the input's (R.9, R.30); `deploy/aws/queued-requests.sql` counts the requests a journal holds for an unsettled seal as the engine does | `env=$(check/test_env.sh) && eval "$env"`, then `cargo test -p fbx-server --locked --lib -- outcome_size_tests a_journal_with_more_open_orders a_full_book_answers a_full_queue_answers && cargo test -p fbx-server --locked --test writer -- book_open_limit book_filled_to_the_limit a_frozen_account_at_a_full_book open_max a_book_open_max_is queued_max longer_queue && cargo test -p fbx-api --features test-util --locked --test http -- book_open_limit its_open_max && cargo test -p fbx-api --features test-util --locked --test binary -- an_account_open_max a_book_open_max && python3 check/openapi_check.py`; `python3 -I check/pilot_rollout_selftest.py` and `check/pilot_deploy.sh` with the CI tools | exit 0; spec 1zu section 8 names which tests are guards |
| A mainnet seat can cancel and cancel-all (plan 1zn, #292): on the mainnet fixture a cancel releases the whole reserve and fee reserve, cancel-all cancels open-batch orders at once and queues sealed ones, both are taken while a rail is paused or closing, an account not enrolled is refused `not_enrolled`, the faucet and a modify stay refused `mainnet_unavailable`; one writer journey funds a second seat from an owner wallet, fills, cancels, cancels behind a seal, restarts twice with equal orders, balances and reserves, closes every rail and ends with no order or reserve, a withdrawable balance, and each asset's holdings in the journal moved only by the journey's credit; with the test PostgreSQL and MinIO | `env=$(check/test_env.sh) && eval "$env"`, then `cargo test -p fbx-server --locked --lib -- book::tests::a_mainnet && cargo test -p fbx-server --locked --test writer -- mainnet && cargo test -p fbx-api --locked --test http -- a_mainnet && cargo test -p fbx-api --locked --test service -- the_service_passes_a_refusals_reason` | exit 0; on `main` each new test is red with `Mainnet` |
| Standby and takeover (plan 1zg slice 2): a second process answers 503 `standby` on every listener and `/v1/live` 200, takes the lease once it is free, survives dead connections, re-runs its checks after the take, and an old writer's held transaction never commits; `C4m` prints the take to an accepted order over plan 1j's old journal, with the test PostgreSQL and MinIO | `env=$(check/test_env.sh) && eval "$env"`, then `cargo test -p fbx-api --features test-util --locked --test binary -- --nocapture a_successor_waits a_standby_ an_old_writer_is_fenced a_takeover_` | exit 0; one `C4m:` line, under `TAKEOVER_BOUND` |
| The verifier's passes and hourly audit, with the test PostgreSQL and MinIO | `env=$(check/test_env.sh) && eval "$env"`, then `cargo test -p fbx-verifier --locked` | exit 0 |
| Every test drops its database | `check/test_db_leftovers.sh <postgres container>` | `PASS` |
| Seal speed | `cargo run --release --locked -p fbx-core --example seal_speed` | exit 0 |
| The outcome's transaction for a book in which every order fills (plan 1zu section 13): its records by kind, the writer's and the database's time over five batches for N = 500, 1,000, 2,000, 5,000 and 10,000, whether a sixth commits under the production bounds, and whether the start after a failed one does; with the test PostgreSQL and MinIO, about 40 minutes on a DL380 | `check/outcome_commit.sh`, or `check/outcome_commit.sh 500 1000` for some sizes | prints spec 1zu section 13's table; exit 1 if a size's record count varied between batches or a batch's seal and outcome were not the only two appends counted |
| Lints stop a plain build, and the wildcard lint (`clippy::wildcard_enum_match_arm`) stops a wildcard arm in each file that denies it | `python3 check/lints_deny.py` | last line starts `PASS` |
| Supply chain | `cargo hack check --workspace --each-feature --locked && cargo audit --deny warnings && cargo deny check` | exit 0 |
| Clearing rules, second build | `python3 check/clearing_cases.py && python3 check/fuzz_tie_price.py && python3 check/fuzz_unfilled.py` | `clearing_cases.py` prints `PASS` on every line; each fuzz script ends with its count, 0 |
| Seal commitment, second build | `python3 check/seal_commitment.py` | every line `PASS` |
| The faucet pays the assets its launch terms list (plan 1zb section 16, slice FA); terms without a list keep every old vector line byte for byte | `cargo test -p fbx-journal --locked --test faucet_assets && cargo test -p fbx-core --locked --test engine faucet` | exit 0 |
| Money v0 authorization terms (plan 1zzh V19.1-2, gap G6): a Money v0 `attempt_authorized` holds the complete unsigned transaction, its fee and each Bitcoin input's value, or sender, nonce, fee caps, gas limit, chain id, to, value and data for USDT; the writer refuses a Money v0 authorization without them, a fee or terms that disagree with the record, a USDT transfer to anything but the pinned contract or its exact `transfer(destination, amount)` data, and a cancel in any shape but an empty self-send at the live nonce or every Bitcoin output back to the house; existing journals keep the old body byte for byte; a snapshot and restore holding the new body equals replay | `cargo test -p fbx-journal --locked --test money_authorization`; `cargo test -p fbx-server --locked --lib -- a_money_v0_`; `cargo test -p fbx-server --locked --lib -- a_snapshot_and_restore_of_a_money_authorization_equals_replay` | exit 0 |
| Money v0 launch terms (plan 1zzh V1, V15, V18): the journal, the launch-terms reader and the writer accept only the Money v0 profile on the three mainnet rails, with the manual signer, one account, both operator keys and the four caps at or under 50,000 sat and 20,000,000 micro-USDT; every other mainnet launch is refused, and while the oracle stages a kill switch's effect it is the one launchable pilot-rules journal; a faucet list, a small-order operator key and a withdrawal cap below its rail's minimum are refused, and no rejected profile value is echoed; a fresh Money v0 launch refuses a missing data directory or a primary backup before the lease, a narrowed cap cannot be widened again or lowered below its rail's minimum, also after a restore or a replay, a restart with changed terms is refused, an upgrade adds no mainnet rail, and a Money v0 journal replays and restores to the same state | `cargo test -p fbx-journal --locked --test money_launch_terms`; `cargo test -p fbx-api --locked --lib launch_terms`; `cargo test -p fbx-api --locked --test binary launch_terms`; with the test PostgreSQL and MinIO, `env=$(check/test_env.sh) && eval "$env"`, then `cargo test -p fbx-server --locked --lib -- a_money_journal_enrols_one_account_only`, `cargo test -p fbx-server --locked --lib -- the_restore_scan_refuses_`, and `cargo test -p fbx-server --locked --test writer -- money` | exit 0 |
| Record formats 1 and 2, second build | `python3 check/journal_lines.py && python3 check/journal_lines_selftest.py` | every line `PASS` |
| The scan before upgrading a pilot-rules journal to plan 1zs's unprepared age | `python3 -I check/unprepared_age_scan_selftest.py` | one line `PASS` |
| Snapshot encodings 3 and 4, second build | `python3 check/snapshot_encoding_3_selftest.py && python3 check/snapshot_encoding_4.py && python3 check/snapshot_encoding_4_selftest.py && git diff --exit-code check/snapshot_encoding_4.hex` | every line `PASS`, and the last command exit 0 |
| Caddy's typed answers for an exchange that is down (plan 1zg slice 1, C7): JSON 502 `upstream_lost` with the budget's `Retry-After`, a failed dial retried, a lost order or cancel never resent; the 503 protocol itself (C5, C5b, C6, C6b) is in the Rust tests | `python3 -I check/caddy_errors.py` (Docker, for the pinned Caddy image) | last line `PASS: Caddy's answers for an exchange that is down (plan 1zg slice 1, C7)` |
| Timings come from the budget | `python3 check/timing_literals.py && check/timing_literals_selftest.sh` | two `PASS` lines |
| A pilot-rules snapshot holding house operations restores to full replay (plan 1zs slice 15 part 3): the writer snapshots sweeps, top-ups, failed executions and every receipt's and spender's gas, and a restore at every cut of the three house journeys with the rest replayed gives full replay's state, with the test PostgreSQL | `env=$(check/test_env.sh) && eval "$env"`, then `cargo test -p fbx-server --locked --lib -- a_restore_at_every_cut_of_the_house_journeys_equals_full_replay the_house_snapshot_fixtures_are_the_writers_bytes` | exit 0 |
| The custody routes of house operations (plan 1zr slice S6): over the binary's mutual-TLS custody listener and the in-process router, on replayed pilot-eth journals, `sweep`, `top_up` and `execution_failed` write their records, answer a same-body repeat with the record and refuse another body, also when sent together, after a restart, a snapshot restore and a reorg; each new route refuses a stale lease and is 404 on the operator and public listeners; `completed`, `paid_twice`, `execution_failed` and `failed` spenders carry receipt gas within each attempt's prepared limit and max fee, a shared spender charged once; the signed `address` call takes the next index and refuses a stale one; custody may complete an ambiguous attempt on its own prepared txid on a paused rail but cannot fail, resolve or reopen it; `watch` lists kinds, failed executions and gas; with the test PostgreSQL and MinIO | `env=$(check/test_env.sh) && eval "$env"`, then `cargo test -p fbx-api --features test-util --locked --test http -- a_stale_index a_repeated_house_request a_failed_execution_a_reopening custody_gas_is_bounded custody_reports_confirmations watch_lists_house && cargo test -p fbx-api --features test-util --locked --test binary -- the_custody_listener_routes a_custody_credential_cannot && cargo test -p fbx-server --locked --test writer -- an_ambiguous_bitcoin_withdrawal_completes && cargo test -p fbx-server --locked --lib -- seat_indices_are_counted_per_ethereum_network` | exit 0 |
| Every network name in the journal's readers is in the predicate or a listed table (plan 1zs slice 15 part 2b) | `python3 check/network_literals.py && check/network_literals_selftest.sh` | two `PASS` lines |
| Clippy refuses a sleep with no `#[expect]` and a bad `#[expect]` | `check/sleep_lint_selftest.sh` | `PASS` |
| The checks behave like the page as a client: they ask again on `opening`, `resuming`, `records_unavailable` and 429, waiting each answer's `Retry-After`, up to fbx-budget's `RETRY_AFTER_HELD` over `RETRY_AFTER` tries, take any other answer at once, and judge a password change's old order posts one by one (each answered 401 or never completed) | `python3 -I check/page_e2e/clients_selftest.py` | `PASS` |
| The page checks take a route back only when no call of its handler is still fetching: once release begins a new request falls back untouched, release waits for a handler still fetching to answer before the unroute, and a handler that never finishes fails release naming its route; a plain unroute under a fetching handler is shown to break its fulfill, which Playwright reports as `Route is already handled!` | `python3 -I check/page_e2e/routes_selftest.py` | `PASS` |
| The test inventory itself | `python3 check/test_inventory_selftest.py` | `PASS` |
| CI jobs run on GitHub-hosted `ubuntu-24.04` runners with time limits, every job of `ci.yml` and `daily-audit.yml` on it and no self-hosted label there; only `deploy-pilot.yml` and `infra-pilot.yml` use `fbx-deploy` and only `fuzz-journal.yml` uses `fbx-aux`, in its slot (the journal fuzz keeps its corpus and crash inputs on the server's data disk until they have a store that outlives a hosted runner); every action is pinned to a 40-hex commit SHA from the allow-list; each hosted job with tool steps names the hosted tool homes, no hosted job runs `check/ci_slot.sh`, and no step names a fixed port or `/dev/shm` path; `changes` and `docs` run on every event, every other job is skipped only by the class decision, `upgrade-snapshots.yml` runs on each push to `main` and by hand, one group per commit, 40 minutes at most, and one gate, `ci-gate`, waits for every job and allows only those skips; the class table runs every job in its FULL class and keeps the workflow, the CI scripts, Cargo files, migrations, the budget file the deploy suites read and the custody link in FULL, and every crate path, matching and journal code among them, running `check`, `docker-smoke`, `page-main`, `page-funds`, `fuzz-smoke` and `deploy-cert` (plan 1zh part 3, owner trial 2026-12-16) | `python3 check/ci_jobs.py && python3 check/ci_jobs_selftest.py` | two `PASS` lines |
| A builder can run the tests of `fbx-journal`, `fbx-server`, `fbx-io` and `fbx-api`, `rustfmt` and `clippy` on GitHub-hosted runners, off the fleet. This is not a required check: `hosted-suite.yml` runs only on a push to a `gha/**` branch, never on a pull request or main; `check/ci_jobs.py` keeps it there, read-only, on `ubuntu-24.04`, with pinned actions from the allow-list including the `actions/cache` and `Swatinem/rust-cache` caches | `git push origin HEAD:gha/<name>`, then `gh run list --branch gha/<name> --workflow hosted-suite.yml` and `gh run view <id> --json jobs` | every job `success`; each test job's summary lists its test binaries and failed tests |
| The owner can watch GitHub Actions use: `actions-usage.yml` runs the third-party `gary-quinn/actions-usage` v1.2.4, pinned to its commit, every Monday at 07:41 UTC and by hand, and keeps one open issue labelled `actions-usage` with this repo's wall-clock run minutes per triggering actor, month to date (not billed minutes; self-hosted and hosted runs alike). Not a required check. `check/ci_jobs.py` holds it to one step in one job on `ubuntu-24.04`, no checkout, no secret, no top permissions and only `actions: read` and `issues: write`, and refuses that action in any other workflow or action | `python3 check/ci_jobs.py && python3 check/ci_jobs_selftest.py`; after the next merge to main, `gh workflow run actions-usage.yml`, then `gh issue list --label actions-usage` | two `PASS` lines; the run `success` and one open issue, updated in place by later runs |
| A change runs only the jobs its class needs (plan 1zh part 3): `check/ci_classes.toml` maps each tracked path by its longest listed prefix to one class, an unknown path to FULL, a pull request takes the union of its paths' classes from the merge base, a push to `main`, a scheduled or a manual run runs FULL (a push so that each merge carries its deploy's evidence; pending pushes to `main` queue and the newest replaces the rest, only pull request runs are cancelled), and a missing commit or a bad table fails the job | `check/ci_changes_selftest.sh` | one `PASS` line |
| A rollout's CI evidence (plan 1zh part 3): yes only for a commit on `main` whose latest FULL run (a push to `main`, a scheduled or a manual run), on it or an ancestor, is green in every FULL job, with only docs and page paths changed since, and whose own newest started `upgrade-snapshots` run or, only when it has none, the newest on a commit with the same snapshot inputs digest (the git blob ids of every file that run reads or builds, derived from the workflow, the scripts it names and imports, the Dockerfile's Cargo.lock closure and the include macros; anything not placed is an input) is green and ended within 36 hours, never in the future (every run a rerun could still change is read, page by page, and a newer cancelled or failed run with that digest blocks an older green one, except a first attempt cancelled before its job started, which is passed over); the snapshot workflow does not rerun the judge's selftest, because the gate also needs a green FULL run on the candidate or on an ancestor with only docs and page changes since, its `upgrade-rehearsal` job (never skipped in a FULL run, and a skipped job is not green) runs that selftest, and `check/upgrade_rehearsal.py` is in the digest and outside the docs and page classes, so the judge the FULL run tested is byte for byte the judge the covering snapshot run used; `ci_release_evidence.sh needs-snapshots <host's commit> <candidate>` prints `no` only then and only when the host runs the release that run upgraded from (its job's `upgrade-from` notice annotation), or one with the same digest, or when no run is usable (none, stale, other inputs or another release) and the host's commit holds the same engine: the same blobs for every path of the repo except this README, `.gitignore`, the docs and specs, `clippy.toml`, `deny.toml`, the page under `deploy/front`, the crates the exchange image leaves out, the crates' tests, examples and benches, and the tooling (`.github`, `check`, `fuzz` and `deploy/`'s `aws`, `pilot`, `pilot-cert`, `staging` and `recovery`), of which it still holds each `.gitattributes`, each file the crates include or the Dockerfile or `deploy/`'s own compose files name, `push-images.sh`, `pilot-play.sh`, `launch-terms.sh` and the pilot's settings and compose files, so a path nobody placed is part of the engine; a red newest run on that engine (a green one ends the block only if its commit holds the candidate's own `upgrade-snapshots.yml`), a Dockerfile line it does not parse, or anything it cannot read, still answers `yes`; the gate alone does not compare the release a run upgraded from, and asks for the same engine only when `FBX_PILOT_RELEASE` names the host's full commit, as `auto-deploy.sh` does; `deploy/aws/pilot-release` is not in the digest; `pilot-rollout.sh` W1 and W8 refuse a commit without it, or when GitHub cannot answer, unless `FBX_ROLLOUT_WITHOUT_EVIDENCE` names a reason, which the record keeps (also `check/pilot_rollout_selftest.py` E.1, run by `check/pilot_deploy.sh`) | `python3 -I check/ci_release_evidence_selftest.py`; live: `check/ci_release_evidence.sh <sha>`, `check/ci_release_evidence.sh needs-snapshots <host's sha> <sha>` | `PASS`; live, a `yes:` or `no:` line with its reasons, and a `yes` or `no` line naming the covering run and both digests, or the engine files that differ |
| The release a rehearsal upgrades from: `deploy/aws/rollout/pilot_release.py` names the commit of the newest pilot deployment with a success status whose description starts with `stack` (page deployments leave the host's stack images as they were), reading every page of deployments and passing over declined ones; only when no pilot deployment exists does it read `deploy/aws/pilot-release`; `upgrade-snapshots.yml` and `ci.yml`'s `upgrade-rehearsal` job pass it as `--from` and leave it as an `upgrade-from` notice the evidence gate reads (also `check/upgrade_rehearsal_selftest.py`) | `python3 -I check/stack_release_selftest.py` | `PASS` |
| Every merge to `main` deploys itself to the pilot: `deploy-pilot.yml` runs only for `main` (green `ci` or `upgrade-snapshots` on `main`, every 15 minutes, or a dispatch on `main`), on the runner labelled `fbx-deploy` alone, one run at a time, and `deploy/aws/auto-deploy.sh` stops quietly on an open `deploy-halt` issue (legacy `deploy-halt (plan):` issues are ignored), deploys `main`'s head from the last successful stack deployment in environment `pilot` (the pointer file only before the first one, and only once the host confirms it), classifies the change first with `auto_input.py` so a REVIEWED stop (`stack-unit`, `sshd`, `chrony`, `resolver`, `host-commands:*`) deploys with a `NOTE` line and any BLOCKING stop answers `PLAN <name>,<name>` with one explanation per name, opens one per-head `deploy-plan` issue for a BLOCKING stop or a classifier input error and never closes an issue, asks only the page evidence for a page-only change, deploys a stack only when `needs-snapshots` says `no` and waits for the `upgrade-snapshots` run its merge started even then, starts one more when it says `yes` and the head's run ended red, upgraded from a release the pilot has left or is older than the 36 h freshness limit, names a second red one in a `deploy-plan` issue and starts no third, notes a red then green one in the deployment's payload, names in one `deploy-plan` issue each a check not started an hour after it was asked for and a 6 hour stream of merges that let no head deploy, needs CI evidence, prints `pilot-rollout.sh <id> idle`'s `WAIT` line and exits 0 while the box is busy or the longest path to the end of the play would reach the Timeshift window, reads the last stack rollout's host once more from 70 minutes after its restart (`pilot-rollout.sh <id> late`), or just before a newer stack rollout begins, and opens one `deploy-halt` for a restart, an exchange that does not run, a failed snapshot with no newer one in 20 minutes or three unread answers in a row over 20 minutes (`WAIT` before that), notes one that worked again in one `deploy-plan` issue, with no release waiting for one not due, opens a `deploy-halt` issue for a release `main` never held, a newest deployment left failed or in progress with no halt naming its rollout, or any failed step, carrying only the rollout id, the step, a reason code, the run link and the runner's log path, records a rollout that declined before the play and dropped its own host lock as `inactive` with no halt and lets the next run retry it, backing off a head that keeps declining (the next run at once, then 30 minutes doubling to 6 hours, from the deployment records), opening or updating one non-blocking `deploy-plan` issue after three declines in a row of a head, a joined case running the real `pilot-rollout.sh` on its stand-in host, keeps the full log on the runner and only `<step> PASS|FAIL|SKIP|STOP [exit n]|DECLINED` and its own fixed lines in the Actions log, and never retries a failure or rolls back; `check/ci_jobs.py` refuses any other workflow that names or could match `fbx-deploy` | `python3 -I check/auto_deploy_selftest.py && python3 -I check/ci_jobs_selftest.py`; live, after the next merge to main: `gh run list --workflow deploy-pilot.yml --limit 3`, then `gh api "repos/{owner}/{repo}/deployments?environment=pilot&per_page=1"` | two `PASS` lines; live, a green run and a deployment of `main`'s head whose newest status is `success` |
| One command for a pilot upgrade (plan 1zv): `pilot-rollout.sh <id> all <commit> <input>` runs journaled, resumable steps pinned to one commit and input (preconditions, before-record, a backup that continues the previous one, W1 with one retry for two named BuildKit errors, pre-pull, snapshot-gap wait, warm loop and a bounded watcher, a freshness check before W8, W8 with the outage measured (a W8 whose play reached the stack's restart and failed is never run again, exit 44: `W8R` records what was done by hand and the breached outage budget, U7 then exits 45, not a pass, and the read-only checks, the smoke and U12 still run, issue #380; a records snapshot that failed, worked again and has a newer snapshot from the new process ends F3 with 46, a breach, never a pass, and `all` still closes through U12, ending 46; `superseded` closes such a W8 once a later rollout moved the host on, exit 47, issue #384), after-record, route and shape, smoke, feedback count and one follow-up, F3, that ends at the new process's own hourly snapshot, 70 minutes at most (R.13, R.24, R.56, R.57), the record file and a draft `pilot-release` PR); a stop at a step before W8 (U1, U2, U3, C1, W1, U4, U5, U6, C2) drops the rollout's own host lock and prints `DECLINED <step>: <reason>`, never another owner's lock, except a U1 stop because the host is not what the records say, which stays a halt (G.21), and a stop at or after W8, or at U5, U6 or C2 once W8 has begun in that rollout, keeps it, and the declined rollout id refuses `all` and every step from U1 to W8 run again, so a new id must start over (G.18 to G.23); U1, and CI on any change that adds or changes an input, refuse an input whose `expected_changed_tasks` omits a task whose source changed from its `from`, lists one that cannot change, or meets a play task `deploy/aws/rollout/tasks.json` does not class (L.20, R.42); the input's `pruned_snapshots` goes to the play and U7 follows it, and U1 and W8 refuse it unless the running and the rolled release hold the switch readers' marker and the exchange's position is not the unreported verifier, and refuse a release without the marker on a host that prunes or whose newest snapshot record is encoding 5 (R.45, R.46, plan 1zz S2b row 5); U1 and W8 refuse a host whose `FACT journal_rules` (each generation's rules, classed as `check/journal_lines.py` classes a launch) or `FACT ambiguous_not_paid` is missing, empty or unknown, and a pilot-rules host with an ambiguous `not_paid`, without `EXECUTION_STATES_BEFORE` in the rollback target, the release or a writer image, or without both full replays: U1 runs `deploy/aws/rollout/host/full_replay.sh` with the rollback target's exchange image and W8 with it and the release's, and any answer but `ok` stops the step, naming the image and what it said, while a test-rules host runs none (plan 1zzc section 8; R.47, R.48, R.49, H.12); `full_replay.sh` copies the journal into a scratch database by `pg_dump | pg_restore`, reading `journal` only read-only, refuses a short copy, refuses unless free space is at least three times the journal and WAL size, bounds the restore session, runs `restore replay` as a role that cannot open `journal` whose per-run password never shows in an argument or output, under `--memory 768m` (no swap), `--cpus 0.5` and `--pids-limit 256`, calls a run killed for memory `refused`, and drops the copy on every path (H.13); each stop condition is its own exit code; `probe` runs every read-only host script and changes nothing; proved against a fake host, and the host scripts against a fake Docker and Postgres, with a planted break each | `python3 -I check/pilot_rollout_selftest.py` (runs in `check/pilot_deploy.sh`) | only `PASS` lines, no `FAIL` |
| `fbx-exchange restore replay` (plan 1zzc section 8, condition 2): it replays the whole journal at `FBX_JOURNAL_URL` from its launch, through the writer's own replay, in a read-only session that takes no lease, holding a window of at most `REPLAY_LOOKAHEAD` plus one page of records, not the journal (in pages of 1 to 7 with a look-ahead of 40 it gives the whole replay's counts and holds at most 47, and with no look-ahead it refuses), and prints `REPLAY ok records=<n> generations=<n>`; on the mainnet vector's first 28 lines it says `records=28 generations=1` and leaves the journal, lease, custody lease, segment, archive walk and definition attempt rows, the bucket and the data directory unchanged; a launch under a rule version this release does not know, and an empty journal, exit 2 and change nothing | `env=$(check/test_env.sh) && eval "$env"`, then `cargo test -p fbx-api --features test-util --locked --test binary -- restore_replay && cargo test -p fbx-server --locked --test writer -- a_windowed_full_replay` | exit 0 |
| The upgrade rehearsal (plan 1zv): the release the pilot runs (`deploy/aws/pilot-release`) is built from git beside the candidate, started with four users, resting and crossing orders and API keys, stopped with its volumes kept, and the candidate started on them; migrations keep every earlier version, no table or column is removed, the chain, lease, accounts, sessions, open orders and balances carry over, sign-up stays closed and only 8080 and 8081 listen; six planted breaks (a destructive migration, a lost session, a lost open order, a changed balance, sign-up left open, a public listener) each turn their checks red; a FULL-class job only, never on a pull request, and `ci_release_evidence.sh` needs it green | `python3 -I check/upgrade_rehearsal_selftest.py`; live: `python3 -I check/upgrade_rehearsal.py --plants` (Docker, idle box) | `PASS`; live, `RESULT PASS` with the 15 checks and 6 plants |
| The rollback rehearsal (plan 1zv section 2a; its checks are `ROLLBACK_NAMES` in the script): the pilot's release and this commit open each other's data in the settings each one's `deploy/aws/pilot-settings.json` names; the old release writes its hourly snapshot, this commit starts from it, the old release comes back on its own snapshot over this commit's records, this commit goes forward and writes its own snapshot, and the old release comes back on that; orders of every kind are made between the starts, and each start keeps every user's open orders, balance, history, first answers and the reasons of gone orders; keys, sign-in and sign-up work after each rollback; each start prints the record kinds it replays and those it does not; the hours are stepped, not waited for: only on a GitHub-hosted runner, only with the exchange and the front stopped, only forward, 2 h 10 min in total at most, and set back when the run ends or fails (not on SIGTERM or SIGKILL); `upgrade-snapshots.yml` runs it for each push to `main`, beside CI, and a stack deploy needs it | `python3 -I check/upgrade_rehearsal_selftest.py`; on a GitHub-hosted runner: `python3 -I check/upgrade_rehearsal.py --rollback` | `PASS`; on the runner, a `PASS rollback` line for each check and `RESULT PASS` |
| The journal fuzz targets (plan 1zf): they build, replay every committed regression input, and run seeded from a corpus the crate's own encoder writes, with no crash, hang or limit | `python3 -I check/fuzz_journal.py smoke` (Rust `nightly-2026-08-04`, cargo-fuzz 0.13.2) | `PASS` lines, last `PASS: the journal fuzz smoke` |
| The journal fuzz run and its filing (plan 1zf): signatures from recorded libFuzzer reports, one issue per target and stack signature against a stand-in GitHub, and its workflow's pins and permissions | `python3 -I check/fuzz_journal_selftest.py` | `PASS` |
| The daily dependency audit (plan 1ze): its scan and issue filing on recorded `cargo audit` and `cargo deny` output against a stand-in GitHub, one issue per advisory, a fetch failure its own issue, and its workflow's pins and permissions | `python3 -I check/daily_audit_selftest.py` | `PASS` |
| The pilot's Terraform applies itself only when safe and reports drift daily: `deploy/aws/tf-auto.sh plan` saves the plan through `pilot-tf.sh plan -detailed-exitcode`, keeps its JSON owner-only outside the checkout and prints only counts, resource types and names; `deploy/aws/pilot-plan-class.py` answers `none`, `safe` (only an alarm's `alarm_description` changed, or outputs only) or `stop` on any delete, replace, create, IAM, security group, KMS, bucket policy, Object Lock, versioning, instance, DNS, import, move, module or unknown change; `apply` applies exactly the judged saved plan, never with an open `deploy-halt` issue, then requires an empty plan; `.github/workflows/infra-pilot.yml` on `fbx-deploy` alone, in the `deploy-pilot` queue, applies on a push to main touching the module or `pilot-tf.sh` and opens a `deploy-halt` issue on a stop, and daily keeps one `infra-drift` issue open or closed; proved on stand-ins for `terraform`, `aws` and `gh` with planted account numbers, ARNs, addresses and variable values that never reach the log or an issue | `python3 -I check/tf_auto_selftest.py` (run by `check/pilot_deploy.sh infra`) | only `PASS` lines |
| The test environment | `check/test_env_parallel.sh && check/test_db_volume_foreign_selftest.sh && check/ci_minio_stop_selftest.sh && python3 check/pg_ready.py` | every line `PASS` |
| The test MinIO keeps a new bucket's Object Lock while buckets are listed, and CI builds only the patched MinIO (#179) | `check/minio_lock_race.sh && check/minio_lock_race_selftest.sh && check/ci_minio_build_selftest.sh` | three `PASS` lines |
| CI's clean-up stops an earlier job's leftovers of its own slot only, also on a host with two runners, and says why Docker refused; it removes the test hosts its own checkout's pilot plays left (label `fbx.test-host.root`, issue #383; the plays set it: `check/pilot_play_selftest.py` P.7, `check/pilot_cert_play_message_selftest.py` M.2) and no other checkout's; a removal's bound is measured in milliseconds and judged only after a listing (issue #452); a removal that runs out its bound prints `docker ps -a`, the removals in progress and `/proc/pressure/io` (issue #344) | `check/ci_leftover_stop_selftest.sh && check/ci_cleanup_selftest.sh` | two `PASS` lines |
| Each runner's slot (plan 1zh): slot `r1` on `main`'s tool, Cargo and rustup homes and MinIO data, every other slot on its own, refused when unset, unknown or held twice; two cold downloads of one file at once, by `check/ci_download.sh` and `check/pilot_cert_play.py` | `check/ci_slot_selftest.sh && check/ci_tools_download_selftest.sh` | two `PASS` lines |
| CI's cargo tools need no download on a warm runner (issue #374): `check/ci_cargo_tools.sh` installs cargo-audit, cargo-deny, cargo-hack and cargo-udeps at the versions and SHA-256 pinned in `check/ci_cargo_tools.pins`, through `check/ci_download.sh`'s cache, into the slot's Cargo home; two cold installs at once both end with the checked tools; a wrong SHA-256, a tool that says another version, or a changed cached archive leaves no archive and no tool; a warm install with no server and a failing curl calls nothing; `check/ci_jobs.py` refuses `taiki-e/install-action` | `check/ci_cargo_tools_selftest.sh` | `PASS` |
| Each hosted CI job that runs Docker first points Docker Hub pulls at the `https://mirror.gcr.io` pull-through mirror, keeping the runner's other daemon settings, so the shared runner address's unauthenticated pull limit does not refuse a digest-pinned pull; it restarts Docker and fails unless Docker reports the mirror, and fails with no `jq` | `check/ci_docker_mirror_selftest.sh` | `PASS` |
| A cancelled CI step's processes die with it, and the clean-up waits once for Docker after a stop | `python3 -I check/ci_step_shell_selftest.py && check/ci_cleanup_settle_selftest.sh` | every line `PASS` |
| README current, model covers the repo | `python3 check/repodocs.py check` | last line starts `PASS` |
| The image as deployed | `check/docker_smoke.sh`, as a user other than root | every line `PASS` |
| A smoke step that stops names its line | `check/docker_smoke_selftest.sh` | `PASS` |
| A stalled storage call stops the setup by name | `check/storage_setup_selftest.sh` | `PASS` |
| A stalled database setup call stops the setup by name | `check/databases_setup_selftest.sh` | `PASS` |
| Sign-in flows against Kratos | `python3 -I check/kratos_flows.py` | every line `PASS` |
| An agent or a developer can use the public API without reading the source (agent docs): `/openapi.json` (OpenAPI 3.1) describes every route the public router serves, each with the scope and security its handler takes and the body fields and query parameters its parser reads (names and which are required; the response lists and shapes are compared with the code only for the refusal codes and, on the page stack, for the live answers' required fields), and every refusal code the code can answer with its status and plain meaning, and no other; the `/auth/` proxy is out of scope and the description says so; the stated rate defaults, signing window and history page size are the code's; `/docs/` shows each route and code from that file and every signed example request carries the signature the scheme gives; `/llms.txt` follows llmstxt.org and rules out real money; the sign-in page and the Account view's API keys card link the docs; on the page stack the front serves the three files with the page's headers, every described route is served, and the live answers carry the fields the file requires; screenshots at desktop and phone width go to `FBX_DOCS_SHOTS` | `python3 -I check/openapi_check.py && python3 -I check/openapi_check_selftest.py`; `python3 -I check/page_e2e.py docs-check`, also run by `python3 -I check/page_e2e.py main-check` | `PASS` lines; the selftest plants breaks on both sides (a route, method, code, scope, rate, table row or signature changed in the code or the files) and each turns the check red; `python3 check/openapi_check.py gen` rewrites the docs page's two tables from the description |
| The web page in a browser; its API keys part alone (each key's permissions in words, withdraw among them, and a change still waiting for archival as pending) with `python3 -I check/page_e2e.py keys-check` | `python3 -I check/page_e2e.py && python3 -I check/page_e2e/waits_selftest.py` | every line `PASS` |
| Open registration and its limits (class B, 2026-12-04): with `FBX_OPEN_REGISTRATION=true` any address registers, verifies by emailed code and enrols; an invite list and open registration are two modes; per network and per hour sign-ups, per address and per network emailed codes, and the day's ceilings for sign-ups and codes refuse the excess in plain words, never count a sign-up Kratos refused, and a refusal gives back the places it took; a profile email change counts as a code; the day's counts survive in the identity database, never pass their ceiling under two takes at once and start again on the next UTC day; the faucet has a day's ceiling for the exchange and a refused claim keeps no place, with the test PostgreSQL and MinIO | `env=$(check/test_env.sh) && eval "$env"`, then `cargo test -p fbx-api --features test-util --locked --test auth --test support && cargo test -p fbx-api --features test-util --locked --test http -- the_faucet_pays_no_more && cargo test -p fbx-api --features test-util --locked --test binary -- open_registration` | exit 0; on `main` each new test is red because the code is missing |
| Feedback (class B): `POST /v1/feedback` stores up to 2,000 characters with its time, the signed-in identity if any, the page view and the browser's name; refuses nothing to say, too long, markup and control characters in plain words; is limited per identity, per network and per day; and `fbx-exchange feedback [--all]` lists new feedback once, with the test PostgreSQL and MinIO | `env=$(check/test_env.sh) && eval "$env"`, then `cargo test -p fbx-api --features test-util --locked --test http -- feedback && cargo test -p fbx-api --features test-util --locked --test binary -- the_feedback_command` | exit 0 |
| Feedback retention (class B): feedback older than 90 days is deleted, read or not, oldest first, at most 500 rows a statement, by a task in the exchange that runs at start and every hour on a connection of its own, so a run waiting on a lock never delays a key lookup; a failed run logs its SQLSTATE and the next hour runs again (plan 1zw) | `env=$(check/test_env.sh) && eval "$env"`, then `cargo test -p fbx-api --features test-util --locked --test support && cargo test -p fbx-api --features test-util --locked --test binary -- feedback_expiry` | exit 0; on the PR's base each new test is red |
| The open sign-up page in a browser (class B): the test-money line and the terms page, an unlisted address signing up and enrolling, feedback sent signed in and signed out and read by the operator command once, and a network over its sign-up limit told so in plain words; screenshots at desktop and phone width | `python3 -I check/page_e2e.py open-check` | every line `PASS`; screenshots in `FBX_OPEN_SHOTS` |
| A signed-in person changes their password on the page (plan 1zi): different entries send nothing, Kratos's password rules show as text, a new attempt clears the last alert, a 429 says wait, a lost answer says the change may have gone through, a change that cannot reopen Trading says both facts, the change replaces the old password, signs out the account's other sessions and keeps this one and the API keys, and a session older than `privileged_session_max_age` is signed out with words to sign in again | `python3 -I check/page_e2e.py password-check`, also run by `python3 -I check/page_e2e.py` | every line `PASS` |
| The page's colours as the browser renders them (plan 1zk): in light and dark, every visible text, field, button, alert, refusal, price panel line, stale line, warning, Send anyway, restarting line, and in the outage stack the pending-order line, the restarting screen, the Retry-with-wait message and the account-changed message reads at least 4.5:1 (large text 3:1) over its effective background, and field and button borders and focus outlines at least 3:1; disabled controls are listed as exempt. The proof is V4, V4b and V4c in the page check; `page_contrast.py` is a fast lint of the tokens and their literals, with planted breaks | `python3 -I check/page_e2e.py`; `python3 -I check/page_contrast.py && python3 -I check/page_contrast_selftest.py` | `PASS: V4 page_text_meets_wcag_aa_as_rendered` and `PASS: V4b withdrawal_confirmation_meets_wcag_aa_as_rendered` and `PASS: V4c outage_states_meet_wcag_aa_as_rendered`; every lint line `PASS` |
| The FbatchEx logo files (plan 1zk): outlines only, no text, style, script or outside reference, named FbatchEx, each fill its token and at least 3:1 on its background, with planted breaks | `python3 -I check/page_logo.py && python3 -I check/page_logo_selftest.py` | every line `PASS` |
| The one-screen trading page (plan 1zk layout, first slice): Trade, Orders on a phone, History, Funds and Account views one click apart, with Back working; at 1280x800 the reference price, both available balances, the whole ticket and the first open order show with no scroll, at 820x1180 too, and the ticket with Buy BTC at 390x844; a buy of 0.001 BTC takes Use reference, the size and Buy BTC with no scroll; an order whose answer was lost resolves once while another view is shown; Cancel all asks first with its count; 25/50/75/Max follow the integer formula; the fee rule and the amount before fees; Live, Prices not current, No reference price and Unavailable from the reads; focus clears both bars on a phone; no sideways scroll at 320 px; also run by `check/page_e2e.py` | `python3 -I check/page_e2e.py layout-check` | every line `PASS` |
| The page's files after an upgrade of the front (plan 1zl): after a swap from a release before this fix, an ordinary reload shows the new HTML with the new stylesheet and script; after a swap between two releases with it, a reload and a new tab both do; `index.html` names each file as `?v=<its sha256>` and every file of the site is `Cache-Control: no-cache`; the build fails on any reference it does not fingerprint and on a site file name outside `[A-Za-z0-9._/-]`; also run by `check/page_e2e.py` | `python3 -I check/page_e2e.py cache-check`; `python3 -I check/front_fingerprint_selftest.py` | every line `PASS` |
| The web page through an outage (plan 1zg slice 3, C8-C10h): it keeps the session, also on the second-factor screen, keeps an order whose answer was lost pending on its `client_id` through a step-up and an `off_chain` answer, never sends it as another account, never resends a cancel, honours `Retry-After`, and resends pending orders when `/v1/status` turns `serving`, except inside a 429's wait, which Retry keeps too; also run by `check/page_e2e.py` | `python3 -I check/page_e2e.py outage-check 1` | every line `PASS` |
| The order form's reference price, accepted prices, available balance and warnings (plan 1zj): `/v1/markets` serves only the public reference, its time and the band's edges, which are the engine's own, never cached; the page shows them for the chosen side, warns before an order outside a market limit, the band or the balance, sends it on "Send anyway", and shows the server's answer | `env=$(check/test_env.sh) && eval "$env"`, then `cargo test -p fbx-api --locked --test http -- markets_ the_prices_markets every_markets_answer && cargo test -p fbx-api --locked --test reference`; `python3 -I check/page_e2e.py order-check` (the full page check in CI runs it too) | exit 0; every line `PASS`, P1-P14 among them |
| The outside price beside the reference and the operator test liquidity note (plan 1zl E2, class B): `/v1/markets` serves the feed's mid with its time and age while rule 3 counts it usable at the answer, also beside a clear's reference, else `null` with the reason `none`, `stale`, `clock` or `unusable`; the page shows the price and its age, counts the age on by its own clock and says not current at 10 s, says each reason in words, and shows the note's one constant only while the mode is certification, never on a mainnet stack | `env=$(check/test_env.sh) && eval "$env"`, then `cargo test -p fbx-api --locked --test http -- markets_outside`; `python3 -I check/page_e2e.py layout-check`; `python3 -I check/page_e2e.py mainnet-check` (the full page checks in CI run both) | exit 0; every line `PASS`, OL1-OL4 and `the_outside_price_shows_and_the_operator_note_does_not_in_mainnet_mode` among them |
| The signed-out page (plan 1zk section 18, class C): what the exchange does, its live reference and outside price from `/v1/markets` alone, an old, missing or unavailable price said to be so, test-money facts only in certification mode, the form in the first screen at 1280x800 and 390x844, contrast in both themes | `python3 -I check/page_e2e.py layout-check`; `python3 -I check/page_e2e.py mainnet-check` | every line `PASS`, FD1-FD8 among them |
| Request signing and host keys | `python3 -I check/fbx_request_selftest.py && check/host_key_selftest.sh` | two `PASS` lines |
| The key page on the try host | `python3 -I check/try_page_selftest.py && python3 -I check/try_page_sync_selftest.py && python3 -I check/try_page.py` | every line `PASS` |
| The pilot's network and custody node, offline, with a real Bitcoin Core; on our mainnet and staging configurations the node never sends a dropped payment again by itself, and does with `walletbroadcast=1`; staging's `wipe.sh` removes nothing while a payment of its wallets has not left | `check/pilot_node.sh` | every line `PASS` |
| The pilot's certification custody instance, offline: its Terraform on mock providers and the plan check on a recorded plan (T.1-T.6); its play's session guard and its testnet4 node play on a throwaway Ubuntu 24.04 host with a real Bitcoin Core, and its pinned AWS CLI (N.1-N.9); and the K and C rows below | `env=$(check/test_env.sh) && eval "$env"`, then `check/pilot_cert.sh` | every line `PASS` |
| The certification play's package step needs no live `snapshot.ubuntu.com` (issue #362): `check/pilot_cert_apt.py` stages its `.deb`, pinned by SHA-256, package and version in `check/pilot_cert_apt_pins.json`, through `check/ci_download.sh` into the slot's tool home as a local repo; a warm cache asks a 503 upstream nothing (A.1), a cold cache with a 503 fails naming the package and status after the bounded retries (A.2), an altered cached `.deb`, other bytes, or another version or package are refused (A.3-A.6), the index is replaced whole (A.7), no tool home is refused (A.8); its apt tasks retry five times, ten seconds apart, a list update trying once per attempt (R.1); the play installs the pinned version with the snapshot blocked (N.9); a play that failed before its disk task reports the failed task (M.1); its test host carries its checkout's `fbx.test-host.root` label (M.2) | `python3 -I check/pilot_cert_apt_selftest.py && python3 -I check/pilot_cert_play_message_selftest.py && python3 -I check/pilot_cert_apt_retries_selftest.py`, also run by `check/pilot_cert.sh` | every line `PASS` |
| The custody overlay on the pilot exchange host: plan 1x's six files plus `compose.pilot-custody.yaml` keep every 1x setting, add both internal listeners and nothing else (the launch terms live in `compose.pilot-terms.yaml` alone, L.3), publish 9443 on the private address and 9444 on loopback alone, and the unit's drop-in merges the seven in order, ending with `$FBX_TERMS_COMPOSE`, and is written or removed before the secrets and the terms reach the host (L.3, K.2, K.3) | `python3 -I check/pilot_custody_compose.py`, also run by `check/pilot_cert.sh` | every line `PASS` |
| The staging stack with the real custody service (plan 1zza): its Compose model for testnet4 and regtest (bitcoind with the filter index on a chain volume a wipe keeps, custody in test mode in the node's namespace, terms and both listeners on the exchange, nothing published off loopback, the cookie on an owner-only tmpfs); `up.sh`, `wipe.sh` and `stop.sh` refuse any project but `fbx-staging` (testnet4) and `fbx-staging-check` (regtest), refuse a missing or foreign ownership marker before any Compose call, refuse a journal past the 24 h limit, and stop on a missing tool; the staging exchange prunes snapshots, and `extend.sh` moves the stop to 168 h only once the journal's newest snapshot record is encoding 5 of its own launch, arming the new timer and checking its calendar before it stops the 24 h one (a failed arm, a failed check or a kill in between leaves a deadline armed), and a restart checks the record again; `staging_safety_selftest.py` keeps the timers, the limits and `wipe.sh`'s balance refusal and `--sweep`; on regtest, `/v1/rails` equals the terms, custody holds the lease, `up` twice keeps the journal, marker and stop timer, `wipe` refuses a funded wallet and sweeps it with a txid, keeps only the chain, and a stopped journal stays stopped with its reason | `python3 -I check/staging_compose.py`, `check/staging_up_selftest.sh`, `python3 -I check/staging_safety_selftest.py`; on server 1 with an fbx-custody checkout, `FBX_CUSTODY_SRC=<checkout> python3 -I check/staging_stack.py`, `... check/staging_house.py` (`house.sh` funds the house, runs one at a time, sends no second funding before the first is credited, and refuses the journey below two withdrawal fees) and `... check/staging_page.py` (the page round trip; on regtest the address step passes only by failing with the known "not supported on this page" text) (server-run, not in CI: no read access to fbx-custody); `python3 -I check/staging_page_selftest.py`, `python3 -I check/staging_testnet4_selftest.py`; on server 1 against the running testnet4 stack, `... check/staging_testnet4_journey.py <evidence folder>` (the owner's journey through the real Funds screens with real testnet4 coins, screenshots and both txids saved; server-run) | every line `PASS`, exit 0 |
| The custody and operator listeners' mutual TLS with the real exchange binary and `deploy/pilot-cert/cert-ca.sh`'s CAs and leaves, and the gate that refuses certification artifacts in mainnet settings, a wallet or a journal (C.1-C.4, C.6-C.8) | `env=$(check/test_env.sh) && eval "$env"`, then `python3 -I check/pilot_custody_tls.py`, also run by `check/pilot_cert.sh` | every line `PASS` |
| The certification-artifact gate on its own, with keys it makes: PEM and DER certificates and keys under any setting, by absolute or relative path, a `_CA`, `_CERT` or `_KEY` file with no key failing closed, and an empty or partial inventory refused | `python3 -I check/cert_artifacts_absent_selftest.py`, also run by `check/pilot_cert.sh` | every line `PASS` |
| The rollout journal and rollback for W4-W10 on a throwaway systemd host (S5.11): each step journals its fixed list's prior state once and, after each run, its result, each line synced with its folder; a rollback after a W4 that failed half way and was rerun, then W5-W10 with W6's real overlay play, leaves every object present before byte for byte as it was, reverts only objects equal to a journaled result, and stops before any change on an object another actor made after a crash, a later edit, a forged or duplicated line, a cut journal, a planted temporary symlink or a refused restart; W6's play writes nothing outside its list (read from the play and `ansible-playbook --list-tasks`); backups go after a verified rollback or `clean` after W10; a `restored` line skips a step only with the host's digest over its prior state, a hand-made one with no time is refused by line and one with a wrong digest is rolled back again; no W step runs once a rollback removed a secret backup; a held host lock and a change made between the rollback's read and its write each stop it with the object untouched; a `systemctl` answer outside fact 28's pairs is refused; the W4 and W10 plays write only objects on their journal or reported lists; another account, the mainnet instance and other steps are refused | `python3 -I check/pilot_cert_rollout_selftest.py`, also run by `check/pilot_cert.sh` | every line `PASS` |
| The custody smoke's judges against recorded answers, each with its break's red line (E.1-E.11); the live run is `python3 -I check/pilot_custody_smoke.py https://pilot.fbatchex.com --reconciliation <file>` in slice 7 | `python3 -I check/pilot_custody_smoke_selftest.py`, also run by `check/pilot_cert.sh` | every line `PASS` |
| M.1, the mainnet node never targeted, judged on spike 17's real read-only answers with a break per rule: the running mainnet instance launched before the window, both volumes keep their one attachment, an hourly mainnet synced measure line with rising blocks, both node alarms `OK`; the W0 baseline judges the 3 h before W0; the live runs are `python3 -I check/mainnet_node_readonly.py --baseline <W0 time>` at W0 and `--since <W0 time>` after W11 | `python3 -I check/mainnet_node_readonly_selftest.py`, also run by `check/pilot_cert.sh` | every line `PASS` |
| T.7, every security group, nested rule and rule resource description under `deploy/` is a literal of at most 255 characters in EC2's set (plan 1zb fact 29; rollout c1-20261126's W1 refusal), with planted breaks | `python3 -I check/sg_descriptions_selftest.py`, also run by `check/pilot_cert.sh` | every line `PASS` |
| T.4b, every role and user in a module's `terraform test` states, with every policy bound to it and each AWS managed policy by its pinned document (`check/fixtures/aws_managed_policies/`), reads no SSM parameter but its own: the cert role reads its passphrase alone and the mainnet node's role `fbx-pilot-custody` reads none (plan 1p section 5), past `AmazonSSMManagedInstanceCore` v2's `ssm:GetParameter` on `*`; judged by pattern containment, not sample ARNs: every Allow of a read must lie, after the explicit denies, inside the role's own parameter, and an Allow with `NotAction`, `NotResource` or a `Condition`, or a deny it cannot prove covers an Allow, fails closed; planted breaks each fail; `--live` (read-only) fails if AWS's default version or document differs from a pin | `python3 -I check/iam_param_reads_selftest.py` (`check/pilot_cert.sh`), `python3 -I check/iam_param_reads.py deploy/aws/terraform/pilot` (`check/pilot_deploy.sh`), `python3 -I check/iam_param_reads.py deploy/pilot/terraform` (`check/pilot_node.sh`); live at W1: `python3 -I check/iam_param_reads.py --live --live-role fbx-pilot-cert-custody deploy/pilot-cert/terraform` (read-only IAM: the deployed role's attached and inline policies must be the module's, no permissions boundary, judged with the same code; its self-test runs on the role's recorded answers of 2026-11-26, which differ and read `hot/*`) | every line `PASS` |
| P.1, plan 1zb's sections 3 and 7 name every resource kind `deploy/pilot-cert/terraform` makes, and `check/pilot_cert_plan.py`'s address list is the module's | `python3 -I check/plan_w1_kinds.py`, also run by `check/pilot_cert.sh` | `PASS P.1` |
| W3, `deploy/pilot-cert/push-custody-image.sh <fbx-custody checkout> <commit>` on fake `aws` and `docker`: another account refused before any call, usage for any other argument count, a missing checkout or a non-commit refused before Docker, the build from a fresh worktree at the commit, no second push of a tag already in ECR, and the printed digest is `describe-images`'s, a malformed one failing; the checkout must be fbx-custody by its `origin`, clean, the commit on `origin/main`; the build carries `org.opencontainers.image.revision=<commit>` and a tag already in ECR is taken only when its image, pulled by digest, has that label; a `describe-images` error other than `ImageNotFoundException` stops it | `bash check/push_custody_image_selftest.sh`, also run by `check/pilot_cert.sh` | every line `PASS` |
| `deploy/aws/push-images.sh <commit> pilot` on fake `aws` and `docker`: an origin not fbx-exchange (or none), a dirty tree or a commit not on `origin/main` is refused before Docker or ECR; the four builds carry `org.opencontainers.image.revision=<commit>` through a Compose file of its own; a tag already in ECR is taken only when its image, pulled by digest, has that label (another commit's, an empty or a short one refused with no push and no image line); a `describe-images` error other than `ImageNotFoundException` stops it | `bash check/push_images_selftest.sh`, also run by `check/pilot_deploy.sh` | every line `PASS` |
| S-1's judge of sysstat's 5 s samples (plan 1zb section 8): a real `sadf -j` recording passes; a gap over 15 s, MemAvailable under 300 MiB, a swap-in, the data volume over 60% at the end, the mount missing from a sample at or after `--sync-start` (the node's start; samples before it need not hold it), another interval, local time, no samples and an OOM line in the kernel log each fail; samples or a kernel log (`journalctl -k -b`, ended by the `fbx-s1-end` marker) that do not run from `--sync-start` to an hour after `--sync-end`, one good sample and an empty kernel log each fail; the live run is `python3 -I check/s1_gate.py s1.json s1-kernel.txt --mount /srv/bitcoin-testnet4 --sync-start <start> --sync-end <tip reached>` at W4 | `python3 -I check/s1_gate_selftest.py`, also run by `check/pilot_cert.sh` | every line `PASS` |
| I.1, a missing Terraform variable fails at once: `deploy/pilot-cert/tf.sh plan` and `deploy/aws/pilot-tf.sh plan -detailed-exitcode` through a shim to the real Terraform with a variable unset and stdin an open pipe exit with "No value for required variable" inside 60 s (issue #203); every plan, apply and destroy carries `-input=false`; every variable without a default is set by the wrapper or listed in the runbook | `check/pilot_cert.sh`, `check/pilot_deploy.sh` (`python3 -I check/runbook_tfvars.py`) | every line `PASS` |
| The certification custody service on the slice 2 test host with Docker, the real custody image by digest, the real exchange on a regtest rail and the node play's node on regtest: the unit starts the image by digest and says `lease held`; the container user reads the passphrase, cookie and client key and nothing else; the passphrase exists only while the service runs; a wrong passphrase fails the start; no secret in argv, environ, `docker inspect` or logs, the journal, the play log, the wallet script's output, the backup folder or `/tmp`; the wallet stages resume and stop as stated, and a resume checks the backup's and the evidence's journaled SHA-256 and recipient and never overwrites a backup, and the backup's folder is synced before its journal line; the `age` backup restores the same ordered addresses in a drill whose datadir is on a `noswap` `tmpfs` (refused on a swappable one while swap is active), with core files off, no private key on a disk-backed path during or after it, and a proof naming the ciphertext copy it restored; that proof stops the custody play after a missing or stale drill (it does not stop a hand-written record); health is zero for each cause; the custody logs ship to the group the page filter reads and only the CloudWatch agent's group reads them; the unlock probe fails on a wrong passphrase and leaves the wallet locked (S5.1-S5.10). It needs the image, so it is not a CI step yet | `docker build -t fbx-custody:<commit> <fbx-custody checkout>`, `env=$(check/test_env.sh) && eval "$env"`, then `FBX_CUSTODY_IMAGE=fbx-custody:<commit> check/pilot_cert_service.sh` | every line `PASS` |
| The pilot node's plan, in the pilot account | `AWS_PROFILE=fbx-pilot deploy/pilot/tf.sh plan`, then `AWS_PROFILE=fbx-pilot deploy/pilot/tf.sh show -json \| python3 -I check/pilot_node_plan.py` | `PASS`, with the resource count |
| The try host | `python3 -I check/try_host_selftest.py`, `deploy/aws/tf.sh plan -detailed-exitcode`, `deploy/aws/play.sh <commit>` twice, then `python3 -I check/try_host.py cert.fbatchex.com <commit>` | `PASS`; plan exit 0; the second play `changed=0`; every line `PASS` |
| The pilot's AWS records deployment and host stack, offline, with a real Kratos, Caddy and a Debian 13 test host, in two parts that CI runs as two jobs side by side (issue #372): `infra` (Terraform, images, wrappers on fake tools, the rollout self-test) and `host` (compose, front, play, the stack's networks, smoke, shellcheck); every network of every host stack has its own range in 10.231.0.0/16, outside Docker's pools and the VPC, and chrony takes commands from the ranges `net` reaches the host through (1.8); on a Debian 13 test host the pilot stack's networks come up with Kratos's made first, as on 2026-12-10, and in ten down and up cycles (N.1), and the unit's next start clears a failed `up`'s networks, never one a container uses, and moves a running stack from the old layout to the new ranges (N.2, issue #380); no argument or `all` runs both | `check/pilot_deploy.sh` (or `check/pilot_deploy.sh infra`, `check/pilot_deploy.sh host`); the AWS proofs are in `docs/pilot-runbook.md` | every line `PASS` |
| The real-money instance's records are isolated from the pilot (plan 1zze, slice 27): `deploy/aws/terraform/production` in its own account and state pins `fbx-production-*` buckets with a COMPLIANCE default of 2557 days, the writer band one day around `RECORD_RETENTION`, no lifecycle rule on either records bucket (and a policy deny on adding one), versioning and replication of every key and delete marker with RTC at 15 minutes; B1 and B2's backup-region bucket locked 35 days, with S3's own delete-marker events feeding an alarm the writer cannot write; B3's daily snapshots of a disk on the production disk key; the host refuses API termination and keeps its disk; the account variable refuses the pilot's and the management account, their caller identity fails the plan, every role trusts only production, every bucket and key policy denies other accounts, no policy names the pilot, and `prevent_destroy` holds for the records, keys, host and B1 policy; alarms sit unarmed (no ALARM, no action) until slice 28 arms them through the wrapper, `verifier_host` (which opens custody) is refused until they are armed and subscribed, both alert topics take only the agent endpoint slice 28 sets, and S3's replication events reach the primary topic; the verifier role reads backup objects and only lock metadata of the primary, as plan 1zzd sets (PD.1-PD.4); `production-tf.sh` refuses pilot and management account callers before any call (PD.5), accepts only its own commands with its own values last, refusing every other argument, Terraform environment variable, CLI config, AWS endpoint override (in the environment or the shared AWS config), `provider_installation` block and module-folder tfvars, running Terraform with no CLI config and a read-only lock file (PD.6), and applies a saved plan only from its own commit, checkout, account, operator inputs and bytes, judged against this checkout's declared addresses, with creates and only the updates `updates-allowed.json` lists, never a delete or replace (PD.7); `production-state-bucket.sh` guards the state (PD.8); `production-preflight.py` passes a valid control and fails closed on each planted wrong setting, one at a time, naming its item, including organization membership, an identity provider, an outside or federated role trust or an `OrganizationAccountAccessRole` session (P12), and #496 tasks that are not key-for-key the spec's canonical ones in a play without `check_mode` or `tags`, or lack a `check/pilot_play.py` row that `main()` runs (P11) (PF.1); `pilot-wipe.sh` refuses any host that does not prove it is the pilot's certification host (both markers regular files saying certification and the instance metadata, read past any proxy, naming the pilot account), before it stops anything (3.10), and the play's refusal of an unmarked host points to the runbook's marking step (3.8) | `check/pilot_deploy.sh infra` (runs `check/production_deploy.sh` and `check/production_preflight_selftest.py`), `check/pilot_deploy.sh host` (`check/pilot_play.py` 3.7, 3.8, 3.10); the AWS proofs are in `docs/pilot-runbook.md`, Production records | every line `PASS` |
| Splitting `check/pilot_deploy.sh` loses nothing (issue #372): every check line is inside one of its parts, `all` runs them all in order, an unknown part exits 2, each part runs in exactly one CI job with the same runner, time limit, setup and cleanup steps, `ci-gate` waits for both jobs, each is decided by its own name, and every change class that runs one runs the other; planted breaks each fail | `python3 -I check/deploy_split.py && python3 -I check/deploy_split_selftest.py` (the `docs` job) | two `PASS` lines |
| A rollout input is computed, not written (continuous deployment): `deploy/aws/rollout/auto_input.py <from> <to> <out>` derives every `expected_*` field with `tasks.py`'s own diff, adds `deploy/aws/pilot-settings.json`, writes a file `input.py` and `tasks.py` accept, and says `AUTO page` (only page files changed) or `AUTO stack`, with one `NOTE <name>: <why>` line per REVIEWED stop (`stack-unit`, `sshd`, `chrony`, `resolver`, any `host-commands:*`), or `PLAN <name>,<name>` with one explanation per name (exit 3) for any BLOCKING stop: record format and any `record-format:*`, launch terms, a wipe the play runs, sign-up other than invited, a changed standing setting, an edited, deleted or non-additive migration, a new setting without a placement rule or a removed one, protected lines, a first backup, any unclassifiable task or class, and any future name; `--accept` is refused as a usage error | `python3 -I check/auto_input_selftest.py` (the `docs` job) | every line `PASS` |
| Plan 1zb build 5's launch terms (gap 1): `deploy/aws/launch-terms.sh` writes plan 1z section 5's file from two Ed25519 public keys, keys rising, its faucet paying USDT alone (`faucet_assets` `["USDT"]`, 16.2 gap 5), 0600, refusing bad or equal keys (L.1); the real binary launches an empty test journal at format 2 with it, its launch carrying that faucet list, starts and restarts with no terms at format 1, and a format-1 journal given terms exits 2 (L.1b, L.2c); on Debian 13 test hosts the play copies the terms 0400 `fbx` only in certification and before `make-secrets.sh` reads nothing it made, refuses a journal launched without terms, differing terms, a format-2 host whose build machine lost the file, and a production play with a file, each before any change, and passes after `pilot-wipe.sh` (L.2, L.6); the real unit under systemd adds `compose.pilot-terms.yaml` only when host.env names it, with and without the custody drop-in, the merged model mounts the file by long syntax, and a missing file stops a real start without making a directory (L.2b); on a wiped host upgraded from `main`, whose old unit restarts itself, a play cut after any task from the phase marker to the terms, then left to restart and rebooted, never starts a journal without its terms and starts nothing between the new unit and the terms in place (L.7); every refusal (terms in production, no invite file, a wide SMTP file, a missing variable, an unknown or other phase, bad custody settings, an unmarked host with state, Docker down) comes from the play's first, read-only import and leaves the host byte-identical (L.8); a build machine terms file replaced mid-play is refused and never reaches the host, which keeps the checked terms and stays stopped (L.10); a first play stopped just after `make-secrets.sh` reruns and installs the terms, which `make-secrets.sh` puts in the same rename as `master_key` (L.9); `launch-terms.sh` refuses when another run made the file between its check and its move (L.1) | `check/pilot_deploy.sh` (L.1, `check/pilot_play.py` for L.2, L.2b, L.6, L.7, L.8, L.9, L.10, and `check/pilot_play_selftest.py` for L.7's reading of a call log the stub is still writing); `check/pilot_cert.sh` (`check/pilot_launch_terms_start.py` for L.1b, L.2c) | every line `PASS` |
| W5 installs the exchange's four TLS files 0400 owned by the owner of `/opt/fbx/state/secrets` and the custody side as plan 1zb section 5's table says, and its gate reads all seven files and names each one at another mode or owner (T5.1, gap 2) | `python3 -I check/pilot_cert_rollout_selftest.py`, also run by `check/pilot_cert.sh` | `PASS T5.1` |
| Each rollout step W4-W10 names every build machine tool it or its callees need (read from their own `command -v` lines, plus `session-manager-plugin` for the cert instance) and stops with exit 1 before any call when one is missing; `rollout.sh <id> preflight` checks them all at once, the tools `rollout.sh` itself calls among them (PF.1, gap 4) | `python3 -I check/pilot_cert_preflight_selftest.py`, also run by `check/pilot_cert.sh` | `PASS PF.1` |
| The pilot's identity resets and smoke cleanup, on a disposable local stack, two runs at once on one Docker | `check/pilot_identity_local_pair.sh` | every line `PASS`: L.1, L.2a, L.2b, L.3, L.4, L.5 in each run, then the pair's `PASS` |

Internal listener client keys are configured with `FBX_CUSTODY_LEAF_KEYS`,
`FBX_OPERATOR_LEAF_KEYS`, and `FBX_VERIFIER_LEAF_KEYS`. Each setting is a
nonempty comma-separated list of 64-digit hexadecimal SHA-256 digests of the
DER-encoded SubjectPublicKeyInfo of an authorized client leaf certificate.
Replace the setting and restart the service to rotate keys.
