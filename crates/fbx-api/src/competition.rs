//! Private identity signals and faucet quotas for the test-money competition.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::net::IpAddr;
use std::sync::LazyLock;

use rand::RngExt;

use crate::http::{address_unit, wide_unit};
use crate::keys::{KeyError, Keys};

const TODAY: &str = "(now() AT TIME ZONE 'UTC')::date";
const SMOKE_ADDRESS: &str = r"^smoke-[0-9]{8}t[0-9]{6}z-[0-9a-f]{8}-[ab]@pilot\.fbatchex\.com$";
const DOMAINS: &str = include_str!("../vendor/disposable-email-domains/domains.txt");
static DISPOSABLE: LazyLock<HashSet<&'static str>> = LazyLock::new(|| DOMAINS.lines().collect());

pub(crate) fn mailbox(email: &str) -> String {
    let plain = crate::sign_up::plain(email);
    let Some((local, domain)) = plain.rsplit_once('@') else {
        return plain;
    };
    let domain = domain.trim_end_matches('.');
    let local = match domain {
        "gmail.com" | "googlemail.com" | "outlook.com" | "hotmail.com" | "live.com" => {
            local.split_once('+').map_or(local, |(name, _)| name)
        }
        _ => local,
    };
    if matches!(domain, "gmail.com" | "googlemail.com") {
        let name: String = local.chars().filter(|&c| c != '.').collect();
        format!("{name}@gmail.com")
    } else {
        format!("{local}@{domain}")
    }
}

pub(crate) fn disposable(email: &str) -> bool {
    let plain = crate::sign_up::plain(email);
    let Some((_, domain)) = plain.rsplit_once('@') else {
        return false;
    };
    let domain = domain.trim_end_matches('.');
    DISPOSABLE.contains(domain)
        || domain.match_indices('.').any(|(at, _)| {
            DISPOSABLE.contains(domain.get(at.saturating_add(1)..).unwrap_or_default())
        })
}

pub(crate) struct Signup {
    address: String,
    ticket: Vec<u8>,
}

pub(crate) struct FaucetQuota {
    day: String,
    kinds: Vec<String>,
    subjects: Vec<String>,
}

impl Keys {
    pub(crate) async fn reserve_signup(
        &self,
        email: &str,
        identity: Option<&str>,
    ) -> Result<Option<Signup>, KeyError> {
        let address = mailbox(email);
        let ticket = rand::rng().random::<[u8; 16]>().to_vec();
        let mut db = self.store().lock().await;
        let tx = db.transaction().await?;
        let reserved = tx.execute(
            "INSERT INTO competition_signup (mailbox, ticket) VALUES ($1, $2) ON CONFLICT DO NOTHING",
            &[&address, &ticket],
        ).await?;
        if reserved == 0 {
            tx.rollback().await?;
            return Ok(None);
        }
        let used: bool = tx.query_one(
            "SELECT EXISTS (SELECT 1 FROM competition_mail WHERE mailbox = $1 AND identity IS DISTINCT FROM $2)",
            &[&address, &identity],
        ).await?.get(0);
        if used {
            tx.rollback().await?;
            return Ok(None);
        }
        tx.commit().await?;
        Ok(Some(Signup { address, ticket }))
    }

    pub(crate) async fn finish_signup(
        &self,
        signup: &Signup,
        identity: Option<&str>,
        client: IpAddr,
    ) -> Result<(), KeyError> {
        let mut db = self.store().lock().await;
        let tx = db.transaction().await?;
        if let Some(identity) = identity {
            tx.execute(
                "INSERT INTO competition_mail (mailbox, identity) VALUES ($1, $2) ON CONFLICT DO NOTHING",
                &[&signup.address, &identity],
            ).await?;
            tx.execute(
                "INSERT INTO competition_network (identity, network) VALUES ($1, $2::text::inet) ON CONFLICT DO NOTHING",
                &[&identity, &address_unit(client).to_string()],
            ).await?;
        }
        tx.execute(
            "DELETE FROM competition_signup WHERE mailbox = $1 AND ticket = $2",
            &[&signup.address, &signup.ticket],
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(crate) async fn import_mailboxes(
        &self,
        emails: &[(String, String)],
    ) -> Result<(), KeyError> {
        let (addresses, identities): (Vec<_>, Vec<_>) = emails
            .iter()
            .map(|(address, id)| (mailbox(address), id.clone()))
            .unzip();
        self.store().lock().await.execute(
            "INSERT INTO competition_mail (mailbox, identity)              SELECT * FROM unnest($1::text[], $2::text[]) WHERE true ON CONFLICT DO NOTHING",
            &[&addresses, &identities],
        ).await?;
        Ok(())
    }

    pub(crate) async fn observe_network(
        &self,
        identity: &str,
        client: IpAddr,
    ) -> Result<(), KeyError> {
        self.store().lock().await.execute(
            "INSERT INTO competition_network (identity, network) VALUES ($1, $2::text::inet) ON CONFLICT DO NOTHING",
            &[&identity, &address_unit(client).to_string()],
        ).await?;
        Ok(())
    }

    pub(crate) async fn faucet_network_exempt(&self, account: u128) -> Result<bool, KeyError> {
        let row = self
            .store()
            .lock()
            .await
            .query_one(
                "SELECT EXISTS (SELECT 1 FROM leaderboard_profile WHERE account = $1 AND operator) \
                 OR EXISTS (SELECT 1 FROM competition_mail JOIN account USING (identity) \
                            WHERE account = $1 AND mailbox ~ $2)",
                &[&account.to_be_bytes().as_slice(), &SMOKE_ADDRESS],
            )
            .await?;
        Ok(row.get(0))
    }

    pub(crate) async fn take_faucet_quota(
        &self,
        account: u128,
        client: IpAddr,
        network_exempt: bool,
    ) -> Result<Option<FaucetQuota>, KeyError> {
        let mut db = self.store().lock().await;
        let tx = db.transaction().await?;
        let account = account.to_be_bytes().to_vec();
        let mut places = Vec::new();
        if !network_exempt {
            places.push((
                "network",
                address_unit(client).to_string(),
                fbx_budget::FAUCET_PER_UNIT,
            ));
            if let Some(wide) = wide_unit(client) {
                places.push(("wide", wide.to_string(), fbx_budget::FAUCET_PER_WIDE));
            }
        }
        for row in tx.query(
            "SELECT mailbox FROM competition_mail JOIN account USING (identity) WHERE account = $1 ORDER BY mailbox",
            &[&account],
        ).await? {
            places.push(("mailbox", row.get(0), 1));
        }
        let day: String = tx
            .query_one(&format!("SELECT ({TODAY})::text"), &[])
            .await?
            .get(0);
        let mut quota = FaucetQuota {
            day,
            kinds: Vec::new(),
            subjects: Vec::new(),
        };
        for (kind, subject, limit) in places {
            let limit = i32::try_from(limit).unwrap_or(i32::MAX);
            let taken = tx.execute(
                "INSERT INTO competition_faucet (day, kind, subject, n, owner) \
                 VALUES ($1::text::date, $2, $3, 1, CASE WHEN $2 = 'mailbox' THEN $5::bytea END) \
                 ON CONFLICT (day, kind, subject) DO UPDATE SET n = competition_faucet.n + 1, owner = EXCLUDED.owner \
                 WHERE competition_faucet.n < $4 OR competition_faucet.owner = EXCLUDED.owner",
                &[&quota.day, &kind, &subject, &limit, &account],
            ).await?;
            if taken == 0 {
                tx.rollback().await?;
                return Ok(None);
            }
            quota.kinds.push(kind.to_owned());
            quota.subjects.push(subject);
        }
        tx.commit().await?;
        Ok(Some(quota))
    }

    pub(crate) async fn return_faucet_quota(&self, quota: &FaucetQuota) -> Result<(), KeyError> {
        self.store().lock().await.execute(
            "UPDATE competition_faucet AS place SET n = n - 1 \
             FROM unnest($2::text[], $3::text[]) AS held(kind, subject) \
             WHERE place.day = $1::text::date AND place.kind = held.kind AND place.subject = held.subject AND n > 0",
            &[&quota.day, &quota.kinds, &quota.subjects],
        ).await?;
        Ok(())
    }

    pub(crate) async fn competition_links_on(
        client: &tokio_postgres::Client,
    ) -> Result<HashMap<String, String>, KeyError> {
        let rows = client.query(
            "WITH sources AS ( \
               SELECT DISTINCT a.account, 'mail' AS kind, c.mailbox AS signal, NULL::inet AS network \
                 FROM competition_mail c JOIN account a USING (identity) \
               UNION SELECT a.account, 'network', NULL, c.network \
                 FROM competition_network c JOIN account a USING (identity) \
               UNION SELECT account, 'range', NULL, network FROM competition_key_range \
             ) \
             SELECT encode(s.account, 'hex'), s.kind, coalesce(s.signal, s.network::text) \
               FROM sources s LEFT JOIN competition_link_override o USING (account) \
               WHERE o.account IS NULL ORDER BY s.account",
            &[],
        ).await?;
        let evidence: Vec<(String, String, String)> = rows
            .iter()
            .map(|r| (r.get(0), r.get(1), r.get(2)))
            .collect();
        Ok(linked_accounts(&evidence))
    }
}

fn root(parents: &[usize], mut at: usize) -> usize {
    while parents[at] != at {
        at = parents[at];
    }
    at
}

fn link(parents: &mut [usize], a: usize, b: usize) {
    let a = root(parents, a);
    let b = root(parents, b);
    parents[a.max(b)] = a.min(b);
}

fn linked_accounts(evidence: &[(String, String, String)]) -> HashMap<String, String> {
    let ids: BTreeSet<&str> = evidence.iter().map(|(id, _, _)| id.as_str()).collect();
    let ids: Vec<&str> = ids.into_iter().collect();
    let mut parents: Vec<usize> = (0..ids.len()).collect();
    let mut seen = HashMap::new();
    let mut nets: HashMap<ipnet::IpNet, usize> = HashMap::new();
    for (id, kind, signal) in evidence {
        let Ok(at) = ids.binary_search(&id.as_str()) else {
            continue;
        };
        if kind == "mail" {
            if let Some(prior) = seen.insert(signal, at) {
                link(&mut parents, at, prior);
            }
        } else if let Ok(mut net) = signal.parse::<ipnet::IpNet>() {
            if kind == "network"
                && let ipnet::IpNet::V6(v6) = net
                && let Ok(unit) = ipnet::Ipv6Net::new(v6.addr(), 64)
            {
                net = ipnet::IpNet::V6(unit);
            }
            if let Some(prior) = nets.insert(net.trunc(), at) {
                link(&mut parents, at, prior);
            }
        }
    }
    for (net, at) in &nets {
        for length in 0..net.prefix_len() {
            if let Ok(outer) = ipnet::IpNet::new(net.addr(), length)
                && let Some(prior) = nets.get(&outer.trunc())
            {
                link(&mut parents, *at, *prior);
            }
        }
    }
    let representatives: Vec<usize> = parents
        .iter()
        .enumerate()
        .map(|(at, _)| root(&parents, at))
        .collect();
    let shared: HashSet<usize> = representatives
        .iter()
        .enumerate()
        .filter_map(|(at, &owner)| (at != owner).then_some(owner))
        .collect();
    ids.iter()
        .zip(representatives)
        .filter(|(_, owner)| shared.contains(owner))
        .map(|(id, owner)| ((*id).to_owned(), ids[owner].to_owned()))
        .collect()
}
