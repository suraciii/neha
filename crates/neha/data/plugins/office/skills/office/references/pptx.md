# PowerPoint decks (`.pptx`)

Use `python-pptx` for `.pptx` creation and in-place edits. `python-pptx` cannot measure rendered text height, and PowerPoint vs LibreOffice wrap CJK lines slightly differently, so size conservatively.

## 16:9 layout and overflow limits

- Set widescreen 16:9 explicitly (the default template is 4:3): `prs.slide_width = Inches(13.333)` and `prs.slide_height = Inches(7.5)`.
- Keep safe margins: `0.6 in` left/right, `0.5 in` top/bottom; never let a text box touch the slide edge.
- One idea per slide, leaving 25–30% whitespace:
  - Titles: cover 36–44 pt, content 28–32 pt, <= 18–24 Chinese chars (~35–40 English chars).
  - Body: 18–20 pt (never below 14 pt for main text), 4–6 bullets, <= 24–30 Chinese chars (~50–60 English chars) per bullet.
  - Footnotes: 12–14 pt. Tables: <= 4–5 columns, <= 6–8 rows, 12–14 pt text with shaded header row.
  - Side-by-side image + text: keep the text box within ~45% of slide width and never behind the image.
- Enable `text_frame.word_wrap = True` and leave 20–25% vertical headroom (LibreOffice does not reliably reproduce PowerPoint's shrink-on-overflow).
- Pre-check fit before saving: a CJK line holds ~`box_width_in * 72 / font_pt` characters (Latin ~2x), each line needs ~`font_pt * 1.25 / 72` inches, and total lines must fit inside the box height.

## Chinese fonts (`a:ea`)

Pick one CJK family per target platform (`Microsoft YaHei` on Windows, `PingFang SC` on macOS, `WenQuanYi Zen Hei` or `Noto Sans CJK SC` on Linux/Workers). `run.font.name` sets only `a:latin`; insert `a:ea` right after `a:latin` to keep DrawingML element order valid:

```python
from pptx.oxml.ns import qn
from pptx.util import Pt

def set_font(run, name, size_pt):
    run.font.name = name
    run.font.size = Pt(size_pt)
    rpr = run._r.get_or_add_rPr()
    ea = rpr.find(qn("a:ea"))
    if ea is None:
        ea = rpr.makeelement(qn("a:ea"), {})
        latin = rpr.find(qn("a:latin"))
        if latin is not None:
            latin.addnext(ea)
        else:
            rpr.append(ea)
    ea.set("typeface", name)
```

Call `set_font` on titles, body runs, table cells, and chart labels.

## Edit and validate

- Edit an existing `.pptx` with `Presentation(path)` and save to a new path unless asked to replace the original. Convert legacy `.ppt` or `.odp` files to `.pptx` with `document_convert` first (see `SKILL.md` §3). Locate shapes by text and update existing runs in place to keep masters, layouts, images, and speaker notes intact.
- Reopen with `Presentation(saved)` and assert slide count, non-empty title per slide, estimated text-frame fit, intended font names, and zero placeholders (`[TITLE]`, `Lorem ipsum`, empty slides).
- For vision-capable Models, call `document_render` on 1–2 dense slides (see `SKILL.md` §3) to catch clipping, overlap, or `missingFonts` substitutions; allow at most one fix round.
