CREATE TABLE public.page_error (
    id bigserial PRIMARY KEY,
    received_at timestamptz NOT NULL DEFAULT now(),
    identity text,
    view text NOT NULL,
    status integer,
    code text,
    message text NOT NULL CHECK (message <> '')
);
