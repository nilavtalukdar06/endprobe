CREATE TABLE graphql_schemas (
    id CHAR(32) NOT NULL,
    api_id CHAR(32) NOT NULL,
    path TEXT NOT NULL,
    schema_document JSON NOT NULL,
    content_hash VARCHAR NOT NULL,
    discovered_at TIMESTAMP DEFAULT (CURRENT_TIMESTAMP) NOT NULL,
    PRIMARY KEY (id),
    FOREIGN KEY(api_id) REFERENCES apis (id) ON DELETE CASCADE,
    UNIQUE (api_id, path)
);
