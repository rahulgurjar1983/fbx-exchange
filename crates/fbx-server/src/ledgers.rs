#[cfg(test)]
mod tests {
    use fbx_core::AccountId;
    use fbx_core::engine::{BTC_FAUCET_SATS, EngineConfig};
    use fbx_journal::{OperatorKey, Rail};

    use super::*;

    fn terms() -> Custody {
        Custody::new(
            Vec::<Rail>::new(),
            [
                OperatorKey::from_bytes([1; 32]),
                OperatorKey::from_bytes([2; 32]),
            ],
        )
        .expect("terms")
    }

    fn started() -> (Engine, Ledgers) {
        let mut engine = Engine::new(EngineConfig::spec1());
        engine
            .open_account(AccountId::new(7), fbx_core::Seq::new(1))
            .expect("open");
        engine.faucet(AccountId::new(7), 0).expect("faucet");
        let ledgers = Ledgers::start(terms(), &engine).expect("start");
        (engine, ledgers)
    }

    #[test]
    fn the_baseline_is_format_1_money_so_the_upgrade_conserves() {
        let (engine, ledgers) = started();
        ledgers
            .conserved(engine.fee_account())
            .expect("format 1's faucet money is the baseline");
    }

    #[test]
    fn a_satoshi_more_or_less_than_b_plus_j_is_not_conserved() {
        let (engine, mut ledgers) = started();
        for by in [1, -1] {
            let mut off = ledgers.clone();
            off.moved(Asset::Btc, by).expect("in range");
            off.conserved(engine.fee_account())
                .expect_err("one satoshi off");
        }
        let credit = [Credit {
            asset: Asset::Btc,
            amount: BTC_FAUCET_SATS,
        }];
        ledgers.draw(&credit).expect("in range");
        ledgers
            .conserved(engine.fee_account())
            .expect_err("a house drawn without a user credited");
        ledgers
            .moved(Asset::Btc, i128::from(BTC_FAUCET_SATS))
            .expect("in range");
        ledgers
            .conserved(engine.fee_account())
            .expect("the house's draw is the user's credit");
    }

    #[test]
    fn an_account_holding_a_ledger_id_stops_format_2_from_starting() {
        let mut engine = Engine::new(EngineConfig::spec1());
        let house = fbx_journal::ledger_id(fbx_journal::Ledger::House, Asset::Btc);
        engine
            .open_account(house, fbx_core::Seq::new(1))
            .expect("format 1 takes any id");
        let refused = Ledgers::start(terms(), &engine).expect_err("a ledger id in use");
        assert!(refused.is_refused(), "{refused:?}");
    }
}
