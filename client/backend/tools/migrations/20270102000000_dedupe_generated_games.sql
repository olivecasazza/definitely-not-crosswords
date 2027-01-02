-- One-off cleanup: keep one generated game per title (the published copy, then
-- the most played, then the newest) and delete the rest with their play history.
-- The weekly seeder used to repeat themes. The date bound keeps games made after
-- this cleanup was reviewed out of it.

CREATE TEMP TABLE dup_game ON COMMIT DROP AS
SELECT id, keep_id
FROM (
    SELECT g.id,
           first_value(g.id) OVER (
               PARTITION BY lower(trim(g.title))
               ORDER BY g.published DESC,
                        (SELECT count(*) FROM "ActiveGame" a WHERE a."gameId" = g.id)
                          + (SELECT count(*) FROM "CompletedGame" c WHERE c."gameId" = g.id) DESC,
                        g."createdAt" DESC,
                        g.id
           ) AS keep_id
    FROM "Game" g
    WHERE g.source = 'GENERATED' AND g."createdAt" < '2027-01-02'
) ranked
WHERE id <> keep_id;

-- Past daily puzzles keep an entry; the foreign key would block the delete.
UPDATE "DailyPick" p SET "gameId" = d.keep_id FROM dup_game d WHERE p."gameId" = d.id;

-- A job whose game is gone would be listed in admin as still generating.
DELETE FROM "CrosswordGenerationJob" j USING dup_game d WHERE j."resultGameId" = d.id;

-- GameStats is not reached by the cascade from Game.
CREATE TEMP TABLE dup_stats ON COMMIT DROP AS
SELECT c."gameStatsId" AS id FROM "CompletedGame" c JOIN dup_game d ON d.id = c."gameId";

DELETE FROM "Game" g USING dup_game d WHERE g.id = d.id;

DELETE FROM "GameStats" s USING dup_stats d WHERE s.id = d.id;
