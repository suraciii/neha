# PDF files (`.pdf`)

Build PDFs directly with `reportlab`, read and verify them with `pypdf` (or `pdftotext`), and export Office files to PDF with `document_convert` (see `SKILL.md` §3).

## Chinese fonts and embedding

- Built-in PDF fonts (`Helvetica`, `Times-Roman`) have no Chinese glyphs. Register a **TrueType** font (`.ttf` or TrueType `.ttc`) with `pdfmetrics.registerFont(TTFont(...))`:
  - **Linux and Hosted Workers**: `/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc` with `subfontIndex=0`. **Never** pass `/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc` to `TTFont` — it uses OpenType/CFF outlines and ReportLab raises `TTFError`. When no TrueType CJK font exists and non-embedded CID text is acceptable, fall back to `UnicodeCIDFont("STSong-Light")`.
  - **Windows**: `C:/Windows/Fonts/msyh.ttc` (`subfontIndex=0`) or `C:/Windows/Fonts/simhei.ttf`.
  - **macOS**: probe existing TrueType CJK fonts (such as `/System/Library/Fonts/STHeiti Medium.ttc`, `/System/Library/Fonts/Hiragino Sans GB.ttc`, `/System/Library/Fonts/Supplemental/Songti.ttc`, or `/System/Library/Fonts/Supplemental/Arial Unicode.ttf`) and verify `TTFont` registration succeeds; do not assume `PingFang.ttc` `subfontIndex=0` is Simplified Chinese.
- Set `wordWrap="CJK"` on every `ParagraphStyle` so Chinese wraps between characters without overflowing margins.
- Keep margins at `2 cm`, body 10.5–12 pt with 1.4–1.6 line spacing, headings 16–20 pt. Use `landscape(A4)` with 9–10 pt text for wide tables.

## Build, validate, and convert

- Use `SimpleDocTemplate` with Platypus `Paragraph`/`Table`, `onPage` page numbers, and `KeepTogether` / `PageBreak` so headings stay with their first paragraph.
- Reopen with `pypdf.PdfReader(saved)` and assert page count, expected text via `extract_text()`, and title metadata. For `TTFont`-based PDFs, confirm embedding by checking each font in `page["/Resources"]["/Font"]` has a `/FontDescriptor` with `/FontFile`, `/FontFile2`, or `/FontFile3` (plus `/ToUnicode` for searchable Chinese text); skip the `/FontFile*` embedding check only when intentionally using `UnicodeCIDFont`.
- To extract text from an existing PDF, use `PdfReader(path).pages[i].extract_text()` or `pdftotext -layout <path> -` when installed.
- To export `.docx`/`.pptx`/`.xlsx`/`.doc`/`.ppt`/`.xls`/`.odt`/`.odp`/`.ods` to PDF, call `document_convert` with `format: "pdf"` (see `SKILL.md` §3). If `document_convert` reports `unavailable`, build directly with `reportlab` or deliver the Office file and explain.
