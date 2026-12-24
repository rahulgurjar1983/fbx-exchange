# fbx-core

The matching core of the FBX batch exchange.

It takes the sealed state of a batch and returns the outcome. It sets the clearing price
(spec 1 rule 9), allocates fills by price, then batch, then pro-rata by account (rules 8 and
10), breaks exact ties by rotation (rule 11) and holds a batch whose price is outside the
collar or that has no reference (rule 3).

The core does no I/O and reads no clock. The same sealed state (the open orders, the current
batch, the reference, the rotation numbers and the collar) always gives the same outcome. So a
replay that rebuilds that state exactly from the journal gets the same result.

Start at [`clear`]. The rules it follows are in spec 1, kept in the private operations repository. The Python
script `check/clearing_cases.py`, written apart from this crate, holds the worked books and tie
cases. `check/gen_vectors.py` makes 2,500 random books and uses it to work out their outcomes. The
Rust tests run it afresh on every test run and check all of them. Collar holds, missing references, input limits and the property tests are in Rust
only.

The [`engine`] module is the writer's single sequence around the core (rules 2 to 8): it takes
orders, cancels, modifies and cancel-alls, checks size, collar, funds, self-trade and open
orders, seals the open batch, applies the core's outcome to balances and reserves, expires IOC
orders, and then applies the requests queued against sealed orders one at a time in writer
order, each at the position the writer gives it. Every answer names the target order's batch.
It reads no clock: journal positions, days and reference prices (for orders and modifies alike)
are inputs, so the same inputs replay to the same state.
