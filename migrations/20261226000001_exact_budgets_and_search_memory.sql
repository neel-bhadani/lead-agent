-- Budgets are now exact rupees, like prices. 90 (lakh) becomes 9000000.
ALTER TABLE leads RENAME COLUMN max_price_lakh TO budget_rupees;
UPDATE leads SET budget_rupees = budget_rupees * 100000;

-- Buyer messages in a row whose search found nothing, and the last of those messages.
ALTER TABLE leads ADD COLUMN failed_searches INTEGER NOT NULL DEFAULT 0;
ALTER TABLE leads ADD COLUMN failed_search_message INTEGER;
-- Where the last property list started, and the buyer message that asked for it.
ALTER TABLE leads ADD COLUMN list_start INTEGER NOT NULL DEFAULT 0;
ALTER TABLE leads ADD COLUMN list_message INTEGER;
