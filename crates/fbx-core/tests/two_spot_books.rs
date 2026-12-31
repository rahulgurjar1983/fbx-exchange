#![doc = "Shared reserves and independent auction state for two spot books."]

use fbx_core::engine::{Engine, EngineConfig, Held, Place, Reject, Reply, SpotMarket, TimeInForce};
use fbx_core::{AccountId, BatchId, Lots, OrderId, Price, Seq, Side};

const BUYER: AccountId = AccountId::new(1);
const SELLER: AccountId = AccountId::new(2);
const ETH_REFERENCE: Option<Price> = Some(Price::new(200_000));
const BTC_REFERENCE: Option<Price> = Some(Price::new(8_000_000));

fn place(account: AccountId, client_id: u64, side: Side, price: Price, lots: u64) -> Place {
    Place {
        account,
        client_id,
        side,
        price,
        lots: Lots::new(lots),
        tif: TimeInForce::GoodTillCancelled,
    }
}

fn funded() -> Engine {
    let mut engine = Engine::new(EngineConfig::spec1());
    engine.open_account(BUYER, Seq::new(1)).unwrap();
    engine.enable_eth_spot();
    engine.open_account(SELLER, Seq::new(2)).unwrap();
    engine.faucet(BUYER, 3).unwrap();
    engine.faucet(SELLER, 3).unwrap();
    engine
}

#[test]
fn both_books_share_usdt_but_reuse_the_same_client_id_independently() {
    let mut engine = funded();
    let btc_buy = place(BUYER, 7, Side::Buy, BTC_REFERENCE.unwrap(), 1_000);
    let eth_buy = place(BUYER, 7, Side::Buy, ETH_REFERENCE.unwrap(), 10_000);
    let btc_answer = engine.place(btc_buy, Seq::new(3), BTC_REFERENCE);
    assert_eq!(
        btc_answer.reply,
        Reply::Accepted {
            order: OrderId::new(3)
        }
    );

    let mut eth = engine.market_mut(SpotMarket::EthUsdt).unwrap();
    assert_eq!(
        eth.place(eth_buy, Seq::new(4), ETH_REFERENCE).reply,
        Reply::Rejected(Reject::Funds)
    );
    assert_eq!(engine.funds(BUYER).usdt_reserved, 8_000_004_000);
    assert_eq!(
        engine.cancel(BUYER, OrderId::new(3), Seq::new(5)).reply,
        Reply::Cancelled {
            order: OrderId::new(3)
        }
    );

    let mut eth = engine.market_mut(SpotMarket::EthUsdt).unwrap();
    let eth_buy = Place {
        client_id: 8,
        ..eth_buy
    };
    let eth_answer = eth.place(eth_buy, Seq::new(6), ETH_REFERENCE);
    assert_eq!(
        eth_answer.reply,
        Reply::Accepted {
            order: OrderId::new(6)
        }
    );
    assert_eq!(eth.place(eth_buy, Seq::new(7), ETH_REFERENCE), eth_answer);
    assert_eq!(
        eth.cancel(BUYER, OrderId::new(3), Seq::new(8)).reply,
        Reply::Rejected(Reject::UnknownOrder)
    );
    assert_eq!(
        engine.place(btc_buy, Seq::new(9), BTC_REFERENCE),
        btc_answer
    );
    assert_eq!(engine.funds(BUYER).usdt_reserved, 2_000_004_000);
    assert!(engine.open_orders(BUYER).is_empty());
}

#[test]
fn eth_fill_and_queued_cancel_conserve_the_base_and_quote() {
    let mut engine = funded();
    let price = ETH_REFERENCE.unwrap();
    let sell = place(SELLER, 1, Side::Sell, price, 3);
    let buy = place(BUYER, 1, Side::Buy, price, 2);
    let mut eth = engine.market_mut(SpotMarket::EthUsdt).unwrap();
    assert!(!eth.book().has_work());
    eth.place(sell, Seq::new(3), ETH_REFERENCE);
    assert!(eth.book().has_work());
    assert_eq!(
        eth.book().open_orders(SELLER)[0].held,
        Held::Eth(300_000_000_000_000)
    );
    eth.place(buy, Seq::new(4), ETH_REFERENCE);
    eth.seal(BatchId::new(5), ETH_REFERENCE).unwrap();
    assert_eq!(
        eth.cancel(SELLER, OrderId::new(3), Seq::new(6)).reply,
        Reply::Queued {
            order: OrderId::new(3)
        }
    );
    eth.outcome().unwrap();
    assert_eq!(
        eth.apply_queued(Seq::new(7), ETH_REFERENCE)
            .unwrap()
            .1
            .reply,
        Reply::Cancelled {
            order: OrderId::new(3)
        }
    );
    assert!(!eth.book().has_work());

    assert_eq!(engine.eth_funds(BUYER), (1_000_200_000_000_000_000, 0));
    assert_eq!(engine.eth_funds(SELLER), (999_800_000_000_000_000, 0));
    assert_eq!(engine.funds(BUYER).btc_available, 10_000_000);
    assert_eq!(engine.funds(SELLER).btc_available, 10_000_000);
    assert_eq!(engine.funds(BUYER).usdt_available, 9_999_596_000);
    assert_eq!(engine.funds(SELLER).usdt_available, 10_000_396_000);
    assert_eq!(engine.fee_account(), 8_000);
    assert_eq!(engine.faucet(BUYER, 3), Err(Reject::FaucetUsed));
    assert!(engine.rotation().entries().next().is_none());
}

#[test]
fn rejection_of_an_eth_replacement_restores_the_exact_old_reserve() {
    let mut engine = funded();
    let price = ETH_REFERENCE.unwrap();
    let sell = place(SELLER, 1, Side::Sell, price, 8_000);
    let mut eth = engine.market_mut(SpotMarket::EthUsdt).unwrap();
    eth.place(sell, Seq::new(3), ETH_REFERENCE);
    let old = eth.book().open_orders(SELLER);
    assert_eq!(
        eth.modify(
            SELLER,
            OrderId::new(3),
            price,
            Lots::new(11_000),
            sell.lots,
            Seq::new(4),
            ETH_REFERENCE,
        )
        .reply,
        Reply::Rejected(Reject::Funds)
    );
    assert_eq!(eth.book().open_orders(SELLER), old);
    assert_eq!(
        engine.eth_funds(SELLER),
        (200_000_000_000_000_000, 800_000_000_000_000_000)
    );
}

#[test]
fn existing_faucet_days_survive_enabling_eth() {
    let mut engine = Engine::new(EngineConfig::spec1());
    engine.open_account(BUYER, Seq::new(1)).unwrap();
    engine.faucet(BUYER, 3).unwrap();
    assert!(engine.market_mut(SpotMarket::EthUsdt).is_none());
    assert_eq!(engine.eth_funds(BUYER), (0, 0));
    assert!(engine.enable_eth_spot());
    assert!(!engine.enable_eth_spot());
    assert_eq!(engine.faucet(BUYER, 3), Err(Reject::FaucetUsed));
    assert_eq!(engine.eth_funds(BUYER), (0, 0));
    assert_eq!(
        engine.faucet_paying(BUYER, 4, 0, 10_000_000_000),
        Err(Reject::FaucetEmpty)
    );
    assert_eq!(engine.eth_funds(BUYER), (0, 0));
    engine.faucet(BUYER, 4).unwrap();
    assert_eq!(engine.eth_funds(BUYER), (1_000_000_000_000_000_000, 0));
}
