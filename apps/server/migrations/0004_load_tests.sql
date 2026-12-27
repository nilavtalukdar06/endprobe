CREATE TABLE load_tests (
    id CHAR(32) NOT NULL,
    suite_id CHAR(32) NOT NULL,
    test_case_id CHAR(32) NOT NULL,
    environment_id CHAR(32) NOT NULL,
    status VARCHAR DEFAULT 'pending' NOT NULL,
    settings JSON NOT NULL,
    summary JSON,
    error_message TEXT,
    started_at TIMESTAMP,
    completed_at TIMESTAMP,
    created_at TIMESTAMP DEFAULT (CURRENT_TIMESTAMP) NOT NULL,
    PRIMARY KEY (id),
    CONSTRAINT ck_load_tests_status CHECK (status IN ('pending', 'running', 'completed', 'failed', 'cancelled')),
    FOREIGN KEY(suite_id) REFERENCES test_suites (id) ON DELETE CASCADE,
    FOREIGN KEY(test_case_id) REFERENCES test_cases (id) ON DELETE CASCADE,
    FOREIGN KEY(environment_id) REFERENCES environments (id) ON DELETE CASCADE
);

CREATE INDEX ix_load_tests_suite_id ON load_tests (suite_id);

CREATE INDEX ix_load_tests_test_case_id ON load_tests (test_case_id);

CREATE INDEX ix_load_tests_environment_id ON load_tests (environment_id);
