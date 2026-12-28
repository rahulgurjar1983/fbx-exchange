workspace "fbx-exchange" "A frequent batch auction exchange: matching, API, records and deploy" {
    properties {
        "structurizr.inspection.model.softwaresystem.documentation" "ignore"
        "structurizr.inspection.model.softwaresystem.decisions" "ignore"
    }
    configuration {
        scope softwaresystem
    }
    model {
        trader = person "Retail trader" "Trades BTC/USDT through the signed REST API with test assets"
        maker = person "Market maker" "Quotes both sides through fbx-ccxt or its own client"
        operator = person "Operator" "Runs the venue: sets up each shard, watches health and the clock, answers pages"
        auditor = person "Auditor" "Checks the records: the hash chain, the seals and the outcomes, from the bucket alone"
        owner = person "Owner" "Rahul: sets direction, approves specs, reviews each milestone"
        builder = person "Builder" "Claude Code: writes the specs, tests and code, and runs the checks"
        reviewer = person "Reviewer" "Codex or DeepSeek: reviews every push adversarially, read-only"

        coinbase = softwareSystem "Coinbase" "Public BTC-USDT level-1 order book, the reference price when no batch has cleared lately" "External"
        timesource = softwareSystem "Time source" "Amazon Time Sync over NTP in AWS; the public NTP pool in the local stack" "External"
        ccxt = softwareSystem "fbx-ccxt" "The Python ccxt package for this exchange, and a sample maker bot" "External"
        common = softwareSystem "fbx-common" "Shared crates and tools; this repo copies its repodocs tool from there" "External"
        github = softwareSystem "GitHub" "Hosts the repo, its pull requests and CI" "External"

        exchange = softwareSystem "fbx-exchange" "One market per shard, cleared in sealed batches on a fixed clock, with write-once records" {
            front = container "Front" "Caddy: the public edge, and the web page's static files; the exchange itself listens on loopback only" "Caddy" {
                properties {
                    "compose" "front, net"
                    "patterns" "Reverse proxy at the edge: only the front faces the network, so the server binds loopback; Namespace holder: on the AWS try host a container that only sleeps (net) owns the network namespace the front and server share, as a Kubernetes pod's pause container does, so a restarted server rejoins it"
                }
            }
            server = container "Exchange server" "The fbx-exchange binary: API, service loop, writer, clock and feed" "Rust, tokio, hyper" {
                properties {
                    "compose" "exchange"
                }
                api = component "fbx-api" "Signed HTTP API, keys, the service loop that seals on the clock, the chrony reader and the Coinbase feed" "Rust" {
                    properties {
                        "crate" "fbx-api"
                        "patterns" "Acknowledge after archive: a write's reply waits until its record is in the bucket; Watchdog gate: every request is answered within 6 s even if the loop wedges; Trusted clock: nothing is written until chrony is trusted, and chrony is read before every seal"
                    }
                }
                writer = component "fbx-server" "The writer: one sequence through the engine, the journal, the database and the bucket; replay and snapshots" "Rust" {
                    properties {
                        "crate" "fbx-server"
                        "patterns" "Single writer with a lease and fencing: one writer per shard, and an old writer's appends are refused by epoch; Event sourcing: the journal is the state, and replay or a snapshot rebuilds it"
                    }
                }
                core = component "fbx-core" "The matching core: clearing price, allocation and tie rotation" "Rust" {
                    properties {
                        "crate" "fbx-core"
                        "patterns" "Frequent batch auction: orders in a batch clear together at one price, so speed within a batch wins nothing; Sans-I/O core: no I/O and no clock, so time, the schedule and the reference come in as inputs and replay is exact; Deterministic core: the same inputs give the same outcome, checked against a Python model"
                    }
                }
                journal = component "fbx-journal" "Records, the hash chain, the sealed-state commitment and segments" "Rust" {
                    properties {
                        "crate" "fbx-journal"
                        "patterns" "Hash chain: each record carries the previous one's hash, so a change shows; Commitment: each seal commits to the sealed orders before the outcome"
                    }
                }
                io = component "fbx-io" "PostgreSQL journal with the lease, the archive to the bucket, and the store" "Rust" {
                    properties {
                        "crate" "fbx-io"
                        "patterns" "Write-once archive (S3 Object Lock): segments are put create-only and kept for the retention period; Bounded calls: every statement and bucket call has a limit"
                    }
                }
                budget = component "fbx-budget" "Every timing with its rule, and the model that proves each lease-held path fits in the lease" "Rust" {
                    properties {
                        "crate" "fbx-budget"
                        "patterns" "Timing budget: every timing lives in one table, and a gap model proves each lease-held path's worst gap is under the lease for every allowed lease"
                    }
                }
                verifier = component "fbx-verifier" "The records verifier: walks the active chain, checks the backup segments' bytes, records, hashes, versions and retention, and lists both buckets hourly" "Rust" {
                    properties {
                        "crate" "fbx-verifier"
                        "patterns" "Bounded pages: segment definitions and version listings are read a bounded page at a time; Contiguous advance: the checkpoint moves only through a matching run, and stops at the first gap or mismatch"
                    }
                }
            }
            tool = container "Operator tool" "The fbx-operator command line on an operator's own device: builds a signed pilot record, shows it in plain words, signs it through ssh-agent and submits it; it holds no server setting and never reads a private key" "Rust" {
                opcli = component "fbx-operator" "Drafts each operator-signed pilot record, checks it against the operator's pinned journal, signs it through ssh-agent and posts it to the operator listener" "Rust" {
                    properties {
                        "crate" "fbx-operator"
                        "patterns" "Keys stay with their holder: signatures come from the operator's ssh-agent, so the tool never sees a private key; Pin before sign: a record for another journal, generation or network is refused before anything is signed; Stop is easier than start: either key alone pauses a rail, resuming needs both"
                    }
                }
            }
            setup = container "Shard setup" "One-shot jobs: the databases and key-store role, the journal, writer role and bucket, the exchange's bucket user, and in the local stack the Kratos role and database" "Rust, psql, mc" {
                properties {
                    "compose" "databases, install, storage, kratos-database"
                    "patterns" "Least privilege: the writer role writes only through the journal's functions, and the exchange's bucket user holds one bucket's policy"
                }
            }
            db = container "Journal database" "PostgreSQL: the journal with its lease, and the key store" "PostgreSQL 17" "Database" {
                properties {
                    "compose" "postgres"
                }
            }
            bucket = container "Records bucket" "S3 with Object Lock (MinIO in the local stack): segments and snapshots, write-once" "S3, MinIO" "Database" {
                properties {
                    "compose" "minio"
                }
            }
            identity = container "Identity" "Ory Kratos v26.2.0, in the local stack only until spec 2: sign-up with a verified email, password and TOTP; headless, on private networks" "Ory Kratos" {
                properties {
                    "compose" "kratos, kratos-migrate"
                    "patterns" "Private admin API: Kratos binds its ports to its alias kratos-admin on an internal network that only it and the exchange (with the front in its namespace) join"
                }
            }
            mail = container "Mail sink" "Mailpit: holds the local stack's emails, such as verification codes, for the developer and the tests" "Mailpit" {
                properties {
                    "compose" "mailpit"
                }
            }
            chrony = container "Clock" "chronyd: measures the clock and reports its error; it does not set it" "chrony" {
                properties {
                    "compose" "chrony"
                }
            }
            stagingnode = container "Staging Bitcoin node" "Bitcoin Core 30.2 in the staging stack only (plan 1zza): testnet4, pruned, with the filter index; its chain volume outlives a wipe" "Bitcoin Core" {
                properties {
                    "compose" "bitcoind"
                }
            }
            stagingcustody = container "Staging custody" "The real fbx-custody service in test mode, in the staging stack only (plan 1zza): it holds the custody lease and answers deposits and withdrawals through the custody listener" "Rust" {
                properties {
                    "compose" "custody"
                    "patterns" "Shared namespace: custody runs in the node container's network namespace, so its node is on 127.0.0.1 as the service requires"
                }
            }
            ci = container "CI" "On a pull request only the jobs its change class needs (format, lints, tests against real PostgreSQL and MinIO, spec checks, the browser suite, the Docker smoke, the offline deployment suites, a seeded journal fuzz smoke); a quick job on each push to main; everything nightly, including the pilot release upgraded to the candidate on its own volumes; the daily dependency audit and journal fuzzing on the DL380 runner, one issue per advisory or crash" "GitHub Actions" {
                properties {
                    "ci" "changes, docs, quick, check, lint-deep, selftests, journal-tools, selftests-tools, recovery, deploy-pipeline, images, docker-smoke, deploy-identity, page-walk, page-main, page-funds, deploy-records, deploy-production, deploy-rollout, deploy-host, deploy-play, deploy-node, deploy-cert, fuzz-smoke, upgrade-rehearsal, ci-gate, nightly-report, daily-audit, daily-audit-file, fuzz-journal, fuzz-journal-file, upgrade-snapshots, hosted-test, hosted-lint, actions-usage, deploy, apply, drift"
                }
                testdb = component "fbx-test-db" "The tests' databases, each dropped when its test ends, so the test server's data fits in memory" "Rust" {
                    properties {
                        "crate" "fbx-test-db"
                        "patterns" "Clean room: every test drops the database it made, passing or failing, and a check after the run finds none left"
                    }
                }
            }
        }

        trader -> front "Signs up and trades on the web page, or places, modifies and cancels orders with a key; reads history" "HTTP, a session or signed requests; TLS at the edge is not built"
        maker -> ccxt "Runs its bot on" "Python"
        ccxt -> front "Sends signed requests" "HTTP; TLS at the edge is not built"
        front -> api "Passes requests on" "HTTP on loopback"
        api -> writer "Submits each request in order and drives the seals" "Rust"
        api -> db "Reads keys and history" "SQL"
        api -> chrony "Reads the clock's error before every seal" "chronyc"
        stagingcustody -> api "Holds the custody lease and reports deposits and withdrawals" "HTTPS, mutual TLS"
        stagingcustody -> stagingnode "Makes addresses, watches the chain and sends withdrawals" "JSON-RPC on 127.0.0.1"
        api -> coinbase "Fetches the level-1 book for the reference" "HTTPS"
        writer -> core "Clears each batch" "Rust"
        writer -> journal "Builds and chains each record" "Rust"
        writer -> io "Appends, archives and snapshots" "Rust"
        io -> journal "Encodes records and segments" "Rust"
        api -> budget "Reads its timings and the lease range from" "Rust"
        io -> budget "Reads its statement, bucket and lease bounds from" "Rust"
        verifier -> journal "Parses records and segments and walks the chain" "Rust"
        verifier -> budget "Reads its timing bounds from" "Rust"
        verifier -> bucket "Reads segments and their versions for its checks" "S3"
        io -> db "Appends records and renews the lease" "SQL"
        io -> bucket "Puts segments and snapshots create-only" "S3"
        journal -> core "Uses the order and outcome types" "Rust"
        chrony -> timesource "Synchronises with" "NTP"
        setup -> db "Creates the databases, roles and journal" "SQL"
        setup -> bucket "Creates the locked bucket and the exchange's user" "S3"
        identity -> db "Keeps identities and sessions in its own database" "SQL"
        api -> identity "Proxies sign-up and sign-in under /auth/, and reads an identity's factors" "HTTP on identity-admin"
        identity -> mail "Sends verification codes, never links" "SMTP"
        operator -> setup "Runs once per shard" "Docker Compose"
        operator -> server "Watches health, the clock and the logs" "logs, /v1/markets"
        operator -> opcli "Reads, signs and submits signed pilot records" "command line, ssh-agent"
        opcli -> api "Submits signed pilot records and reads the journal's identity" "HTTPS, mutual TLS, operator listener"
        opcli -> journal "Builds each record's signed message and checks its signatures" "Rust"
        auditor -> bucket "Reads the archived records and checks the chain" "S3"
        builder -> common "Copies check/repodocs.py from" "git"
        builder -> github "Pushes branches and opens draft pull requests" "git, gh"
        reviewer -> github "Reads each push and reports findings" "read-only"
        owner -> github "Reviews milestones, steers through the Claude Doc" "web"
        github -> ci "Runs on each push" "GitHub Actions"
        ci -> server "Builds and tests" "cargo, Docker"
        testdb -> db "Drops each test's database on the throwaway test server, a PostgreSQL like the journal's" "SQL"
    }

    views {
        systemContext exchange "context" "Who uses the exchange, what it relies on, and who builds it" {
            include *
            include maker ccxt owner builder reviewer github common
            autolayout lr
        }
        container exchange "containers" "What runs in a shard, what it relies on outside, and how data moves" {
            include *
            autolayout lr
        }
        component server "server" "Inside the exchange server: the crates and the order a request takes" {
            include *
            autolayout lr
        }
        component tool "tool" "Inside the operator tool: how a signed pilot record is built, signed and submitted" {
            include *
            autolayout lr
        }
        component ci "ci" "Inside CI: the tests' databases, each dropped when its test ends" {
            include *
            autolayout lr
        }
        dynamic server "batch" "One order through one batch" {
            trader -> front "Sends a signed place"
            front -> api "Passes it on"
            api -> writer "Submits it; it joins the open batch"
            writer -> io "Appends its record under the lease"
            io -> db "Commits the record"
            io -> bucket "Archives the segment; only then is the order acknowledged"
            api -> chrony "Reads the clock's error at the scheduled time"
            api -> writer "Seals the batch"
            writer -> core "Clears it: one price, allocation, tie rotation"
            writer -> io "Appends the seal and the outcome, then archives them"
            autolayout lr
        }
        styles {
            element "External" {
                background #eeeeee
            }
        }
    }
}
