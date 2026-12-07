# fbx-operator

The operator's command line for a mainnet pilot journal (plan 1zq). It builds a signed pilot
record, shows it in plain words, refuses a record for another journal, generation or network
before anyone signs, signs it through `ssh-agent` with the operator's OpenSSH Ed25519 key, and
submits it to the operator listener. It never reads a private key and holds no server setting.
Every command takes `--dry-run`, which writes, signs and sends nothing.
