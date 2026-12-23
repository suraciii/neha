# Excel workbooks (`.xlsx`)

Use `openpyxl` for `.xlsx` creation and in-place edits. Write values and formulas first, then apply headers, widths, number formats, and print settings.

## Sheets, layout, and printing

- Name sheets by purpose (`成绩`, `课时表`, `预算`), <= 31 chars, without `[]:*?/\\`.
- One table per sheet with row-1 headers (bold, 11–12 pt, light fill) and `ws.freeze_panes = "A2"`. Avoid merged cells inside data tables; hide gridlines with `ws.sheet_view.showGridLines = False` when borders frame the table.
- Wrap long text with `Alignment(wrap_text=True, vertical="top")` and set explicit `ws.row_dimensions[row].height` for multi-line rows.
- Size columns from content (CJK ~2 units, Latin ~1.1, clamped to 8–40 with +2 padding):

```python
from openpyxl.utils import get_column_letter

ws.column_dimensions[get_column_letter(col)].width = max(8, min(40, width + 2))
```

- For fit-to-width printing, `fitToPage = True` is required or Excel ignores `fitToWidth`:

```python
ws.sheet_properties.pageSetUpPr.fitToPage = True
ws.page_setup.fitToWidth = 1
ws.page_setup.fitToHeight = 0
ws.print_title_rows = "1:1"
```

## Values, formulas, and editing pitfalls

- Store numeric values as numbers with formats (`#,##0`, `0.0%`, `yyyy-mm-dd`), never as formatted strings.
- Write formulas starting with `=`, e.g. `ws["D2"] = "=SUM(B2:C2)"` and `ws["F2"] = '=IF(E2>=60,"及格","不及格")'`.
- `openpyxl` saves formulas **without cached results**. If the User needs cached values visible in viewers that do not recalculate, run `soffice` once with an isolated profile (`--convert-to xlsx --outdir <tmp>`) when `soffice` is present; otherwise keep the formulas and note that Excel recalculates them on open.
- Never overwrite an existing workbook with `pandas.DataFrame.to_excel()` — it silently drops all other sheets, formulas, and formatting. Edit existing workbooks with `openpyxl.load_workbook(path)` and save to a new path unless asked to overwrite. Legacy `.xls` files must be converted to `.xlsx` with `soffice` first.

## Chinese fonts and validation

Set `Font(name="Microsoft YaHei", size=11)` (or `PingFang SC` / `WenQuanYi Zen Hei`) on headers and body cells, ideally via a `NamedStyle`.

Reopen with `load_workbook(saved, data_only=False)` and assert sheet names, dimensions, headers, expected formula strings, intended fonts, no leftover placeholders, and no `#REF!`, `#NAME?`, `#VALUE!`, or `#DIV/0!`. Use `data_only=True` only after recalculation, because uncached formula results read back as `None`.
