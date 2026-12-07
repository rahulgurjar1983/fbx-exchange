CREATE TABLE public.daily_count (
    day date NOT NULL,
    kind text NOT NULL,
    n integer NOT NULL DEFAULT 0 CHECK (n >= 0),
    PRIMARY KEY (day, kind)
);
CREATE TABLE public.feedback (
    id bigserial PRIMARY KEY,
    received_at timestamptz NOT NULL DEFAULT now(),
    identity text,
    view text NOT NULL,
    agent text NOT NULL,
    message text NOT NULL CHECK (message <> ''),
    may_reply boolean NOT NULL,
    listed_at timestamptz
);
