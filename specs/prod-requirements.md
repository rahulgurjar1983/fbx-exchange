# What production needs, by participant

Status: draft for Rahul, 2026-11-03, revised after Codex review 4. Every spec builds toward this
list, and nothing is built that production would throw away.

**Which rules.** We have not chosen a jurisdiction (Rahul: "leave it for now"). The rules
checked are EU MiCA (Regulation (EU) 2023/1114) and its technical standards, EU DORA and GDPR,
US SEC 17a-4 and CFTC 1.31, and New York's BitLicense record rule. Where they differ, the
records follow the strictest. Market rules (transparency, collar, no own trading) follow MiCA
by our choice, not Rahul's; where he rules otherwise, the row says so. This list is an engineering target, not legal advice. Counsel
signs off an applicability matrix before any licence application, and retention and export
settings are configuration. The aim is that a different answer from counsel means changing
settings, not redesigning the records.

**Real money** starts only when specs 2 to 5 are done, counsel has signed off, and a licence is
granted. Spec 1 is the core that production will run, opened in certification with test assets.

## Retail trader

| Needs | Rule or reason | Spec |
| --- | --- | --- |
| A real account with email, password and a second factor; session expiry and revocation | account takeover is the top retail loss | 1 |
| Account recovery that cannot be used to take over an account | same | 2 |
| Identity checks and anti-money-laundering screening before trading | EU AML Regulation (EU) 2024/1624 (CASPs are obliged entities); MiCA Art. 76(7)(h) | 2 |
| Published, non-discretionary market rules; one price per batch for everyone | MiCA Art. 76(1)(e) | 1 |
| Clearly wrong orders stopped (price collar, size cap) | MiCA Art. 76(7)(d) | 1 |
| Confirmations and a full history of their own orders and fills | complaints, tax | 1 |
| Fee and risk disclosures | MiCA Art. 66, 76(13) | 2 |
| A complaints route | MiCA Art. 71 | 2 |
| Deposits and withdrawals; on-chain settlement started within 24 hours of a trade | MiCA Art. 76(12) | 3 |

## Market maker

| Needs | Rule or reason | Spec |
| --- | --- | --- |
| A certification environment running the production core and rules | makers test there before risking money | 1 |
| Outside makers and retail traders, not involved in building it, test in certification before real money | spec 1 is tested by Rahul alone (2026-11-04), who knows the design; strangers find what he cannot | 5 |
| A stable, versioned, signed REST API and a `ccxt` package | how bots connect | 1 |
| Good-till-cancelled and immediate-or-cancel orders; cancel-all (kill switch) | risk control | 1 |
| Exact, published rules for seal time, price, priority and allocation | they price quotes on it | 1 |
| Resting orders outrank new ones at the same price | reason to quote early | 1 |
| Protection from sniping: the batch price favours resting orders. When their fills decide it (rule 9 step 2), it gives them the most improvement in total, and when only one side's resting orders fill, that is the aggressive end | makers keep the improvement, so stale quotes are not picked off cheaply; the tester kit's scorecard shows how often it held | 1 |
| Order-state reconciliation: open orders and fills by sequence number | recover after a disconnect | 1 |
| Published rate limits, error codes and a status page for incidents | bot design, operations | 1 |
| A written market-maker agreement and a fee schedule that does not reward disorderly trading | MiCA Art. 76(13) for fees | 2 |
| Streaming market data (WebSocket), drop copy, FIX | latency, reconciliation, desk standards | 4 |

## Custodian and settlement

| Needs | Rule or reason | Spec |
| --- | --- | --- |
| Client coins and money kept apart from ours, with a record of who owns what | MiCA Art. 70, 75 | 3 |
| Keys held by a custody provider under contract (MPC or HSM), with a tested recovery | MiCA Art. 75 | 3 |
| Deposits credited only after a set number of confirmations; chain reorganizations handled | double-spend risk | 3 |
| Withdrawals with address allowlists, limits and two-person approval for large amounts | theft risk | 3 |
| Sanctions screening and the travel rule on transfers | EU Regulation (EU) 2023/1113 | 3 |
| Daily reconciliation of client balances against on-chain and bank holdings; breaks escalated | MiCA Art. 70, 75 | 3 |
| A loss-handling and insolvency plan that keeps client assets out of our estate | MiCA Art. 70, 75 | 3 |

## Operator (us)

| Needs | Rule or reason | Spec |
| --- | --- | --- |
| We never trade on our own platform | MiCA Art. 76(5) | 1 |
| Every event recorded completely and unaltered; no acknowledged event lost in a single-zone failure; a second-region backup by S3 Replication (Rahul, 2026-11-04: one region before publishing), so losing the primary region loses everything after the backup's last verified record (normally seconds, no fixed maximum) | MiCA Art. 76(15), RTS 2025/416 | 1 |
| Restore from snapshots plus the journal, tested every week | MiCA Art. 76(7)(a), (f) | 1 |
| Clocks traceable to UTC; trading stops if the clock cannot be trusted | MiFID business-clock rules (Delegated Reg. (EU) 2025/1155, which replaced 2017/574 from 2026-03-02) as the model | 1 |
| Post-trade data published: each transaction as close to real time as technically possible, at most 30 seconds (a miss in a records outage is journaled) | MiCA Art. 76(10); RTS 2025/417 Art. 3, 4 and Annex II | 1 |
| **Known gap (Rahul, 2026-11-04):** no pre-trade data. MiCA requires the indicative auction price and volume continuously, with no waivers; counsel or a non-EU launch must clear this | MiCA Art. 76(9); RTS 2025/417 Art. 2 and Annex I Table 1 row 3 | 1 |
| Market abuse surveillance and suspicious-order reports | MiCA Art. 76(7)(g), 76(8), Art. 92 | 2 |
| Capacity for peak load and orderly trading under stress, proven by load tests | MiCA Art. 76(7)(b), (c) | 4 |
| A hot standby and a business continuity plan | MiCA Art. 76(7)(f) | 4 |
| ICT risk management, incident reports, penetration tests, separated admin access, change control | EU DORA (Regulation (EU) 2022/2554) | 4 |

## Regulator and auditor

| Needs | Rule or reason | Spec |
| --- | --- | --- |
| Every field of the order-record standard captured, or marked not applicable with a reason | RTS 2025/416 Annex Table 2 | 1 |
| Timestamps in UTC to the microsecond and a sequence number for every event | RTS 2025/416 Art. 6, 8; fields 8, 14 | 1 |
| Write-once storage, or an audit trail that can rebuild any changed record, plus an independent backup copy | SEC 17a-4(f) as amended in 2022 | 1 |
| At least 7 years of retention, readable throughout, with legal holds | 23 NYCRR 200.12 (7 years); CFTC 1.31 (readily accessible); MiCA Art. 76(15) (5 years) | 1 |
| Export in the regulator's own format (for MiCA, JSON built to ISO 20022) | RTS 2025/416 Art. 1(2) | 5 (data captured in 1) |
| Personal data kept apart from trade records, and the link between them kept as long as the records are | GDPR Art. 17(3)(b) | 1 |

## Specs after spec 1 (order to be set by Rahul's spec 1 notes)

2. Identity checks, account recovery, surveillance, complaints, disclosures, the market-maker agreement.
3. Custody, deposits, withdrawals, settlement, reconciliation.
4. Streaming data, drop copy, FIX, hot standby, load tests, DORA controls.
5. The licence: jurisdiction, regulator report formats, counsel sign-off, go-live.
