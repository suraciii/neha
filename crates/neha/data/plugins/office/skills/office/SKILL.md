---
name: office
description: "Use whenever a task needs a Word, PowerPoint, Excel, or PDF file created, read, edited, converted, or validated, then deliver the finished file in chat."
---

# Office documents

## How you work

- Build and edit Office files with Python scripts, not hand-written XML or GUI automation. Read, edit, and validate through the `shell` and file tools; deliver with `neha chat send --file <path>`.
- **Draft-first**: for a typical 5–10 page deck, lesson plan, or table, read the source once, generate the complete openable file in one script, reopen it in the same Python process to check structure, text, and fonts, then deliver that first version immediately. Aim for 30–60 seconds.
- For a multi-step document task, call `plan` with short milestones (read source → generate → validate → deliver) so progress stays visible.

## 1. Choose the interpreter

Use the first option that works; keep the machine's global Python untouched.

1. `"$NEHA_OFFICE_PYTHON"` (PowerShell: `$env:NEHA_OFFICE_PYTHON`) when set and executable — its managed environment already carries the document libraries and Chinese font setup.
2. `uv run --with python-pptx --with python-docx --with openpyxl --with pypdf --with reportlab script.py` when `uv` is installed; keep only the libraries the format needs. `uv` builds an isolated cache in seconds.
3. The system `python3` (or `python` on Windows) with its installed libraries.
4. Only when no Python exists at all, ask the User briefly to install `uv`; never run repeated `apt`, `brew`, `winget`, or `pip` installs on your own.

## 2. Build and validate

- Load the format reference before writing code with `skill(name: "office", reference: "<file>")`:
  - `pptx.md` — 16:9 decks, title and body sizes, wrapping, whitespace, Chinese fonts, in-place slide edits.
  - `docx.md` — page setup, styles, Chinese fonts, lesson plans, in-place edits.
  - `xlsx.md` — column widths, headers, formulas, Chinese fonts, validation.
  - `pdf.md` — font embedding, Chinese text, pagination, extraction, Office-to-PDF conversion.
- After generating, reopen the file with the same Python and assert page/slide/sheet counts, non-empty text, no leftover placeholders, and the intended font names. Fix real failures before delivering.
- Pick one cross-platform Chinese font from the reference and stay within its layout limits; never depend on a font only one OS has.
- Deliver with `neha chat send --file <path>` and a short note naming what was produced and validated. Replace every placeholder with the User's content; never ship `[TITLE]`, `Lorem ipsum`, or empty slides.

## 3. Visual checks (optional, bounded)

- Probe once whether `soffice` and `pdftoppm` exist (`command -v soffice pdftoppm` on POSIX, `Get-Command` on Windows).
- When either is missing, skip rendering: the reopened structural check above is the acceptance gate and delivery never waits.
- When both exist (Hosted Worker or locally installed), allow at most one round: `soffice --headless --norestore --nofirststartwizard -env:UserInstallation=file:///tmp/lo-$$ --convert-to pdf <file> && rm -rf /tmp/lo-$$ && mkdir -p ./_preview && pdftoppm -png -r 150 <stem>.pdf ./_preview/page && ls ./_preview` → `read_file` one or two PNGs → `rm -rf ./_preview`. Fix only obvious clipping or overlap, then deliver; do not loop into pixel-perfect refinement.

## Hard boundaries

- Never install LibreOffice, Chromium, Playwright, TeX, OCR packages, or Office suites during a document task.
- Never drive Windows PowerPoint through COM (`PowerPoint.Application`); it can force-close the User's unsaved windows.
- Deliver the finished file in chat; an artifact that exists only in the Workspace is not a delivery.
