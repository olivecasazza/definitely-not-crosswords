-- Test and probe accounts (smoke runs, E2E, agents verifying tickets) signed up
-- on staging and production with addresses on reserved test domains and showed
-- up on the public leaderboard. RFC 2606 / RFC 6761 reserve example.com/net/org
-- and the .test, .invalid, .example and .localhost TLDs: no real player can
-- receive mail there, so an account on one is a test account by construction.
-- Generated, so every write path (signup, seed, admin, SQL by hand) is covered
-- without remembering to set it.
ALTER TABLE "User"
  ADD COLUMN "isTest" BOOLEAN NOT NULL
  GENERATED ALWAYS AS (
    lower(coalesce("email", '')) ~ '(@example\.(com|net|org)|\.(test|invalid|example|localhost))$'
  ) STORED;
