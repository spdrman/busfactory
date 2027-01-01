CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
    CREATE TABLE passengers (
        id TEXT PRIMARY KEY,
        principal TEXT NOT NULL,
        idempotency_key TEXT NOT NULL,
        request TEXT NOT NULL,
        trip_id TEXT NOT NULL,
        created_ms INTEGER NOT NULL,
        cache_key TEXT,
        UNIQUE (principal, idempotency_key)
    );
    CREATE TABLE trips (
        id TEXT PRIMARY KEY,
        ticket_id TEXT NOT NULL REFERENCES passengers (id),
        number INTEGER NOT NULL,
        state TEXT NOT NULL,
        reason TEXT,
        bus_id TEXT,
        created_ms INTEGER NOT NULL,
        updated_ms INTEGER NOT NULL,
        started_ms INTEGER,
        finished_ms INTEGER,
        outcome TEXT,
        confirmed INTEGER NOT NULL DEFAULT 0,
        logs_truncated INTEGER NOT NULL DEFAULT 0,
        report TEXT,
        log_bytes INTEGER NOT NULL DEFAULT 0,
        purged INTEGER NOT NULL DEFAULT 0,
        gone INTEGER NOT NULL DEFAULT 0,
        freed_bytes INTEGER,
        leftover_note TEXT,
        log_seq INTEGER NOT NULL DEFAULT 0,
        intent TEXT,
        auto INTEGER NOT NULL DEFAULT 0,
        not_before_ms INTEGER,
        avoid_bus TEXT,
        UNIQUE (ticket_id, number)
    );
    CREATE TABLE events (
        id TEXT PRIMARY KEY,
        trip_id TEXT NOT NULL,
        at_ms INTEGER NOT NULL,
        state TEXT NOT NULL,
        reason TEXT
    );
    CREATE TABLE logs (
        trip_id TEXT NOT NULL,
        seq INTEGER NOT NULL,
        stream TEXT NOT NULL,
        data TEXT NOT NULL,
        at_ms INTEGER NOT NULL,
        PRIMARY KEY (trip_id, seq)
    );
    CREATE TABLE luggage (digest TEXT PRIMARY KEY, bytes INTEGER NOT NULL, created_ms INTEGER NOT NULL);
    CREATE TABLE parcels (
        trip_id TEXT NOT NULL,
        id TEXT NOT NULL,
        name TEXT NOT NULL,
        size INTEGER NOT NULL,
        sha256 TEXT NOT NULL,
        PRIMARY KEY (trip_id, id)
    );
    CREATE TABLE buses (
        id TEXT PRIMARY KEY,
        hostname TEXT NOT NULL,
        arch TEXT NOT NULL,
        first_seen_ms INTEGER NOT NULL,
        last_seen_ms INTEGER NOT NULL,
        last_state TEXT NOT NULL,
        eligible INTEGER NOT NULL,
        nano_cpus INTEGER NOT NULL,
        memory_bytes INTEGER NOT NULL,
        gone INTEGER NOT NULL DEFAULT 0
    );
    CREATE TABLE audit (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        at_ms INTEGER NOT NULL,
        actor TEXT NOT NULL,
        kind TEXT NOT NULL,
        subject TEXT NOT NULL,
        detail TEXT NOT NULL
    );
    CREATE INDEX audit_at ON audit (at_ms);
    CREATE TABLE roster (
        hostname TEXT PRIMARY KEY COLLATE NOCASE,
        standing TEXT NOT NULL,
        why TEXT NOT NULL,
        actor TEXT NOT NULL,
        at_ms INTEGER NOT NULL,
        role TEXT
    );
    CREATE TABLE cooling (bus TEXT PRIMARY KEY, until_ms INTEGER NOT NULL);
    CREATE TABLE cache_keys (
        principal TEXT NOT NULL,
        platform TEXT NOT NULL,
        key TEXT NOT NULL,
        pr INTEGER,
        repo TEXT,
        state TEXT NOT NULL DEFAULT 'clean',
        generation INTEGER NOT NULL DEFAULT 1,
        created_ms INTEGER NOT NULL,
        last_used_ms INTEGER NOT NULL,
        strikes INTEGER NOT NULL DEFAULT 0,
        destroy_reason TEXT,
        destroy_started_ms INTEGER,
        PRIMARY KEY (principal, platform, key)
    );
    CREATE TABLE cache_key_buses (
        principal TEXT NOT NULL,
        platform TEXT NOT NULL,
        key TEXT NOT NULL,
        bus TEXT NOT NULL,
        volume TEXT NOT NULL,
        bytes INTEGER,
        updated_ms INTEGER NOT NULL,
        doomed INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (principal, platform, key, bus),
        FOREIGN KEY (principal, platform, key) REFERENCES cache_keys (principal, platform, key) ON DELETE CASCADE
    );
    CREATE TABLE cache_destroyed (
        principal TEXT NOT NULL,
        platform TEXT NOT NULL,
        key TEXT NOT NULL,
        reason TEXT NOT NULL,
        destroyed_ms INTEGER NOT NULL,
        PRIMARY KEY (principal, platform, key)
    );
    CREATE TABLE cache_forgotten_buses (
        bus TEXT PRIMARY KEY,
        forgotten_ms INTEGER NOT NULL
    );
INSERT INTO meta (key, value) VALUES ('fleet', 'home');
INSERT INTO passengers (id, principal, idempotency_key, request, trip_id, created_ms) VALUES
 ('0195f000-0000-7000-8000-000000000001', 'alice', 'finished', '{"argv":["cargo","test"],"cwd":".","image":"rust","resources":{"nano_cpus":1000000000,"memory_bytes":1073741824},"execution_timeout_seconds":600,"idempotency_key":"finished"}', '0195f000-0000-7000-8000-0000000000a1', 1000),
 ('0195f000-0000-7000-8000-000000000002', 'alice', 'wants-bench', '{"argv":["cargo","test"],"cwd":".","image":"rust","resources":{"nano_cpus":1000000000,"memory_bytes":1073741824},"execution_timeout_seconds":600,"idempotency_key":"wants-bench","requires":["bench"]}', '0195f000-0000-7000-8000-0000000000a2', 2000),
 ('0195f000-0000-7000-8000-000000000003', 'alice', 'plain', '{"argv":["cargo","test"],"cwd":".","image":"rust","resources":{"nano_cpus":1000000000,"memory_bytes":1073741824},"execution_timeout_seconds":600,"idempotency_key":"plain"}', '0195f000-0000-7000-8000-0000000000a3', 3000);
INSERT INTO trips (id, ticket_id, number, state, created_ms, updated_ms, started_ms, finished_ms) VALUES
 ('0195f000-0000-7000-8000-0000000000a1', '0195f000-0000-7000-8000-000000000001', 1, 'cancelled', 1000, 1500, NULL, 1500),
 ('0195f000-0000-7000-8000-0000000000a2', '0195f000-0000-7000-8000-000000000002', 1, 'queued', 2000, 2000, NULL, NULL),
 ('0195f000-0000-7000-8000-0000000000a3', '0195f000-0000-7000-8000-000000000003', 1, 'queued', 3000, 3000, NULL, NULL);
PRAGMA user_version = 100;
