# Word documents (`.docx`)

Use `python-docx` for `.docx` creation and in-place edits. Set page size, margins, and styles before writing content so the first save is already presentable.

## Page setup and styles

- Set A4 explicitly for Chinese documents: `section.page_width = Cm(21)`, `section.page_height = Cm(29.7)`, with `2.5 cm` margins.
- Configure built-in styles on `doc.styles` so the navigation pane and TOC work: Title 22 pt bold, Heading 1 16 pt bold, Heading 2 13 pt bold, Normal 10.5–12 pt (五号 / 小四), line spacing 1.25–1.5, 6–8 pt space after paragraphs.
- For Chinese two-character first-line indent, set `paragraph.paragraph_format.first_line_indent = Pt(21)` (for 10.5 pt text) or `w:ind w:firstLineChars="200"` on `pPr`.
- Keep titles within 20–24 Chinese characters (~40–50 English characters) and at most three heading levels.
- Use tables (shaded header row, fixed column widths, `tblHeader` repeated across page breaks) for structured forms such as lesson plans (`环节`, `时间`, `内容`, `备注`); avoid text boxes for body text.

## Chinese fonts (`w:eastAsia`)

Pick one cross-platform family: `Microsoft YaHei` (Windows), `PingFang SC` (macOS), or `WenQuanYi Zen Hei` / `Noto Sans CJK SC` (Linux and Hosted Workers). Setting `font.name` alone does not set the East Asian slot; use `get_or_add_rFonts()` so `w:rFonts` stays in schema-valid order inside `w:rPr`:

```python
from docx.oxml.ns import qn

def set_font(element, name="Microsoft YaHei"):
    rfonts = element.get_or_add_rPr().get_or_add_rFonts()
    rfonts.set(qn("w:eastAsia"), name)
    rfonts.set(qn("w:ascii"), name)
    rfonts.set(qn("w:hAnsi"), name)

set_font(style.element)
set_font(run._element)
```

Also set `style.font.name` / `run.font.name` and size through the python-docx API. Apply the same font to table cells, headers, and footers explicitly because they inherit separately.

## In-place edits and validation

- Open an existing `.docx` with `Document(path)` and save to a new path unless the User asked to overwrite the original. Convert legacy `.doc` or `.odt` files to `.docx` with `document_convert` first (see `SKILL.md` §3).
- Edit text inside individual runs; assigning `paragraph.text = ...` silently drops run-level bold, color, and font formatting.
- Preserve existing section setup, styles, images, tables, headers, and footers.
- Reopen the saved file with `Document(saved)` and assert paragraph/table counts, expected headings and text, intended font names, and zero remaining `{{...}}`, `[TITLE]`, or `TODO`. Deliver as soon as structural validation passes—no visual render check is needed unless the User asks for one.
