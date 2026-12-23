---
name: office
description: "Create, read, edit, convert, or validate Word (.docx/.doc), PowerPoint (.pptx/.ppt), Excel (.xlsx/.xls), and PDF files."
---

# Office documents

## Workflow

- Build and edit Office files with Python scripts, not hand-written XML or GUI automation.
- **Draft-first**: read the source once, generate the complete openable file in one script, reopen it in the same Python process to verify structure, text, and fonts, then deliver that verified draft immediately (aim for 30–60 s for a 5–10 page file).
- Keep the original file unless the User asks to replace it; write edited copies to a new filename.
- For multi-step document tasks, call `plan` with short milestones (`read source -> generate -> validate -> deliver`).
- `python-docx`, `python-pptx`, and `openpyxl` cannot open legacy `.doc`, `.ppt`, `.xls`, or OpenDocument `.odt`/`.odp`/`.ods` files. Convert them first when `soffice` is present; otherwise report the limitation and ask the User to convert or supply the modern format.

## 1. Choose the interpreter

Use the first option that works; leave the machine's global Python untouched:

1. `"$NEHA_OFFICE_PYTHON"` on POSIX or `& $env:NEHA_OFFICE_PYTHON` in PowerShell when set and executable — its managed environment already ships `python-docx`, `python-pptx`, `openpyxl`, `pypdf`, `reportlab`, `pillow`, and `matplotlib` with CJK chart defaults.
2. `uv run --with ... script.py` when `uv` is on `PATH` — pass only the packages the format needs (`python-docx`, `python-pptx`, `openpyxl`, `pypdf`, `reportlab`, `pillow`, `matplotlib`).
3. System `python3` (or `python` on Windows) with its existing packages.
4. If no Python works, ask the User briefly to install `uv`; never run `apt`, `brew`, `winget`, or `pip` installs yourself.

## 2. Load the format reference, build, and validate

Before writing authoring or editing code, call `skill(name: "office", reference: "<file>")`:

- `docx.md` — A4 page setup, styles, Chinese fonts (`w:eastAsia`), run-level in-place edits.
- `pptx.md` — 16:9 layout and overflow math, Chinese fonts (`a:ea`), in-place slide edits.
- `xlsx.md` — column widths, printing (`fitToPage`), formulas and cached values, preserving existing sheets.
- `pdf.md` — TrueType CJK font embedding (never Noto CFF), pagination, extraction, Office-to-PDF conversion.

Reopen every generated or edited file in the same Python run and assert page/slide/sheet counts, non-empty text, intended font names, and zero leftover placeholders (`[TITLE]`, `{{...}}`, `TODO`, `Lorem ipsum`). Fix real failures before delivering.

## 3. Visual check and conversion (optional, bounded)

- Probe once for `soffice` and `pdftoppm` (`command -v soffice pdftoppm` on POSIX, `Get-Command` on Windows). If either is missing, skip visual rendering; the Python reopen check is the acceptance gate.
- For visual checks, **only if your current Model accepts images**, run `soffice` and `pdftoppm` with an isolated user profile and temporary output directory, keep the PNGs in a printed preview directory until inspection, and delete the conversion temp directory in the same command:
  - POSIX: `tmp=$(mktemp -d) && preview=$(mktemp -d) && echo "preview dir: $preview" && soffice --headless --norestore --nofirststartwizard -env:UserInstallation="file://$tmp/lo" --convert-to pdf --outdir "$tmp" "<file>" && pdftoppm -png -r 120 "$tmp/<stem>.pdf" "$preview/page"; rc=$?; rm -rf "$tmp"; exit $rc`
  - PowerShell: `$tmp = Join-Path $env:TEMP "neha-office-$PID"; $preview = Join-Path $env:TEMP "neha-office-preview-$PID"; New-Item -ItemType Directory -Force $tmp, $preview | Out-Null; Write-Output "preview dir: $preview"; try { soffice --headless --norestore --nofirststartwizard "-env:UserInstallation=file:///$($tmp -replace '\\','/')/lo" --convert-to pdf --outdir $tmp "<file>"; pdftoppm -png -r 120 (Join-Path $tmp "<stem>.pdf") (Join-Path $preview "page") } finally { Remove-Item -Recurse -Force $tmp }`
- Call `read_file` on 1–2 `page-*.png` files in the printed preview directory; non-vision Models skip the whole visual path (`soffice`, `pdftoppm`, and `read_file`) and rely on Python structural validation. Allow at most one visual-fix round, fix only obvious clipping or overlap, then delete the printed preview directory and deliver.

## 4. Deliver

Follow this Run's delivery rule:
- Main Chat on a Hosted or Local Computer: deliver with `neha chat send --file <path>` and a concise note of what was built and validated (a file left only in the Workspace is not delivered).
- Subagent or SSH Computer: never call `neha chat send`; save to the shared Workspace or host path and report the path in your final answer.

## Hard boundaries

- Never install LibreOffice, Chromium, Playwright, TeX, OCR tools, or Office suites during a document task.
- Never drive Windows PowerPoint through COM (`PowerPoint.Application`); it can force-close the User's unsaved windows.
