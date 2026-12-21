# Word documents

Use `python-docx` for new `.docx` files and for in-place edits of existing ones. Set the page and styles before adding content so the first save is already presentable.

## Page and styles

- Set A4 explicitly for Chinese office work: `section.page_width = Cm(21)`, `section.page_height = Cm(29.7)`, with 2.5 cm margins.
- Define styles once on `doc.styles`: Title 22 pt bold, Heading 1 16 pt bold, Heading 2 13 pt bold, Normal 10.5–12 pt (五号 or 小四), line spacing 1.25–1.5, and 6–8 pt after paragraphs. Prefer the built-in Heading styles so the navigation pane and a table of contents keep working.
- A Chinese first-line indent is two characters: set `paragraph.paragraph_format.first_line_indent = Pt(21)` for 10.5 pt text, or `w:ind w:firstLineChars="200"` on the paragraph properties.
- Keep a title within 20–24 Chinese characters (about 40–50 English characters), one Heading 1 per section, and at most three heading levels.
- Use tables for aligned forms such as a lesson plan (环节, 时间, 内容, 备注): shaded header row, fixed widths, and a repeated header across page breaks. Avoid text boxes for body content.

## Chinese fonts

Use `Microsoft YaHei` on Windows, `PingFang SC` on macOS, or `Noto Sans CJK SC` / `WenQuanYi Zen Hei` on Linux and Hosted Workers. Set the style font once and the East Asian slot explicitly:

```python
from docx.oxml.ns import qn

def set_font(element, name="Microsoft YaHei"):
    rpr = element.get_or_add_rPr()
    rfonts = rpr.find(qn("w:rFonts"))
    if rfonts is None:
        rfonts = rpr.makeelement(qn("w:rFonts"), {})
        rpr.append(rfonts)
    rfonts.set(qn("w:eastAsia"), name)
    rfonts.set(qn("w:ascii"), name)
    rfonts.set(qn("w:hAnsi"), name)

set_font(style.element)
set_font(run._element)
```

Also set `style.font.name` / `run.font.name` and the size through the normal python-docx API. Tables, headers, and footers inherit separately, so apply the font there too when the document uses them.

## In-place edits

- Open the existing file with `Document(path)` and change only what the User asked for; keep the section setup, styles, images, tables, headers, and footers.
- Match a paragraph by `paragraph.text.strip()`, then edit individual runs. Assigning `paragraph.text` discards run-level formatting, so update runs when bold labels or colored text matter.
- Append a new paragraph after the matched one, or replace a placeholder inside its run while keeping the paragraph style.
- Save to the requested path and reopen with `Document(saved)` to validate: paragraph and table counts, expected headings and strings, no remaining `{{...}}`, `[TITLE]`, or `TODO`, and the intended font names.
- Visual rendering is optional and bounded: only when `soffice` already exists, convert once with `soffice --headless --convert-to pdf --outdir <dir> <file>` and inspect at most one or two pages; see `skill(name: "office", reference: "pdf.md")` for the rules. Otherwise structural validation is the acceptance gate.
