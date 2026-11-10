CREATE TABLE public.api_key_address (
    key bytea NOT NULL REFERENCES public.api_key (id),
    slot smallint NOT NULL CHECK (slot BETWEEN 1 AND 64),
    address inet NOT NULL,
    PRIMARY KEY (key, slot),
    UNIQUE (key, address)
);
