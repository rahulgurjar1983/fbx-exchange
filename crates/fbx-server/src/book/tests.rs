use std::fs;
use std::path::{Path, PathBuf};

use fbx_core::engine::{Place, Reply, TimeInForce};
use fbx_core::{AccountId, Lots, OrderId, Price, Seq, Side};
use fbx_journal::{
    Asset, Block, Body, Chain, Custody, CustodyEvent, Generation, Identity, OperatorKey, Position,
    Rail, Record, SuspenseReason, UtcMicros,
};

use super::{Book, Tx};
use crate::error::Reason;
use crate::ledgers::{Kind, Ledgers, NewDisposition, utc_day};
use crate::writer::Request;

const TIME: UtcMicros = UtcMicros::new(1_794_096_000_000_000);
const GAS_RAILS: [&str; 2] = ["ETH/ethereum-sepolia", "TRX/tron-nile"];
const ETH_RAIL: &str = "ETH/ethereum-sepolia";
const ADDRESS: &str = "0x9a58d281102771885551eaa6647100d934e3f8d7";
const USDT: u128 = 10;
const GAS: u128 = 7;
const ENGINE_MOVES: [&str; 4] = ["credit_btc", "credit_usdt", "take_btc", "take_usdt"];
const GAS_STOP: &str = "a gas asset in a user's balance";
const MOVERS: [&str; 2] = ["fn credit_user(", "fn take_user("];
const MOVER_NAMES: [&str; 2] = ["credit_user", "take_user"];

/// Testnet terms with the two gas rails and the two operator keys `ledgers::tests` uses.
fn gas_terms() -> Custody {
    let rails = GAS_RAILS
        .iter()
        .map(|id| Rail {
            id: (*id).to_owned(),
            minimum: 0,
            token: None,
        })
        .collect();
    Custody::new(
        rails,
        [
            OperatorKey::from_bytes([1; 32]),
            OperatorKey::from_bytes([3; 32]),
        ],
    )
    .expect("terms")
}

/// A book on the gas terms whose one account holds 10 micro-USDT free and no BTC, with a
/// transaction on a format-2 chain launched on the same terms.
fn fixture() -> (Book, Tx, AccountId, Position) {
    let terms = gas_terms();
    let (chain, launch) =
        Chain::launch_format_2(Generation::new(1), TIME, 2, terms.clone()).expect("chain");
    let mut book = Book::new();
    book.ledgers = Some(Ledgers::start(terms, &book.engine).expect("ledgers"));
    let a = AccountId::new(0xa001);
    book.engine.open_account(a, Seq::new(1)).expect("open");
    book.engine
        .credit_usdt(a, USDT)
        .expect("10 micro-USDT free");
    (book, Tx::new(chain, TIME), a, launch.position)
}

fn ledgers(book: &mut Book) -> &mut Ledgers {
    book.ledgers.as_mut().expect("ledgers")
}

/// A transfer of 7 wei to a Sepolia address.
fn wei() -> Identity {
    Identity {
        amount: GAS.into(),
        k: 0,
        network: "ethereum-sepolia".to_owned(),
        to: ADDRESS.to_owned(),
        token: None,
        txid: [7; 32],
    }
}

fn disposition(kind: Kind) -> NewDisposition {
    NewDisposition {
        kind,
        occurrence: 1,
        origin: None,
        inventory_origin: None,
    }
}

const BLOCK: Block = Block {
    hash: [0; 32],
    height: 1,
};

#[test]
fn cancelling_a_gas_asset_withdrawal_credits_no_usdt() {
    for rail in GAS_RAILS {
        let (mut book, mut tx, a, launch) = fixture();
        let at = Position::new(launch.generation(), 2);
        let request = CustodyEvent::WithdrawalRequested {
            rail: rail.to_owned(),
            to: ADDRESS.to_owned(),
            amount: GAS,
            fee: 0,
            client_id: 1,
        };
        ledgers(&mut book)
            .requested(a, &request, utc_day(TIME), at)
            .expect("a planted gas-asset withdrawal");
        let before = book.engine.funds(a);
        let err = book
            .cancel_withdrawal(&mut tx, a, at.seq())
            .expect_err("a gas-asset cancel stops the writer");
        assert!(!err.is_refused(), "{rail}: {err}");
        let text = err.to_string();
        assert!(text.contains(GAS_STOP), "{rail}: {text}");
        assert!(text.contains("a cancel's release"), "{rail}: {text}");
        assert_eq!(book.engine.funds(a), before, "{rail}: funds unchanged");
        assert_eq!(book.engine.funds(a).usdt_available, USDT, "{rail}");
    }
}

#[test]
fn removing_a_gas_asset_credit_takes_no_usdt() {
    let (mut book, mut tx, a, launch) = fixture();
    ledgers(&mut book)
        .dispose(
            ETH_RAIL,
            wei(),
            disposition(Kind::Credited(a, Asset::Eth)),
            BLOCK,
            launch,
            UtcMicros::new(0),
        )
        .expect("an ETH credit of 7 wei");
    let before = book.engine.funds(a);
    let err = book
        .remove(&mut tx, &wei(), 1)
        .expect_err("a gas-asset removal stops the writer");
    assert!(!err.is_refused(), "{err}");
    let text = err.to_string();
    assert!(text.contains(GAS_STOP), "{text}");
    assert!(text.contains("a removal"), "{text}");
    assert_eq!(book.engine.funds(a), before, "funds unchanged");
    assert_eq!(book.engine.funds(a).usdt_available, USDT);
}

#[test]
fn removing_a_credited_out_gas_entry_takes_no_usdt() {
    let (mut book, mut tx, a, launch) = fixture();
    let entry = ledgers(&mut book);
    entry
        .dispose(
            ETH_RAIL,
            wei(),
            disposition(Kind::Suspense(SuspenseReason::OverLimit, Asset::Eth)),
            BLOCK,
            launch,
            UtcMicros::new(0),
        )
        .expect("an ETH suspense entry of 7 wei");
    entry
        .credited_out(&wei(), 1, a, Asset::Eth, GAS, launch, 0)
        .expect("credited out to the account");
    let before = book.engine.funds(a);
    let err = book
        .remove(&mut tx, &wei(), 1)
        .expect_err("a gas-asset removal stops the writer");
    assert!(!err.is_refused(), "{err}");
    let text = err.to_string();
    assert!(text.contains(GAS_STOP), "{text}");
    assert!(text.contains("a removal"), "{text}");
    assert_eq!(book.engine.funds(a), before, "funds unchanged");
    assert_eq!(book.engine.funds(a).usdt_available, USDT);
}

/// Every `.rs` file under `src/`, by path from the crate, but a `tests.rs` whose parent module
/// file has `#[cfg(test)]` directly above `mod tests;`. Each is kept with its line numbers and
/// two kinds of lines blanked: comment lines, whose trimmed start is `//`, and each
/// `#[cfg(test)]` line directly above a column-0 `mod .. {` line, through its first column-0
/// `}`. A folder or file that cannot be read fails the test.
fn production_sources() -> Vec<(PathBuf, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut folders = vec![root.join("src")];
    let mut files = Vec::new();
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).expect("a readable source folder") {
            let path = entry.expect("a readable folder entry").path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") && !declared_for_tests(&path) {
                let text = fs::read_to_string(&path).expect("a readable source file");
                let name = path.strip_prefix(root).expect("under the crate").to_owned();
                files.push((name, scanned(&text)));
            }
        }
    }
    files.sort();
    files
}

/// Whether `path` is a `tests.rs` whose parent module file, `<folder>.rs` or `<folder>/mod.rs`,
/// declares it with `#[cfg(test)]` directly above `mod tests;`.
fn declared_for_tests(path: &Path) -> bool {
    if path.file_name().is_none_or(|n| n != "tests.rs") {
        return false;
    }
    let Some(folder) = path.parent() else {
        return false;
    };
    [folder.with_extension("rs"), folder.join("mod.rs")]
        .iter()
        .filter_map(|parent| fs::read_to_string(parent).ok())
        .any(|text| {
            let lines: Vec<&str> = text.lines().map(str::trim).collect();
            lines
                .windows(2)
                .any(|w| w[0] == "#[cfg(test)]" && w[1] == "mod tests;")
        })
}

fn scanned(text: &str) -> String {
    let mut kept = String::new();
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let opens = lines
            .peek()
            .is_some_and(|next| next.starts_with("mod ") && next.ends_with('{'));
        if line == "#[cfg(test)]" && opens {
            kept.push('\n');
            for inner in lines.by_ref() {
                kept.push('\n');
                if inner == "}" {
                    break;
                }
            }
        } else if line.trim_start().starts_with("//") {
            kept.push('\n');
        } else {
            kept.push_str(line);
            kept.push('\n');
        }
    }
    kept
}

/// What each `credit_user` or `take_user` token in `source` is: the asset argument, the third,
/// of a direct call, with its white space folded wherever rustfmt wraps the call; or, in the
/// second list, the text from a token that is neither a call nor the `fn` that defines it.
fn mover_uses(source: &str) -> (Vec<String>, Vec<String>) {
    let mut assets = Vec::new();
    let mut others = Vec::new();
    for name in MOVER_NAMES {
        for (at, _) in source.match_indices(name) {
            let before = source[..at].chars().next_back();
            let rest = &source[at..][name.len()..];
            let after = rest.chars().next();
            let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
            if word(before) || word(after) || source[..at].ends_with("fn ") {
                continue;
            }
            match rest.strip_prefix('(') {
                Some(call) => assets.push(arguments(call).into_iter().nth(2).unwrap_or_default()),
                None => others.push(source[at..].lines().next().unwrap_or_default().to_owned()),
            }
        }
    }
    (assets, others)
}
/// The top-level arguments of a call, from just after its `(` to its `)`.
fn arguments(rest: &str) -> Vec<String> {
    let mut args = vec![String::new()];
    let mut depth = 0_u32;
    let mut quoted = false;
    for c in rest.chars() {
        if quoted {
            quoted = c != '"';
        } else {
            match c {
                '"' => quoted = true,
                '(' | '[' | '{' => depth = depth.saturating_add(1),
                ')' | ']' | '}' if depth == 0 => break,
                ')' | ']' | '}' => depth = depth.saturating_sub(1),
                ',' if depth == 0 => {
                    args.push(String::new());
                    continue;
                }
                _ => {}
            }
        }
        if let Some(last) = args.last_mut() {
            last.push(c);
        }
    }
    args.iter()
        .map(|a| a.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect()
}

#[test]
fn book_moves_user_money_only_through_credit_user_and_take_user() {
    let sources = production_sources();
    let book_rs = Path::new("src/book.rs");
    for needed in [book_rs, Path::new("src/lib.rs")] {
        assert!(
            sources.iter().any(|(p, _)| p == needed),
            "{} is missing",
            needed.display()
        );
    }
    let mut inside = 0;
    let mut outside = Vec::new();
    let mut wildcards = Vec::new();
    for (path, text) in &sources {
        let book = path == book_rs;
        let mut within = false;
        for (n, line) in (1..).zip(text.lines()) {
            if book && MOVERS.iter().any(|m| line.starts_with(m)) {
                within = true;
            }
            let moves: usize = ENGINE_MOVES.iter().map(|m| line.matches(m).count()).sum();
            if within {
                inside = moves.saturating_add(inside);
            } else if moves > 0 {
                outside.push(format!("{}:{n}", path.display()));
            }
            if within && line == "}" {
                within = false;
            }
            let arm = line.trim_start().to_lowercase();
            if book && arm.starts_with("_ =>") && arm.contains("usdt") {
                wildcards.push(n);
            }
        }
    }
    assert_eq!(
        outside,
        Vec::<String>::new(),
        "engine moves outside the two"
    );
    assert_eq!(inside, 4, "engine moves inside credit_user and take_user");
    assert_eq!(wildcards, Vec::<u32>::new(), "`_ =>` arms that book USDT");
    let mut assets = Vec::new();
    let mut others = Vec::new();
    for (_, text) in &sources {
        let (a, o) = mover_uses(text);
        assets.extend(a);
        others.extend(o);
    }
    assert_eq!(
        others,
        Vec::<String>::new(),
        "credit_user or take_user used but not called"
    );
    assert!(!assets.is_empty(), "no credit_user or take_user call");
    let other: Vec<&String> = assets
        .iter()
        .filter(|a| !matches!(a.as_str(), "asset" | "settles.asset"))
        .collect();
    assert_eq!(
        other,
        Vec::<&String>::new(),
        "a call's asset is not passed as is"
    );
}

const PILOT_NOW: UtcMicros = UtcMicros::new(1_795_300_000_000_000);
const PILOT_REF: Option<Price> = Some(Price::new(10_200_000));
const A001: AccountId = AccountId::new(0xa001);
const A003: AccountId = AccountId::new(0xa003);
const SELL_56: OrderId = OrderId::new(56);
const RESUMED: usize = 63;
const PAUSED_AND_CLOSING: usize = 65;

struct Free;

impl crate::replay::Pace for Free {
    async fn pace(&mut self, _op: fbx_budget::Op) -> Result<(), crate::error::WriterError> {
        Ok(())
    }

    fn journal(&mut self) -> Option<&mut fbx_io::JournalDb> {
        None
    }
}

/// The mainnet fixture's records: `a001` and `a002` enrolled, `a003` opened and not enrolled,
/// `a001` resting a one-lot sell as order 56; a rail closes at record 63 and pauses at 64.
fn pilot_records() -> Vec<Record> {
    let doc: serde_json::Value = serde_json::from_str(include_str!(
        "../../../fbx-journal/tests/record_lines_mainnet.json"
    ))
    .expect("the mainnet fixture");
    doc["journals"][0]["lines"]
        .as_array()
        .expect("lines")
        .iter()
        .map(|line| Record::parse_line(line["line"].as_str().expect("line")).expect("a record"))
        .collect()
}

/// A book replayed from the mainnet fixture's first `lines` records, with a transaction after
/// them.
async fn mainnet(lines: usize) -> (Book, Tx) {
    let records = pilot_records();
    let (chain, book) = crate::replay::replay(&records[..lines], &mut Free)
        .await
        .expect("the mainnet fixture replays");
    assert!(
        book.ledgers.as_ref().is_some_and(Ledgers::is_pilot_rules),
        "a mainnet book"
    );
    (book, Tx::new(chain, PILOT_NOW))
}

fn buy(client_id: u64, price: u64) -> Request {
    Request::Place(Place {
        account: A001,
        client_id,
        side: Side::Buy,
        price: Price::new(price),
        lots: Lots::new(1),
        tif: TimeInForce::GoodTillCancelled,
    })
}

fn placed(book: &mut Book, tx: &mut Tx, request: Request) -> OrderId {
    match book.request(tx, request, PILOT_REF).expect("a place").reply {
        Reply::Accepted { order } => order,
        other => panic!("not accepted: {other:?}"),
    }
}

fn cancel(account: AccountId, order: OrderId) -> Request {
    Request::Cancel { account, order }
}

#[tokio::test]
async fn a_mainnet_cancel_releases_the_whole_reserve_and_conserves_each_asset() {
    let (mut book, mut tx) = mainnet(RESUMED).await;
    let held = book.engine.funds(A001);
    assert_eq!((held.btc_available, held.btc_reserved), (0, 10_000));
    let answer = book
        .request(&mut tx, cancel(A001, SELL_56), None)
        .expect("a mainnet cancel is taken");
    assert_eq!(answer.reply, Reply::Cancelled { order: SELL_56 });
    let freed = book.engine.funds(A001);
    assert_eq!((freed.btc_available, freed.btc_reserved), (10_000, 0));
    assert_eq!(freed.usdt_available, held.usdt_available);
    assert!(book.engine.open_orders(A001).is_empty());
    assert!(
        tx.records.iter().any(|r| matches!(
            r.body,
            Body::OrderCancelled {
                order: 56,
                queued_at: None
            }
        )),
        "{:?}",
        tx.records
    );
    book.conserved().expect("each asset is conserved");

    let before = book.engine.funds(A001);
    let order = placed(&mut book, &mut tx, buy(9, 10_100_000));
    let reserving = book.engine.open_orders(A001);
    assert!(
        reserving
            .iter()
            .any(|o| o.id == order && o.fee_reserved > 0),
        "a buy in the open batch holds a fee reserve: {reserving:?}"
    );
    let answer = book
        .request(&mut tx, cancel(A001, order), None)
        .expect("a mainnet cancel of a buy is taken");
    assert_eq!(answer.reply, Reply::Cancelled { order });
    assert_eq!(
        book.engine.funds(A001),
        before,
        "the buy's USDT and fee reserves come back exactly"
    );
    book.conserved().expect("each asset is conserved");
}

#[tokio::test]
async fn a_mainnet_cancel_all_queues_a_sealed_order_and_cancels_an_open_one_then_empties_the_book()
{
    let (mut book, mut tx) = mainnet(RESUMED).await;
    let sealed_buy = placed(&mut book, &mut tx, buy(9, 10_000_000));
    book.seal(&mut tx, PILOT_NOW, PILOT_REF).expect("a seal");
    let open_buy = placed(&mut book, &mut tx, buy(10, 9_900_000));
    let answer = book
        .request(&mut tx, Request::CancelAll(A001), None)
        .expect("a mainnet cancel-all is taken");
    let mut queued = vec![SELL_56, sealed_buy];
    queued.sort();
    assert_eq!(
        answer.reply,
        Reply::CancelAll {
            cancelled: vec![open_buy],
            queued,
        }
    );
    let (recorded, fills) = book.compute().expect("the outcome");
    book.settle(&mut tx, recorded, fills.as_ref(), 1_000)
        .expect("the outcome is journaled");
    assert!(
        book.engine.open_orders(A001).is_empty(),
        "{:?}",
        book.engine.open_orders(A001)
    );
    let funds = book.engine.funds(A001);
    assert_eq!((funds.btc_reserved, funds.usdt_reserved), (0, 0));
    book.conserved().expect("each asset is conserved");
}

#[tokio::test]
async fn a_mainnet_cancel_is_taken_while_a_rail_is_paused_and_closing() {
    let records = pilot_records();
    for lines in [PAUSED_AND_CLOSING, records.len()] {
        let (mut book, mut tx) = mainnet(lines).await;
        let answer = book
            .request(&mut tx, cancel(A001, SELL_56), None)
            .unwrap_or_else(|e| panic!("{lines}: a cancel on a closing rail is taken: {e}"));
        assert_eq!(answer.reply, Reply::Cancelled { order: SELL_56 }, "{lines}");
        assert_eq!(book.engine.funds(A001).btc_reserved, 0, "{lines}");
    }
}

#[tokio::test]
async fn a_mainnet_cancel_or_cancel_all_by_an_account_not_enrolled_is_refused_not_enrolled() {
    for request in [cancel(A003, SELL_56), Request::CancelAll(A003)] {
        let (mut book, mut tx) = mainnet(RESUMED).await;
        let error = book
            .request(&mut tx, request, None)
            .expect_err("an account not enrolled is refused");
        assert!(error.is_refused(), "{error}");
        assert_eq!(error.reason(), Some(Reason::NotEnrolled), "{error}");
        assert!(tx.records.is_empty(), "a refusal writes nothing");
        assert_eq!(book.engine.open_orders(A001).len(), 1);
    }
}

#[tokio::test]
async fn a_mainnet_journal_refuses_the_faucet_and_a_modify_but_takes_a_cancel() {
    let (mut book, mut tx) = mainnet(RESUMED).await;
    let before = book.engine.funds(A001);
    let modify = Request::Modify {
        account: A001,
        order: SELL_56,
        price: Price::new(10_300_000),
        lots: Lots::new(1),
        expected: Lots::new(1),
    };
    for request in [Request::Faucet(A001, 1), modify] {
        let error = book
            .request(&mut tx, request, PILOT_REF)
            .expect_err("refused on mainnet");
        assert!(error.is_refused(), "{error}");
        assert_eq!(error.reason(), Some(Reason::Mainnet), "{error}");
        assert!(tx.records.is_empty(), "a refusal writes nothing");
        assert_eq!(book.engine.funds(A001), before, "a refusal moves nothing");
    }
    let answer = book
        .request(&mut tx, cancel(A001, SELL_56), None)
        .expect("a cancel is taken");
    assert_eq!(answer.reply, Reply::Cancelled { order: SELL_56 });
}
