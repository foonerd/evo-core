-- migrations/045_group_member_kind.sql
--
-- A group member is a device or a group.
--
-- `multiroom_group_members` held one shape: a (group_id,
-- device_id) pair. A member that is itself a group could not be
-- stored, and a group id written into `device_id` would have been
-- indistinguishable from a device id on the way back out.
--
-- This migration rebuilds the table with an explicit
-- `member_kind` ('device' | 'group') and renames `device_id` to
-- `member_id`, because the column now names either kind. The
-- primary key becomes (group_id, member_kind, member_id) so a
-- device and a group that happen to share an id string are two
-- rows, not one.
--
-- Every row that exists before this migration is a device
-- member: it is copied with member_kind = 'device' and its
-- member_id, group_id and joined_at_ms unchanged.
--
-- Depth is not a column constraint. A group may contain a group,
-- and that inner group contains devices; a third level is
-- refused by the store at write time (the rule reads two other
-- rows, which a CHECK cannot do).
--
-- A group member row carries no foreign key on member_id: the
-- column is polymorphic. The store removes the rows that name a
-- deleted group as a member when that group is deleted.
--
-- The table is STRICT per the project-wide convention.

BEGIN TRANSACTION;

CREATE TABLE multiroom_group_members_new (
    group_id TEXT NOT NULL,
    member_kind TEXT NOT NULL CHECK (member_kind IN ('device', 'group')),
    member_id TEXT NOT NULL,
    joined_at_ms INTEGER NOT NULL,
    PRIMARY KEY (group_id, member_kind, member_id),
    FOREIGN KEY (group_id) REFERENCES multiroom_groups(group_id)
        ON DELETE CASCADE
) STRICT, WITHOUT ROWID;

INSERT INTO multiroom_group_members_new
        (group_id, member_kind, member_id, joined_at_ms)
    SELECT group_id, 'device', device_id, joined_at_ms
      FROM multiroom_group_members;

DROP TABLE multiroom_group_members;

ALTER TABLE multiroom_group_members_new
    RENAME TO multiroom_group_members;

-- Reverse lookup: "which groups is this member in?" Serves the
-- device lookup and the "is this group already inside a group"
-- depth check.
CREATE INDEX idx_multiroom_group_members_member
    ON multiroom_group_members (member_kind, member_id);

INSERT INTO schema_version (version, applied_at_ms, description)
    VALUES (45, unixepoch('now', 'subsec') * 1000,
            'multiroom_group_members member_kind: device or group');

COMMIT;
