---
name: office
description: "Create, read, edit, convert, recalculate, or visually inspect Word (.docx/.doc), PowerPoint (.pptx/.ppt), Excel (.xlsx/.xls), and PDF files."
---

# Office documents

## Workflow

- Build and edit Office files with clean Python scripts written via `write_file` and run directly (avoid chaining long inline shell pipelines so Local Computer approvals stay readable); never hand-write XML or use GUI automation.
- **Draft-first**: read the source once, generate the complete openable file in one script, reopen it in the same Python process to verify structure, text, and fonts, then deliver that verified draft immediately (aim for 30–60 s for a 5–10 page file).
- **Bounded image & scan reading**: read handwriting photos and scanned pages whole (or at most 1–2 coarse halves if genuinely blurry); never slice dozens of line/word crops chasing 100% certainty—mark unreadable glyphs `[unclear]` and move straight to building and delivering the draft.
- **Large decks & multi-file requests** (>15 slides or multiple deliverables): deliver each verified file with `neha chat send --file` as soon as it is ready, and batch independent decks or long scanned PDFs (>5 pages) with Subagents when helpful. When a formatting choice carries high rework (such as renumbering labels, editable vs image-only scanned PDF conversion, or authoring new content before a full deck rebuild), clarify briefly with `ask_user` first. When an answer key accompanies a worksheet or exam, lock the official answers before writing explanations.
- Keep the original file unless the User asks to replace it; write edited copies to a new filename.
- For multi-step document tasks, call `plan` with short milestones (`read source -> generate -> validate -> deliver`).
- `python-docx`, `python-pptx`, and `openpyxl` cannot open legacy `.doc`, `.ppt`, `.xls`, or OpenDocument `.odt`/`.odp`/`.ods` files. Convert them first with `document_convert` (see §3); if `document_convert` is unavailable, report the limitation and ask the User for the modern format.
- **Audio-backed decks**: use `neha audio transcribe <file> --timestamps --json` to align speech segments (split recordings >25 MiB first with `ffmpeg`). Hosted Workers preinstall `ffmpeg`; on a Local Computer check `PATH` first and fall back to `uv run --with imageio-ffmpeg`—never run system package installers.

## 1. Choose the interpreter

Use the first option that works; leave the machine's global Python untouched:

1. `"$NEHA_OFFICE_PYTHON"` on POSIX or `& $env:NEHA_OFFICE_PYTHON` in PowerShell when set and executable — its managed environment already ships `python-docx`, `python-pptx`, `openpyxl`, `pandas`, `pypdf`, `reportlab`, `pillow`, and `matplotlib` with CJK chart defaults.
2. `uv run --with ... script.py` when `uv` is on `PATH` — pass only the packages the format needs (`python-docx`, `python-pptx`, `openpyxl`, `pandas`, `pypdf`, `reportlab`, `pillow`, `matplotlib`).
3. System `python3` (or `python` on Windows) with its existing packages.
4. If no Python works, ask the User briefly to install `uv`; never run `apt`, `brew`, `winget`, or `pip` installs yourself.

## 2. Load the format reference, build, and validate

Before writing authoring or editing code, call `skill(name: "office", reference: "<file>")`:

- `docx.md` — A4 page setup, styles, Chinese fonts (`w:eastAsia`), run-level in-place edits.
- `pptx.md` — 16:9 layout and overflow math, classroom readability, Chinese fonts (`a:ea`), embedded clickable audio, pure-OOXML click animations, in-place slide edits.
- `xlsx.md` — column widths, printing (`fitToPage`), formulas and cached values, preserving existing sheets.
- `pdf.md` — TrueType CJK font embedding (never Noto CFF), pagination, extraction, scanned PDFs, PDF-to-Word conversion, PDF export.

Reopen every generated or edited file in the same Python run and assert page/slide/sheet counts, non-empty text, intended font names, and zero leftover placeholders (`[TITLE]`, `{{...}}`, `TODO`, `Lorem ipsum`). Fix real failures before delivering.

## 3. Visual inspection, conversion, and recalculation

Call `load_tools` with query `document` to enable `document_render`, `document_convert`, and `document_recalculate`:

- **Legacy formats** (`.doc`, `.ppt`, `.xls`, `.odt`, `.odp`, `.ods`): convert with `document_convert` to `.docx`/`.pptx`/`.xlsx` before reading or editing in Python.
- **Scanned PDFs**: when `pypdf` extracts empty or sparse text from a PDF, call `document_render` on its pages to inspect them directly with a vision-capable Model instead of installing OCR tools (see `pdf.md`).
- **Visual checks** (vision-capable Models only): new `.docx`/`.xlsx` files and content edits need no render—deliver once Python structural validation passes unless the User requests visual review. For layout-critical `.pptx` decks or requested visual checks, call `document_render` on 1–2 dense slides/pages (max one fix round) and fix only obvious clipping, overlap, or `missingFonts`. Non-vision Models skip `document_render`.
- **Excel cached values**: call `document_recalculate` when formula results must display in viewers that do not recalculate.
- **PDF export**: call `document_convert` with `format: "pdf"`.
- If a `document_*` tool reports `unavailable`, fall back to Python structural validation and note the limitation — never install LibreOffice or substitute ad-hoc shell converters.

## 4. Deliver

Follow this Run's delivery rule:
- Main Run (Chat, Group, or Board) on a Hosted or Local Computer: deliver only the verified final file(s) with `neha chat send --file <path>` and a concise note of what was built and validated (a file left only in the Workspace is not delivered). Keep helper scripts, intermediate drafts, and rendered self-check images in the Workspace so Chat and Library stay clean.
- Subagent or SSH Computer: never call `neha chat send`; save to the shared Workspace or host path and report the path in your final answer.

## Hard boundaries

- Never install LibreOffice, Chromium, Playwright, TeX, OCR tools, or Office suites during a document task.
- Never drive Windows PowerPoint through COM (`PowerPoint.Application`); it can force-close the User's unsaved windows.
