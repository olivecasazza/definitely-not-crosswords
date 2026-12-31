#!/usr/bin/env python3
"""Measure every page's layout and fail on the regressions that shipped.

Run by the flake check `layout` against a local server on the fixture in
fixture.sql (or by hand: BASE_URL=http://localhost:3311 python3 probe.py).
For each page x viewport width x theme it asserts:

  clipped-header  no table header label is cut off (scrollWidth > width);
  small-target    every control is at least 24x24 CSS px, panel-kit's --hit-min;
  overlap         no two controls overlap;
  collapsed-table no table is under 100px tall (it collapsed in short tiles);
  boot            the app booted (no "Couldn't load the app" card) and the
                  page's own marker appeared.

Exemptions are by selector, each with its reason, in EXEMPT below.
Exit 1 with one line per finding.
"""
import os
import sys

from playwright.sync_api import sync_playwright

BASE = os.environ.get("BASE_URL", "http://127.0.0.1:3311")
ADMIN = os.environ.get("LAYOUT_ADMIN_EMAIL", "admin@fixtures.casazza.io")
WIDTHS = [390, 900, 1365]
THEMES = ["dark", "light"]

# (path, CSS selector that proves the page rendered its content)
PAGES = [
    ("/games", "a.pk-btn, .game-row"),
    ("/stats", ".pk-dt"),
    ("/profile", "input.pk-input"),
    ("/admin", ".pk-dt"),
]

# Controls the 24px / overlap rules do not apply to, and why.
EXEMPT = [
    # panel-kit window chrome (minimise/maximise/close swatches, resize
    # grip): desktop pointer affordances, mirrored by keyboard shortcuts.
    ".panel-head *",
    ".resize",
    # Table internals: header sort buttons are the header row's height by
    # design (the whole row is the target), resize grips are hairlines.
    ".pk-dt-th *",
    ".pk-dt-resize",
    # Inline text links inside prose and rows (the ui-components allowlist).
    ".games-link", ".cw-link-btn", ".admin-row-btn",
    # The crossword board: letter cells are sized to the grid.
    ".cw-letter-input", ".cw-board *",
]

MEASURE = r"""
(exempt) => {
  // checkVisibility also sees content-visibility hiding, which is how a closed
  // <details> (panel-kit's Columns menu) hides its body: the boxes keep sizes.
  const vis = e => { const r = e.getBoundingClientRect();
    return r.width > 0 && r.height > 0 && e.checkVisibility({visibilityProperty: true, opacityProperty: true}); };
  // The part of e a user can actually see: its box cut by every ancestor
  // that clips (overflow other than visible). A control scrolled out of its
  // tile is not on screen and must not count as overlapping the next tile.
  const shown = e => {
    const r = e.getBoundingClientRect();
    let box = {left: r.left, top: r.top, right: r.right, bottom: r.bottom};
    for (let p = e.parentElement; p; p = p.parentElement) {
      const s = getComputedStyle(p);
      if (s.overflowX === 'visible' && s.overflowY === 'visible') continue;
      const q = p.getBoundingClientRect();
      box = {left: Math.max(box.left, q.left), top: Math.max(box.top, q.top),
             right: Math.min(box.right, q.right), bottom: Math.min(box.bottom, q.bottom)};
    }
    return box.right - box.left > 1 && box.bottom - box.top > 1 ? box : null;
  };
  const name = e => (e.getAttribute('aria-label') || e.textContent || e.getAttribute('placeholder') || e.tagName).trim().replace(/\s+/g, ' ').slice(0, 40);
  const isExempt = e => exempt.some(sel => e.matches(sel));
  const out = [];
  for (const l of document.querySelectorAll('.pk-dt-label'))
    if (vis(l) && l.scrollWidth > l.clientWidth + 1)
      out.push(['clipped-header', `"${l.textContent.trim()}" shows ${l.clientWidth}px of ${l.scrollWidth}px`]);
  const controls = [...document.querySelectorAll('button, a.pk-btn, input:not([type=checkbox]):not([type=radio]):not([type=hidden]), select, textarea')]
    .filter(e => vis(e) && shown(e) && !isExempt(e));
  for (const c of controls) {
    const r = c.getBoundingClientRect();
    if (r.height < 23.5 || r.width < 23.5)
      out.push(['small-target', `${c.tagName.toLowerCase()}.${c.className} "${name(c)}" is ${Math.round(r.width)}x${Math.round(r.height)}`]);
  }
  for (let i = 0; i < controls.length; i++) for (let j = i + 1; j < controls.length; j++) {
    const a = controls[i], b = controls[j];
    if (a.contains(b) || b.contains(a)) continue;
    const p = shown(a), q = shown(b);
    const ox = Math.min(p.right, q.right) - Math.max(p.left, q.left);
    const oy = Math.min(p.bottom, q.bottom) - Math.max(p.top, q.top);
    if (ox > 2 && oy > 2) out.push(['overlap', `"${name(a)}" overlaps "${name(b)}" by ${Math.round(ox)}x${Math.round(oy)}`]);
  }
  for (const t of document.querySelectorAll('.pk-dt'))
    if (vis(t) && t.getBoundingClientRect().height < 100)
      out.push(['collapsed-table', `table ${t.id || ''} is ${Math.round(t.getBoundingClientRect().height)}px tall`]);
  return out;
}
"""


def main():
    findings = []
    with sync_playwright() as p:
        browser = p.chromium.launch()
        for theme in THEMES:
            ctx = browser.new_context()
            ctx.add_init_script(f"localStorage.setItem('theme', '{theme}')")
            page = ctx.new_page()
            page.goto(BASE + "/")
            res = page.evaluate(
                """async (email) => (await fetch('/api/auth/callback/local-dev', {method: 'POST',
                   body: new URLSearchParams({email, callbackUrl: '/'})})).status""",
                ADMIN,
            )
            if res >= 400:
                print(f"boot: local-dev login as {ADMIN} answered {res}")
                return 1
            for width in WIDTHS:
                page.set_viewport_size({"width": width, "height": 900})
                for path, marker in PAGES:
                    where = f"{path} @{width}px {theme}"
                    page.goto(BASE + path)
                    try:
                        page.wait_for_selector(marker, timeout=20_000)
                    except Exception:
                        boot = "Couldn't load the app" in page.inner_text("body")
                        findings.append(f"{where}: boot: {'app failed to boot' if boot else 'never showed ' + marker}")
                        continue
                    # Let data-driven panels settle (tables fill after their fetch).
                    page.wait_for_load_state("networkidle")
                    page.wait_for_timeout(500)
                    for rule, detail in page.evaluate(MEASURE, EXEMPT):
                        findings.append(f"{where}: {rule}: {detail}")
            ctx.close()
        browser.close()
    for f in findings:
        print(f)
    if findings:
        print(f"\n{len(findings)} layout finding(s); rules and exemptions: e2e/layout/probe.py", file=sys.stderr)
        return 1
    print(f"ok: {len(PAGES)} pages x {len(WIDTHS)} widths x {len(THEMES)} themes")
    return 0


if __name__ == "__main__":
    sys.exit(main())
