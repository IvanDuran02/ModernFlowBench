-- Version 4 adds signs of a change on this computer that nobody hashes: one row
-- at the start of the run, and one before the first launch after each change.
-- It follows the tables of version 2, or of version 3 for a subscription.
CREATE TABLE computer(
    -- The next place in the schedule at that time.
    cell INTEGER NOT NULL CHECK(cell>=0),
    kernel TEXT NOT NULL,
    -- When the folders /usr/bin and /usr/lib last changed, in nanoseconds.
    bin_ns INTEGER NOT NULL,
    lib_ns INTEGER NOT NULL
) STRICT;
CREATE TRIGGER computer_change BEFORE INSERT ON computer
WHEN EXISTS(SELECT 1 FROM computer WHERE rowid=(SELECT max(rowid) FROM computer)
    AND (cell>NEW.cell OR (kernel=NEW.kernel AND bin_ns=NEW.bin_ns AND lib_ns=NEW.lib_ns)))
BEGIN SELECT RAISE(ABORT,'only changes, in order'); END;
CREATE TRIGGER computer_update BEFORE UPDATE ON computer BEGIN SELECT RAISE(ABORT,'append only'); END;
CREATE TRIGGER computer_delete BEFORE DELETE ON computer BEGIN SELECT RAISE(ABORT,'append only'); END;
PRAGMA user_version=4;
