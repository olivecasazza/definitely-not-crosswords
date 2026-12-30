-- Puzzle titles are now chosen at generation time; drop the old fixed prefix.
UPDATE "Game"
SET title = upper(left(substr(title, 12), 1)) || substr(substr(title, 12), 2)
WHERE title LIKE 'Generated: _%';
