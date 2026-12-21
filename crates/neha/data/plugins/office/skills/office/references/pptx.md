# PowerPoint decks

Use `python-pptx` for new decks and for in-place edits of an existing `.pptx`. Build 16:9 and size text for the worst-case renderer, because PowerPoint and LibreOffice wrap Chinese lines a little differently.

## 16:9 layout and overflow limits

- Set the slide size explicitly; the default template is 4:3: `prs.slide_width = Inches(13.333)` and `prs.slide_height = Inches(7.5)`.
- Keep a safe margin of 0.6 in left/right and 0.5 in top/bottom; never let a text box touch the slide edge.
- Use one idea per slide. Typical limits: 4–6 bullets, each at most 24–30 Chinese characters or about 50–60 English characters; a title at most 18–24 Chinese characters or 35–40 English characters.
- Font sizes: cover title 36–44 pt, content title 28–32 pt, body 18–20 pt, footnotes 12–14 pt; keep content at 14 pt or larger. Turn on wrapping with `text_frame.word_wrap = True` and leave 20–25% of vertical room, because PowerPoint's shrink-on-overflow is not reproduced reliably by LibreOffice.
- Leave 25–30% of each slide empty. Place an image on one side and keep the accompanying text box within about 45% of the slide width, never behind the image.
- Keep tables to 4–5 columns and 6–8 rows, with 12–14 pt text and a shaded header row.
- Estimate fit before saving: a CJK line holds about `box_width_in * 72 / font_pt` characters (Latin about twice that), each line takes `font_pt * 1.25 / 72` inches, and the total must fit inside the box height.

## Chinese fonts

Pick a font the target platform carries: `Microsoft YaHei` on Windows, `PingFang SC` (fallback `Hiragino Sans GB`) on macOS, and `Noto Sans CJK SC` or `WenQuanYi Zen Hei` on Linux and Hosted Workers. Use one CJK family and one Latin family across the deck.

`run.font.name` sets only the Latin typeface, so set the East Asian slot on the run as well:

```python
from pptx.oxml.ns import qn

def set_font(run, name, size_pt):
    run.font.name = name
    run.font.size = Pt(size_pt)
    rpr = run._r.get_or_add_rPr()
    ea = rpr.find(qn("a:ea"))
    if ea is None:
        ea = rpr.makeelement(qn("a:ea"), {})
        rpr.append(ea)
    ea.set("typeface", name)
```

Call it for titles, body runs, table cells, and chart labels. Avoid fonts that exist on only one OS; when the deck will open elsewhere, choose the family by platform and keep the conservative sizes above.

## Build, edit, and validate

- Read the source once, extract its structure, then generate the whole deck in one script instead of building slide by slide across turns.
- Reopen with `Presentation(path)` and assert: slide count, a non-empty title on every slide, no `[placeholder]` or `Lorem ipsum`, text frames whose estimated height fits, and the intended font names.
- Edit an existing deck with `Presentation(path)`, find the shape by its text, and update the paragraph in place. Keep the slide masters, layouts, images, and speaker notes; change extra runs instead of recreating the whole shape.
