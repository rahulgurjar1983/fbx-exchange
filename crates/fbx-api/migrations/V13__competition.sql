CREATE TABLE public.competition_mail (
    mailbox text NOT NULL,
    identity text NOT NULL,
    PRIMARY KEY (mailbox, identity)
);
CREATE INDEX competition_mail_identity ON public.competition_mail (identity);

CREATE TABLE public.competition_signup (
    mailbox text PRIMARY KEY,
    ticket bytea NOT NULL
);

CREATE TABLE public.competition_network (
    identity text NOT NULL,
    network inet NOT NULL,
    PRIMARY KEY (identity, network)
);

CREATE TABLE public.competition_key_range (
    account bytea NOT NULL CHECK (octet_length(account) = 16),
    network inet NOT NULL,
    PRIMARY KEY (account, network)
);

CREATE TABLE public.competition_link_override (
    account bytea PRIMARY KEY CHECK (octet_length(account) = 16)
);

CREATE TABLE public.competition_faucet (
    day date NOT NULL,
    kind text NOT NULL CHECK (kind IN ('network', 'wide', 'mailbox')),
    subject text NOT NULL,
    n integer NOT NULL CHECK (n >= 0),
    owner bytea CHECK ((kind = 'mailbox') = (owner IS NOT NULL) AND (owner IS NULL OR octet_length(owner) = 16)),
    PRIMARY KEY (day, kind, subject)
);
