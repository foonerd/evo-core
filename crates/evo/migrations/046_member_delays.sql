-- migrations/046_member_delays.sql
--
-- A per-member delay: how long, in milliseconds, one member of a
-- group is held back relative to its group.
--
-- One row per (group_id, member_kind, member_id), the same key as
-- the membership row it belongs to. member_kind is 'device' or
-- 'group', so a device and a group that share an id string have
-- separate delays. delay_ms is an integer from 0 to 2000; negative
-- is physically impossible, and 2000 ms is the ceiling the venue
-- case needs.
--
-- A member with no row has a delay of 0. The row is written only
-- for a member that exists; the store checks that, because the key
-- names a row of another table and the member_kind column is
-- polymorphic (no foreign key can follow it).
--
-- group_id references the group and cascades on group delete. The
-- rows that name a deleted group as a member, and the rows of a
-- removed membership, are removed by the store in the same
-- transaction as the membership change.
--
-- The table is STRICT per the project-wide convention. Nothing
-- applies the delay: this migration stores it and reads it back.

BEGIN TRANSACTION;

CREATE TABLE multiroom_member_delays (
    group_id TEXT NOT NULL,
    member_kind TEXT NOT NULL CHECK (member_kind IN ('device', 'group')),
    member_id TEXT NOT NULL,
    delay_ms INTEGER NOT NULL CHECK (delay_ms BETWEEN 0 AND 2000),
    PRIMARY KEY (group_id, member_kind, member_id),
    FOREIGN KEY (group_id) REFERENCES multiroom_groups(group_id)
        ON DELETE CASCADE
) STRICT, WITHOUT ROWID;

INSERT INTO schema_version (version, applied_at_ms, description)
    VALUES (46, unixepoch('now', 'subsec') * 1000,
            'multiroom_member_delays: per-member delay 0..2000 ms');

COMMIT;
