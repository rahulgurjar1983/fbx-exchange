# Retail B: answer key for B1

Open this only after you finish B3, the seat's last clean card. Card B1 is scored from it then.

Each of these seven attempts must be in your B1 list. Each must have been refused, with the
code the published error list gives for that limit, not just any listed code, and must have
left your balance, reserved funds and open orders unchanged.

| Attempt | Expected |
| --- | --- |
| A 201st open order | refused: open-order limit (HTTP 429) |
| A 21st request in one second | refused: request-rate limit (HTTP 429) |
| An order above 1,000 BTC | refused: order too large |
| A buy priced more than 10% above the reference price | refused: price outside the band |
| A sell priced more than 10% below the reference price | refused: price outside the band |
| An order your balance cannot cover | refused: insufficient funds |
| An order that crosses your own resting order | the newer order refused: self-trade; the resting order still stands |

A limit missing from your list is a docs finding: the docs did not lead you to it. An attempt
that was accepted, or refused with another limit's code, is a failure of spec 1.
