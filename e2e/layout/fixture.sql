-- Synthetic data for the layout check (flake check `layout`). Every table the
-- pages render gets rows, and the strings are long on purpose: a layout that
-- only holds for short names is the bug this check exists to catch.
-- No real user data: every address is under fixtures.casazza.io (not a test domain on purpose:
-- "User"."isTest" is generated from the email, and test accounts are left
-- off the leaderboard).

INSERT INTO "User" (id, name, email, "emailVerified", role, username, "createdAt") VALUES
  ('u-admin', 'Layout Admin', 'admin@fixtures.casazza.io', now(), 'ADMIN', 'layoutadmin', now() - interval '90 days'),
  ('u-long',  'Maximilian Featherstonehaugh-Whittingham', 'maximilian.featherstonehaugh@fixtures.casazza.io', now(), 'USER', 'maximilian_featherstonehaugh', now() - interval '60 days'),
  ('u-short', 'Al', 'al@fixtures.casazza.io', now(), 'USER', 'al', now() - interval '30 days'),
  ('u-mid',   'Riley Calloway', 'riley@fixtures.casazza.io', now(), 'USER', 'riley', now() - interval '20 days'),
  ('u-unver', 'Not Verified Yet', 'pending@fixtures.casazza.io', NULL, 'USER', NULL, now() - interval '1 day');

INSERT INTO "Game" (id, "updatedAt", "createdAt", title, published, source, "createdById") VALUES
  ('g-live-1',  now(), now() - interval '3 days', 'Nature', true, 'GENERATED', 'u-admin'),
  ('g-live-2',  now(), now() - interval '2 days', 'The Extraordinarily Long Title Of A Crossword About Deep Sea Bioluminescent Creatures', true, 'MANUAL', 'u-long'),
  ('g-draft-1', now(), now() - interval '1 day',  'Types of dogs and activities related to dogs', false, 'GENERATED', 'u-admin'),
  ('g-draft-2', now(), now(),                     'Space', false, 'MANUAL', 'u-short');

INSERT INTO "Question" (id, number, answer, "questionText", "rootX", "rootY", direction, "gameId")
SELECT 'q-' || g.id || '-' || n,
       n,
       (ARRAY['OTTER','FERN','MOSS','HERON','LICHEN','BIOLUMINESCENCE'])[1 + (n % 6)],
       'a clue long enough to wrap: come to have or undergo a change of physical features and attributes ' || n,
       n, n,
       (CASE WHEN n % 2 = 0 THEN 'ACROSS' ELSE 'DOWN' END)::"QuestionDirectionEnum",
       g.id
FROM "Game" g, generate_series(1, 8) n;

INSERT INTO "GameStats" (id, "updatedAt") VALUES ('gs-1', now()), ('gs-2', now());
INSERT INTO "CompletedGame" (id, "updatedAt", "gameId", "gameStatsId", "startedAt") VALUES
  ('cg-1', now(), 'g-live-1', 'gs-1', now() - interval '2 days'),
  ('cg-2', now(), 'g-live-2', 'gs-2', now() - interval '1 day');

-- Scores big enough to need every digit of the Score column.
INSERT INTO "GameMember" (id, "updatedAt", "userId", "isOwner", "completedGameId") VALUES
  ('gm-1', now(), 'u-long',  true,  'cg-1'),
  ('gm-2', now(), 'u-short', false, 'cg-1'),
  ('gm-3', now(), 'u-mid',   true,  'cg-2'),
  ('gm-4', now(), 'u-long',  false, 'cg-2');
INSERT INTO "MemberScore" (id, "updatedAt", "memberId", "gameStatsId", score, "correctGuesses", "incorrectGuesses") VALUES
  ('ms-1', now(), 'gm-1', 'gs-1', 1288356, 137, 9),
  ('ms-2', now(), 'gm-2', 'gs-1',      12,   1, 0),
  ('ms-3', now(), 'gm-3', 'gs-2',   77892, 120, 14),
  ('ms-4', now(), 'gm-4', 'gs-2',   40000,  60, 30);

INSERT INTO "CrosswordGenerationJob"
  (id, status, topic, width, height, "minWordLength", "maxWordLength", params, "updatedAt", "createdAt", "createdById", "resultGameId", title)
SELECT 'job-' || n,
       (ARRAY['SUCCEEDED','FAILED','RUNNING','QUEUED'])[1 + (n % 4)]::"GenerationStatus",
       CASE WHEN n % 3 = 0 THEN 'types of dogs and activities related to dogs, with a very long topic string' ELSE 'nature' END,
       21, 21, 3, 12, '{}'::jsonb, now(), now() - (n || ' hours')::interval, 'u-admin',
       CASE n WHEN 4 THEN 'g-draft-1' WHEN 8 THEN 'g-live-1' END,
       NULL
FROM generate_series(1, 12) n;

INSERT INTO "Discount" (id, code, name, amount, "amountType", duration, "maxRedemptions", "timesRedeemed", "expiresAt", "isActive", "testMode", "updatedAt") VALUES
  ('d-1', 'LAUNCHWEEKFRIENDSANDFAMILY2026', 'Launch week, friends and family, one free year', 100, 'PERCENT', 'ONCE', 500, 37, now() + interval '30 days', true, false, now()),
  ('d-2', 'TEN', 'Ten off', 1000, 'FIXED', 'FOREVER', NULL, 0, NULL, false, true, now());
