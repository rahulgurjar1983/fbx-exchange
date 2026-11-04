# fbx-exchange

A frequent batch auction exchange: the matching engine, REST API, records, web page and AWS
deploy. Spec 1 (`specs/001-crypto-batch-demo.md`) is a BTC/USDT demo for market makers and
retail traders, run in a certification environment with test assets.

- `specs/` holds the approved spec, the proposal and the production needs it builds toward.
- `check/` holds the Python ground truth for the clearing rules (rules 9 to 11).
- `crates/` holds the Rust workspace.
- `tester/` holds Rahul's task cards for the four seats and the notes template
  (`specs/001-tester-kit.md`).

## Verify

| What | Command | Expected |
| --- | --- | --- |
| Clearing rules ground truth | `python3 check/clearing_cases.py` | every line `PASS`, exit 0 |
| Tie-break never moves the price | `python3 check/fuzz_tie_price.py` | `price changed by the tie-break: 0` |
| Unfilled resting orders never move the price | `python3 check/fuzz_unfilled.py` | `moved the price through step 2: 0` |
| Task cards match the tester kit | `python3 check/cards.py` | every line `PASS` (the match, then eleven broken copies caught), exit 0 |
| Format, lints, tests | `cargo fmt --all --check && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo test --workspace --locked` | exit 0 |

CI (`.github/workflows/ci.yml`) runs all of these plus cargo-hack, cargo-udeps and cargo-audit
on every pull request.
