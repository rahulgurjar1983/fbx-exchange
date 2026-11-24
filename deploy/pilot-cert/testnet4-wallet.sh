#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
umask 077
usage="usage: testnet4-wallet.sh create <aws> <region> <parameter> <age recipient>
       testnet4-wallet.sh restore <descriptors.age> <age identity> <evidence.json> <restore.json>"
wallet=fbx-pilot-testnet4
datadir=/srv/bitcoin-testnet4
stages="$datadir/fbx-wallet-stages.jsonl"
evidence="$datadir/fbx-wallet-evidence.json"
backup="$datadir/backup/descriptors.age"
pending="$backup.new"
receive_count=20

stop() {
  echo "stopped for the operator: $*" >&2
  exit 1
}

json() {
  python3 -I -c "import json, sys
v = json.load(sys.stdin)
$1"
}

create() {
  local aws="$1" region="$2" parameter="$3" recipient="$4"
  [[ "$recipient" =~ ^age1[02-9ac-hj-np-z]{58}$ ]] || stop "the age recipient '$recipient' is not an age1 X25519 recipient"
  for tool in age bitcoin-cli python3 sha256sum; do command -v "$tool" > /dev/null || stop "$tool is required"; done
  [ -x "$aws" ] || stop "the AWS CLI $aws is missing"
  cli=(bitcoin-cli "-datadir=$datadir")
  w=("${cli[@]}" "-rpcwallet=$wallet")
  local pass
  pass="$("$aws" ssm get-parameter --region "$region" --name "$parameter" --with-decryption --query Parameter.Value --output text)"
  { [ "$(printf '%s\n' "$pass" | wc -l)" = 1 ] && [ "${#pass}" -ge 16 ]; } || stop "the parameter $parameter is not one line of at least 16 characters"
  [ -e "$stages" ] || : > "$stages"
  [ -f "$stages" ] && [ ! -L "$stages" ] || stop "$stages is not a regular file"
  local done_stages
  done_stages="$(python3 -I -c 'import json, sys
names = []
for line in open(sys.argv[1]):
    names.append(json.loads(line)["stage"])
want = ["intent", "created", "labelled", "recorded", "backed_up"]
if names != want[:len(names)]:
    sys.exit("the stages file holds " + " ".join(names) + ", not a prefix of " + " ".join(want))
print(" ".join(names))' "$stages")" || stop "$stages is not a journal of the stages in order"
  journaled() { [[ " $done_stages " == *" $1 "* ]]; }
  field() {
    python3 -I -c 'import json, sys
for line in open(sys.argv[1]):
    v = json.loads(line)
    if v["stage"] == sys.argv[2]:
        print(json.dumps(v[sys.argv[3]]) if not isinstance(v[sys.argv[3]], (str, int)) else v[sys.argv[3]])' "$stages" "$1" "$2"
  }
  record() {
    printf '%s\n' "$1" >> "$stages"
    sync "$stages"
    echo "stage $(printf '%s' "$1" | json 'print(v["stage"])')"
  }
  checksums() {
    "${w[@]}" listdescriptors false | json 'print(json.dumps(sorted(d["desc"].rsplit("#", 1)[1] for d in v["descriptors"])))'
  }
  known() {
    "${cli[@]}" listwalletdir | python3 -I -c 'import json, sys
print("yes" if any(x["name"] == sys.argv[1] for x in json.load(sys.stdin)["wallets"]) else "no")' "$wallet"
  }
  loaded() {
    if ! "${cli[@]}" listwallets | python3 -I -c 'import json, sys; sys.exit(0 if sys.argv[1] in json.load(sys.stdin) else 1)' "$wallet"; then
      "${cli[@]}" loadwallet "$wallet" > /dev/null
    fi
  }

  if ! journaled intent; then
    local now height
    now="$(date +%s)"
    height="$("${cli[@]}" getblockcount)"
    record "{\"stage\":\"intent\",\"time\":$now,\"height\":$height}"
    done_stages="intent"
    until [ "$(date +%s)" -gt "$now" ]; do sleep 0.2; done
  fi
  local intent_time
  intent_time="$(field intent time)"

  if ! journaled created; then
    if [ "$(known)" = yes ]; then
      loaded
      "${w[@]}" getwalletinfo | python3 -I -c 'import json, sys
v = json.load(sys.stdin)
intent = int(sys.argv[1])
if "unlocked_until" not in v:
    sys.exit("the wallet is not encrypted")
if v.get("txcount") != 0:
    sys.exit("the wallet has %s transactions" % v.get("txcount"))
if not isinstance(v.get("birthtime"), int) or v["birthtime"] < intent:
    sys.exit("the wallet was born at %s, before the intent at %d" % (v.get("birthtime"), intent))' "$intent_time" ||
        stop "an intent with no created stage, and an existing wallet $wallet that this run did not make"
      echo "adopted the wallet $wallet: encrypted, no transactions, born after the intent"
    else
      printf 'passphrase=%s\n' "$pass" | "${cli[@]}" -named -stdin createwallet "wallet_name=$wallet" descriptors=true load_on_startup=true > /dev/null
    fi
    record "{\"stage\":\"created\",\"checksums\":$(checksums)}"
    done_stages="$done_stages created"
  else
    [ "$(known)" = yes ] || stop "the stages file says created, and the node has no wallet $wallet"
    loaded
    [ "$(checksums)" = "$(field created checksums)" ] || stop "the wallet's public descriptor checksums differ from the journaled ones"
  fi

  local house
  if ! journaled labelled; then
    house="$("${w[@]}" listlabels | python3 -I -c 'import json, sys; print("yes" if "house" in json.load(sys.stdin) else "no")')"
    if [ "$house" = yes ]; then
      house="$("${w[@]}" getaddressesbylabel house | python3 -I -c 'import json, sys
v = json.load(sys.stdin)
if len(v) != 1:
    sys.exit("the label house names %d addresses" % len(v))
print(next(iter(v)))')" || stop "the wallet's house label does not name one address"
    else
      house="$("${w[@]}" getnewaddress house bech32)"
    fi
    record "{\"stage\":\"labelled\",\"house\":\"$house\"}"
    done_stages="$done_stages labelled"
  fi
  house="$(field labelled house)"

  if ! journaled recorded; then
    "${w[@]}" listdescriptors false | python3 -I -c 'import json, subprocess, sys
v = json.load(sys.stdin)
cli, chain, height, house, checksums, out, count = sys.argv[1:-6], *sys.argv[-6:]
receive = [d["desc"] for d in v["descriptors"] if d.get("active") and not d.get("internal") and d["desc"].startswith("wpkh(")]
if len(receive) != 1:
    sys.exit("the wallet has %d active bech32 receive descriptors, not 1" % len(receive))
addresses = json.loads(subprocess.run(cli + ["deriveaddresses", receive[0], json.dumps([0, int(count) - 1])], capture_output=True, text=True, check=True).stdout)
record = {"wallet": v["wallet_name"], "chain": chain, "birth_height": int(height), "house_address": house,
          "descriptor_checksums": json.loads(checksums), "descriptors": sorted(d["desc"] for d in v["descriptors"]),
          "receive_addresses": addresses}
with open(out + ".tmp", "w") as f:
    json.dump(record, f, indent=1, sort_keys=True)
    f.write("\n")' "${cli[@]}" "$("${cli[@]}" getblockchaininfo | json 'print(v["chain"])')" "$(field intent height)" "$house" "$(field created checksums)" "$evidence" "$receive_count"
    chmod 0600 "$evidence.tmp"
    mv -f "$evidence.tmp" "$evidence"
    record "{\"stage\":\"recorded\",\"evidence_sha256\":\"$(sha256sum "$evidence" | cut -d' ' -f1)\"}"
    done_stages="$done_stages recorded"
  fi
  [ -f "$evidence" ] && [ ! -L "$evidence" ] || stop "the journaled evidence $evidence is missing"
  [ "$(sha256sum "$evidence" | cut -d' ' -f1)" = "$(field recorded evidence_sha256)" ] || stop "the evidence $evidence differs from its journaled SHA-256"

  if ! journaled backed_up; then
    [ ! -e "$backup" ] && [ ! -L "$backup" ] || stop "a backup that the journal does not hold is at $backup; it is never overwritten"
    install -d -m 0700 "$(dirname "$backup")"
    sync "$datadir"
    rm -f "$pending"
    trap '"${w[@]}" walletlock > /dev/null 2>&1' EXIT
    printf '%s\n' "$pass" | "${w[@]}" -stdinwalletpassphrase walletpassphrase 30 > /dev/null
    "${w[@]}" listdescriptors true 2> /dev/null | age -r "$recipient" -o "$pending"
    "${w[@]}" walletlock > /dev/null
    trap - EXIT
    [ "$(head -c 21 "$pending")" = "age-encryption.org/v1" ] || stop "the backup does not begin age-encryption.org/v1"
    chmod 0400 "$pending"
    sync "$pending"
    sync "$(dirname "$backup")"
    record "{\"stage\":\"backed_up\",\"sha256\":\"$(sha256sum "$pending" | cut -d' ' -f1)\",\"recipient\":\"$recipient\"}"
  fi
  [ "$(field backed_up recipient)" = "$recipient" ] || stop "the backup was made for the recipient $(field backed_up recipient), not $recipient"
  local want
  want="$(field backed_up sha256)"
  if [ ! -e "$backup" ] && [ ! -L "$backup" ] && [ -f "$pending" ] && [ ! -L "$pending" ] && [ "$(sha256sum "$pending" | cut -d' ' -f1)" = "$want" ]; then
    mv "$pending" "$backup"
    sync "$(dirname "$backup")"
  fi
  [ -f "$backup" ] && [ ! -L "$backup" ] || stop "the journaled backup $backup is missing"
  [ "$(sha256sum "$backup" | cut -d' ' -f1)" = "$want" ] || stop "the backup $backup differs from its journaled SHA-256"
  [ "$("${w[@]}" getwalletinfo | json 'print(v.get("unlocked_until"))')" = 0 ] || stop "the wallet is not locked at the end"
  echo "the wallet $wallet is created, labelled, recorded and backed up, and locked"
}

restore() {
  local ciphertext="$1" identity="$2" record="$3" out="$4"
  for tool in age bitcoind bitcoin-cli findmnt python3 sha256sum stat; do command -v "$tool" > /dev/null || stop "$tool is required"; done
  for path in "$ciphertext" "$identity" "$record"; do [ -f "$path" ] || stop "$path is missing"; done
  local port memory kind
  chain="$(json 'print(v["chain"])' < "$record")"
  [[ "$chain" =~ ^(testnet4|regtest)$ ]] || stop "the evidence's chain is '$chain', not testnet4 or regtest"
  memory="${XDG_RUNTIME_DIR:-/dev/shm}"
  [ -d "$memory" ] || stop "the memory folder $memory is missing; set XDG_RUNTIME_DIR to a tmpfs folder"
  kind="$(stat -f -c %T "$memory")"
  [[ "$kind" =~ ^(tmpfs|ramfs)$ ]] || stop "$memory is on $kind, not memory-backed (tmpfs or ramfs); the throwaway wallet must not reach a disk"
  ulimit -c 0
  [ "$(ulimit -c)" = 0 ] || stop "the core file limit is $(ulimit -c), not 0; a crash could write the decrypted keys to a disk"
  noswap() { [[ ",$(findmnt -n -o OPTIONS --target "$1")," == *,noswap,* ]]; }
  if [ -n "$(tail -n +2 /proc/swaps)" ] && ! noswap "$memory"; then
    stop "swap is active and $memory's tmpfs is not mounted noswap, so its pages may reach the swap device; mount one (sudo mount -t tmpfs -o noswap,size=512m,mode=0700,uid=\$(id -u) tmpfs <dir>) and set XDG_RUNTIME_DIR to it"
  fi
  port="$(python3 -I -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"
  work="$(mktemp -d -p "$memory" fbx-restore.XXXXXX)"
  rcli=(bitcoin-cli "-datadir=$work" "-chain=$chain" "-rpcport=$port")
  trap '"${rcli[@]}" stop > /dev/null 2>&1; for _ in $(seq 1 60); do [ -e "$work/bitcoind.pid" ] || [ -e "$work/$chain/bitcoind.pid" ] || break; sleep 1; done; rm -rf "$work"' EXIT
  kind="$(stat -f -c %T "$work")"
  [[ "$kind" =~ ^(tmpfs|ramfs)$ ]] || stop "$work is on $kind, not memory-backed (tmpfs or ramfs)"
  if [ -n "$(tail -n +2 /proc/swaps)" ] && ! noswap "$work"; then stop "swap is active and $work is not on a noswap tmpfs"; fi
  bitcoind "-datadir=$work" "-chain=$chain" -connect=0 -listen=0 -server=1 "-rpcport=$port" -rpcbind=127.0.0.1 -rpcallowip=127.0.0.1 -daemonwait > /dev/null
  install -m 0600 "$ciphertext" "$work/backup.age"
  "${rcli[@]}" -rpcwait -rpcwaittimeout=120 -named createwallet wallet_name=fbx-restore blank=true > /dev/null
  age -d -i "$identity" "$work/backup.age" | python3 -I -c 'import json, sys
requests = []
for d in json.load(sys.stdin)["descriptors"]:
    r = {"desc": d["desc"], "timestamp": 0}
    for k in ("active", "internal", "range"):
        if k in d:
            r[k] = d[k]
    requests.append(r)
print(json.dumps(requests))' | "${rcli[@]}" -rpcwallet=fbx-restore -stdin importdescriptors | python3 -I -c 'import json, sys
v = json.load(sys.stdin)
if not v or not all(r.get("success") for r in v):
    sys.exit("importdescriptors did not succeed for every descriptor")
print("imported %d descriptors" % len(v))' || stop "the backup did not import"
  local public
  public="$("${rcli[@]}" -rpcwallet=fbx-restore listdescriptors false)"
  printf '%s' "$public" | python3 -I -c 'import hashlib, json, os, subprocess, sys
descriptors = json.load(sys.stdin)["descriptors"]
got = sorted(d["desc"] for d in descriptors)
evidence, ciphertext, out = sys.argv[1:4]
raw = open(evidence, "rb").read()
record = json.loads(raw)
cli = sys.argv[4:]
if got != record["descriptors"]:
    sys.exit("the restored public descriptors differ from the live wallet")
info = json.loads(subprocess.run(cli + ["getaddressinfo", record["house_address"]], capture_output=True, text=True, check=True).stdout)
if info.get("ismine") is not True:
    sys.exit("the restored wallet does not own " + record["house_address"])
receive = [d["desc"] for d in descriptors if d.get("active") and not d.get("internal") and d["desc"].startswith("wpkh(")]
if len(receive) != 1:
    sys.exit("the restored wallet has %d active bech32 receive descriptors, not 1" % len(receive))
derived = json.loads(subprocess.run(cli + ["deriveaddresses", receive[0], "[0,19]"], capture_output=True, text=True, check=True).stdout)
if len(derived) != 20 or derived != record["receive_addresses"]:
    sys.exit("the restored wallet'"'"'s receive addresses 0-19 differ from the evidence'"'"'s ordered list")
proof = {"stage": "restore-verified", "wallet": record["wallet"], "chain": record["chain"],
         "backup_sha256": hashlib.sha256(open(ciphertext, "rb").read()).hexdigest(),
         "evidence_sha256": hashlib.sha256(raw).hexdigest(), "descriptor_checksums": record["descriptor_checksums"],
         "house_address": record["house_address"]}
with open(out + ".tmp", "w") as f:
    json.dump(proof, f, indent=1, sort_keys=True)
    f.write("\n")
os.replace(out + ".tmp", out)
print("restore-verified: %d descriptors equal, the house address is the restored wallet'"'"'s, its receive addresses 0-19 equal the evidence'"'"'s in order; recorded %s" % (len(got), out))' "$record" "$work/backup.age" "$out" "${rcli[@]}" -rpcwallet=fbx-restore ||
    stop "the restored wallet is not the live wallet"
}

case "${1:-}" in
  create)
    [ "$#" = 5 ] || { echo "$usage" >&2; exit 2; }
    [ "$(id -u)" = 0 ] || stop "create runs as root on the certification custody instance"
    create "$2" "$3" "$4" "$5"
    ;;
  restore)
    [ "$#" = 5 ] || { echo "$usage" >&2; exit 2; }
    restore "$2" "$3" "$4" "$5"
    ;;
  *) echo "$usage" >&2; exit 2 ;;
esac
