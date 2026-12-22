A test's `PostgreSQL` database, dropped when the test ends, whether it passes or fails.

The tests make a database each, `fbx_test_<16 hex>`. Left behind, they filled the test server's
disk, and the server had to leave a RAM disk for a slow one, which then failed timing bounds
(fbx-exchange issue #86). A test holds a [`Dropped`] for each database it makes; when the guard
goes, the database goes, its open connections ended (`DROP DATABASE ... WITH (FORCE)`).
`check/test_db_leftovers.sh` checks that a test run leaves none.

A test that needs a lease to lapse moves the database's lease clock with [`advance_lease_clock`]
instead of waiting for it (spec 1s section 1). Only the database owner can move it.
A test that must not lose its lease while it does slow work under a short one stops the clock
with [`freeze_lease_clock`], so only [`advance_lease_clock`] moves it, or stops it just inside
the lease with [`hold_lease_clock`]; either way only [`advance_lease_clock`] moves it on.

A test that bounds how much of the journal a path reads counts the rows with
[`journal_rows_read`]: the rows Postgres's own statistics say every session of the database has
read, after each other session has ended (plan 1zm). It is a count of rows, not a time.

A test that bounds what one transaction reads puts a [`RowCounter`] between the writer and the
server: it counts the rows (`DataRow` messages) the server sends in each transaction, ended by a
`ReadyForQuery` that reports the session idle (plan 1zm slice 2).

A test that must name a listen address before a binary binds it (a production listener refuses
port 0), or an address nothing listens on, asks [`own_loopback`]. Binding `127.0.0.1:0`, reading
the port and letting it go leaves the port free for any other process on the host until the
binary binds it (fbx-exchange issue #479). An own address is a `127.64.0.0/10` address made from
the process id, on a port below the kernel's ephemeral range: no other process is given it, so
there is nothing to hold between the choice and the bind.
