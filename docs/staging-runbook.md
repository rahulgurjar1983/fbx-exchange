# Staging: try a deposit and a withdrawal yourself

This is a private copy of the exchange on our server 1 (192.168.68.131). It uses Bitcoin testnet4
coins, which are worth nothing. Your accounts and coins there are thrown away after each session.

## Before you start

- Ask for a session ("start staging"). You get back the time it stops: 24 hours later at first,
  and a week (168 hours) after its start once its first hourly snapshot is in (see below).
- You need your desktop (gurjar) on the home network and a testnet4 wallet, or ask us to send
  the test coins for you.

## From your phone

The staging page and the test mailbox will be given to you at their public `https://` addresses,
together with a password for the mailbox. Open the page and the mailbox on your phone and type
that password when the mailbox asks for it. You do not need the tunnel below on the phone.

## 1. Open the tunnel

On your desktop, open a terminal and run this one command. Leave the window open while you use
the page; close it when you are done.

```
ssh -i ~/.ssh/fbx-dl380 -N -L 8080:127.0.0.1:8080 -L 8025:127.0.0.1:8025 rahul@192.168.68.131
```

It prints nothing. That is normal.

## 2. Make an account

1. Open **http://127.0.0.1:8080** in your browser. Type it exactly; `localhost` does not work.
2. Choose **Create an account**. Any email address will do: no real email is sent.
3. Your code arrives in the test mailbox at **http://127.0.0.1:8025**. Open the newest mail and type
   the code on the page. The mailbox shows the mail of every test account.
4. Sign in. Scan the QR code with your authenticator app and type the code it shows.

## 3. Deposit

1. Open **Funds**. You see your deposit address and its QR code.
2. Send at least 0.0001 test BTC to that address from your testnet4 wallet.
3. Your deposit shows as **Pending** with a count of confirmations, starting at 0. It is
   credited after 6. Test blocks come in bursts: on 12 December one deposit took 6 minutes,
   and another waited 4.6 hours for its first confirmation. Plan for an hour or more.
4. When it says **Credited**, your BTC balance goes up.

## If a deposit is held

A deposit can arrive but not be credited: it is over the exchange's deposit cap, below the
minimum, sent from an address that is not yours, or on a route that is closed. It appears under
**Funds**, in **Funds history**, with its transaction id and the words:

> Needs operator review: ... not credited (...). The coins are held, not lost; contact us and the
> operators will credit them or send them back.

Your available balance does not change. Do not send it again. Give us the transaction id from
that line.

## Test coins come from us, not the page

This copy has no **Claim faucet** button. Its faucet would pay from a house this copy does not
have, so a claim could only come back empty. Ask us to send testnet4 coins to your deposit
address instead.

## 4. Withdraw

1. Under **Withdraw**, paste an address from your testnet4 wallet and an amount of at least 0.0001
   BTC. Choose **Review**.
2. Tick the box, type the last 4 characters of the address, and choose **Send withdrawal**.
3. You see **Withdrawal requested**, then the transaction id, then the confirmations, then
   **Completed**. This also takes an hour or more.

## The time limit

The copy stops by itself at the time you were given. After that the page does not open and it
cannot be started again; only a wipe and a new session help. Nothing is lost at the stop: coins
still in it stay there until the wipe.

A new copy stops 24 hours after its start. About an hour in, its first hourly snapshot is written
in the bounded form (encoding 5, "the switch"); the copy stops growing with time from then on.
Once that snapshot is in, the operator runs `deploy/staging/extend.sh testnet4` and the stop moves
to 168 hours after the start. It checks the copy's own records for that snapshot first and refuses
without it; it sets the new stop before it removes the old one, so a stop is always set.

## When you are done

Close the tunnel window and ask for a wipe ("wipe staging"). Before the wipe deletes the accounts,
it sweeps the coins the copy still holds to our test wallet; it refuses to delete anything while a
wallet holds coins. A new session starts fresh.

## For the operator

`extend.sh` moves the stop from 24 to 168 hours after the start, only once the journal's newest
snapshot record is encoding 5 and belongs to this copy's launch; run it after the first hourly
snapshot. A restart (`up.sh` again) of an extended copy checks that record again before it sets the
168 hour stop.

`wipe.sh` reports each wallet's balance and refuses while any of them holds coins. Sweep them to our
test wallet, then the wipe deletes the accounts, the journal and the mail and keeps only the chain.
The address comes from the funder wallet `fbx-staging-funder`, which lives on the chain volume and
outlives a wipe; read one from the stack's node:

```
docker exec fbx-staging-bitcoind-1 bitcoin-cli -chain=testnet4 -datadir=/data -rpcconnect=127.0.0.1 \
  -rpccookiefile=/run/bitcoin/rpc.cookie -rpcwallet=fbx-staging-funder getnewaddress sweep bech32
```

Then run the wipe with that address:

```
deploy/staging/wipe.sh testnet4 --sweep <that address>
```

`--abandon` leaves the coins on the chain volume instead of sweeping them.

If the journey stops because the chain did not confirm within its wait, it exits 3 and names the step,
the txid and the address. Run it again with the same evidence folder: it signs in again as the account
kept in the stack's state and holds the deposit and withdrawal already sent, so it sends no second one.

The regtest page check (`check/staging_page.py`) keeps `over-cap.png`,
`over-cap-restart.png` and `outcome.json` in `~/.local/state/fbx-staging-page-evidence/<launch>`
(or the folder named by `FBX_STAGING_EVIDENCE`, or its one argument) even though it wipes the
journal. `outcome.json` holds the txid, the `over_limit` reason, the amount and the unchanged
available balance; the screenshots show the held line after a reload and after the exchange
restarts, with no Claim faucet.
