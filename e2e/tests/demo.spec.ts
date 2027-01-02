import { test, expect, devices, type Page } from "@playwright/test";
import path from "node:path";
import { dwell, humanClick, humanType, humanTypeLetters, wander, rand } from "./helpers";

// Authenticated product tour — the source of the demo video and a feature-
// completeness smoke test of the premium surface. It gets the public board
// silhouette from activeGame.get and the generated answer key from /api/grids.
// Needs staging test accounts:
//   E2E_EMAIL / E2E_PASSWORD     — the primary (recorded) player
//   E2E_EMAIL_2 / E2E_PASSWORD_2 — optional second player for the co-op chapter;
//     falls back to the primary account (still exercises the live transport,
//     but presence chips/rings only render for a *different* user)
// The spec self-skips without the primary creds so the canary still runs.
//
// Chapters: sign-in → lobby → co-op gameplay (join, presence, live actions)
// → puzzle completion → stats (leaderboard/career/compare/teams) → profile
// → subscription. Hard assertions gate the feature chrome; data-dependent
// moments (a playable game existing, a small-enough puzzle) degrade
// gracefully so the run still produces a clean video.

const EMAIL = process.env.E2E_EMAIL;
const PASSWORD = process.env.E2E_PASSWORD;
const EMAIL2 = process.env.E2E_EMAIL_2;
const PASSWORD2 = process.env.E2E_PASSWORD_2;

test.skip(!EMAIL || !PASSWORD, "E2E_EMAIL / E2E_PASSWORD not set");

// The full tour (with human pacing) runs several minutes.
test.setTimeout(480_000);

/** Smallest puzzle we'll solve end-to-end on camera. */
const COMPLETION_MAX_CLUES = 12;

type Clue = {
  number: number;
  len: number;
  answer?: string;
  questionText: string;
  direction: "ACROSS" | "DOWN";
  rootX: number;
  rootY: number;
};

type AnswerClue = Clue & { answer: string };

type ClueAction = {
  cordX: number;
  cordY: number;
  actionType: string;
  state: string;
};

/** The letter currently standing on each cell of a clue, from the action log. */
function boardLetters(clue: Clue, actions: ClueAction[]): string[] {
  const latest = new Map<string, ClueAction>();
  for (const a of actions) latest.set(`${a.cordX},${a.cordY}`, a); // ASC → last wins
  return Array.from({ length: clue.len }, (_, i) => {
    const x = clue.direction === "ACROSS" ? clue.rootX + i : clue.rootX;
    const y = clue.direction === "ACROSS" ? clue.rootY : clue.rootY + i;
    return latest.get(`${x},${y}`)?.state ?? "";
  });
}

/**
 * How many letters at the head of `clue` still need typing before the board
 * would change.
 *
 * The app persists a placeholder save ONLY for cells whose typed letter differs
 * from what is already standing there (`submit_placeholder` filters
 * `s.state != s.previous_state`, game_play.rs). A resumed board often has the
 * head of an unsolved word already filled in by the crossing words around it,
 * so retyping those letters is a no-op — no `addActions` call, no
 * `.cw-placeholder` cell, and the beat's assertion times out.
 */
function unfilledPrefix(clue: AnswerClue, actions: ClueAction[]): number {
  const current = boardLetters(clue, actions);
  let n = 0;
  while (n < clue.len && current[n] === clue.answer[n]) n++;
  return n;
}

/** A clue is solved when every cell's latest action is server-marked correct. */
const solvedClues = (clues: Clue[], actions: ClueAction[]) => {
  const latest = new Map<string, ClueAction>();
  for (const a of actions) latest.set(`${a.cordX},${a.cordY}`, a); // ASC → last wins
  return new Set(
    clues
      .filter((c) =>
        Array.from({ length: c.len }, (_, i) => i).every((i) => {
          const x = c.direction === "ACROSS" ? c.rootX + i : c.rootX;
          const y = c.direction === "ACROSS" ? c.rootY : c.rootY + i;
          const a = latest.get(`${x},${y}`);
          return a?.actionType === "correctGuess";
        }),
      )
      .map((c) => `${c.number}${c.direction}`),
  );
};

/** Batched tRPC query, sharing the page's session cookie. */
async function trpcGet(page: Page, proc: string, input: unknown) {
  const url = `/api/trpc/${proc}?batch=1&input=${encodeURIComponent(
    JSON.stringify({ "0": input ?? null }),
  )}`;
  const res = await page.request.get(url);
  const body = await res.json();
  if (body?.[0]?.error) throw new Error(JSON.stringify(body[0].error));
  return body[0]?.result?.data;
}

/** Sign in through the UI with human cadence. */
async function signIn(page: Page, email: string, password: string) {
  await humanClick(page, page.getByRole("link", { name: /^sign in$/i }).first());
  await expect(page).toHaveURL(/\/auth\/login/);
  await humanType(page, page.locator('input[type="email"]'), email);
  await humanType(page, page.locator('input[type="password"]'), password);
  await dwell(page, 400, 900);
  await humanClick(page, page.getByRole("button", { name: /^sign in/i }));
  await expect(page).not.toHaveURL(/\/auth\/login/, { timeout: 20_000 });
}

/**
 * Sign in via the login page directly — the mobile nav can tuck the "Sign in"
 * link behind a menu, so the phone player goes straight to the form.
 */
async function signInDirect(page: Page, email: string, password: string) {
  await page.goto("/auth/login");
  await humanType(page, page.locator('input[type="email"]'), email);
  await humanType(page, page.locator('input[type="password"]'), password);
  await dwell(page, 400, 900);
  await humanClick(page, page.getByRole("button", { name: /^sign in/i }));
  await expect(page).not.toHaveURL(/\/auth\/login/, { timeout: 20_000 });
}

/**
 * Bring the board panel on camera. Used to pin the phone's view while the
 * OTHER player acts (so partner updates land on-camera), and by solveClue to
 * return to the board after a guess. No-op when the board is already in frame
 * (always, on the PC layout).
 */
async function focusBoard(page: Page) {
  const board = page.locator(".cw-board-area");
  if (await board.count()) await board.scrollIntoViewIfNeeded();
}

async function answersFor(page: Page, gameId: string) {
  const res = await page.request.get(`/api/grids/${gameId}`);
  expect(res.ok()).toBeTruthy();
  const data = await res.json();
  const answers = new Map<string, string>();
  for (const q of data?.questions ?? []) {
    answers.set(`${q.number}${q.direction}`, q.answer);
  }
  return answers;
}

async function loadPlayableClues(
  page: Page,
  activeGame: { gameId?: string; game?: { questions?: Clue[] }; actions?: ClueAction[] },
) {
  expect(activeGame.gameId).toBeTruthy();
  const answers = await answersFor(page, activeGame.gameId!);
  const all = (activeGame.game?.questions ?? [])
    .map((c) => ({ ...c, answer: answers.get(`${c.number}${c.direction}`) }))
    .filter((c): c is AnswerClue => Boolean(c.answer));
  const solved = solvedClues(all, activeGame.actions ?? []);
  return all.filter((c) => !solved.has(`${c.number}${c.direction}`));
}

/** A clue's row in the list. Only on screen while its direction tab is active. */
const clueRow = (page: Page, clue: AnswerClue) =>
  page
    .locator(".cw-clue-row", {
      has: page.locator(".cw-clue-badge", { hasText: String(clue.number) }),
      hasText: clue.questionText.slice(0, 20),
    })
    .first();

/**
 * Select a clue from the list: flip to its direction tab if needed, click its
 * row, and wait for the letter boxes. Shared by solveClue and the guess beats.
 */
async function selectClue(page: Page, clue: AnswerClue) {
  const tab = page.getByRole("button", {
    name: clue.direction === "ACROSS" ? /^across$/i : /^down$/i,
  });
  if (!((await tab.getAttribute("class")) ?? "").includes("cw-tab-active")) {
    await humanClick(page, tab);
  }
  await humanClick(page, clueRow(page, clue));
  await expect(page.locator(".cw-letter-input")).toHaveCount(clue.answer.length);
  // Camera follows the action: the row click can leave the viewport on the
  // clue list (mobile stacked layout), with the entry inputs off-frame. Bring
  // them on-screen before typing. No-op on PC where they're already visible.
  await page.locator(".cw-letter-input").first().scrollIntoViewIfNeeded();
}

/** A word the same length as the answer that is definitely wrong. */
const misspelling = (answer: string) =>
  (answer[0].toUpperCase() === "A" ? "B" : "A") + answer.slice(1);

async function submitGuess(page: Page) {
  const guess = page.getByRole("button", { name: /^guess$/i });
  const rows = page.locator(".cw-letter-input");
  await Promise.all([
    page.waitForResponse(
      (res) =>
        res.url().includes("activeGame.addActions") &&
        res.request().method() === "POST",
      { timeout: 20_000 },
    ),
    humanClick(page, guess),
  ]);
  await expect(rows).toHaveCount(0, { timeout: 20_000 });
}

/** Select a clue from the list and guess it correctly, at reading speed. */
async function solveClue(page: Page, clue: AnswerClue) {
  await selectClue(page, clue);
  const inputs = page.locator(".cw-letter-input");
  await humanTypeLetters(page, clue.answer);
  // Read the boxes back before committing — if the auto-advance raced a slow
  // frame, fail here with a clear diff instead of a mystery wrong guess.
  const typed = await inputs.evaluateAll((els) =>
    els.map((e) => (e as HTMLInputElement).value).join(""),
  );
  expect(typed.toUpperCase()).toBe(clue.answer.toUpperCase());
  await dwell(page, 300, 800); // a beat to "read it back"
  await submitGuess(page);
  // ...then back up to the board so the landed answer is on camera.
  await focusBoard(page);
}

test("authenticated product tour", async ({ page, browser }, testInfo) => {
  // Player two gets their own phone recording — CI composites it
  // picture-in-picture into the published demo.mp4. Created at test start so
  // the phone video spans the full tour and shares its timeline.
  const ctx2 = await browser.newContext({
    ...devices["iPhone 13"],
    baseURL:
      process.env.E2E_BASE_URL ?? "https://crosswords-staging.casazza.io",
    recordVideo: { dir: path.join(testInfo.outputDir, "phone") },
  });
  const p2 = await ctx2.newPage();
  try {
    // ── Chapter 1: sign in BOTH players in parallel ────────────────────────
    // Independent contexts → concurrent sign-ins cut ~10s of sequential
    // typing from the recording. The human-paced helpers jitter independently
    // on each page; sync still comes from the per-page assertions below.
    await test.step("Landing and sign-in", async () => {
      await Promise.all([
        (async () => {
          await page.goto("/");
          await expect(page.locator("#main")).not.toBeEmpty();
          await wander(page);
          await dwell(page);
          await signIn(page, EMAIL!, PASSWORD!);
        })(),
        (async () => {
          await p2.goto("/");
          await expect(p2.locator("#main")).not.toBeEmpty();
          await signInDirect(p2, (EMAIL2 ?? EMAIL)!, (PASSWORD2 ?? PASSWORD)!);
          await p2.goto("/games");
          await expect(p2.getByText("Library").first()).toBeVisible();
          await dwell(p2);
        })(),
      ]);
      await dwell(page, 2000, 3000); // landed — let the viewer register it
    });

  // ── Chapter 2: the lobby ─────────────────────────────────────────────────
  let clues: AnswerClue[] = [];
  // The pre-tour board snapshot: chapter 3 reads it to learn which letters are
  // already standing on the resumed game.
  let boardActions: ClueAction[] = [];
  await test.step("Games lobby", async () => {
    await humanClick(page, page.locator('header a.navlink[href="/games"]'));
    await expect(page).toHaveURL(/\/games/, { timeout: 15_000 });
    // Feature gate: the redesigned lobby panels render (even when empty).
    await expect(page.getByText("Library").first()).toBeVisible();
    await expect(page.getByText(/continue playing/i).first()).toBeVisible();
    await wander(page);
    await dwell(page, 2600, 3600);

    // Library rows are clickable cards (role=button, aria-label carries the
    // status: "{title} — NEW / IN PROGRESS / SOLVED"). Prefer resuming an
    // in-progress game (straight to the board); otherwise start a NEW one
    // (via the pre-game card). Fresh starts can be slow.
    const card = (label: string) =>
      page
        .locator('[data-row="game"]')
        .and(page.locator(`[aria-label*="${label}"]`))
        .first();
    const active = card("— IN PROGRESS");
    const unstarted = card("— NEW");
    if (await active.count()) {
      await humanClick(page, active);
      // Resume lands directly on the play URL.
      await expect(page).toHaveURL(/\/game\/[^/]+$/, { timeout: 60_000 });
    } else if (await unstarted.count()) {
      await humanClick(page, unstarted);
      const start = page.getByRole("button", {
        name: /^(start game|continue game)$/i,
      });
      await expect(start).toBeVisible({ timeout: 20_000 });
      await dwell(page);
      await humanClick(page, start);
      // Fresh starts generate the puzzle server-side (can take a minute+).
      // The briefing page at /game/:id/new matches the play-URL pattern, so
      // gate on LEAVING /new — otherwise we race ahead and the board gate
      // below times out while the server is still generating.
      await expect(page).not.toHaveURL(/\/game\/[^/]+\/new$/, {
        timeout: 150_000,
      });
    } else {
      return; // no playable data on staging — later chapters degrade
    }

    // Feature gate: board + clue list actually rendered.
    await expect(page.locator(".cw-letter").first()).toBeVisible();
    await expect(page.locator(".cw-clue-row").first()).toBeVisible();
    await dwell(page, 2400, 3400);

    // Pull the answers through the API (the client gets them too) so we can
    // play real, correct words on camera. Resumed games come back with some
    // clues already solved — play only what's still open.
    const activeId = page.url().split("/game/")[1];
    const data = await trpcGet(page, "activeGame.get", { id: activeId });
    boardActions = data.actions ?? [];
    clues = await loadPlayableClues(page, data);

    // Phone loads the game in parallel with chapter 3 AND auto-joins, so the
    // PiP shows the joined board while the PC plays solo — not a "join game"
    // modal blocking the view. Chapter 4 still showcases the invite button +
    // presence ring on the recorded page; the join click itself happened here.
    const gameUrl = page.url();
    void (async () => {
      await p2.goto(gameUrl);
      // waitFor, not isVisible: isVisible ignores its timeout and the join
      // overlay only renders after hydration + the members query land.
      const visible = await p2
        .getByRole("button", { name: /^join game$/i })
        .waitFor({ state: "visible", timeout: 20_000 })
        .then(() => true)
        .catch(() => false);
      if (visible) {
        await p2
          .getByRole("button", { name: /^join game$/i })
          .click()
          .catch(() => {});
      }
      await focusBoard(p2);
    })();
  });
  const completing = clues.length > 0 && clues.length <= COMPLETION_MAX_CLUES;
  const soloClues = completing ? clues : clues.slice(0, 3);
  const playedClues = new Set<string>();
  const clueKey = (c: Clue) => `${c.number}${c.direction}`;

  // ── Chapter 3: the three guess states — placeholder save, a wrong guess
  //    (red), then the correction (green). Never plays the last clue: that's
  //    the finale, so a tiny puzzle doesn't complete mid-chapter. ───────────
  //    The server grades drafts, so beat 1 can solve its clue: a puzzle with
  //    two clues left has no room for all three beats.
  if (soloClues.length >= 3 || (soloClues.length === 2 && !completing)) {
    await test.step("Guess beats: placeholder, miss, hit", async () => {
      // Beat 1 needs a clue whose head is not already standing on the board.
      // The app persists a placeholder save only for cells whose typed letter
      // differs from the current one (`submit_placeholder` filters
      // `s.state != s.previous_state`, game_play.rs), so retyping a prefilled
      // head is a no-op — no `addActions` call, no `.cw-placeholder` cell, and
      // the beat's assertion times out. A resumed board often has the head of
      // an unsolved word filled in by the crossing words around it, so pick the
      // first clue that still has a letter to type before its final one.
      const placeholderClue =
        soloClues.find((c) => unfilledPrefix(c, boardActions) < c.answer.length - 1) ??
        soloClues.find((c) => unfilledPrefix(c, boardActions) < c.answer.length);
      const hitClue = soloClues.find((c) => c !== placeholderClue);
      test.skip(
        !placeholderClue || !hitClue,
        "no playable clue has an unfilled letter to save as a placeholder",
      );

      // Beat 1 — placeholder: type a partial word, then clear the selection.
      // The letters persist on the board with the yellow placeholder border.
      const skip = unfilledPrefix(placeholderClue, boardActions);
      const partial = placeholderClue.answer.slice(
        skip,
        skip + Math.min(2, placeholderClue.answer.length - 1 - skip),
      );
      await selectClue(page, placeholderClue);
      // Focus the exact cell the beat types into. When the resumed word has no
      // prefilled prefix (skip === 0) the editor's auto-focus can race the
      // render, so the keystrokes below land nowhere and the placeholder save
      // is a no-op — the `.cw-placeholder` assertion then times out. Click the
      // target cell unconditionally instead of only when skip > 0.
      await humanClick(page, page.locator(".cw-letter-input").nth(skip));
      if (partial.length) await humanTypeLetters(page, partial);
      await dwell(page, 500, 900);
      await humanClick(page, page.locator(".cw-link-btn")); // "ESC to clear"
      // Assert the letters stuck, not their colour: the server grades a draft
      // like any other letter, and its broadcast recolours the yellow cells
      // within moments.
      const saved = placeholderClue.answer.slice(0, skip + partial.length);
      await expect
        .poll(async () =>
          (await clueRow(page, placeholderClue).locator(".cw-bubble").allTextContents())
            .slice(0, saved.length)
            .join("")
            .toUpperCase(),
        )
        .toBe(saved.toUpperCase());
      await dwell(page, 2000, 3000);

      // Beat 2 — a wrong guess: red cells, and the word closes so that someone
      // else can try it.
      await selectClue(page, hitClue);
      await humanTypeLetters(page, misspelling(hitClue.answer));
      await dwell(page, 300, 700);
      await humanClick(page, page.getByRole("button", { name: /^guess$/i }));
      await expect(page.locator(".cw-incorrect").first()).toBeVisible();
      await dwell(page, 2400, 3400); // let the red sink in

      // Beat 3 — correct it: reopen the word, retype over the boxes, green
      // cells, entry clears.
      const hitInputs = page.locator(".cw-letter-input");
      await expect(hitInputs).toHaveCount(0);
      await selectClue(page, hitClue);
      await humanClick(page, hitInputs.first());
      for (const ch of hitClue.answer) {
        await page.keyboard.press("Backspace");
        await page.keyboard.type(ch.toUpperCase());
        await page.waitForTimeout(rand(70, 210));
      }
      const typed = await hitInputs.evaluateAll((els) =>
        els.map((e) => (e as HTMLInputElement).value).join(""),
      );
      expect(typed.toUpperCase()).toBe(hitClue.answer.toUpperCase());
      await dwell(page, 300, 800);
      await submitGuess(page);
      await expect(page.locator(".cw-correct").first()).toBeVisible();
      playedClues.add(clueKey(hitClue));
      await dwell(page, 2600, 3600); // let the correct letters sink in
    });
  } else if (soloClues.length === 2) {
    // Two clues left: solve one and leave the last for the finale.
    await test.step("Solve a clue", async () => {
      await solveClue(page, soloClues[0]);
      playedClues.add(clueKey(soloClues[0]));
      await expect(page.locator(".cw-correct").first()).toBeVisible();
      await dwell(page, 2600, 3600);
    });
  }

  // ── Chapter 4: co-op — invite, join, presence, live letters ─────────────
  // Skipped when player two could finish the puzzle (a ≤2-clue game): their
  // final guess would complete it mid-chapter and yank the recorded page to
  // the results screen early.
  const partnerCouldFinish = completing && clues.length <= 2;
  if (soloClues.length > 1 && playedClues.size > 0 && !partnerCouldFinish) {
    await test.step("Co-op join + presence", async () => {
      const secondAccount = Boolean(EMAIL2 && PASSWORD2);
      // Phone already navigated to the game in chapter 2 (in parallel with
      // the PC's solo solve). Wait for its board, then showcase the invite
      // affordance while the phone joins.
      await expect(p2.locator(".cw-letter").first()).toBeVisible({
        timeout: 30_000,
      });
      await focusBoard(p2);
      const invite = page.locator(".cw-invite-btn");
      await expect(invite).toBeVisible();
      await humanClick(page, invite);
      await expect(page.getByText(/link copied/i)).toBeVisible();
      await dwell(page);

        if (secondAccount) {
          // The phone joined in chapter 2 (so the dock shows the board
          // throughout). Its roster chip is proven by the presence assertions
          // below once it starts working a clue — a bare count here races the
          // presence broadcast when the phone was ALREADY a member (returning
          // players never re-publish on arrival).
          await dwell(page, 2600, 3600);
        }

        // Player two picks an unplayed clue and works it — while we watch the
        // presence ring + roster badge light up on the recorded page.
        // Skip words the earlier letters already finished: guessing one changes
        // nothing on the recorded board.
        const now = await trpcGet(page, "activeGame.get", {
          id: page.url().split("/game/")[1],
        });
        const solved = solvedClues(clues, now.actions ?? []);
        const partner = clues
          .slice(0, completing ? clues.length : 8)
          .find((c) => !playedClues.has(clueKey(c)) && !solved.has(clueKey(c)));
        if (!partner) return; // nothing left that wouldn't finish the puzzle
        const correctBefore = await page.locator(".cw-correct").count();
        // solveClue's own camera work shows the phone's typing (entry row on
        // selection, board after the guess) — no choreography needed here.
        const solving = solveClue(p2, partner);
        if (secondAccount) {
          await expect(
            page.locator('.cw-cell[style*="box-shadow"]').first(),
          ).toBeVisible({ timeout: 20_000 });
          await expect(
            page.locator(".cw-players .cw-chip-clue").first(),
          ).toBeVisible();
        }
        await solving;
        playedClues.add(clueKey(partner));

        // Player two's correct letters must land on the recorded board.
        await expect
          .poll(async () => page.locator(".cw-correct").count(), {
            timeout: 20_000,
          })
          .toBeGreaterThan(correctBefore);
        await dwell(page, 3200, 4200); // watch the partner's letters land live
    });
  }

  // ── Chapter 5: finish the puzzle (small games) ───────────────────────────
  if (completing) {
    await test.step("Complete the puzzle", async () => {
      for (const clue of clues) {
        if (playedClues.has(clueKey(clue))) continue;
        await solveClue(page, clue);
        // PC is the one acting — pin the phone's camera to its board so the
        // partner's letters land on the PiP, not off-frame.
        await focusBoard(p2);
      }
      // The last correct guess completes the game and lands on the results.
      await expect(page).toHaveURL(/\/game\/[^/]+\/completed/, {
        timeout: 30_000,
      });
      await expect(
        page.getByRole("heading", { name: /crossword solved/i }),
      ).toBeVisible();
      await expect(page.getByText(/match standings/i)).toBeVisible();
      await wander(page);
      await dwell(page, 4200, 5500); // the results money shot
    });
  }

  // ── Chapter 6: stats — leaderboard, career, compare, teams ───────────────
  await test.step("Stats suite", async () => {
    await humanClick(page, page.locator('header a.navlink[href="/stats"]'));
    await expect(page).toHaveURL(/\/stats/, { timeout: 15_000 });

    // The docked phone follows to its own score screen — the mobile stats
    // surface is part of the product and never made the recording before.
    // Direct nav, like signInDirect: mobile tucks the link behind a menu.
    await p2.goto("/stats");
    await expect(p2.getByText("Leaderboard").first()).toBeVisible({
      timeout: 20_000,
    });

    // Leaderboard — podium/table (or its empty state) renders.
    await expect(page.getByText("Leaderboard").first()).toBeVisible();
    await dwell(page, 2600, 3600);

    // Career — the panel always renders; stat cards only once the account has
    // games (post-completion it does, and the numbers are fresh on camera).
    const career = page.getByText("Career").first();
    await career.scrollIntoViewIfNeeded();
    await expect(career).toBeVisible();
    // Phone scrolls to its own Career panel on the same beat, so the dock
    // shows the mobile score layout rather than a static leaderboard.
    const phoneCareer = p2.getByText("Career").first();
    if (await phoneCareer.count()) await phoneCareer.scrollIntoViewIfNeeded();
    if (await page.getByText("Global Rank").count()) {
      await expect(page.getByText("Global Rank")).toBeVisible();
      await dwell(page, 2600, 3600);
    }

    // Compare — pick an opponent and let the head-to-head render. The player
    // list is scoped to teammates (the e2e users share a seeded team, and the
    // co-op completion above gives them a real match record).
    const picker = page.locator("select.pk-select");
    await picker.scrollIntoViewIfNeeded();
    await expect(picker).toBeVisible();
    const opponentCount = await picker.locator("option").count();
    if (opponentCount > 1) {
      await picker.selectOption({ index: 1 });
      await expect(page.getByText(/co-op match record/i)).toBeVisible({
        timeout: 15_000,
      });
      await dwell(page, 3200, 4400);
    }

    // Teams — the collaboration hub (create form + leaderboard).
    const teams = page.getByText(/create a team/i);
    await teams.scrollIntoViewIfNeeded();
    await expect(teams).toBeVisible();
    await wander(page);
    await dwell(page, 2400, 3400);
  });

  // ── Chapter 7: profile + the premium pitch ───────────────────────────────
  await test.step("Profile and subscription", async () => {
    await humanClick(page, page.locator('header a.navlink[href="/profile"]'));
    await expect(page).toHaveURL(/\/profile/, { timeout: 15_000 });
    await expect(page.getByText(/profile settings/i)).toBeVisible();
    await expect(page.getByLabel(/display name/i)).toBeVisible();
    await dwell(page);

    // Subscription panel: plan row always renders; Pro accounts show the
    // active chip when subscribed, and the upgrade CTA only while checkout is
    // outside the announcement gate.
    await expect(page.getByText(/current plan/i)).toBeVisible();
    const cfgRes = await page.request.get("/api/config");
    expect(cfgRes.status(), "GET /api/config").toBe(200);
    const proCheckout = (await cfgRes.json())?.features?.proCheckout;
    const proActive = page.getByText(/^active$/i);
    const upgrade = page.getByRole("button", { name: /upgrade to pro/i });
    if (proCheckout === true) {
      await expect(proActive.or(upgrade).first()).toBeVisible();
    } else {
      test.info().annotations.push({
        type: "pro-checkout-gated",
        description: `subscription purchase control hidden because proCheckout=${JSON.stringify(proCheckout)}`,
      });
    }
    await wander(page);
    await dwell(page, 2800, 3800); // end on the premium pitch
  });
  } finally {
    await ctx2.close();
  }
});
