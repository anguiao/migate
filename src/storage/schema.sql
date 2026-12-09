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

CREATE TABLE configuration_metadata (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    uid TEXT,
    home_id TEXT,
    waiting_for_home INTEGER NOT NULL CHECK (waiting_for_home IN (0, 1)),
    root_version INTEGER NOT NULL CHECK (root_version BETWEEN 1 AND 4294967295),
    max_endpoint INTEGER NOT NULL CHECK (max_endpoint BETWEEN 1 AND 65534),
    CHECK ((uid IS NULL AND home_id IS NULL AND waiting_for_home = 0)
        OR (uid IS NOT NULL AND home_id IS NOT NULL))
) STRICT;

INSERT INTO configuration_metadata (id, waiting_for_home, root_version, max_endpoint)
VALUES (1, 0, 1, 1);

CREATE TABLE device_identity (
    source TEXT NOT NULL CHECK (length(source) > 0),
    device_id TEXT NOT NULL CHECK (length(device_id) > 0),
    unique_id TEXT NOT NULL UNIQUE CHECK (length(unique_id) = 32),
    endpoint INTEGER NOT NULL UNIQUE CHECK (endpoint BETWEEN 2 AND 65534),
    label TEXT NOT NULL CHECK (length(CAST(label AS BLOB)) <= 32),
    configuration_version INTEGER NOT NULL CHECK (configuration_version BETWEEN 1 AND 4294967295),
    PRIMARY KEY (source, device_id)
) STRICT;

CREATE TABLE function_reservation (
    source TEXT NOT NULL,
    device_id TEXT NOT NULL,
    function_id TEXT NOT NULL CHECK (length(function_id) > 0),
    endpoint INTEGER NOT NULL UNIQUE CHECK (endpoint BETWEEN 2 AND 65534),
    PRIMARY KEY (source, device_id, function_id),
    FOREIGN KEY (source, device_id) REFERENCES device_identity (source, device_id) ON DELETE CASCADE
) STRICT;

CREATE TABLE relay_channel (
    source TEXT NOT NULL,
    device_id TEXT NOT NULL,
    function_id TEXT NOT NULL,
    unique_id TEXT NOT NULL UNIQUE CHECK (length(unique_id) = 32),
    label TEXT NOT NULL CHECK (length(CAST(label AS BLOB)) <= 32),
    configuration_version INTEGER NOT NULL CHECK (configuration_version BETWEEN 1 AND 4294967295),
    device_type TEXT NOT NULL CHECK (device_type IN ('switch', 'light')),
    mode TEXT CHECK (mode IN ('wired', 'wireless')),
    PRIMARY KEY (source, device_id, function_id),
    FOREIGN KEY (source, device_id, function_id)
        REFERENCES function_reservation (source, device_id, function_id) ON DELETE CASCADE
) STRICT;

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

CREATE TABLE light_group (
    group_did TEXT PRIMARY KEY CHECK (length(group_did) > 0),
    record_did TEXT NOT NULL CHECK (length(record_did) > 0),
    model TEXT NOT NULL CHECK (length(model) > 0),
    instance_type TEXT,
    is_physical INTEGER NOT NULL CHECK (is_physical IN (0, 1)),
    active INTEGER NOT NULL CHECK (active IN (0, 1)),
    error TEXT
) STRICT;

CREATE TABLE light_group_member (
    group_did TEXT NOT NULL REFERENCES light_group (group_did) ON DELETE CASCADE,
    member_did TEXT NOT NULL CHECK (length(member_did) > 0),
    PRIMARY KEY (group_did, member_did)
) STRICT;

CREATE TABLE split_device (
    did TEXT PRIMARY KEY CHECK (length(did) > 0),
    parent_did TEXT NOT NULL CHECK (length(parent_did) > 0 AND parent_did <> did),
    siid INTEGER NOT NULL CHECK (siid BETWEEN 1 AND 4294967295),
    name TEXT,
    UNIQUE (parent_did, siid)
) STRICT;

CREATE TABLE sensor_binding (
    target_source TEXT NOT NULL,
    target_device_id TEXT NOT NULL,
    target_function_id TEXT NOT NULL,
    sensor_source TEXT NOT NULL,
    sensor_device_id TEXT NOT NULL,
    sensor_function_id TEXT NOT NULL,
    PRIMARY KEY (target_source, target_device_id, target_function_id),
    FOREIGN KEY (target_source, target_device_id, target_function_id)
        REFERENCES function_reservation (source, device_id, function_id) ON DELETE CASCADE,
    FOREIGN KEY (sensor_source, sensor_device_id, sensor_function_id)
        REFERENCES function_reservation (source, device_id, function_id) ON DELETE CASCADE
) STRICT;

CREATE INDEX sensor_binding_sensor_key
ON sensor_binding (sensor_source, sensor_device_id, sensor_function_id);

-- Focused durable deletion/permission revocation tombstones. Written before
-- the main configuration commit and cleared only by a newer confirmed
-- authorized re-admission inside that commit. No timestamps or history.
CREATE TABLE publication_revocation (
    source TEXT NOT NULL,
    device_id TEXT NOT NULL,
    reason TEXT NOT NULL,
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

PRAGMA user_version = 14;
