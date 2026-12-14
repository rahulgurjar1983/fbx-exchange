#![doc = "Internal protocol contract tests."]
use fbx_api::internal_protocol::{
    Address, AssetQuery, Authorize, Broadcast, Completed, Credit, Cursor, Cut, Failed,
    FailureReversed, FundingStop, HouseAddress, HouseAdjust, Lease, LimitsChange, LimitsUsageQuery,
    PaidTwice, PaidTwiceReversed, Pending, Prepared, RailPause, RailQuery, Reconcile, Removed,
    Reopened, Sent, SuspenseCredit, VerifiedRunSubmission, WriteAnswer, limits_usage_answer,
};
use fbx_journal::{Asset, AssetLimits, Generation, Position};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

const HOLDER: &str = "00000000000000000000000000000001";
const ACCOUNT: &str = "00000000000000000000000000000002";
const RAIL: &str = "BTC/bitcoin-regtest";
const ADDRESS: &str = "bcrt1qdepositaddressforaccountaaaaaaaaaa";
const TXID: &str = "0000000000000000000000000000000000000000000000000000000000000001";
const HASH: &str = "0000000000000000000000000000000000000000000000000000000000000002";
const GEN: &str = "00000000000000000000000000000001";
const NONCE: &str = "00000000000000000000000000000003";
const OPERATOR_1: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const OPERATOR_2: &str = "2222222222222222222222222222222222222222222222222222222222222222";
const SIGNATURE: &str = "00000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000";

fn parses<T: DeserializeOwned>(value: Value) -> bool {
    serde_json::from_value::<T>(value).is_ok()
}

fn identity() -> Value {
    json!({"amount":"1","k":0,"network":"bitcoin-regtest","to":ADDRESS,"token":null,"txid":TXID})
}

fn block() -> Value {
    json!({"hash":HASH,"height":1})
}

fn position() -> Value {
    json!({"gen":GEN,"seq":1})
}

fn proof() -> Value {
    json!([{"attempt":1,"spenders":[{"block":block(),"txid":TXID}]}])
}

fn operators() -> Value {
    json!([
        {"operator":OPERATOR_1,"signature":SIGNATURE},
        {"operator":OPERATOR_2,"signature":SIGNATURE},
    ])
}

fn limits() -> Value {
    json!({
        "BTC":{"ceiling":"2100000000000000","day":"5000000","exchange_day":null,"net":null},
        "ETH":{"ceiling":"1000000000000000000000000000","day":null,"exchange_day":null,"net":null},
        "TRX":{"ceiling":"1000000000000000000","day":null,"exchange_day":null,"net":null},
        "USDT":{"ceiling":"1000000000000000000","day":"5000000000","exchange_day":null,"net":null},
    })
}

fn markets() -> Value {
    json!({"BTC-USDT":{"max_lots":10_000,"max_open":200,"max_price":10_000_000_000i64,"max_value":"1000000000000","min_price":1}})
}

fn with_lease(fields: Value) -> Value {
    let Value::Object(mut fields) = fields else {
        panic!("an object");
    };
    fields.insert("holder".to_owned(), json!(HOLDER));
    fields.insert("token".to_owned(), json!(1));
    Value::Object(fields)
}

type Parse = fn(Value) -> bool;
type Case = (&'static str, Value, Parse);
type InvalidCase = (&'static str, Parse, Value);

fn calls() -> Vec<Case> {
    [
        fenced_calls(),
        record_calls(),
        operator_and_read_cases(),
        verifier_calls(),
    ]
    .concat()
}

fn fenced_calls() -> Vec<Case> {
    vec![
        ("lease", json!({"holder":HOLDER}), parses::<Lease>),
        (
            "address",
            with_lease(json!({"account":ACCOUNT,"rail":RAIL,"address":ADDRESS})),
            parses::<Address>,
        ),
        (
            "credit",
            with_lease(json!({"rail":RAIL,"identity":identity(),"block":block()})),
            parses::<Credit>,
        ),
        (
            "removed",
            with_lease(json!({"identity":identity(),"occurrence":1})),
            parses::<Removed>,
        ),
        (
            "pending",
            with_lease(json!({
                "rail":RAIL,
                "deposits":[{"identity":identity(),"confirmations":3}],
                "attempts":[{"id":1,"attempt":1,"confirmations":3}],
            })),
            parses::<Pending>,
        ),
        (
            "prepared",
            with_lease(json!({
                "id":1,
                "attempt":1,
                "kind":"send",
                "tx":"00",
                "txid":TXID,
                "network_fee":"1",
                "change":null,
                "expiry":"2026-01-01T00:00:00.000000Z",
            })),
            parses::<Prepared>,
        ),
        (
            "broadcast",
            with_lease(json!({"id":1,"attempt":1,"result":"broadcast","reason":null})),
            parses::<Broadcast>,
        ),
        (
            "broadcast refused",
            with_lease(json!({"id":1,"attempt":1,"result":"refused","reason":"mempool full"})),
            parses::<Broadcast>,
        ),
        (
            "broadcast refused without a reason",
            with_lease(json!({"id":1,"attempt":1,"result":"refused","reason":null})),
            parses::<Broadcast>,
        ),
        (
            "sent",
            with_lease(json!({"id":1,"attempt":1,"txid":TXID})),
            parses::<Sent>,
        ),
        (
            "rail_pause",
            with_lease(json!({"rail":RAIL,"cause":"node"})),
            parses::<RailPause>,
        ),
        (
            "funding_stop",
            with_lease(json!({"rail":RAIL,"on":true})),
            parses::<FundingStop>,
        ),
        ("authorize", authorize(), parses::<Authorize>),
        (
            "authorize with a nonce",
            authorize().tap("inputs_or_nonce", json!(0)),
            parses::<Authorize>,
        ),
    ]
}

fn authorize() -> Value {
    with_lease(json!({
        "id":1,
        "attempt":1,
        "kind":"send",
        "destination":ADDRESS,
        "amount":"1",
        "inputs_or_nonce":[{"txid":TXID,"vout":0}],
    }))
}

fn credit_from(rail: &str, origin: &Value) -> Value {
    with_lease(json!({"rail":rail,"identity":identity(),"block":block(),"origin":origin}))
}

fn record_calls() -> Vec<Case> {
    vec![
        (
            "completed",
            with_lease(json!({"id":1,"attempt":1,"txid":TXID,"block":block(),"network_fee":"1"})),
            parses::<Completed>,
        ),
        (
            "reopened",
            with_lease(json!({"id":1,"attempt":1,"occurrence":1})),
            parses::<Reopened>,
        ),
        (
            "paid_twice",
            with_lease(json!({
                "id":1,
                "attempt":1,
                "txid":TXID,
                "block":block(),
                "amount":"1",
                "network_fee":"1",
            })),
            parses::<PaidTwice>,
        ),
        (
            "paid_twice_reversed",
            with_lease(json!({"id":1,"attempt":1,"occurrence":1})),
            parses::<PaidTwiceReversed>,
        ),
        (
            "failed",
            with_lease(json!({"id":1,"proof":proof(),"network_fee":"1"})),
            parses::<Failed>,
        ),
        (
            "failure_reversed",
            with_lease(json!({"id":1,"occurrence":1})),
            parses::<FailureReversed>,
        ),
        (
            "cursor",
            with_lease(json!({"rail":RAIL,"feed":"deposits","position":block()})),
            parses::<Cursor>,
        ),
        ("cut", with_lease(json!({"asset":"BTC"})), parses::<Cut>),
        (
            "reconcile",
            with_lease(json!({
                "asset":"BTC",
                "cut":position(),
                "heights":[{"block":block(),"rail":RAIL}],
                "holdings":"1",
                "final_unjournaled_in":[identity()],
                "final_unjournaled_out":[{"amount":"1","attempt":1,"id":1}],
                "foreign":[identity()],
            })),
            parses::<Reconcile>,
        ),
    ]
}

fn operator_and_read_cases() -> Vec<Case> {
    vec![
        (
            "house_address",
            json!({"rail":RAIL,"address":ADDRESS}),
            parses::<HouseAddress>,
        ),
        (
            "suspense_credit",
            json!({
                "identity":identity(),
                "occurrence":1,
                "account":ACCOUNT,
                "operator":OPERATOR_1,
                "evidence":"suspense",
            }),
            parses::<SuspenseCredit>,
        ),
        (
            "house_adjust",
            json!({
                "asset":"BTC",
                "amount":"-1",
                "reason":"loss",
                "evidence":"transfer reversed",
                "nonce":NONCE,
                "operators":operators(),
            }),
            parses::<HouseAdjust>,
        ),
        (
            "limits_change",
            json!({
                "limits":limits(),
                "markets":markets(),
                "nonce":NONCE,
                "operators":operators(),
            }),
            parses::<LimitsChange>,
        ),
        (
            "address_requests",
            json!({"rail":RAIL}),
            parses::<RailQuery>,
        ),
        ("watch", json!({"rail":RAIL}), parses::<RailQuery>),
        ("withdrawals", json!({"rail":RAIL}), parses::<RailQuery>),
        ("cursors", json!({"rail":RAIL}), parses::<RailQuery>),
        ("rail_state", json!({"rail":RAIL}), parses::<RailQuery>),
        (
            "reference_price",
            json!({"asset":"BTC"}),
            parses::<AssetQuery>,
        ),
        (
            "limits_usage",
            json!({"asset":"BTC","account":ACCOUNT}),
            parses::<LimitsUsageQuery>,
        ),
    ]
}

const OPERATOR_CALLS: [&str; 4] = [
    "house_address",
    "suspense_credit",
    "house_adjust",
    "limits_change",
];

const READS: [&str; 7] = [
    "address_requests",
    "watch",
    "withdrawals",
    "cursors",
    "rail_state",
    "reference_price",
    "limits_usage",
];

fn verifier_calls() -> Vec<Case> {
    vec![(
        "verified_run",
        verified_run(),
        parses::<VerifiedRunSubmission>,
    )]
}

fn verified_run() -> Value {
    json!({
        "bucket":"backup",
        "generation":GEN,
        "seq":1,
        "hash":HASH,
        "verified_at":"2026-01-01T00:00:00.000000Z",
    })
}

fn custody_writes() -> Vec<Case> {
    calls()
        .into_iter()
        .filter(|(name, _, _)| {
            *name != "lease"
                && *name != "verified_run"
                && !OPERATOR_CALLS.contains(name)
                && !READS.contains(name)
        })
        .collect()
}

fn operator_calls() -> Vec<Case> {
    calls()
        .into_iter()
        .filter(|(name, _, _)| OPERATOR_CALLS.contains(name))
        .collect()
}

fn invalid() -> Vec<InvalidCase> {
    [authorize_invalid(), origin_invalid(), earlier_invalid()].concat()
}

fn authorize_invalid() -> Vec<InvalidCase> {
    vec![
        (
            "authorize amount as a number",
            parses::<Authorize>,
            authorize().tap("amount", json!(1)),
        ),
        (
            "authorize amount with a leading zero",
            parses::<Authorize>,
            authorize().tap("amount", json!("01")),
        ),
        (
            "authorize kind unknown",
            parses::<Authorize>,
            authorize().tap("kind", json!("spend")),
        ),
        (
            "authorize destination short",
            parses::<Authorize>,
            authorize().tap("destination", json!("bc1q")),
        ),
        (
            "authorize no outpoints",
            parses::<Authorize>,
            authorize().tap("inputs_or_nonce", json!([])),
        ),
        (
            "authorize outpoints unsorted",
            parses::<Authorize>,
            authorize().tap(
                "inputs_or_nonce",
                json!([{"txid":HASH,"vout":0},{"txid":TXID,"vout":0}]),
            ),
        ),
        (
            "authorize outpoint repeated",
            parses::<Authorize>,
            authorize().tap(
                "inputs_or_nonce",
                json!([{"txid":TXID,"vout":0},{"txid":TXID,"vout":0}]),
            ),
        ),
        (
            "authorize outpoint txid upper case",
            parses::<Authorize>,
            authorize().tap(
                "inputs_or_nonce",
                json!([{"txid":TXID.to_uppercase().replace('0', "A"),"vout":0}]),
            ),
        ),
        (
            "authorize outpoint vout past 2^32 - 1",
            parses::<Authorize>,
            authorize().tap(
                "inputs_or_nonce",
                json!([{"txid":TXID,"vout":4_294_967_296_u64}]),
            ),
        ),
        (
            "authorize outpoint with another field",
            parses::<Authorize>,
            authorize().tap("inputs_or_nonce", json!([{"txid":TXID,"vout":0,"x":1}])),
        ),
        (
            "authorize nonce past 2^53 - 1",
            parses::<Authorize>,
            authorize().tap("inputs_or_nonce", json!(9_007_199_254_740_992_u64)),
        ),
        (
            "authorize nonce negative",
            parses::<Authorize>,
            authorize().tap("inputs_or_nonce", json!(-1)),
        ),
    ]
}

fn origin_invalid() -> Vec<InvalidCase> {
    vec![
        (
            "credit origin empty",
            parses::<Credit>,
            credit_from(RAIL, &json!([])),
        ),
        (
            "credit origin null",
            parses::<Credit>,
            credit_from(RAIL, &json!(null)),
        ),
        (
            "credit origin not an array",
            parses::<Credit>,
            credit_from(RAIL, &json!(ADDRESS)),
        ),
        (
            "credit origin null twice",
            parses::<Credit>,
            credit_from(RAIL, &json!([null, null])),
        ),
        (
            "credit origin null not first",
            parses::<Credit>,
            credit_from(RAIL, &json!([ADDRESS, null])),
        ),
        (
            "credit origin unsorted",
            parses::<Credit>,
            credit_from(
                RAIL,
                &json!(["bcrt1qzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz", ADDRESS]),
            ),
        ),
        (
            "credit origin repeated",
            parses::<Credit>,
            credit_from(RAIL, &json!([ADDRESS, ADDRESS])),
        ),
        (
            "credit origin not an address",
            parses::<Credit>,
            credit_from(RAIL, &json!(["bc1q"])),
        ),
        (
            "credit origin of two on Ethereum",
            parses::<Credit>,
            credit_from(
                "USDT/ethereum",
                &json!([
                    "0x2dab38adbaa3000ba2e16914e86cb6b30445cb6b",
                    "0xdccca9b9bdd7bfe47e827c8354d18752bf7018de"
                ]),
            ),
        ),
        (
            "credit origin null on Ethereum",
            parses::<Credit>,
            credit_from("USDT/ethereum", &json!([null])),
        ),
    ]
}

fn earlier_invalid() -> Vec<InvalidCase> {
    vec![
        ("holder uppercase", parses::<Lease>, json!({"holder":"0000000000000000000000000000000A"})),
        ("holder not text", parses::<Lease>, json!({"holder":1})),
        ("rail unknown", parses::<RailQuery>, json!({"rail":"DOGE/mainnet"})),
        ("rail_pause cause operator", parses::<RailPause>, with_lease(json!({"rail":RAIL,"cause":"operator"}))),
        ("rail_pause cause reconciliation", parses::<RailPause>, with_lease(json!({"rail":RAIL,"cause":"reconciliation"}))),
        ("rail_pause cause region_loss", parses::<RailPause>, with_lease(json!({"rail":RAIL,"cause":"region_loss"}))),
        ("rail_pause cause unknown", parses::<RailPause>, with_lease(json!({"rail":RAIL,"cause":"stall"}))),
        ("rail_pause cause not text", parses::<RailPause>, with_lease(json!({"rail":RAIL,"cause":1}))),
        ("funding_stop on as text", parses::<FundingStop>, with_lease(json!({"rail":RAIL,"on":"true"}))),
        ("funding_stop on as a number", parses::<FundingStop>, with_lease(json!({"rail":RAIL,"on":1}))),
        ("reference_price asset lower case", parses::<AssetQuery>, json!({"asset":"btc"})),
        ("reference_price asset unknown", parses::<AssetQuery>, json!({"asset":"DOGE"})),
        ("token fractional", parses::<Address>, with_lease(json!({"account":ACCOUNT,"rail":RAIL,"address":ADDRESS})).tap_token(json!(1.5))),
        ("account not hex", parses::<Address>, with_lease(json!({"account":"zz","rail":RAIL,"address":ADDRESS}))),
        ("address short", parses::<Address>, with_lease(json!({"account":ACCOUNT,"rail":RAIL,"address":"abc"}))),
        ("identity token not text", parses::<Credit>, with_lease(json!({"rail":RAIL,"identity":identity().tap("token", json!(1)),"block":block()}))),
        ("identity amount leading zero", parses::<Credit>, with_lease(json!({"rail":RAIL,"identity":identity().tap("amount", json!("01")),"block":block()}))),
        ("identity network upper", parses::<Credit>, with_lease(json!({"rail":RAIL,"identity":identity().tap("network", json!("Bitcoin-Regtest")),"block":block()}))),
        ("identity to not an address", parses::<Credit>, with_lease(json!({"rail":RAIL,"identity":identity().tap("to", json!("x")),"block":block()}))),
        ("block height negative", parses::<Credit>, with_lease(json!({"rail":RAIL,"identity":identity(),"block":json!({"hash":HASH,"height":-1})}))),
        ("block height above 2^53 - 1", parses::<Credit>, with_lease(json!({"rail":RAIL,"identity":identity(),"block":json!({"hash":HASH,"height":9_007_199_254_740_992_u64})}))),
        ("identity k above 2^53 - 1", parses::<Credit>, with_lease(json!({"rail":RAIL,"identity":identity().tap("k", json!(9_007_199_254_740_992_u64)),"block":block()}))),
        ("block extra", parses::<Credit>, with_lease(json!({"rail":RAIL,"identity":identity(),"block":json!({"hash":HASH,"height":1,"extra":1})}))),
        ("occurrence zero", parses::<Removed>, with_lease(json!({"identity":identity(),"occurrence":0}))),
        ("prepared change above 2^53 - 1", parses::<Prepared>, prepared().tap("change", json!(9_007_199_254_740_992_u64))),
        ("prepared change negative", parses::<Prepared>, prepared().tap("change", json!(-1))),
        ("prepared change fractional", parses::<Prepared>, prepared().tap("change", json!(1.5))),
        ("prepared change text", parses::<Prepared>, prepared().tap("change", json!("1"))),
        ("occurrence above 2^53 - 1", parses::<Removed>, with_lease(json!({"identity":identity(),"occurrence":9_007_199_254_740_992_u64}))),
        ("pending attempt id above 2^53 - 1", parses::<Pending>, with_lease(json!({"rail":RAIL,"deposits":[],"attempts":[{"id":9_007_199_254_740_992_u64,"attempt":1,"confirmations":0}]}))),
        ("pending attempt above 2^53 - 1", parses::<Pending>, with_lease(json!({"rail":RAIL,"deposits":[],"attempts":[{"id":1,"attempt":9_007_199_254_740_992_u64,"confirmations":0}]}))),
        ("pending deposits above bound", parses::<Pending>, with_lease(json!({"rail":RAIL,"deposits":vec![json!({"identity":identity(),"confirmations":1});1001],"attempts":[]}))),
        ("pending confirmations fractional", parses::<Pending>, with_lease(json!({"rail":RAIL,"deposits":[{"identity":identity(),"confirmations":1.5}],"attempts":[]}))),
        ("prepared tx odd", parses::<Prepared>, with_lease(json!({"id":1,"attempt":1,"kind":"send","tx":"0","txid":TXID,"network_fee":"1","change":null,"expiry":null}))),
        ("prepared tx uppercase", parses::<Prepared>, with_lease(json!({"id":1,"attempt":1,"kind":"send","tx":"AB","txid":TXID,"network_fee":"1","change":null,"expiry":null}))),
        ("prepared kind unknown", parses::<Prepared>, with_lease(json!({"id":1,"attempt":1,"kind":"swap","tx":"00","txid":TXID,"network_fee":"1","change":null,"expiry":null}))),
        ("prepared change fractional", parses::<Prepared>, with_lease(json!({"id":1,"attempt":1,"kind":"send","tx":"00","txid":TXID,"network_fee":"1","change":1.5,"expiry":null}))),
        ("prepared expiry ungrammatical", parses::<Prepared>, with_lease(json!({"id":1,"attempt":1,"kind":"send","tx":"00","txid":TXID,"network_fee":"1","change":null,"expiry":"2026-01-01"})),),
        ("prepared fee not canonical", parses::<Prepared>, with_lease(json!({"id":1,"attempt":1,"kind":"send","tx":"00","txid":TXID,"network_fee":"01","change":null,"expiry":null}))),
        ("broadcast result unknown", parses::<Broadcast>, with_lease(json!({"id":1,"attempt":1,"result":"maybe","reason":null}))),
        ("broadcast reason not text", parses::<Broadcast>, with_lease(json!({"id":1,"attempt":1,"result":"refused","reason":1}))),
        ("broadcast reason control", parses::<Broadcast>, with_lease(json!({"id":1,"attempt":1,"result":"refused","reason":"a\u{0}b"}))),
        ("broadcast reason with a broadcast result", parses::<Broadcast>, with_lease(json!({"id":1,"attempt":1,"result":"broadcast","reason":"mempool full"}))),
        ("broadcast reason with an unknown result", parses::<Broadcast>, with_lease(json!({"id":1,"attempt":1,"result":"unknown","reason":"mempool full"}))),
        ("sent txid short", parses::<Sent>, with_lease(json!({"id":1,"attempt":1,"txid":"00"}))),
        ("completed block missing height", parses::<Completed>, with_lease(json!({"id":1,"attempt":1,"txid":TXID,"block":json!({"hash":HASH}),"network_fee":"1"}))),
        ("reopened attempt zero", parses::<Reopened>, with_lease(json!({"id":1,"attempt":0,"occurrence":1}))),
        ("paid_twice amount not canonical", parses::<PaidTwice>, with_lease(json!({"id":1,"attempt":1,"txid":TXID,"block":block(),"amount":"01","network_fee":"1"}))),
        ("failed proof empty", parses::<Failed>, with_lease(json!({"id":1,"proof":[],"network_fee":"1"}))),
        ("failed spenders empty", parses::<Failed>, with_lease(json!({"id":1,"proof":[{"attempt":1,"spenders":[]}],"network_fee":"1"}))),
        ("failed spenders unrising", parses::<Failed>, with_lease(json!({"id":1,"proof":[{"attempt":2,"spenders":[{"block":block(),"txid":TXID}]},{"attempt":1,"spenders":[{"block":block(),"txid":TXID}]}],"network_fee":"1"}))),
        ("failure_reversed id zero", parses::<FailureReversed>, with_lease(json!({"id":0,"occurrence":1}))),
        ("cursor feed unknown", parses::<Cursor>, with_lease(json!({"rail":RAIL,"feed":"withdrawals","position":block()}))),
        ("cursor position hash short", parses::<Cursor>, with_lease(json!({"rail":RAIL,"feed":"deposits","position":json!({"hash":"ff","height":1})}))),
        ("cursor position height not whole", parses::<Cursor>, with_lease(json!({"rail":RAIL,"feed":"deposits","position":json!({"hash":HASH,"height":"1"})}))),
        ("cut asset unknown", parses::<Cut>, with_lease(json!({"asset":"DOGE"}))),
        ("reconcile holdings not canonical", parses::<Reconcile>, reconcile().tap("holdings", json!("01"))),
        ("reconcile heights rail unknown", parses::<Reconcile>, reconcile().tap("heights", json!([{"block":block(),"rail":"DOGE/mainnet"}]))),
        ("reconcile final out attempt zero", parses::<Reconcile>, reconcile().tap("final_unjournaled_out", json!([{"amount":"1","attempt":0,"id":1}]))),
        ("reconcile foreign amount leading zero", parses::<Reconcile>, reconcile().tap("foreign", json!([identity().tap("amount", json!("01"))]))),
        ("reconcile heights unrising", parses::<Reconcile>, reconcile().tap("heights", json!([{"block":block(),"rail":"USDT/tron-nile"},{"block":block(),"rail":"BTC/bitcoin-regtest"}]))),
        ("reconcile final in unrising", parses::<Reconcile>, reconcile().tap("final_unjournaled_in", json!([identity().tap("amount", json!("2")),identity()]))),
        ("reconcile final out unrising", parses::<Reconcile>, reconcile().tap("final_unjournaled_out", json!([{"amount":"1","attempt":1,"id":2},{"amount":"1","attempt":1,"id":1}]))),
        ("reconcile foreign unrising", parses::<Reconcile>, reconcile().tap("foreign", json!([identity().tap("amount", json!("2")),identity()]))),
        ("house_address rail unknown", parses::<HouseAddress>, json!({"rail":"DOGE/mainnet","address":ADDRESS})),
        ("suspense_credit operator short", parses::<SuspenseCredit>, json!({"identity":identity(),"occurrence":1,"account":ACCOUNT,"operator":"11","evidence":"suspense"})),
        ("suspense_credit evidence empty", parses::<SuspenseCredit>, json!({"identity":identity(),"occurrence":1,"account":ACCOUNT,"operator":OPERATOR_1,"evidence":""})),
        ("house_adjust reason unknown", parses::<HouseAdjust>, json!({"asset":"BTC","amount":"-1","reason":"fees","evidence":"x","nonce":NONCE,"operators":operators()})),
        ("house_adjust signed zero", parses::<HouseAdjust>, json!({"asset":"BTC","amount":"-0","reason":"loss","evidence":"x","nonce":NONCE,"operators":operators()})),
        ("house_adjust nonce short", parses::<HouseAdjust>, json!({"asset":"BTC","amount":"-1","reason":"loss","evidence":"x","nonce":"00","operators":operators()})),
        ("house_adjust operators one", parses::<HouseAdjust>, json!({"asset":"BTC","amount":"-1","reason":"loss","evidence":"x","nonce":NONCE,"operators":[{"operator":OPERATOR_1,"signature":SIGNATURE}]})),
        ("house_adjust signature short", parses::<HouseAdjust>, json!({"asset":"BTC","amount":"-1","reason":"loss","evidence":"x","nonce":NONCE,"operators":[{"operator":OPERATOR_1,"signature":"00"},{"operator":OPERATOR_2,"signature":SIGNATURE}]})),
        ("house_adjust operators unrising", parses::<HouseAdjust>, json!({"asset":"BTC","amount":"-1","reason":"loss","evidence":"x","nonce":NONCE,"operators":[{"operator":OPERATOR_2,"signature":SIGNATURE},{"operator":OPERATOR_1,"signature":SIGNATURE}]})),
        ("limits_change limits missing asset", parses::<LimitsChange>, limits_change().tap("limits", json!({"BTC":{"ceiling":"1","day":null,"exchange_day":null,"net":null}}))),
        ("limits_change gas day", parses::<LimitsChange>, limits_change().tap("limits", limits().tap("ETH", json!({"ceiling":"1000000000000000000","day":"1","exchange_day":null,"net":null})))),
        ("limits_change btc without day", parses::<LimitsChange>, limits_change().tap("limits", limits().tap("BTC", json!({"ceiling":"2100000000000000","day":null,"exchange_day":null,"net":null})))),
        ("limits_change markets max lots zero", parses::<LimitsChange>, limits_change().tap("markets", json!({"BTC-USDT":{"max_lots":0,"max_open":200,"max_price":10_000_000_000i64,"max_value":"1000000000000","min_price":1}}))),
        ("limits_change markets extra entry", parses::<LimitsChange>, limits_change().tap("markets", json!({"BTC-USDT":{"max_lots":10_000,"max_open":200,"max_price":10_000_000_000i64,"max_value":"1000000000000","min_price":1},"ETH-USDT":{"max_lots":10_000,"max_open":200,"max_price":10_000_000_000i64,"max_value":"1000000000000","min_price":1}}))),
        ("limits_change nonce uppercase", parses::<LimitsChange>, limits_change().tap("nonce", json!("0000000000000000000000000000000A"))),
        ("verified_run seq zero", parses::<VerifiedRunSubmission>, verified_run().tap("seq", json!(0))),
        ("verified_run seq negative", parses::<VerifiedRunSubmission>, verified_run().tap("seq", json!(-1))),
        ("verified_run seq fractional", parses::<VerifiedRunSubmission>, verified_run().tap("seq", json!(1.5))),
        ("verified_run seq above 2^53 - 1", parses::<VerifiedRunSubmission>, verified_run().tap("seq", json!(9_007_199_254_740_992_u64))),
        ("reconcile cut seq above 2^53 - 1", parses::<Reconcile>, reconcile().tap("cut", json!({"gen":GEN,"seq":9_007_199_254_740_992_u64}))),
        ("verified_run generation uppercase", parses::<VerifiedRunSubmission>, verified_run().tap("generation", json!("0000000000000000000000000000000A"))),
        ("verified_run generation short", parses::<VerifiedRunSubmission>, verified_run().tap("generation", json!("01"))),
        ("verified_run hash uppercase", parses::<VerifiedRunSubmission>, verified_run().tap("hash", json!("000000000000000000000000000000000000000000000000000000000000000A"))),
        ("verified_run hash short", parses::<VerifiedRunSubmission>, verified_run().tap("hash", json!("ff"))),
        ("verified_run time not canonical", parses::<VerifiedRunSubmission>, verified_run().tap("verified_at", json!("2026-01-01T00:00:00Z"))),
        ("verified_run time space separator", parses::<VerifiedRunSubmission>, verified_run().tap("verified_at", json!("2026-01-01 00:00:00.000000Z"))),
        ("verified_run time not text", parses::<VerifiedRunSubmission>, verified_run().tap("verified_at", json!(1))),
        ("verified_run bucket empty", parses::<VerifiedRunSubmission>, verified_run().tap("bucket", json!(""))),
        ("verified_run bucket control", parses::<VerifiedRunSubmission>, verified_run().tap("bucket", json!("a\u{0}b"))),
        ("verified_run bucket not text", parses::<VerifiedRunSubmission>, verified_run().tap("bucket", json!(1))),
    ]
}

fn prepared() -> Value {
    with_lease(json!({
        "id":1,
        "attempt":1,
        "kind":"send",
        "tx":"00",
        "txid":TXID,
        "network_fee":"1",
        "change":null,
        "expiry":"2026-01-01T00:00:00.000000Z",
    }))
}

fn reconcile() -> Value {
    with_lease(json!({
        "asset":"BTC",
        "cut":position(),
        "heights":[{"block":block(),"rail":RAIL}],
        "holdings":"1",
        "final_unjournaled_in":[identity()],
        "final_unjournaled_out":[{"amount":"1","attempt":1,"id":1}],
        "foreign":[identity()],
    }))
}

fn limits_change() -> Value {
    json!({
        "limits":limits(),
        "markets":markets(),
        "nonce":NONCE,
        "operators":operators(),
    })
}

trait Tap {
    fn tap(self, key: &str, value: Value) -> Value;
    fn tap_token(self, value: Value) -> Value;
}

impl Tap for Value {
    fn tap(mut self, key: &str, value: Value) -> Value {
        self.as_object_mut()
            .expect("object")
            .insert(key.to_owned(), value);
        self
    }

    fn tap_token(mut self, value: Value) -> Value {
        self.as_object_mut()
            .expect("object")
            .insert("token".to_owned(), value);
        self
    }
}

#[test]
fn unknown_missing_and_invalid_fields_are_malformed() {
    for (name, valid, parse) in calls() {
        assert!(parse(valid.clone()), "{name}: a valid call is refused");
        let unknown = valid.clone().tap("extra", json!(1));
        assert!(!parse(unknown), "{name}: an unknown field is accepted");
        for field in valid.as_object().expect("object").keys() {
            let mut missing = valid.clone();
            missing.as_object_mut().expect("object").remove(field);
            assert!(!parse(missing), "{name}: a missing {field} is accepted");
        }
    }
    for (name, parse, invalid) in invalid() {
        assert!(!parse(invalid), "{name}: an invalid value is accepted");
    }
}

#[test]
fn a_five_key_limits_map_parses() {
    let five_key = json!({
        "BTC":{"ceiling":"2100000000000000","day":"1800000","deposit_day":"180000","exchange_day":"1800000","net":"90000"},
        "ETH":{"ceiling":"1000000000000000000000000000","day":null,"deposit_day":null,"exchange_day":null,"net":null},
        "TRX":{"ceiling":"1000000000000000000","day":null,"deposit_day":null,"exchange_day":null,"net":null},
        "USDT":{"ceiling":"1000000000000000000","day":"1000000000","deposit_day":"100000000","exchange_day":"1000000000","net":"50000000"},
    });
    assert!(
        parses::<LimitsChange>(limits_change().tap("limits", five_key)),
        "a five-key limits map, with a null deposit_day on the gas assets"
    );
}

#[test]
fn a_limits_map_with_deposit_day_on_only_some_assets_is_refused() {
    let partial = json!({
        "BTC":{"ceiling":"2100000000000000","day":"1800000","deposit_day":"180000","exchange_day":"1800000","net":"90000"},
        "ETH":{"ceiling":"1000000000000000000000000000","day":null,"exchange_day":null,"net":null},
        "TRX":{"ceiling":"1000000000000000000","day":null,"exchange_day":null,"net":null},
        "USDT":{"ceiling":"1000000000000000000","day":"1000000000","exchange_day":"1000000000","net":"50000000"},
    });
    assert!(
        !parses::<LimitsChange>(limits_change().tap("limits", partial)),
        "deposit_day on BTC and not on USDT is refused"
    );
}

#[test]
fn a_limits_usage_answer_carries_the_deposit_day_and_the_credited_sum() {
    let usage = fbx_server::LimitsUsage {
        net: 110_000_000,
        daily: 0,
        exchange_daily: 0,
        credit: 70_000_000,
        deposit_day: Some(100_000_000),
        house: 0,
        limits: AssetLimits {
            ceiling: 1_000_000_000_000_000_000,
            day: Some(1_000_000_000),
            exchange_day: Some(1_000_000_000),
            net: Some(250_000_000),
        },
    };
    let answer = limits_usage_answer(
        &usage,
        Position::new(Generation::new(1), 7),
        Asset::Usdt,
        fbx_core::AccountId::new(0xa001),
        20_766,
    );
    assert_eq!(answer["limits"]["deposit_day"], "100000000", "{answer}");
    assert_eq!(answer["deposits"]["account"], "70000000", "{answer}");
}

#[test]
fn record_numbers_at_two_to_the_fifty_three_minus_one_parse() {
    let max = 9_007_199_254_740_991_u64;
    assert!(
        parses::<Credit>(with_lease(
            json!({"rail":RAIL,"identity":identity(),"block":json!({"hash":HASH,"height":max})})
        )),
        "a block height of 2^53 - 1"
    );
    assert!(
        parses::<Credit>(with_lease(
            json!({"rail":RAIL,"identity":identity().tap("k", json!(max)),"block":block()})
        )),
        "an identity k of 2^53 - 1"
    );
    assert!(
        parses::<Removed>(with_lease(json!({"identity":identity(),"occurrence":max}))),
        "an occurrence of 2^53 - 1"
    );
    assert!(
        parses::<Pending>(with_lease(
            json!({"rail":RAIL,"deposits":[],"attempts":[{"id":max,"attempt":max,"confirmations":0}]})
        )),
        "an attempt id and attempt of 2^53 - 1"
    );
    assert!(
        parses::<Reconcile>(reconcile().tap("cut", json!({"gen":GEN,"seq":max}))),
        "a cut seq of 2^53 - 1"
    );
    assert!(
        parses::<VerifiedRunSubmission>(verified_run().tap("seq", json!(max))),
        "a verified run seq of 2^53 - 1"
    );
}

#[test]
fn a_prepared_change_is_null_or_a_whole_number_up_to_two_to_the_fifty_three_minus_one() {
    for (change, taken) in [
        (json!(null), true),
        (json!(0), true),
        (json!(9_007_199_254_740_991_u64), true),
        (json!(9_007_199_254_740_992_u64), false),
        (json!(u64::MAX), false),
    ] {
        assert_eq!(
            parses::<Prepared>(prepared().tap("change", change.clone())),
            taken,
            "a change of {change}"
        );
    }
}

#[test]
fn custody_writes_require_holder_and_token_and_operator_calls_reject_them() {
    for (name, valid, parse) in custody_writes() {
        assert!(parse(valid.clone()), "{name}: a valid call is refused");
        for field in ["holder", "token"] {
            let mut missing = valid.clone();
            missing.as_object_mut().expect("object").remove(field);
            assert!(
                !parse(missing),
                "{name}: a write without {field} is accepted"
            );
        }
        let fractional = valid.clone().tap_token(json!(1.5));
        assert!(!parse(fractional), "{name}: a fractional token is accepted");
    }
    for (name, valid, parse) in operator_calls() {
        assert!(parse(valid.clone()), "{name}: a valid call is refused");
        for field in ["holder", "token"] {
            let carrying = valid.clone().tap(field, json!(HOLDER));
            assert!(
                !parse(carrying),
                "{name}: an operator call carrying {field} is accepted"
            );
        }
    }
}

#[test]
fn write_answer_keeps_the_record_and_call_head_separate() {
    let record = Position::new(Generation::new(1), 2);
    let head = Position::new(Generation::new(1), 4);
    let answer = WriteAnswer::new(record, false, head, ());
    assert_eq!(answer.position, record);
    assert_eq!(answer.head, head);
    assert!(!answer.first);
}

#[test]
fn custody_errors_have_distinct_wire_answers() {
    use fbx_api::CustodyError;
    use fbx_api::internal_protocol::error_answer;
    assert_eq!(
        error_answer(&CustodyError::Lease),
        (409, json!({"code":"lease"}))
    );
    assert_eq!(
        error_answer(&CustodyError::Held),
        (409, json!({"code":"held"}))
    );
    assert_eq!(
        error_answer(&CustodyError::Refused("state".to_owned())),
        (409, json!({"code":"refused", "reason":"state"}))
    );
    assert_eq!(
        error_answer(&CustodyError::Failed("offline".to_owned())),
        (503, json!({"code":"unavailable", "outcome":"unknown"}))
    );
}

#[test]
fn a_price_age_is_rounded_up_to_the_next_whole_millisecond() {
    use fbx_api::internal_protocol::reference_price_answer;
    use std::time::Duration;
    let price = fbx_core::Price::new(6_543_210);
    for (age, age_ms) in [
        (Duration::ZERO, 0),
        (Duration::from_micros(1), 1),
        (Duration::from_millis(1), 1),
        (Duration::from_micros(1_001), 2),
        (Duration::from_micros(299_999_999), 300_000),
        (Duration::from_mins(5), 300_000),
    ] {
        assert_eq!(
            reference_price_answer(price, age),
            json!({"price": "65432.10", "age_ms": age_ms}),
            "an age of {age:?}"
        );
    }
}
