# Excel workbooks

Use `openpyxl` for new `.xlsx` workbooks and in-place edits. Write values and formulas first, then set headers, widths, and number formats so the sheet is readable without manual fixing.

## Sheets, headers, and column widths

- Name each sheet after its purpose (`成绩`, `课时表`, `预算`), at most 31 characters, without `[]:*?/\\`.
- Put one table per sheet with headers in row 1. Style headers bold at 11–12 pt with a light fill, and freeze them with `ws.freeze_panes = "A2"`.
- Enable wrapping for long cells with `Alignment(wrap_text=True, vertical="top")` and set `ws.row_dimensions[row].height` for tall rows.
- Choose column widths from the content: count CJK characters as about 2 units and Latin characters as about 1.1, clamp to 8–40, and add 2 units of padding:

```python
from openpyxl.utils import get_column_letter

ws.column_dimensions[get_column_letter(col)].width = max(8, min(40, width + 2))
```

- Keep headers short (about 8 Chinese characters or 16 English characters), avoid merged cells inside data tables, and turn off grid lines with `ws.sheet_view.showGridLines = False` when borders carry the table.
- For printing, set `ws.page_setup.orientation`, `ws.page_setup.fitToWidth = 1`, and `ws.print_title_rows = "1:1"`.

## Values and formulas

- Write numbers as numbers and apply number formats (`#,##0`, `0.0%`, `yyyy-mm-dd`) to the range; do not store them as text.
- Formulas are strings that start with `=`:

```python
ws["D2"] = "=SUM(B2:C2)"
ws["F2"] = '=IF(E2>=60,"及格","不及格")'
```

- `openpyxl` saves formulas without cached results. When the User must see values immediately in a reader that does not recalculate, recalculate once with an existing `soffice --headless --convert-to xlsx --outdir <dir> <file>`; without `soffice`, leave the formulas and say they calculate when opened.
- Validate by reopening with `load_workbook(path, data_only=False)`: assert sheet names, dimensions, header text, expected formula strings, no remaining placeholder text, and no `#REF!`, `#NAME?`, or `#VALUE!`. Reopen with `data_only=True` only when cached values are expected, because they are `None` before recalculation.

## Chinese fonts

Set `Font(name="Microsoft YaHei", size=11)` on headers and body cells (or `PingFang SC` / `Noto Sans CJK SC` on other platforms), ideally through a named style so every cell gets the same face:

```python
from openpyxl.styles import Font

ws["A1"].font = Font(name="Microsoft YaHei", size=11, bold=True)
```

Deliver the saved `.xlsx` with `neha chat send --file <path>` after the reopen check passes; a visual render is optional and bounded, only when `soffice` is already present.
