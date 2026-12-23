---
name: office
description: "Create, read, edit, convert, recalculate, or visually inspect Word (.docx/.doc), PowerPoint (.pptx/.ppt), Excel (.xlsx/.xls), and PDF files."
---

# Office documents

## Workflow

- Build and edit Office files with Python scripts, not hand-written XML or GUI automation.
- **Draft-first**: read the source once, generate the complete openable file in one script, reopen it in the same Python process to verify structure, text, and fonts, then deliver that verified draft immediately (aim for 30–60 s for a 5–10 page file).
- Keep the original file unless the User asks to replace it; write edited copies to a new filename.
- For multi-step document tasks, call `plan` with short milestones (`read source -> generate -> validate -> deliver`).
- `python-docx`, `python-pptx`, and `openpyxl` cannot open legacy `.doc`, `.ppt`, `.xls`, or OpenDocument `.odt`/`.odp`/`.ods` files. Convert them first with `document_convert` (see §3); if `document_convert` is unavailable, report the limitation and ask the User for the modern format.

## 1. Choose the interpreter

Use the first option that works; leave the machine's global Python untouched:

1. `"$NEHA_OFFICE_PYTHON"` on POSIX or `& $env:NEHA_OFFICE_PYTHON` in PowerShell when set and executable — its managed environment already ships `python-docx`, `python-pptx`, `openpyxl`, `pandas`, `pypdf`, `reportlab`, `pillow`, and `matplotlib` with CJK chart defaults.
2. `uv run --with ... script.py` when `uv` is on `PATH` — pass only the packages the format needs (`python-docx`, `python-pptx`, `openpyxl`, `pandas`, `pypdf`, `reportlab`, `pillow`, `matplotlib`).
3. System `python3` (or `python` on Windows) with its existing packages.
4. If no Python works, ask the User briefly to install `uv`; never run `apt`, `brew`, `winget`, or `pip` installs yourself.

## 2. Load the format reference, build, and validate

Before writing authoring or editing code, call `skill(name: "office", reference: "<file>")`:

- `docx.md` — A4 page setup, styles, Chinese fonts (`w:eastAsia`), run-level in-place edits.
- `pptx.md` — 16:9 layout and overflow math, Chinese fonts (`a:ea`), in-place slide edits.
- `xlsx.md` — column widths, printing (`fitToPage`), formulas and cached values, preserving existing sheets.
- `pdf.md` — TrueType CJK font embedding (never Noto CFF), pagination, extraction, PDF export.

Reopen every generated or edited file in the same Python run and assert page/slide/sheet counts, non-empty text, intended font names, and zero leftover placeholders (`[TITLE]`, `{{...}}`, `TODO`, `Lorem ipsum`). Fix real failures before delivering.

## 3. Visual inspection, conversion, and recalculation

Call `load_tools` with query `document` to enable `document_render`, `document_convert`, and `document_recalculate`:

- **Legacy formats** (`.doc`, `.ppt`, `.xls`, `.odt`, `.odp`, `.ods`): convert with `document_convert` to `.docx`/`.pptx`/`.xlsx` before reading or editing in Python.
- **Visual checks** (vision-capable Models only): call `document_render` on 1–2 dense slides or pages (max one fix round); fix only obvious clipping, overlap, or substituted fonts reported in `missingFonts`, then deliver. Non-vision Models skip `document_render` and rely on Python structural validation.
- **Excel cached values**: call `document_recalculate` when formula results must display in viewers that do not recalculate.
- **PDF export**: call `document_convert` with `format: "pdf"`.
- If a `document_*` tool reports `unavailable`, fall back to Python structural validation and note the limitation — never install LibreOffice or substitute ad-hoc shell converters.

## 4. Deliver

Follow this Run's delivery rule:
- Main Run (Chat, Group, or Board) on a Hosted or Local Computer: deliver with `neha chat send --file <path>` and a concise note of what was built and validated (a file left only in the Workspace is not delivered).
- Subagent or SSH Computer: never call `neha chat send`; save to the shared Workspace or host path and report the path in your final answer.

## Hard boundaries

- Never install LibreOffice, Chromium, Playwright, TeX, OCR tools, or Office suites during a document task.
- Never drive Windows PowerPoint through COM (`PowerPoint.Application`); it can force-close the User's unsaved windows.
