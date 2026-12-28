CREATE TABLE listeners (
    id INTEGER NOT NULL,
    url VARCHAR NOT NULL,
    version VARCHAR NOT NULL,
    seen_at TIMESTAMP NOT NULL,
    PRIMARY KEY (id)
);

CREATE TABLE mock_servers (
    id CHAR(32) NOT NULL,
    api_id CHAR(32) NOT NULL,
    name VARCHAR NOT NULL,
    stateful BOOLEAN NOT NULL,
    validate_requests BOOLEAN NOT NULL,
    require_auth BOOLEAN NOT NULL,
    resets INTEGER DEFAULT 0 NOT NULL,
    created_at TIMESTAMP DEFAULT (CURRENT_TIMESTAMP) NOT NULL,
    PRIMARY KEY (id),
    FOREIGN KEY(api_id) REFERENCES apis (id) ON DELETE CASCADE,
    UNIQUE (name)
);

CREATE INDEX ix_mock_servers_api_id ON mock_servers (api_id);

CREATE TABLE mock_responses (
    id CHAR(32) NOT NULL,
    mock_server_id CHAR(32) NOT NULL,
    method VARCHAR NOT NULL,
    path VARCHAR NOT NULL,
    status_code INTEGER NOT NULL,
    headers JSON NOT NULL,
    body JSON,
    has_body BOOLEAN NOT NULL,
    delay_ms INTEGER NOT NULL,
    times_left INTEGER,
    PRIMARY KEY (id),
    FOREIGN KEY(mock_server_id) REFERENCES mock_servers (id) ON DELETE CASCADE,
    UNIQUE (mock_server_id, method, path)
);

CREATE TABLE webhooks (
    id CHAR(32) NOT NULL,
    name VARCHAR NOT NULL,
    status_code INTEGER NOT NULL,
    response_body JSON,
    created_at TIMESTAMP DEFAULT (CURRENT_TIMESTAMP) NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (name)
);

CREATE TABLE received_requests (
    id CHAR(32) NOT NULL,
    mock_server_id CHAR(32),
    webhook_id CHAR(32),
    method VARCHAR NOT NULL,
    path VARCHAR NOT NULL,
    status_code INTEGER NOT NULL,
    payload_encrypted TEXT NOT NULL,
    received_at TIMESTAMP NOT NULL,
    PRIMARY KEY (id),
    FOREIGN KEY(mock_server_id) REFERENCES mock_servers (id) ON DELETE CASCADE,
    FOREIGN KEY(webhook_id) REFERENCES webhooks (id) ON DELETE CASCADE
);

CREATE INDEX ix_received_requests_mock_server_id ON received_requests (mock_server_id);

CREATE INDEX ix_received_requests_webhook_id ON received_requests (webhook_id);
