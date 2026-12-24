-- What the AI used, one row for each builder, month (such as '2026-12') and model.
-- Prices are not here: the estimate is worked out from ai-prices.json.
CREATE TABLE ai_tokens (
    builder_id INTEGER NOT NULL REFERENCES builders (id),
    month TEXT NOT NULL,
    model TEXT NOT NULL,
    -- Input that was not in a cache.
    input INTEGER NOT NULL,
    cache_write INTEGER NOT NULL,
    cache_read INTEGER NOT NULL,
    output INTEGER NOT NULL,
    PRIMARY KEY (builder_id, month, model)
);
