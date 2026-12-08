-- The hub forwards each peer's events to its other peers. A forwarded row may
-- only leave the outbox once every claimed peer acknowledged it: the single
-- shared `sent` flag let the first peer's ack drop the row before the
-- remaining peers ever received it. This table records which peer acked which
-- event; the hub deletes a row's acks when the last peer confirms it.

CREATE TABLE sync_lan_peer_acks (
    device_id TEXT NOT NULL,
    event_id TEXT NOT NULL,
    PRIMARY KEY (device_id, event_id)
);