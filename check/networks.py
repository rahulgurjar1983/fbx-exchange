NETWORKS = {
    "bitcoin": {"family": "bitcoin", "part": "bc"},
    "bitcoin-testnet4": {"family": "bitcoin", "part": "tb"},
    "bitcoin-regtest": {"family": "bitcoin", "part": "bcrt"},
    "ethereum": {"family": "ethereum", "chain_id": 1},
    "ethereum-sepolia": {"family": "ethereum", "chain_id": 11_155_111},
    "ethereum-anvil": {"family": "ethereum", "chain_id": 31_337},
}
FAMILY_FEE_COIN = {"bitcoin": "BTC", "ethereum": "ETH"}


def family(network):
    return NETWORKS.get(network, {}).get("family")


def is_bitcoin(network):
    return family(network) == "bitcoin"


def is_ethereum(network):
    return family(network) == "ethereum"


def bitcoin_part(network):
    return NETWORKS.get(network, {}).get("part")


def chain_id(network):
    return NETWORKS.get(network, {}).get("chain_id")


def fee_coin(network):
    if family(network) is not None:
        return FAMILY_FEE_COIN[family(network)]
    if network.split("-", 1)[0] == "tron":
        return "TRX"
    raise KeyError(network)
