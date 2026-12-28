ALTER TABLE environments ADD COLUMN is_protected BOOLEAN DEFAULT 0 NOT NULL;

UPDATE environments SET is_protected = 1
WHERE lower(name) IN ('prod', 'production', 'live') OR lower(name) LIKE 'prod-%' OR lower(name) LIKE 'production-%';
