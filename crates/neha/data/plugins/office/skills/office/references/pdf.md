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

## Scanned PDFs and PDF-to-Word conversion

- Always probe `PdfReader(path)` first: count pages and extracted text characters. If most pages yield empty or near-empty text, the PDF is a scan (image-only) and `extract_text()` will miss its content.
- **Reading a scanned PDF (vision-capable Models)**: call `load_tools` with query `document` and render pages via `document_render` (144–180 DPI). Read rendered pages whole (or at most 1–2 coarse halves per page if dense); never slice dozens of tiny word/edge crops or match scan fonts pixel-by-pixel—mark truly unreadable glyphs `[unclear]` and move on. For documents longer than ~5 pages, batch pages across parallel Subagents (4–5 pages each). Never install Tesseract or external OCR stacks mid-task.
- **Scanned PDF -> `.docx` clarification**: when the User asks to convert a scanned PDF to Word "keeping format and content unchanged", ask once via `ask_user` before generating:
  1. **Editable text Word** (transcribe pages and rebuild clean `.docx` text/tables that can be edited, with slight layout reflow);
  2. **Layout-faithful image Word** (extract each scanned page image via `pypdf` `page.images` and embed it into `.docx`, exact visual layout, text not directly editable).
- When the User asks for an **editable Word** document from a scanned PDF, prioritize complete editable text and clean structure (headings, paragraphs, tables) over pixel-level layout/font fidelity; strip obvious repeated watermarks and deliver once Python structural validation passes.
