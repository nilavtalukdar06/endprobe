CREATE TABLE new_auth_profiles (
    id CHAR(32) NOT NULL,
    api_id CHAR(32) NOT NULL,
    environment_id CHAR(32) NOT NULL,
    name VARCHAR NOT NULL,
    auth_type VARCHAR NOT NULL,
    configuration JSON NOT NULL,
    created_at TIMESTAMP DEFAULT (CURRENT_TIMESTAMP) NOT NULL,
    PRIMARY KEY (id),
    CONSTRAINT ck_auth_profiles_auth_type CHECK (auth_type IN ('bearer', 'api_key', 'basic', 'oauth2', 'session')),
    FOREIGN KEY(api_id) REFERENCES apis (id) ON DELETE CASCADE,
    FOREIGN KEY(environment_id) REFERENCES environments (id) ON DELETE CASCADE
);

INSERT INTO new_auth_profiles
SELECT id, api_id, environment_id, 'default', auth_type, configuration, created_at FROM auth_profiles;

DROP TABLE auth_profiles;

ALTER TABLE new_auth_profiles RENAME TO auth_profiles;

CREATE INDEX ix_auth_profiles_api_id ON auth_profiles (api_id);

CREATE INDEX ix_auth_profiles_environment_id ON auth_profiles (environment_id);

ALTER TABLE test_steps ADD COLUMN options JSON;

ALTER TABLE step_results ADD COLUMN spec_problems JSON;
