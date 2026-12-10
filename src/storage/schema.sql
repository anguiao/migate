CREATE TABLE identity (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    bridge_id TEXT NOT NULL CHECK (length(bridge_id) = 32)
) STRICT;

CREATE TABLE blobs (
    key INTEGER PRIMARY KEY CHECK (key BETWEEN 0 AND 65535),
    value BLOB NOT NULL
) STRICT;

CREATE TABLE xiaomi_account (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    uid TEXT NOT NULL,
    region TEXT NOT NULL
) STRICT;

CREATE TABLE xiaomi_account_recovery (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    user_id TEXT NOT NULL,
    c_user_id TEXT NOT NULL,
    pass_token TEXT NOT NULL,
    device_id TEXT NOT NULL,
    user_agent TEXT NOT NULL,
    stopped TEXT CHECK (stopped IN ('rejected', 'verification_required'))
) STRICT;

CREATE TABLE xiaomi_mijia_session (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    user_id TEXT NOT NULL,
    service_token TEXT NOT NULL,
    ssecurity TEXT NOT NULL,
    user_agent TEXT NOT NULL
) STRICT;

CREATE TABLE xiaomi_ha_client (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    client_uuid TEXT NOT NULL,
    stopped INTEGER NOT NULL CHECK (stopped IN (0, 1))
) STRICT;

CREATE TABLE xiaomi_ha_oauth (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    redirect_uri TEXT NOT NULL,
    access_token TEXT NOT NULL,
    refresh_token TEXT NOT NULL,
    expires_at INTEGER NOT NULL,
    refresh_at INTEGER NOT NULL
) STRICT;

CREATE TABLE xiaomi_hub (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    virtual_did TEXT NOT NULL,
    private_key_pem TEXT NOT NULL,
    certificate_pem TEXT
) STRICT;

CREATE TABLE home_configuration (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    uid TEXT,
    home_id TEXT,
    waiting_for_home INTEGER NOT NULL CHECK (waiting_for_home IN (0, 1)),
    root_version INTEGER NOT NULL CHECK (root_version BETWEEN 1 AND 4294967295),
    max_endpoint INTEGER NOT NULL CHECK (max_endpoint BETWEEN 1 AND 65534),
    settings_json TEXT NOT NULL CHECK (json_valid(settings_json)),
    CHECK ((uid IS NULL AND home_id IS NULL AND waiting_for_home = 0)
        OR (uid IS NOT NULL AND home_id IS NOT NULL))
) STRICT;

INSERT INTO home_configuration (id, waiting_for_home, root_version, max_endpoint, settings_json)
VALUES (1, 0, 1, 1, '{"devices":[],"groups":[],"split_devices":[],"relay_channels":[],"sensor_bindings":[]}');

CREATE TABLE device_admission (
    source TEXT NOT NULL CHECK (length(source) > 0),
    device_id TEXT NOT NULL CHECK (length(device_id) > 0),
    model TEXT NOT NULL CHECK (length(model) > 0),
    name TEXT,
    instance_type TEXT NOT NULL CHECK (length(instance_type) > 0),
    diagnostic TEXT,
    instance_json TEXT NOT NULL CHECK (json_valid(instance_json)),
    native_json TEXT CHECK (native_json IS NULL OR json_valid(native_json)),
    CHECK ((native_json IS NULL) = (diagnostic IS NOT NULL)),
    PRIMARY KEY (source, device_id)
) STRICT;

-- Confirmed LAN credentials are separate from the published configuration.
CREATE TABLE xiaomi_lan (
    did TEXT PRIMARY KEY,
    uid TEXT NOT NULL,
    home_id TEXT NOT NULL,
    model TEXT NOT NULL,
    address TEXT NOT NULL,
    token BLOB NOT NULL CHECK (length(token) = 16)
) STRICT;

PRAGMA user_version = 15;
