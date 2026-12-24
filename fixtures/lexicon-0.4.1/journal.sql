CREATE TABLE artifacts (
        attempt_id TEXT NOT NULL,
        id TEXT NOT NULL,
        name TEXT NOT NULL,
        size INTEGER NOT NULL,
        sha256 TEXT NOT NULL,
        PRIMARY KEY (attempt_id, id)
    );
CREATE TABLE attempts (
        id TEXT PRIMARY KEY,
        job_id TEXT NOT NULL REFERENCES jobs (id),
        number INTEGER NOT NULL,
        state TEXT NOT NULL,
        reason TEXT,
        worker_id TEXT,
        created_ms INTEGER NOT NULL,
        updated_ms INTEGER NOT NULL,
        started_ms INTEGER,
        finished_ms INTEGER,
        outcome TEXT,
        confirmed INTEGER NOT NULL DEFAULT 0,
        logs_truncated INTEGER NOT NULL DEFAULT 0, report TEXT, log_bytes INTEGER NOT NULL DEFAULT 0, purged INTEGER NOT NULL DEFAULT 0, gone INTEGER NOT NULL DEFAULT 0, freed_bytes INTEGER, leftover_note TEXT, log_seq INTEGER NOT NULL DEFAULT 0, intent TEXT, auto INTEGER NOT NULL DEFAULT 0, not_before_ms INTEGER, avoid_worker TEXT,
        UNIQUE (job_id, number)
    );
CREATE TABLE audit (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        at_ms INTEGER NOT NULL,
        actor TEXT NOT NULL,
        kind TEXT NOT NULL,
        subject TEXT NOT NULL,
        detail TEXT NOT NULL
    );
CREATE TABLE cache_destroyed (
        principal TEXT NOT NULL,
        platform TEXT NOT NULL,
        key TEXT NOT NULL,
        reason TEXT NOT NULL,
        destroyed_ms INTEGER NOT NULL,
        PRIMARY KEY (principal, platform, key)
    );
CREATE TABLE cache_forgotten_nodes (
        node TEXT PRIMARY KEY,
        forgotten_ms INTEGER NOT NULL
    );
CREATE TABLE cache_key_nodes (
        principal TEXT NOT NULL,
        platform TEXT NOT NULL,
        key TEXT NOT NULL,
        node TEXT NOT NULL,
        volume TEXT NOT NULL,
        bytes INTEGER,
        updated_ms INTEGER NOT NULL, doomed INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (principal, platform, key, node),
        FOREIGN KEY (principal, platform, key) REFERENCES cache_keys (principal, platform, key) ON DELETE CASCADE
    );
CREATE TABLE cache_keys (
        principal TEXT NOT NULL,
        platform TEXT NOT NULL,
        key TEXT NOT NULL,
        pr INTEGER,
        repo TEXT,
        state TEXT NOT NULL DEFAULT 'clean',
        generation INTEGER NOT NULL DEFAULT 1,
        created_ms INTEGER NOT NULL,
        last_used_ms INTEGER NOT NULL, strikes INTEGER NOT NULL DEFAULT 0, destroy_reason TEXT, destroy_started_ms INTEGER,
        PRIMARY KEY (principal, platform, key)
    );
CREATE TABLE cooling (worker TEXT PRIMARY KEY, until_ms INTEGER NOT NULL);
CREATE TABLE events (
        id TEXT PRIMARY KEY,
        attempt_id TEXT NOT NULL,
        at_ms INTEGER NOT NULL,
        state TEXT NOT NULL,
        reason TEXT
    );
CREATE TABLE jobs (
        id TEXT PRIMARY KEY,
        principal TEXT NOT NULL,
        idempotency_key TEXT NOT NULL,
        request TEXT NOT NULL,
        attempt_id TEXT NOT NULL,
        created_ms INTEGER NOT NULL, cache_key TEXT,
        UNIQUE (principal, idempotency_key)
    );
CREATE TABLE logs (
        attempt_id TEXT NOT NULL,
        seq INTEGER NOT NULL,
        stream TEXT NOT NULL,
        data TEXT NOT NULL,
        at_ms INTEGER NOT NULL,
        PRIMARY KEY (attempt_id, seq)
    );
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE nodes (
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
CREATE TABLE role_lease (
            hostname TEXT PRIMARY KEY COLLATE NOCASE,
            previous TEXT,
            expires_ms INTEGER NOT NULL,
            holder TEXT NOT NULL,
            standing TEXT,
            standing_kept INTEGER NOT NULL DEFAULT 1,
            ended INTEGER NOT NULL DEFAULT 0,
            label_pending TEXT,
            length_ms INTEGER NOT NULL,
            role_from_file INTEGER NOT NULL DEFAULT 0
        );
CREATE TABLE roster (
        hostname TEXT PRIMARY KEY COLLATE NOCASE,
        standing TEXT NOT NULL,
        why TEXT NOT NULL,
        actor TEXT NOT NULL,
        at_ms INTEGER NOT NULL
    , role TEXT);
CREATE TABLE snapshots (digest TEXT PRIMARY KEY, bytes INTEGER NOT NULL, created_ms INTEGER NOT NULL);
CREATE INDEX audit_at ON audit (at_ms);
INSERT INTO "attempts" VALUES('01a2aa59-9edc-7407-9c09-92e10bc46779','01a2aa59-9edc-7407-9c09-92e0a525eb32',1,'succeeded',NULL,'bus-alpha',1700000000000,1700000005000,1700000005000,1700000005000,'{"outcome":"succeeded","command_exit_code":0,"error_code":null,"oom":"none"}',1,0,NULL,0,0,0,NULL,NULL,0,NULL,0,NULL,NULL);
INSERT INTO "attempts" VALUES('01a2aa59-9eef-7007-b19d-e45f9de7a50e','01a2aa59-9eef-7007-b19d-e45e50030e64',1,'queued',NULL,NULL,1700000005000,1700000005000,NULL,NULL,NULL,0,0,NULL,0,0,0,NULL,NULL,0,NULL,0,NULL,NULL);
INSERT INTO "audit" VALUES(1,1700000000000,'coordinator','start','local','{"config_hash":"7ee77f1a7bc8ecf5640c7c639665f7eb7c5b2ad8edad2b982083151b3eb2ae1a","host":null,"intent":null,"last_heartbeat_ms":null,"pool":"local","previous_stop":"none","version":"0.4.1"}');
INSERT INTO "events" VALUES('01a2aa59-9edc-7407-9c09-92e280d5ea88','01a2aa59-9edc-7407-9c09-92e10bc46779',1700000000000,'queued',NULL);
INSERT INTO "events" VALUES('01a2aa59-9ee1-77a7-ada7-6e6fbf4135f6','01a2aa59-9edc-7407-9c09-92e10bc46779',1700000000000,'submitted',NULL);
INSERT INTO "events" VALUES('01a2aa59-9eeb-74b3-9e0f-fc944ae9a5bb','01a2aa59-9edc-7407-9c09-92e10bc46779',1700000005000,'collecting',NULL);
INSERT INTO "events" VALUES('01a2aa59-9eed-7020-ae89-dfd81510e239','01a2aa59-9edc-7407-9c09-92e10bc46779',1700000005000,'succeeded',NULL);
INSERT INTO "events" VALUES('01a2aa59-9eef-7007-b19d-e46029eee98c','01a2aa59-9eef-7007-b19d-e45f9de7a50e',1700000005000,'queued',NULL);
INSERT INTO "jobs" VALUES('01a2aa59-9edc-7407-9c09-92e0a525eb32','alice','first','{"argv":["cargo","test"],"cwd":".","image":"rust","resources":{"nano_cpus":1000000000,"memory_bytes":1073741824},"platform":{"arch":"amd64"},"queue_timeout_seconds":null,"execution_timeout_seconds":600,"pids_limit":1024,"env":{},"artifacts":[],"idempotency_key":"first","snapshot":null,"profile":null,"project":"fixture-project","agent":"fixture-agent"}','01a2aa59-9edc-7407-9c09-92e10bc46779',1700000000000,NULL);
INSERT INTO "jobs" VALUES('01a2aa59-9eef-7007-b19d-e45e50030e64','alice','second','{"argv":["cargo","test"],"cwd":".","image":"rust","resources":{"nano_cpus":1000000000,"memory_bytes":1073741824},"platform":{"arch":"amd64"},"queue_timeout_seconds":null,"execution_timeout_seconds":600,"pids_limit":1024,"env":{},"artifacts":[],"idempotency_key":"second","snapshot":null,"profile":null,"project":"fixture-project","agent":"fixture-agent"}','01a2aa59-9eef-7007-b19d-e45f9de7a50e',1700000005000,NULL);
INSERT INTO "meta" VALUES('pool','local');
INSERT INTO "meta" VALUES('clean_stop','0');
INSERT INTO "nodes" VALUES('bus-alpha','bus-alpha','amd64',1700000000000,1700000000000,'ready',1,4000000000,8589934592,0);
PRAGMA user_version = 17;
