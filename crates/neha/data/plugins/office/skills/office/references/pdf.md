# PDF files

Create PDFs with `reportlab` when building directly, read and check them with `pypdf`, and convert an Office file with `soffice` only when it already exists.

## Chinese fonts and embedding

- Built-in PDF fonts such as `Helvetica` have no Chinese glyphs. Register a real font file with `pdfmetrics.registerFont(TTFont(...))` and use it for every paragraph and table:
  - Windows: `C:/Windows/Fonts/msyh.ttc` (Microsoft YaHei)
  - macOS: `/System/Library/Fonts/PingFang.ttc` or `/Library/Fonts/Arial Unicode.ttf`
  - Linux and Hosted Workers: `/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc` or `/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc`
- For a `.ttc` collection pass `subfontIndex=0`, for example `TTFont("CJK", path, subfontIndex=0)`. Set `wordWrap="CJK"` on the `ParagraphStyle` so Chinese wraps between characters.
- `TTFont` embeds the font by default; confirm embedding in the saved file because a non-embedded Chinese font is replaced on another machine and can render as blank boxes.
- Keep margins at 2 cm, body text 10.5–12 pt with 1.4–1.6 line spacing, and headings 16–20 pt.

## Build, paginate, and validate

- Build with `SimpleDocTemplate` and Platypus paragraphs and tables. Add page numbers in the `onPage` callback, and use `PageBreak` or `KeepTogether` so a heading stays with its first paragraph and table rows do not split awkwardly.
- Choose an explicit page count for a requested layout; for wide tables use `landscape(A4)` with 9–10 pt text rather than overflowing the page.
- Reopen the saved file with `pypdf.PdfReader(path)` and assert page count, non-empty text on the expected pages, and the title metadata. Check embedding by resolving each font in `page["/Resources"]["/Font"]` and confirming a `/FontDescriptor` with `/FontFile`, `/FontFile2`, or `/FontFile3` (plus `/ToUnicode` when Chinese text must be searchable).
- Extract text with `PdfReader(path).pages[i].extract_text()`, or `pdftotext -layout path -` when `pdftotext` exists, and assert the requested numbers and section titles appear.
- Convert `.docx`, `.pptx`, or `.xlsx` to PDF only when `soffice` is already present: `soffice --headless --convert-to pdf --outdir <out-dir> <file>`. If `soffice` is absent, build the PDF directly with `reportlab` or deliver the Office file and explain; never install LibreOffice or an OCR stack mid-task.
