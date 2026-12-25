-- Reserves become savings goals. A goal has a priority across all accounts
-- and draws on its accounts in order; goals of the same priority share an
-- account by target or by weight. The old rules (fixed, percent, remainder)
-- are gone.

CREATE TABLE savings_goals (
    id               TEXT PRIMARY KEY NOT NULL,
    portfolio_id     TEXT NOT NULL REFERENCES portfolios (id) ON DELETE CASCADE,
    name             TEXT NOT NULL,
    priority         INTEGER NOT NULL CHECK (priority BETWEEN 1 AND 5),
    target_amount    TEXT NOT NULL,                      -- zero until the user sets one
    target_currency  TEXT NOT NULL,
    created_at       TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX savings_goals_portfolio ON savings_goals (portfolio_id);

CREATE TABLE savings_goal_accounts (
    goal_id     TEXT NOT NULL REFERENCES savings_goals (id) ON DELETE CASCADE,
    account_id  TEXT NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    position    INTEGER NOT NULL,                        -- the lowest is used first
    weight      INTEGER CHECK (weight BETWEEN 0 AND 100),
    PRIMARY KEY (goal_id, account_id)
);
CREATE INDEX savings_goal_accounts_account ON savings_goal_accounts (account_id);

-- A request for a new goal can arrive again after someone deleted that goal,
-- and must not bring it back.
CREATE TABLE deleted_savings_goals (
    id            TEXT PRIMARY KEY NOT NULL,
    portfolio_id  TEXT NOT NULL REFERENCES portfolios (id) ON DELETE CASCADE
);
CREATE INDEX deleted_savings_goals_portfolio ON deleted_savings_goals (portfolio_id);

ALTER TABLE accounts ADD COLUMN goal_weighting TEXT NOT NULL DEFAULT 'by_target'
    CHECK (goal_weighting IN ('by_target', 'custom'));

-- Cash accounts without rules belonged to the first reserve for their kind.
CREATE VIEW reserve_links AS
SELECT al.reserve_id, a.id AS account_id, a.name, a.currency, a.archived,
       CASE WHEN al.type = 'fixed' AND NOT a.archived THEN CAST(al.value AS REAL) END AS fixed
FROM allocations al
JOIN accounts a ON a.id = al.account_id
WHERE a.kind <> 'credit_card'
UNION ALL
SELECT (SELECT r.id FROM reserves r
        WHERE r.portfolio_id = a.portfolio_id
          AND r.kind = CASE a.kind
                  WHEN 'savings' THEN 'instant_access'
                  WHEN 'fixed_term' THEN 'fixed_term'
                  ELSE 'cashflow'
              END
        ORDER BY r.created_at, r.id LIMIT 1),
       a.id, a.name, a.currency, a.archived, NULL
FROM accounts a
WHERE a.kind IN ('checking', 'cash', 'savings', 'fixed_term')
  AND NOT a.archived
  AND NOT EXISTS (SELECT 1 FROM allocations al WHERE al.account_id = a.id);

-- A goal has one currency. A reserve with accounts in others becomes several
-- goals.
CREATE TABLE reserve_goals AS
WITH named AS (
    SELECT r.*, COALESCE(
        r.target_currency,
        (SELECT l.currency FROM reserve_links l WHERE l.reserve_id = r.id
         ORDER BY l.archived, l.currency <> p.base_currency, l.fixed IS NULL, l.name, l.account_id LIMIT 1),
        p.base_currency) AS currency
    FROM reserves r
    JOIN portfolios p ON p.id = r.portfolio_id
)
SELECT id AS goal_id, id AS reserve_id, name, target_amount, currency FROM named
UNION ALL
SELECT lower(printf('%s-%s-4%s-8%s-%s', hex(randomblob(4)), hex(randomblob(2)),
                    substr(hex(randomblob(2)), 2), substr(hex(randomblob(2)), 2), hex(randomblob(6)))),
       n.id, substr(n.name, 1, 94) || ' (' || l.currency || ')', NULL, l.currency
FROM named n
JOIN (SELECT DISTINCT reserve_id, currency FROM reserve_links) l
    ON l.reserve_id = n.id AND l.currency <> n.currency;

INSERT INTO savings_goals
    (id, portfolio_id, name, priority, target_amount, target_currency, created_at)
WITH sized AS (
    SELECT g.*, COALESCE(
        (SELECT SUM(l.fixed) FROM reserve_links l
         WHERE l.reserve_id = g.reserve_id AND l.currency = g.currency), 0) AS fixed
    FROM reserve_goals g
)
SELECT s.goal_id, r.portfolio_id, s.name,
       CASE WHEN s.fixed > 0 THEN 1 ELSE 2 END,
       -- Nothing above the largest target the API takes: it could not be saved
       -- again, and a longer sum could not even be read.
       CASE WHEN CAST(s.target_amount AS REAL) > 100000000000000 THEN '100000000000000'
            WHEN CAST(s.target_amount AS REAL) > 0 THEN s.target_amount
            ELSE printf('%.2f', MIN(s.fixed, 100000000000000)) END,
       s.currency,
       r.created_at
FROM sized s
JOIN reserves r ON r.id = s.reserve_id;

INSERT INTO savings_goal_accounts (goal_id, account_id, position)
SELECT g.goal_id, l.account_id,
       ROW_NUMBER() OVER (PARTITION BY g.goal_id ORDER BY l.name, l.account_id) - 1
FROM reserve_links l
JOIN reserve_goals g ON g.reserve_id = l.reserve_id AND g.currency = l.currency;

DROP TABLE reserve_goals;
DROP VIEW reserve_links;
DROP TABLE allocations;
DROP TABLE reserves;
