import hashlib
import hmac

p = 2**256 - 2**32 - 977
n = 0xFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFEBAAEDCE6AF48A03BBFD25E8CD0364141
G = (0x79BE667EF9DCBBAC55A06295CE870B07029BFCDB2DCE28D959F2815B16F81798, 0x483ADA7726A3C4655DA4FBFC0E1108A8FD17B448A68554199C47D08FFB10D4B8)


def point_add(P, Q):
    if P is None:
        return Q
    if Q is None:
        return P
    if P[0] == Q[0] and (P[1] + Q[1]) % p == 0:
        return None
    if P == Q:
        slope = 3 * P[0] * P[0] * pow(2 * P[1], p - 2, p) % p
    else:
        slope = (Q[1] - P[1]) * pow(Q[0] - P[0], p - 2, p) % p
    x = (slope * slope - P[0] - Q[0]) % p
    return (x, (slope * (P[0] - x) - P[1]) % p)


def point_mul(k, P):
    R = None
    while k:
        if k & 1:
            R = point_add(R, P)
        P = point_add(P, P)
        k >>= 1
    return R


def lift_x(x, odd):
    if not 0 <= x < p:
        return None
    y2 = (pow(x, 3, p) + 7) % p
    y = pow(y2, (p + 1) // 4, p)
    if y * y % p != y2:
        return None
    return (x, y if y % 2 == odd else p - y)


def public_key(secret):
    return point_mul(int.from_bytes(secret, "big"), G)


def nonce_rfc6979(secret, digest):
    v, k = b"\x01" * 32, b"\x00" * 32
    h = (int.from_bytes(digest, "big") % n).to_bytes(32, "big")
    k = hmac.new(k, v + b"\x00" + secret + h, hashlib.sha256).digest()
    v = hmac.new(k, v, hashlib.sha256).digest()
    k = hmac.new(k, v + b"\x01" + secret + h, hashlib.sha256).digest()
    v = hmac.new(k, v, hashlib.sha256).digest()
    while True:
        v = hmac.new(k, v, hashlib.sha256).digest()
        candidate = int.from_bytes(v, "big")
        if 1 <= candidate < n:
            return candidate
        k = hmac.new(k, v + b"\x00", hashlib.sha256).digest()
        v = hmac.new(k, v, hashlib.sha256).digest()


def sign(secret, digest):
    d = int.from_bytes(secret, "big")
    e = int.from_bytes(digest, "big") % n
    k = nonce_rfc6979(secret, digest)
    R = point_mul(k, G)
    r = R[0] % n
    s = pow(k, n - 2, n) * (e + r * d) % n
    parity = R[1] & 1
    if R[0] >= n or r == 0 or s == 0:
        raise ValueError("RFC 6979 nonce gives no recoverable signature")
    if s > n // 2:
        s, parity = n - s, parity ^ 1
    return r, s, parity


def recover(digest, r, s, parity):
    if not (1 <= r < n and 1 <= s < n and parity in (0, 1)):
        return None
    R = lift_x(r, parity)
    if R is None:
        return None
    e = int.from_bytes(digest, "big") % n
    inverse = pow(r, n - 2, n)
    Q = point_add(point_mul(s * inverse % n, R), point_mul((n - e) * inverse % n, G))
    return Q
