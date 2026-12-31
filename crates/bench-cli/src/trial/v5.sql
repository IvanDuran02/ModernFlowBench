-- Version 5 follows the tables of version 2, or of version 3 for a subscription.
-- It replaces version 4, which only looked at two folders before a launch.
-- A worker can leave any file, so its kind cannot follow from stored objects.
ALTER TABLE run ADD COLUMN installed INTEGER NOT NULL CHECK(installed IN (0,1));
-- Signs of a change on this computer that nobody hashes: one row at the start
-- of the run, and one whenever something differs from the last row.
CREATE TABLE computer(
    -- The next place in the schedule, or that of the attempt.
    cell INTEGER NOT NULL CHECK(cell>=0),
    -- Only if somebody noticed it after the launch of this attempt.
    attempt TEXT REFERENCES launch(attempt),
    kernel TEXT NOT NULL,
    -- When these folders last changed, in nanoseconds. Many systems lack the
    -- last two: /usr/bin, /usr/lib, /usr/lib64, /usr/lib/x86_64-linux-gnu.
    bin_ns INTEGER NOT NULL,
    lib_ns INTEGER NOT NULL,
    lib64_ns INTEGER,
    multiarch_ns INTEGER,
    FOREIGN KEY(attempt,cell) REFERENCES lease(attempt,cell)
) STRICT;
CREATE TRIGGER computer_change BEFORE INSERT ON computer
WHEN EXISTS(SELECT 1 FROM computer WHERE rowid=(SELECT max(rowid) FROM computer)
    AND (cell>NEW.cell OR (kernel=NEW.kernel AND bin_ns=NEW.bin_ns AND lib_ns=NEW.lib_ns
        AND lib64_ns IS NEW.lib64_ns AND multiarch_ns IS NEW.multiarch_ns)))
BEGIN SELECT RAISE(ABORT,'only changes, in order'); END;
CREATE TRIGGER computer_update BEFORE UPDATE ON computer BEGIN SELECT RAISE(ABORT,'append only'); END;
CREATE TRIGGER computer_delete BEFORE DELETE ON computer BEGIN SELECT RAISE(ABORT,'append only'); END;
PRAGMA user_version=5;
