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
  stack's own port. The try host does not run Kratos until spec 2.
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
      22["<div style='font-weight: bold'>Shard setup</div><div style='font-size: 70%; margin-top: 0px'>[Container: Rust, psql, mc]</div><div style='font-size: 80%; margin-top:10px'>One-shot jobs: the databases<br />and key-store role, the<br />journal, writer role and<br />bucket, the exchange's bucket<br />user, and in the local stack<br />the Kratos role and database</div>"]
      style 22 fill:#ffffff,stroke:#444444,color:#444444
      23["<div style='font-weight: bold'>Journal database</div><div style='font-size: 70%; margin-top: 0px'>[Container: PostgreSQL 17]</div><div style='font-size: 80%; margin-top:10px'>PostgreSQL: the journal with<br />its lease, and the key store</div>"]
      style 23 fill:#ffffff,stroke:#444444,color:#444444
      24["<div style='font-weight: bold'>Records bucket</div><div style='font-size: 70%; margin-top: 0px'>[Container: S3, MinIO]</div><div style='font-size: 80%; margin-top:10px'>S3 with Object Lock (MinIO in<br />the local stack): segments<br />and snapshots, write-once</div>"]
      style 24 fill:#ffffff,stroke:#444444,color:#444444
      25["<div style='font-weight: bold'>Identity</div><div style='font-size: 70%; margin-top: 0px'>[Container: Ory Kratos]</div><div style='font-size: 80%; margin-top:10px'>Ory Kratos v26.2.0, in the<br />local stack only until spec<br />2: sign-up with a verified<br />email, password and TOTP;<br />headless, on private networks</div>"]
      style 25 fill:#ffffff,stroke:#444444,color:#444444
      26["<div style='font-weight: bold'>Mail sink</div><div style='font-size: 70%; margin-top: 0px'>[Container: Mailpit]</div><div style='font-size: 80%; margin-top:10px'>Mailpit: holds the local<br />stack's emails, such as<br />verification codes, for the<br />developer and the tests</div>"]
      style 26 fill:#ffffff,stroke:#444444,color:#444444
      27["<div style='font-weight: bold'>Clock</div><div style='font-size: 70%; margin-top: 0px'>[Container: chrony]</div><div style='font-size: 80%; margin-top:10px'>chronyd: measures the clock<br />and reports its error; it<br />does not set it</div>"]
      style 27 fill:#ffffff,stroke:#444444,color:#444444
      28["<div style='font-weight: bold'>CI</div><div style='font-size: 70%; margin-top: 0px'>[Container: GitHub Actions]</div><div style='font-size: 80%; margin-top:10px'>Format, lints, tests against<br />real PostgreSQL and MinIO,<br />spec checks, and the Docker<br />smoke</div>"]
      style 28 fill:#ffffff,stroke:#444444,color:#444444
    end

    1-. "<div>Signs up and trades on the<br />web page, or places, modifies<br />and cancels orders with a<br />key; reads history</div><div style='font-size: 70%'>[HTTP, a session or signed requests; TLS at the edge is not built]</div>" .->14
    10-. "<div>Sends signed requests</div><div style='font-size: 70%'>[HTTP; TLS at the edge is not built]</div>" .->14
    14-. "<div>Passes requests on</div><div style='font-size: 70%'>[HTTP on loopback]</div>" .->15
    15-. "<div>Reads keys and history</div><div style='font-size: 70%'>[SQL]</div>" .->23
    15-. "<div>Reads the clock's error<br />before every seal</div><div style='font-size: 70%'>[chronyc]</div>" .->27
    15-. "<div>Fetches the level-1 book for<br />the reference</div><div style='font-size: 70%'>[HTTPS]</div>" .->8
    15-. "<div>Puts segments and snapshots<br />create-only</div><div style='font-size: 70%'>[S3]</div>" .->24
    27-. "<div>Synchronises with</div><div style='font-size: 70%'>[NTP]</div>" .->9
    22-. "<div>Creates the databases, roles<br />and journal</div><div style='font-size: 70%'>[SQL]</div>" .->23
    22-. "<div>Creates the locked bucket and<br />the exchange's user</div><div style='font-size: 70%'>[S3]</div>" .->24
    25-. "<div>Keeps identities and sessions<br />in its own database</div><div style='font-size: 70%'>[SQL]</div>" .->23
    15-. "<div>Proxies sign-up and sign-in<br />under /auth/, and reads an<br />identity's factors</div><div style='font-size: 70%'>[HTTP on identity-admin]</div>" .->25
    25-. "<div>Sends verification codes,<br />never links</div><div style='font-size: 70%'>[SMTP]</div>" .->26
    3-. "<div>Runs once per shard</div><div style='font-size: 70%'>[Docker Compose]</div>" .->22
    3-. "<div>Watches health, the clock and<br />the logs</div><div style='font-size: 70%'>[logs, /v1/markets]</div>" .->15
    4-. "<div>Reads the archived records<br />and checks the chain</div><div style='font-size: 70%'>[S3]</div>" .->24
    12-. "<div>Runs on each push</div><div style='font-size: 70%'>[GitHub Actions]</div>" .->28
    28-. "<div>Builds and tests</div><div style='font-size: 70%'>[cargo, Docker]</div>" .->15
    28-. "<div>Drops each test's database on<br />the throwaway test server, a<br />PostgreSQL like the journal's</div><div style='font-size: 70%'>[SQL]</div>" .->23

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
      end

      14["<div style='font-weight: bold'>Front</div><div style='font-size: 70%; margin-top: 0px'>[Container: Caddy]</div><div style='font-size: 80%; margin-top:10px'>Caddy: the public edge, and<br />the web page's static files;<br />the exchange itself listens<br />on loopback only</div>"]
      style 14 fill:#ffffff,stroke:#444444,color:#444444
      23["<div style='font-weight: bold'>Journal database</div><div style='font-size: 70%; margin-top: 0px'>[Container: PostgreSQL 17]</div><div style='font-size: 80%; margin-top:10px'>PostgreSQL: the journal with<br />its lease, and the key store</div>"]
      style 23 fill:#ffffff,stroke:#444444,color:#444444
      24["<div style='font-weight: bold'>Records bucket</div><div style='font-size: 70%; margin-top: 0px'>[Container: S3, MinIO]</div><div style='font-size: 80%; margin-top:10px'>S3 with Object Lock (MinIO in<br />the local stack): segments<br />and snapshots, write-once</div>"]
      style 24 fill:#ffffff,stroke:#444444,color:#444444
      25["<div style='font-weight: bold'>Identity</div><div style='font-size: 70%; margin-top: 0px'>[Container: Ory Kratos]</div><div style='font-size: 80%; margin-top:10px'>Ory Kratos v26.2.0, in the<br />local stack only until spec<br />2: sign-up with a verified<br />email, password and TOTP;<br />headless, on private networks</div>"]
      style 25 fill:#ffffff,stroke:#444444,color:#444444
      27["<div style='font-weight: bold'>Clock</div><div style='font-size: 70%; margin-top: 0px'>[Container: chrony]</div><div style='font-size: 80%; margin-top:10px'>chronyd: measures the clock<br />and reports its error; it<br />does not set it</div>"]
      style 27 fill:#ffffff,stroke:#444444,color:#444444
    end

    14-. "<div>Passes requests on</div><div style='font-size: 70%'>[HTTP on loopback]</div>" .->16
    16-. "<div>Submits each request in order<br />and drives the seals</div><div style='font-size: 70%'>[Rust]</div>" .->17
    16-. "<div>Reads keys and history</div><div style='font-size: 70%'>[SQL]</div>" .->23
    16-. "<div>Reads the clock's error<br />before every seal</div><div style='font-size: 70%'>[chronyc]</div>" .->27
    16-. "<div>Fetches the level-1 book for<br />the reference</div><div style='font-size: 70%'>[HTTPS]</div>" .->8
    17-. "<div>Clears each batch</div><div style='font-size: 70%'>[Rust]</div>" .->18
    17-. "<div>Builds and chains each record</div><div style='font-size: 70%'>[Rust]</div>" .->19
    17-. "<div>Appends, archives and<br />snapshots</div><div style='font-size: 70%'>[Rust]</div>" .->20
    20-. "<div>Encodes records and segments</div><div style='font-size: 70%'>[Rust]</div>" .->19
    16-. "<div>Reads its timings and the<br />lease range from</div><div style='font-size: 70%'>[Rust]</div>" .->21
    20-. "<div>Reads its statement, bucket<br />and lease bounds from</div><div style='font-size: 70%'>[Rust]</div>" .->21
    20-. "<div>Appends records and renews<br />the lease</div><div style='font-size: 70%'>[SQL]</div>" .->23
    20-. "<div>Puts segments and snapshots<br />create-only</div><div style='font-size: 70%'>[S3]</div>" .->24
    19-. "<div>Uses the order and outcome<br />types</div><div style='font-size: 70%'>[Rust]</div>" .->18
    25-. "<div>Keeps identities and sessions<br />in its own database</div><div style='font-size: 70%'>[SQL]</div>" .->23
    16-. "<div>Proxies sign-up and sign-in<br />under /auth/, and reads an<br />identity's factors</div><div style='font-size: 70%'>[HTTP on identity-admin]</div>" .->25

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

      subgraph 28 ["CI"]
        style 28 fill:#ffffff,stroke:#444444,color:#444444

        29["<div style='font-weight: bold'>fbx-test-db</div><div style='font-size: 70%; margin-top: 0px'>[Component: Rust]</div><div style='font-size: 80%; margin-top:10px'>The tests' databases, each<br />dropped when its test ends,<br />so the test server's data<br />fits in memory</div>"]
        style 29 fill:#ffffff,stroke:#444444,color:#444444
      end

      23["<div style='font-weight: bold'>Journal database</div><div style='font-size: 70%; margin-top: 0px'>[Container: PostgreSQL 17]</div><div style='font-size: 80%; margin-top:10px'>PostgreSQL: the journal with<br />its lease, and the key store</div>"]
      style 23 fill:#ffffff,stroke:#444444,color:#444444
    end

    29-. "<div>Drops each test's database on<br />the throwaway test server, a<br />PostgreSQL like the journal's</div><div style='font-size: 70%'>[SQL]</div>" .->23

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
      23["<div style='font-weight: bold'>Journal database</div><div style='font-size: 70%; margin-top: 0px'>[Container: PostgreSQL 17]</div><div style='font-size: 80%; margin-top:10px'>PostgreSQL: the journal with<br />its lease, and the key store</div>"]
      style 23 fill:#ffffff,stroke:#444444,color:#444444
      24["<div style='font-weight: bold'>Records bucket</div><div style='font-size: 70%; margin-top: 0px'>[Container: S3, MinIO]</div><div style='font-size: 80%; margin-top:10px'>S3 with Object Lock (MinIO in<br />the local stack): segments<br />and snapshots, write-once</div>"]
      style 24 fill:#ffffff,stroke:#444444,color:#444444
      27["<div style='font-weight: bold'>Clock</div><div style='font-size: 70%; margin-top: 0px'>[Container: chrony]</div><div style='font-size: 80%; margin-top:10px'>chronyd: measures the clock<br />and reports its error; it<br />does not set it</div>"]
      style 27 fill:#ffffff,stroke:#444444,color:#444444
    end

    1["<div style='font-weight: bold'>Retail trader</div><div style='font-size: 70%; margin-top: 0px'>[Person]</div><div style='font-size: 80%; margin-top:10px'>Trades BTC/USDT through the<br />signed REST API with test<br />assets</div>"]
    style 1 fill:#ffffff,stroke:#444444,color:#444444
    14["<div style='font-weight: bold'>Front</div><div style='font-size: 70%; margin-top: 0px'>[Container: Caddy]</div><div style='font-size: 80%; margin-top:10px'>Caddy: the public edge, and<br />the web page's static files;<br />the exchange itself listens<br />on loopback only</div>"]
    style 14 fill:#ffffff,stroke:#444444,color:#444444
    23["<div style='font-weight: bold'>Journal database</div><div style='font-size: 70%; margin-top: 0px'>[Container: PostgreSQL 17]</div><div style='font-size: 80%; margin-top:10px'>PostgreSQL: the journal with<br />its lease, and the key store</div>"]
    style 23 fill:#ffffff,stroke:#444444,color:#444444
    24["<div style='font-weight: bold'>Records bucket</div><div style='font-size: 70%; margin-top: 0px'>[Container: S3, MinIO]</div><div style='font-size: 80%; margin-top:10px'>S3 with Object Lock (MinIO in<br />the local stack): segments<br />and snapshots, write-once</div>"]
    style 24 fill:#ffffff,stroke:#444444,color:#444444
    27["<div style='font-weight: bold'>Clock</div><div style='font-size: 70%; margin-top: 0px'>[Container: chrony]</div><div style='font-size: 80%; margin-top:10px'>chronyd: measures the clock<br />and reports its error; it<br />does not set it</div>"]
    style 27 fill:#ffffff,stroke:#444444,color:#444444

    1-. "<div>1. Sends a signed place</div><div style='font-size: 70%'>[HTTP, a session or signed requests; TLS at the edge is not built]</div>" .->14
    14-. "<div>2. Passes it on</div><div style='font-size: 70%'>[HTTP on loopback]</div>" .->16
    16-. "<div>3. Submits it; it joins the<br />open batch</div><div style='font-size: 70%'>[Rust]</div>" .->17
    17-. "<div>4. Appends its record under<br />the lease</div><div style='font-size: 70%'>[Rust]</div>" .->20
    20-. "<div>5. Commits the record</div><div style='font-size: 70%'>[SQL]</div>" .->23
    20-. "<div>6. Archives the segment; only<br />then is the order<br />acknowledged</div><div style='font-size: 70%'>[S3]</div>" .->24
    16-. "<div>7. Reads the clock's error at<br />the scheduled time</div><div style='font-size: 70%'>[chronyc]</div>" .->27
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
  c5["fbx-server"]
  c6["fbx-test-db"]
  c0 --> c1
  c0 --> c2
  c0 --> c3
  c0 --> c4
  c0 --> c5
  c0 -.->|tests| c3
  c0 -.->|tests| c6
  c3 --> c1
  c3 --> c4
  c3 -.->|tests| c2
  c3 -.->|tests| c6
  c4 --> c2
  c5 --> c1
  c5 --> c2
  c5 --> c3
  c5 --> c4
  c5 -.->|tests| c6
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
| Shard setup | Least privilege | the writer role writes only through the journal's functions, and the exchange's bucket user holds one bucket's policy |
| Identity | Private admin API | Kratos binds its ports to its alias kratos-admin on an internal network that only it and the exchange (with the front in its namespace) join |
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
| CI | Container | Format, lints, tests against real PostgreSQL and MinIO, spec checks, and the Docker smoke | Runs every check on every pull request, against real PostgreSQL and MinIO; Fails hard when a tool is missing |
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
<!-- [[[end]]] -->

## Verify

| What | Command | Expected |
| --- | --- | --- |
| Clearing rules ground truth | `python3 check/clearing_cases.py` | every line `PASS`, exit 0 |
| Tie-break never moves the price | `python3 check/fuzz_tie_price.py` | `price changed by the tie-break: 0` |
| Unfilled resting orders never move the price | `python3 check/fuzz_unfilled.py` | `moved the price through step 2: 0` |
| Format, lints, tests (first `env=$(check/test_env.sh) && eval "$env"` (it fails hard if a tool is missing or a service does not start), which starts PostgreSQL 17 and MinIO fresh and in memory, on free ports of this checkout's own, and sets the four `FBX_TEST_*` variables; see `crates/fbx-io/README.md`) | `cargo fmt --all --check && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo test --workspace --locked` | exit 0 |
| Every timing has its spec value, a bucket get and put have their bounds, and every lease-held path's worst gap between two renewals is under the lease for every lease from 15 s to 1 hour; the start's decode (2 s) and each replay chunk of 1,000 records (1 s) are modelled at the unit threshold, and the start's floor gap stays the bucket get's 10.625 s (spec 2, spec 1e) | `cargo test --locked -p fbx-budget` | `16 passed`, exit 0 |
| Every operation on a lease-held path (a request, a seal and catch-up through the service, an archive step, a snapshot, the finals read, a start from a sealed snapshot with its reconcile, a start on an empty journal, a replay with no snapshot) comes right after a lease check at the threshold `fbx-budget` lists for it, in the exact order pinned per path,, the start checks the lease before its trust read, before a snapshot decode and before every replay chunk of 1,000 records, so a replay longer than one chunk renews between chunks (spec 1e), and the archiver renews from the writer's real last renewal both ways (spec 2) | first `env=$(check/test_env.sh) && eval "$env"`, then `cargo test --locked -p fbx-api --test budget` | `11 passed`, exit 0 |
| No timing literal is left outside `fbx-budget`: no `Duration` literal, unit-named constant, duration string or literal lease default in `crates/*/src` (spec 2) | `python3 check/timing_literals.py` | `PASS: every timing in crates/*/src comes from fbx-budget`, exit 0 |
| The literal check itself refuses ten planted timings (each `Duration` constructor, unit-named constants, duration strings, a literal lease default), one after a test module, and a tree without `fbx-budget`, and passes a clean tree and a test module's own timing | `check/timing_literals_selftest.sh` | `PASS: the literal check refuses each of 10 planted timings, one after a test module, and a tree without fbx-budget, and passes a clean tree and a test module's own timing`, exit 0 |
| Test databases live in memory and leave nothing behind: `check/test_env.sh` keeps PostgreSQL's data on a 1 GB tmpfs with no volume, and `check/test_env.sh` run again, `check/test_env.sh stop` and `check/ci_cleanup.sh` leave no database container or volume (#86) | `check/test_db_volume_selftest.sh` (needs Docker and the MinIO binary `test_env.sh` names) | `PASS`, exit 0 |
| Every test drops the database it made (`fbx-test-db`'s guard, also when the test fails), so a full run leaves no `fbx_` database (#86) | `env=$(check/test_env.sh) && eval "$env"`, then `cargo test --locked --workspace`, then `check/test_db_leftovers.sh fbx-pg17-$(printf '%s' "$PWD" \| sha256sum \| cut -c1-16)` | `PASS`, exit 0 |
| Two checkouts can run the tests at once: started together, each gets its own PostgreSQL and MinIO, ports and data; restarting or stopping one leaves the other running, and stop removes them | `check/test_env_parallel.sh` | `PASS: two worktrees started at once get their own PostgreSQL and MinIO, ports and data; restarting or stopping one leaves the other running`, exit 0 |
| Rust gives the Python model's outcome on 2,500 seeded books, and the books are the same under `PYTHONHASHSEED` 0, 1 and 4242 | `cargo test --locked -p fbx-core --test clearing vectors` | `2 passed`, exit 0 |
| The sealed-state commitment `C` matches its five published `fbx-seal-v3` vectors, each naming its book as 40 zero-padded ASCII bytes after the tag; changing any encoded field, the book id or the order of two orders changes it, and a book id outside section 3's grammar (1 to 40 characters of `A-Z`, `0-9` and single hyphens; a NUL would otherwise pad to the same 40 bytes) is refused, in Python and in Rust (spec 1 rule 11, record format 1 sections 3 and 7) | `python3 check/seal_commitment.py && cargo test --locked -p fbx-journal --test commitment` | every line `PASS`; `12 passed`, exit 0 |
| Journal records are canonical JSON lines chained by SHA-256; segments check themselves; the active-chain walk follows recoveries and stops at gaps (spec 1 Records 2, 3, 5); every line carries record format 1 in `fmt`, read and refused by name before its body (record format 1, section 1); the faucet credits exactly format 1's two amounts and a BTC balance is whole lots, refused otherwise when written or read; the launch lists format 1's assets and is followed, in its transaction, by the one book's listing with section 5's terms; every record about the book names it, and a balance names its asset by id and its cause's book or null, BTC before USDT; an outcome journals each fee reserve it gives back as `fee_released`, after the order's expiry, by order id; an outcome carries the error of the clock reading that stamped it, 2^53 - 1 when the clock had none; a snapshot record names encoding 1, 2 or 3 and no other, and a `curves`, `orphaned`, `cancelled`, `queued`, `assets` or `credits` array out of its order is refused; a reject name outside its record's list is refused (a place's, a cancel's and a modify's each have their own, and `account_exists` and `faucet_used` are on none), and an outcome whose fields disagree is refused: a clear with volume 0 or no curve point, a hold with a curve point, and the price, volume and reason each result forbids; an `order_accepted` with a `null` reference, a `no_reference` rejection with a reference, and a cancel's `request_refused` with a reference are refused (record format 1, sections 2, 4 and 8) | `python3 check/journal_lines.py && cargo test --locked -p fbx-journal --test chain` | every line `PASS`; `56 passed`, exit 0 |
| Record format 2's envelope (step 1): the published `format_upgrade` and format-2 `launch` lines parse, re-encode and hash as published, and the chain writes them; `fmt` is 1 or 2, read first; an upgrade with `fmt` 1, a `from_format` other than 1, another asset list or rule version, a rail outside section 2's list or with the wrong minimum or token, operator keys other than two 64-hex keys rising, an account, or not chained from its parent is refused; the walk follows an upgrade into its generation and refuses a record of another format, a recovery keeps its parent's format, a walk from a format-2 checkpoint refuses a format-1 record, and an upgrade from a format-2 tail ends the walk | `cargo test --locked -p fbx-journal --test format2` | `12 passed`, exit 0 |
| Record format 2's lines (step 2): every published line of both format-2 journals parses, re-encodes and hashes as published; in every kind, a missing, extra or wrongly typed field at any depth is refused; section 4's grammars refuse an address of 19 or 129 characters or with `-`, a `tx` of odd length or over 2^20 characters, a block height of -1 or 2^53, an occurrence, attempt or id of 0 or 2^53, a `client_id` of 2^53, an unknown kind, result, reason or feed, a reason text with `broadcast`, an identity with `k` -1, a 63-hex `txid` or a network not its rail's, operator keys or signatures not two, rising and differing, a signed decimal `"-0"`, `"+1"` or `"-01"`, arrays out of order, a user balance of a gas asset, a ledger balance that holds or names the book, a malformed `segment_confirmed`, a record concerning another account than its kind's, and a format-2 kind, balance or `frozen` rejection under `fmt` 1; values at the grammars' edges are taken; only section 3's eight ids are ledgers: under format 2 an `account_opened` starting `ff` and a trading record on a ledger id are refused, while a format-1 account whose random id starts `ff` keeps user records; a format-1 balance of a gas asset is not written; the walk takes the whole upgraded journal and refuses a record naming a rail outside its generation's; amounts reach 2^126 and identity amounts 2^256 - 1, and one past either is refused, whether parsed or built in code, so the writer never writes what replay refuses (Open item 8) | `cargo test --locked -p fbx-journal --test format2_lines` | `9 passed`, exit 0 |
| Operator keys and signatures (record format 2, sections 2 and 4): the published `house_adjusted` verifies under the upgrade's two keys and a body changed after signing does not; custody terms take only keys that are canonical Ed25519 points, so `[2; 32]` (no point) and the identity written as y = p + 1 are refused, also in a published upgrade's line; under such a key, R = identity and S = 0 verify nothing, as RFC 8032's reference code holds | `cargo test --locked -p fbx-journal --test operator_signatures` | `3 passed`, exit 0 |
| Record format 2's line oracle (record format 2, Done-when step 0): the vectors in `crates/fbx-journal/tests/record_lines_format2.json` hold a format-1 journal upgraded by `format_upgrade` with one record of every format-2 kind, the three-record reopening with its blocks, a part-lot BTC balance, a frozen rejection, the faucet's house block and a confirmed outcome, and a format-2 launch; the oracle checks each generation's `fmt`, the launch's and the upgrade's operator keys as canonical Ed25519 points, each kind's fields and grammars (a reconciliation's `heights` by rail and its identities by canonical JSON, each once), rails, tokens, ledger ids, balances under format 2, `segment_confirmed`'s range and order, and verifies `house_adjusted`'s Ed25519 signatures with RFC 8032's reference code, which its self-test checks against RFC 8032's test vectors 1 and 2; it replays the vectors against section 4's keys, bindings, withdrawal state machine, network fees, money moves, conservation per asset, freeze and reconciliation; the self-test refuses 255 planted journals, each by the check that names its breach, and takes 7 that bend no rule, and holds a format-1 account whose random id starts with `ff` a user (a part-paid debt, a house a booked loss takes below zero, a deposit journaled again after a recovery orphaned it, format-1 faucet money carried into format 2, cuts at the format-1 launch, tail and a format-1 snapshot); a format-2 balance takes 2^126 and refuses one more, signed too, and an identity takes 2^256 - 1 and refuses 2^256; a credit, suspense entry or house funding above its asset's ceiling or past the gross-flow cap is refused, and a `deposit_quarantined` whose reason does not hold; a house adjustment above its ceiling is refused; a credit of our asset past 2^126 is refused, and the oracle keeps each asset's gross flow: a deposit, adjustment, withdrawal request or upgrade B past 2^125 is refused, and a fact past 2^126, each asset on its own | `python3 check/journal_lines.py && python3 check/journal_lines_selftest.py` | every line `PASS`, exit 0 |
| Snapshot encoding 3 (record format 1): a second encoder written from `check/snapshot_encoding_3.md` alone makes the committed bytes from the fixed state, refuses 59 planted states (wrong format, assets, terms, keys, types, bounds, enum names, orders, part-lot satoshis, keys that disagree with their values, and states the writer could not make), and takes a valid state after an outcome | `python3 check/snapshot_encoding_3_selftest.py` | `PASS: the fixed state encodes to the committed bytes; 59 planted states refused; 1 other valid state taken`, exit 0 |
| Snapshot encoding 4 (record format 2, Done-when step 0): a second encoder written from `check/snapshot_encoding_4.md` (encoding 3 with the four assets, rails, operator keys, part-lot BTC balances, and the custody and confirmed maps) makes `check/snapshot_encoding_4.hex` from the fixed state; it refuses a state that breaks a rule of the schema or its consistency, conservation per asset (U + S + H + F = B + I - O + J) on the snapshot's own state included; an amount above 2^64 - 1 is a tag-2 bignum with no leading zero byte, up to 2^126, an identity's amount goes up to 2^256 - 1, and `flow` holds each asset's gross flow, at least B + I + O + |J| of the state; the self-test checks the bytes of 2^64 - 1, 2^64 and 2^126, refuses 2^126 + 1, refuses 136 planted states, 82 of them by the rule they break, and takes 8 other valid states, a quarantined transfer claiming 2^200 among them | `python3 check/snapshot_encoding_4.py && python3 check/snapshot_encoding_4_selftest.py` | two `PASS` lines, exit 0, and an unchanged `check/snapshot_encoding_4.hex` |
| The Rust snapshot encoder makes exactly `check/snapshot_encoding_3.hex` from the oracle's state and the Rust decoder reads those bytes back to that state; the decoder refuses, by name, bytes that are not the encoding's canonical form or do not decode, an object whose assets, terms, record format, own format or rule version are not the journal's, a sealed object whose copies of the sealed batch, frozen reference or an order's batch disagree or whose `placed` is not the answers, and an object naming another record's position or hash; every enum value has one name that round-trips and the rejection names are the records' (record format 1, section 8); replay refuses an upgrade or a recovery into a generation the journal already used, also after a snapshot (record format 2, step 1); format 2's conservation check holds format 1's money as the baseline, refuses a satoshi more or less than B + J and a house drawn without a user credited, and format 2 does not start while an account holds a ledger id (step 3a); format 2 does not start while the baseline B of an asset, summed over accounts and the fee account, is past the 2^125 gross-flow cap, and starts at exactly 2^125; a deposit above its ceiling, or past the gross-flow cap, is quarantined, and an adjustment past the cap refused | `cargo test --locked -p fbx-server --lib` | `20 passed`, exit 0 |
| The journal database enforces the lease and the chain itself: the writer role writes only through its functions, an old writer is fenced even on its own connection, a takeover waits for in-flight writers and ends any that hold the lease too long, segments are defined once from their rows, a statement on a connection that stops answering fails within 2.5 s, install refuses a writer role it did not make before any migration, an install that fails part-way leaves no role (spec 1 Records 3), and it refuses a line without record format 1, an envelope not spelled canonically, a malformed account, an account on a launch, an impossible time or a non-integral `seq` (record format 1, section 9); under record format 2 (step 1) it takes `fmt` 1 or 2, one per generation, a `format_upgrade` only from the format-1 tail, and an upgrade or a recovery only into a generation never used, and it lists the generations it holds, and section 4's kinds only in format 2 | start PostgreSQL 17 as in `crates/fbx-io/README.md`, then `FBX_TEST_DATABASE_URL=postgres://postgres:fbxtest@127.0.0.1:55432/postgres cargo test --locked -p fbx-io --test db` | `35 passed`, exit 0 |
| Segments go to a write-once bucket once, with S3 checking their SHA-256; other bytes under a taken key are an integrity breach; a locked segment cannot be deleted; the acknowledged records are the unbroken run in the bucket, a crash between defining and uploading loses and forks nothing, and a backlog across a recovery archives one generation per segment (spec 1 Records 3) | start PostgreSQL 17 and MinIO as in `crates/fbx-io/README.md`, then `cargo test --locked -p fbx-io --test archive` with the four `FBX_TEST_*` variables set | `7 passed`, exit 0 |
| The reference price is the last clearing price under 10 minutes old, else a Coinbase mid under 10 seconds old and at most 1 second ahead, else none; Coinbase's level-1 book reads to the mid of its best bid and ask rounded down to the tick, dated by the book's own time, and a book in an auction, missing a side, crossed or at zero gives no quote while an unreadable one is an error; a fetched quote replaces the held one only if it passes those checks (spec 1 rule 3) | `cargo test --locked -p fbx-api --test reference` | `9 passed`, exit 0 |
| The service drives the writer on a clock: seals on the UTC schedule with each outcome right after, acknowledges writes only once archived, refuses orders but takes cancels in a clock fault and skips its seals, journals a clock sample every minute, goes into a records outage after 5 seconds unarchived and comes back with the bucket, snapshots on the hour; journals every missed seal with the reason that held when it fell (late, clock, records, restart; a time that fell while the writer was down is skipped, not sealed late), takes only rule 1's intervals in whole microseconds, resumes after a recovery never at or before the last scheduled time, stamps the records of one step or request in order while a bad reading in a fault dates nothing after it, clamps a clock sample to what the journal holds, decides each seal on a clock reading taken for it, follows real time through a clock fault and waits for a trusted clock at the start (a journal launched on an untrusted clock is scheduled from the first trusted reading, at launch and after a restart), decides a request on the reading taken after the seal it triggers (a fault or outage that began during the seal refuses it; the price just cleared is its reference; that outcome is in the bucket before the request returns, a request whose archive stalls past 5 s is refused, and one whose archive outlasts the next scheduled time waits for that batch), resumes after a recovery stamped ahead of the restart from the recovery's time, starts without a records outage when it settles a batch sealed before a restart, judges the reference on the trusted time while the clock is in a fault, takes no snapshot on a bad clock, keeps a changed interval's own schedule, catches up a thousand missed times a step and refuses requests until done, seals a passed time before taking a request but takes a cancel even mid catch-up, starts in a records outage over a backlog an earlier writer left, ends a records outage when its oldest record is put, not when the archive call returns, stamps a faulty clock's time no record can hold at its trusted estimate and calls that clock a fault everywhere, judges a seal's reference at the seal's recorded time, keeps its lease through a bucket outage, and names archive and snapshot failures (spec 1 rules 1, 3 and 4, Records 3, 6 and 7) | first `env=$(check/test_env.sh) && eval "$env"`, then `cargo test --locked -p fbx-api --test service` | `55 passed`, exit 0 |
| Every CI job runs on the self-hosted fleet (`[self-hosted, fbx-heavy]`), uses no `setup-*` or cache action, and pins each action to a commit and each image to a digest; the check refuses 22 planted workflows and actions; CI provisions uv, Python with hash-checked packages and MinIO, and cleans up after a cancelled run (spec 1f) | `python3 check/ci_jobs.py && python3 check/ci_jobs_selftest.py` | two `PASS` lines, exit 0 |
| The stack waits for the real PostgreSQL server: its health check probes TCP on 127.0.0.1, and on the pinned image the first server to answer over TCP is the real one, by process id, never the first-boot init server (spec 1g) | `python3 check/pg_ready.py` (needs Docker) | two `PASS` lines, exit 0 |
| This README is current, and the model and RACI cover every crate, Compose service and CI job (fbx-common spec 2) | `python3 check/repodocs.py check` | last line starts `PASS`, exit 0 |
| One version of each crate (except the named `syn` skip), allowed licences, known sources | `cargo deny check` | `advisories ok, bans ok, licenses ok, sources ok` |
| Signed requests: the two published vectors sign and verify; each target, header, generation, timestamp and signature refusal gets its code; a correct request names its key and nonce (spec 1 rule 15; `crates/fbx-api/src/signing.rs`) | `cargo test --locked -p fbx-api --test signing` | `3 passed`, exit 0 |
| The HTTP API over the service: a signed place answers with its record's watermark once archived; modify, cancel and cancel-all answer as the engine does; a bad signature, a replayed nonce and a revoked key are refused; a read key cannot trade and a key works only from its address ranges; 20 requests a second per account; history pages without gaps, across a region-loss recovery, with no next at its end; an answer waiting on a cut bucket gets records_unavailable_pending and new requests records_unavailable; a stopped writer answers stopped, however long after; every request is answered within 6 s while the service loop is wedged (a write pending, a read unavailable); a read waiting when records go out is unavailable, not pending; markets passes the same gate and states the acknowledged position from the start; a target the grammar refuses gets the error shape; the history and recovery queries read their indexes; a chunked body is refused; an op is refused until ops are journaled; one address unit (an IPv4 address or an IPv6 /64) gets 100 requests a second before any key lookup, and the buckets hold at most 100,000 addresses; behind the front or the load balancer the client is the hop's last forwarded entry, with its own bucket and ranges; a generation no recovery explains is refused as range; an order id that is a number out of range is refused as range; a key store or API journal that stops answering is unavailable within 2.5 s, the server's lookup bound, and the bound is a setting the other tests set to a minute (spec 1d); a history page or refusal decided while the lease held is not released after it lapses; an open gate answers stopped once the writer's lease has run out, however fresh the loop's beat; a key prints no secret; a signed-in page makes (outside production; 403 `environment` in production), lists and revokes its own account's keys and clears their remembered addresses, never another account's, each write only with the session's token and the page's origin; after a region-loss recovery every active key is suspended before the generation is served and signs again once its account confirms it (409 `state` for a key not suspended), a revoked key stays revoked, the sweep runs once per generation and before the start serves, so a key made after it is never swept, a confirm from before a later recovery changes nothing, another account cannot confirm a key, a start with no recovery suspends nothing, and a server whose writer has stopped writes no key; a key without ranges is served from its first 64 address units (an IPv6 /64 is one) and refused 403 `address` from a 65th, and a request refused before admission remembers nothing; errors carry no internal detail; markets needs no key and states the fee; without the faucet setting there is no faucet route; a write the journal refuses stops the API, naming the database's reason (spec 1 rule 15); a faucet claim whose open the service refuses is never queued, and its day is the UTC day, turning at midnight (record format 1, section 4; spec 1b, section 1); markets carries the journal's listing as `book_listed` (`book`, `tick`, `lot`, `max_lots`; spec 1 part 2) | first `env=$(check/test_env.sh) && eval "$env"`, then `cargo test --locked -p fbx-api --test http --lib` | `73 passed` and `6 passed`, exit 0 |
| Kratos sessions on `/v1` (spec 1 part 2, identity item 4 and "Opening an account"), against a stub `whoami`: a first AAL2 session opens its account once, also when eight first sessions race and when provisioning is cut after its row or after the open; `GET /v1/session` gives the account and the CSRF token, the HMAC of the session id, with `no-store` and no CORS; a session must be active, verified and AAL2 (else 401 `session` or 403 `aal`) and opens nothing otherwise; a session's write needs its own token and the page's `Origin` (else 403 `csrf`); the previous CSRF key holds until its day ends; a first session with the bucket cut answers 503 `opening` and opens once it is back; an account already journaled is not used before its record is archived; an odd Kratos answer is 503 `unavailable`; one address gets its hundred before Kratos is asked and one account twenty a second over its keys and sessions, on a still clock; a slow Kratos with the bucket cut answers within the sign-in bound; an open account costs no identity write; a stopped writer answers stopped; one open is in flight per identity, held by the open itself until it ends, and a request for an identity being opened answers before any database work; racing inserts meet at a lock and settle on one account | first `env=$(check/test_env.sh) && eval "$env"`, then `cargo test --locked -p fbx-api --test http -- session csrf provisioning bucket_is_cut already_journaled not_a_session hundred keys_and_sessions sign_in_bound no_identity_write writer_stops answer_opening_at_once racing_inserts held_in_its_insert retry_after_the_sign_in` | `22 passed`, exit 0 |
| chrony's tracking line becomes the clock's health: the offset is the clock minus UTC, the error bound is the offset plus root dispersion plus half the root delay, an unsynchronised chrony, and one announcing a leap second, is a fault that claims no error bound, a line chrony would not write is refused, and a reading older than its limit from the start of its read, a failed read and an unsynchronised reading are faults that claim no error bound; a clock fed by chronyc reads it when checked, and a failed read there is a fault at once; a reading from an older read never replaces a newer one, and a failed read keeps the last offset; the 500 ms read bound holds over an injected reader under a paused clock: a read inside it is a reading and one past it is unavailable, with no real time passing; a chronyc-fed clock holds the read bound it is given, so the wiring tests set one the box's load cannot reach (spec 1 Records 7, spec 1d) | `cargo test --locked -p fbx-api --test chrony` | `18 passed`, exit 0 |
| Coinbase's level-1 book is fetched over verified TLS: a trusted server is read; an untrusted one (by the system roots or by the roots given), one whose certificate names another host, plain HTTP, an error status, a body over 64 KiB and a body that is not a book are refused, and a book in an auction is read as no quote (spec 1 rule 3) | `cargo test --locked -p fbx-api --test coinbase` | `8 passed`, exit 0 |
| The `fbx-exchange` binary run as deployed: it seals each second with the feed's mid as the reference, skips nothing for the clock or records on a synced clock, journals nothing and takes no lease until chrony is trusted (at a launch, past its lease time, at a restart, and while a leap second is announced), draws its own generation and refuses one given, journals a hung chrony, and a leap second chrony announces, as a fault and seals again after it, exits naming the cause when its writer loses the database or its key store connection is lost, refuses a lease under 15 s or over an hour, takes no lease and writes nothing when it cannot listen, keeps its journal session through a read past the writer role's 2 s bound, serves the faucet locally and in certification and not in production, keeps sealing while its chronyc answers slowly, journals a silent bucket as a records outage, stops a start whose bucket body trickles, names a locked keys database, stops when trust is lost while the lease is taken, and refuses plain HTTP off loopback, a chronyc that cannot run or gives no line in 10 s, a database that does not answer or falls silent after its handshake, and settings that are unusable, empty, not Unicode or missing; `fbx-exchange install` makes the journal, writer role and Object Lock bucket (compliance, for the days given) the server runs on; a second install applies a migration it lacks and a new writer password; a writer role it did not make, an existing bucket kept for other days, a bucket it cannot read, a path-style flag other than 0 or 1 and production retention under 7 years are refused, a role it did not make before any migration; a failure part-way leaves no role; a bucket it made without retention is finished; `fbx-exchange check-feed` prints one quote from a trusted feed, exits 2 on a quote that fails rule 3's age checks and 3 on a book that gives no quote, and names the certificate fault of an untrusted feed; `fbx-exchange key create` makes an active key outside production and prints its secret once, on standard output, and `key revoke` ends one; both are refused in production, and a bad argument is refused by name, before either connects; a read key cannot trade, a ranged key works only from its range, and a key's first faucet claim opens its account once (spec 1b, section 1) ; `fbx-exchange check-records` walks the archive to every acknowledged position and fails on a position not in it, a gap, a segment off the chain or two launch segments, and exits 2 without its bucket setting (spec 1b section 4) | first `env=$(check/test_env.sh) && eval "$env"`, then `cargo test --locked -p fbx-api --test binary --bin fbx-exchange` | `52 passed` and `4 passed`, exit 0 |
| The image runs as deployed, locally (certification and production run on AWS later): Docker Compose builds the server (as `local`, the developer and PR environment, its generation drawn at launch), PostgreSQL, MinIO and its client from their last source releases, chrony, and a Caddy front with no capabilities, on digest-pinned bases with every Debian package from one snapshot.debian.org date (`x-debian-snapshot` in `deploy/compose.yaml`); chrony takes only monitoring commands over the network and is on a network only the exchange shares (the front shares the exchange's network namespace, because the server serves plain HTTP on loopback alone); each secret is owner-only, make-secrets refuses root and never completes a partial directory, and each service gets only its own (the exchange has no journal owner, superuser or storage root, and mounts only its master key, read-only); the database setup makes the keys role in one transaction and keeps the identity database its own; only the writer can connect to journal and only the keys role can connect to identity among non-superusers, and a new role has neither CONNECT nor TEMPORARY on either; `install` sets the shard up; the bucket keeps every object in compliance mode, so even the storage root cannot delete a version, and the exchange's storage user can use the journal bucket alone, even after a second setup over a broader policy; `check-feed` reads the live Coinbase level-1 book over verified TLS inside the image and says whether the quote passes rule 3's age checks on the host's clock; the image's chronyc reads the chrony container; then, on a fixed trusted chrony line (`check/fixtures/trusted-chronyc`), the front answers, the server seals and archives, and the local stack has the faucet. The smoke does not prove a live clock is trusted: that is the AWS certification environment's job (timing phase 1c). A failing run's logs are shown with secrets redacted (needs Docker and internet) | `check/docker_smoke.sh`, as a user other than root (it sets `FBX_UID`, `FBX_GID` and the rest itself) | eight `PASS` lines, exit 0 |
| The `/auth/` proxy (spec 1 part 2, identity items 2 and 3), against a stub Kratos: only the assurance table's routes reach Kratos, everything else is 404; a flow body that is not a JSON object is 400 `body` and reaches nothing; a body is forwarded as the proxy's own re-serialised bytes, with every cookie and nothing else, and only Kratos's content type and cookies come back, with `no-store` on every answer; raw paths with `..`, `%2F`, `//`, a trailing slash, upper case, HEAD or OPTIONS are 404; sign-up and sign-in flows need no session and make no other call; an AAL1 session that must step up gets 403 `aal` with an AAL2 flow and its cookie; a settings submission names password, profile or totp and only that method's fields, in lower case, or is 400 `body`; AAL1 may only add a first TOTP, and not once the identity holds an account; AAL2 may change settings but no second factor is removed until spec 3; a settings submission reaches Kratos with its `flow` alone; bare `/auth` paths are the proxy's 404; under a paused clock over an in-memory Kratos, an answer inside `KRATOS_BOUND` comes back, and a silent Kratos, a stalled body and three calls that together outlast the bound are 503 at the bound, within the answer wait; over HTTP, a silent Kratos is 503; the binary serves `/auth/` only with both Kratos URLs | `cargo test --locked -p fbx-api --test auth` | `25 passed`, exit 0 |
| The before-sign-in limits on the `/auth/` proxy (spec 1i), against an in-memory Kratos under a paused clock: five wrong passwords sent at once all reach Kratos and the sixth waits out the minute, for an email that exists and one that does not, whatever its case; only Kratos's wrong-password and wrong-code answers count; a client that goes away and a call Kratos never answers still count; the password step remembers the identity from a 200, or by one admin lookup on a 422 (503 if it finds none or two), for the Kratos session's lifespan, which `deploy/kratos/kratos.yml` states; five wrong codes lock the identity out until Kratos ends its sessions, the delete retried every `KRATOS_BOUND`; a login body names one method and only its fields; 60 logins a minute per /64 and 600 per /48, 10 registrations or verifications per /64 and 100 per /48; full tables evict no live entry and refuse new ones | `cargo test --locked -p fbx-api --test sign_in` | `20 passed`, exit 0 |
| Kratos in the local stack, driven through the front and the exchange's `/auth/` proxy, does what spec 1 part 2 says (identity items 2, 3 and 7): the proxy refuses a form body (400 `body`) and has no admin, health, recovery or API-flow route (404); an AAL1 session cannot change the password; a removal that names no method is 400 `body` and removing the only second factor is 403 `aal`, the factor stays and the next sign-in reaches AAL2 with it; an AAL1 session signs out too; Kratos v26.2.0 and Mailpit by digest; Kratos joins only two internal networks, and binds its ports on `identity-admin`, which only it, the exchange and the front in its namespace reach, so they do not open from its store network; make-secrets writes its cookie secret and the committed config holds none; of every non-superuser role only `kratos` may connect to its database or make temporary objects there; a registration gives no session; the verification email carries a code and no link; a login before verification is 403 `session_verified_address_required` with a verification flow and a fresh code; a wrong password is 4000006 for that identity and an unknown email alike; a verification flow lives 45 minutes and its code verifies; the session cookie is HttpOnly, SameSite=Lax, host-only and, on one machine, without Secure; TOTP enrolment, the 422 step-up, the proxy's 403 `aal` with an AAL2 flow at AAL1 that then completes the sign-in, and that AAL2 session's `GET /v1/session` opening its account and giving its CSRF token, a write without the token 403 `csrf`, and with it the faucet crediting 10,000 USDT and 0.1 BTC, a wrong code's 4000008, the AAL2 login, a session that outlives a Kratos restart and dies when the stack's cookie secret is replaced, and logout (needs Docker) | `python3 -I check/kratos_flows.py` | 23 `PASS` lines, exit 0 |
| The web page's first phase in a real browser (spec 1h): sign up, sending one registration and one emailed code, sign in and TOTP enrolment, the secret shown as text only; sign out ends the session, and going back to a Trading page left before it shows Sign in; password with TOTP signs in again; the faucet, a GTC buy shown with its seq and its cancel releasing the reserve; a buy met by a second account's sell (through an API key) shows its fill, price, size and fee with no write by the page; a reload reads the whole history again from `opened`; refused amounts send nothing; three lost places (resting, filled, rejected) found through their client ids, a new order refused while one is unknown, the retry resending the same id; a drawn id the history holds is drawn again; a redirect to another origin is not followed; an `off_chain` answer rereads session, balance, open orders and history from `opened`; a 429 doubles the polling interval until a whole refresh succeeds; a double click sends one write; a history read in flight at sign-out never reaches the next account to sign in; a session read in flight at sign-out never gives the next account the old CSRF token; writes with no token, a wrong token or a wrong `Origin` are 403 `csrf`, and a cancel is retried once after a definite 403 `csrf`, never after a lost answer; Kratos's messages and history fields carrying markup are shown as text; a failed and a lost sign-out; a registration without `continue_with` still verifies; a sign-in before the email is verified uses Kratos's own verification flow and its one new code; every request stays on the page's origin; the page's files carry its three headers and every signed-in answer is `no-store`; the API keys section: a key made on the page shows its secret once, as text, never in storage, cookies, the address, a request's URL or the console, trades, is listed with its remembered address, has its addresses cleared and is revoked; a create the server made but whose answer was lost is sent once; every key write carries the session's token; key fields carrying markup are text and a key id that is not 32 hex digits is never shown or sent; a 403 `environment` says keys are not offered; a suspended key is confirmed; a create in flight at sign-out never reaches the next account, and neither does a key list in flight when a 401 ends the session; a key made during the screen's first read keeps its secret; a ranges field with an empty entry sends nothing; the amount table. Playwright 1.64.1 runs Chromium in its image by digest, against a fixed-price feed, with the page's origin forwarded into its container (needs Docker) | `python3 -I check/page_e2e.py` | 31 `PASS` lines, exit 0 |
| When a page wait times out, the page check prints why before it fails (#94): every request still unanswered, unfinished or failed, whatever its age, then the latest 12 with their status and time, the page's status line, the fetch hook's state and the last 10 console lines, with query strings dropped and long tokens redacted | `python3 -I check/page_e2e/waits_selftest.py` | `PASS`, exit 0 |
| The writer's sequence: orders join the open batch, unsealed changes apply at once and sealed ones queue until the outcome, holds and IOC expiry, acceptance checks, fills, cancel-all, faucet; random sequences conserve assets and replay identically; a recorded outcome applies without clearing again; the trading fee: buys reserve it, an aggressive fill pays it once, a passive fill pays nothing, a sell pays at most its proceeds, and USDT is conserved counting the fee account (spec 1 rules 2 to 8, Records 4); BTC counts satoshis (a lot is 10,000) and the faucet gives 10,000,000 (record format 1); a deposit credits any number of satoshis or micro-USDT while a reserve stays whole lots (record format 2, step 4a) | `cargo test --locked -p fbx-core --test engine` | `40 passed`, exit 0 |
| The public curves `D(p)` and `S(p)` at every limit price in a batch (rule 13) | `cargo test --locked -p fbx-core --test clearing curves` | `3 passed`, exit 0 |
| The writer journals every request, seal and outcome in one transaction each; a restart writes the journal again through the same code and refuses any record it would not write (a missing or extra balance); recorded outcomes apply as recorded, tie rotation included, and a sealed batch with no outcome record gets its outcome once; queued requests get their final answers; a write reports the record it created and a retry the same one; a dropped call or a lost lease stops the writer; numbers above 2^53 - 1 are refused before the engine; archived records walk back to the journal; each fill record carries its fee and a restart rebuilds the fee account; a snapshot of the whole state goes to the bucket create-only and the journal names it by digest; the same state gives the same bytes, also after a restore; a restart loads the newest named snapshot that matches, passes over and reports one that does not, never uses an unnamed object, and still checks every record after it; replay rebuilds each snapshot record from the state it covers, so a start from the launch checks every snapshot, and the drill check reads every named object; a snapshot record of an older format is kept unchecked and passed over; scheduled times only go forward, and after a region-loss recovery no seal before it is claimed skipped and the schedule resumes from its time; the drill check decodes only snapshots of the current format; a clock sample beyond 2^53 - 1 is refused without stopping; a queued modify is checked against the price its batch just cleared at; a time no record can hold, in a record or a snapshot, is refused and the writer runs on; snapshot format 0 is refused; a restart whose archive check or snapshot search outlasts the lease renews it, and so does a catch-up archive, over defined segments and the tail alike; a seal whose `C` was made for another book is refused on replay, while one made for the journal's own book replays; snapshots are encoding 3: a restart passes over and reports, newest first, a missing object, an object that is not the bytes its record names, and an encoding-1 or encoding-2 record (named as that encoding), and uses the newest that passes (a record naming bytes the writer would not make never survives replay, so those are the only object faults a restart can meet; the decoder's own refusals are under `--lib`); a snapshot record whose `covers` is not the record before it is refused on replay for every encoding, and one of an encoding that never was is not written; the round trip keeps a sealed batch, the batch positions after a recovery (the restored writer commits to the same `C`), the first scheduled time, rejections, ties and the fee account (spec 1 rules 4, 7 and 15, Records 3, 4 and 6; record format 1 sections 7 and 8); a format-2 writer launches an empty journal at format 2, or moves a format-1 journal to format 2 with one `format_upgrade` before anything else, an upgrade after a snapshot restore or between a seal and its outcome replays, and the upgrade commits in a transaction of its own (record format 2, step 1); after the upgrade the writer writes format 2's balance, with `held`, and replays it (step 2); under format 2 the faucet draws on the houses, answers `faucet_empty` and writes nothing when they cannot cover the claim, and writes the houses' balances after the claimant's; a `house_adjusted` is taken only signed by both of the generation's operator keys, on a nonce never used, with a sign its reason allows and a `seed` only without rails, and a refusal writes nothing and leaves the writer running; the upgrade carries format 1's money as the baseline B, starts the houses empty and is refused while an account holds a ledger id; every format-2 transaction, written or replayed, conserves each asset (step 3a); an account's ask for a deposit address queues it once, `address` binds it once with `deposit_address` and a repeat answers the first record, never to a house address or another account's; a transfer is journaled by where it went: credited to a bound address at its rail's minimum or above, suspense below it or to an address bound to nobody, the house's at a house address, foreign for a token none of ours, each with its balance and its money counted in I; a repeat answers the first record, and the same transfer in another block while live, or on another network, is refused; a credit, suspense entry or house funding above its asset's ceiling (21 M BTC, 10^12 USDT, 10^9 ETH, 10^12 TRX) is journaled as `deposit_quarantined`, moving no money, and one at the ceiling is credited; a repeat after a restart answers the first record; a house adjustment above its ceiling is refused, writing nothing (step 4b, Number limits); the queue is not journaled, and the bindings and deposits replay (step 4a); a USDT balance past 2^64 from deposits at the ceiling and 20 ETH at the house are journaled with their balances, and a foreign token claiming 10^24 units is journaled, all replaying (Open item 8) | start PostgreSQL 17 and MinIO as in `crates/fbx-io/README.md`, then `cargo test --locked -p fbx-server --test writer` with the four `FBX_TEST_*` variables set | `76 passed`, exit 0 |
| A lint stops a plain local build, not only CI | `python3 check/lints_deny.py` | exit 0, last line starts `PASS` |
| `check/fbx_request.py` signs a request as the server checks it: both published vectors, and it refuses a key file others can read (spec 1b, section 3) | `python3 -I check/fbx_request_selftest.py` | the `PASS` line, exit 0 |
| `deploy/aws/host-key.sh` pins a new try host's SSH key only from the key its EC2 console printed: it waits out a booting host and a failed console call under one deadline, which holds even when a scan, a relayed scan or a console call hangs; it reads the console in the region it is given, refuses another key, fails by name when no key comes (naming a console call that keeps failing, and only then), and checks a pinned host without the console (spec 1b, setup) | `check/host_key_selftest.sh` | the `PASS` line, exit 0 |
| `check/try_host.py` counts timesyncd as off when it is not active and is masked, disabled or removed (`not-found`) | `python3 -I check/try_host_selftest.py` | the `PASS` line, exit 0 |
| The AWS try host's cloud matches its Terraform (spec 1b, section 2; needs the one-time setup there) | `deploy/aws/tf.sh plan -detailed-exitcode` | exit 0 |
| The try host matches its playbook: a second real run changes nothing | `deploy/aws/play.sh <commit>`, twice | the second ends `changed=0`, exit 0 |
| The live try host is what spec 1b says: verified TLS, restarts, provenance, image digests, certification settings, the clock under 1 ms on the endpoint alone, seals a minute apart, a real two-account trade with each side's amounts, access, privileges and no leaked secret | `python3 -I check/try_host.py cert.fbatchex.com <commit>` | ten `PASS` lines, exit 0 |

CI (`.github/workflows/ci.yml`) runs all of these except the three try host rows, which need AWS and SSH and are run by the operator, with PostgreSQL 17 as a service and MinIO built from its last release, plus
cargo-hack, cargo-udeps and cargo-audit on every pull request.
