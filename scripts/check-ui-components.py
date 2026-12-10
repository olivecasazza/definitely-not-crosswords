#!/usr/bin/env python3
"""Fail when the web client hand-rolls a control panel-kit provides.

The app's controls come from panel-kit: Button, DataTable, the .pk-input /
.pk-select primitives and badges. Hand-rolled ones drifted back in before
(worse focus rings, sub-44px targets, chips printing their own CSS), and
nothing failed. This makes it fail, in the flake's `ui-components` check.

Rules, over client/web/src/**/*.rs:
  raw-button    `button {` in rsx, unless its class is a known inline text
                link (ALLOWED_RAW_BUTTON_CLASSES).
  raw-table     `table {` in rsx: use panel-kit's DataTable or ui::text_table.
  input-class   a text-entry `input {` (no type, or a text-like type) whose
                class lacks pk-input.
  select-class  a `select {` whose class lacks pk-select.
  button-class  a panel-kit `Button {` with a `class:` lacking pk-btn: a
                class prop replaces the component's own class, so the button
                loses all of its styling.
  retired       a class name that was replaced by a panel-kit component.

An element is exempt when the line above it (or the element line) carries
`// ui-lint: allow <reason>`. The reason is required, so every exception
says why at the place it lives (the crossword's letter cells, for one).

Usage: check-ui-components.py [SRC_DIR]   (default: client/web/src)
Exit 1 and one line per finding (path:line: rule: detail) when anything fails.
"""
import re
import sys
from pathlib import Path

# Inline text-link buttons: deliberate, styled as links inside prose/rows.
ALLOWED_RAW_BUTTON_CLASSES = {"admin-row-btn", "cw-link-btn", "games-link"}

# Input types that are not text entry, so pk-input does not apply.
NON_TEXT_INPUT_TYPES = {"checkbox", "radio", "hidden", "file", "range", "color", "submit", "button", "reset", "image"}

# Classes replaced by panel-kit components; reintroducing one is drift.
RETIRED_CLASSES = [
    "app-btn", "app-btn-active", "app-input", "section-tab",
    "admin-table", "st-table", "st-chip", "games-chip", "home-daily-chip",
    "game-row-chip", "cw-chip-tag", "gn-chip", "pf-chip", "pro-chip",
]
RETIRED_RE = re.compile(r'(?<![\w-])(' + "|".join(re.escape(c) for c in RETIRED_CLASSES) + r')(?![\w-])')

ALLOW_RE = re.compile(r'//\s*ui-lint:\s*allow\s+\S')
OPEN_RE = re.compile(r'^\s*(button|table|input|select|Button)\s*\{\s*(.*)$')
ATTR_RE = re.compile(r'^\s*(class|r#type|type)\s*:\s*(.*)$')
# A child element or text node ends the attribute list.
CHILD_RE = re.compile(r'^\s*([A-Za-z_][\w:]*\s*\{|"|\{|if |for |match )')


def allowed(lines, n):
    """The element at line n carries an explicit, reasoned exemption."""
    if ALLOW_RE.search(lines[n]):
        return True
    for k in range(n - 1, max(-1, n - 4), -1):
        stripped = lines[k].strip()
        if not stripped:
            continue
        if not stripped.startswith("//"):
            return False
        if ALLOW_RE.search(stripped):
            return True
    return False


def string_values(expr):
    """Every string literal in an attribute expression (covers `if a { "x" } else { "y" }`)."""
    return re.findall(r'"([^"]*)"', expr)


def attrs_of(lines, start, first_rest):
    """The element's own attributes: `name: value` lines until a child or the close."""
    found = {}
    pending = [first_rest] if first_rest.strip() else []
    i = start + 1
    while True:
        for chunk in pending:
            for part in re.split(r',\s*(?=[\w#]+\s*:)', chunk):
                m = ATTR_RE.match(part)
                if m:
                    key = "type" if m.group(1) in ("r#type", "type") else "class"
                    found.setdefault(key, m.group(2))
        if i >= len(lines) or i > start + 40:
            break
        line = lines[i]
        if line.strip().startswith("}") or CHILD_RE.match(line):
            break
        pending = [line]
        i += 1
    return found


def check_file(path, rel):
    findings = []
    lines = path.read_text().splitlines()
    for n, line in enumerate(lines):
        code = line.split("//")[0]
        for m in RETIRED_RE.finditer(code):
            # Only class strings and CSS selectors, not identifiers.
            if '"' in code or code.lstrip().startswith((".", "#")) or "." + m.group(1) in code:
                findings.append(f"{rel}:{n+1}: retired: '{m.group(1)}' was replaced by a panel-kit component")
        m = OPEN_RE.match(code)
        if not m or allowed(lines, n):
            continue
        tag = m.group(1)
        attrs = attrs_of(lines, n, m.group(2))
        classes = set()
        for v in string_values(attrs.get("class", "")):
            classes.update(v.split())
        where = f"{rel}:{n+1}"
        if tag == "button":
            if not classes & ALLOWED_RAW_BUTTON_CLASSES:
                findings.append(f"{where}: raw-button: use panel_kit::widgets::button::Button (or add an inline-link class to the allowlist with a reason)")
        elif tag == "table":
            findings.append(f"{where}: raw-table: use panel-kit's DataTable or ui::text_table")
        elif tag == "input":
            types = string_values(attrs.get("type", ""))
            if not (types and all(t in NON_TEXT_INPUT_TYPES for t in types)) and "pk-input" not in classes:
                findings.append(f"{where}: input-class: text input needs class pk-input")
        elif tag == "select":
            if "pk-select" not in classes:
                findings.append(f"{where}: select-class: select needs class pk-select")
        elif tag == "Button":
            if "class" in attrs and "pk-btn" not in classes:
                findings.append(f"{where}: button-class: a class prop replaces Button's own; include pk-btn")
    return findings


def main():
    root = Path(sys.argv[1] if len(sys.argv) > 1 else "client/web/src")
    if not root.is_dir():
        print(f"no such directory: {root}", file=sys.stderr)
        return 2
    findings = []
    files = sorted(root.rglob("*.rs"))
    for path in files:
        findings += check_file(path, path.relative_to(root.parent))
    for f in findings:
        print(f)
    if findings:
        print(f"\n{len(findings)} UI component finding(s); see scripts/check-ui-components.py for the rules.", file=sys.stderr)
        return 1
    print(f"ok: {len(files)} files, no hand-rolled controls")
    return 0


if __name__ == "__main__":
    sys.exit(main())
