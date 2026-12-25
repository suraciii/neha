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

## Classroom and large-screen decks

- When the User specifies a classroom font floor (such as `24–28 pt`), enforce it on primary reading/practice text and split dense items across two slides instead of shrinking text below readability.
- Separate practice slides from answer slides ("题答分页") so answers never spoil student exercises; highlight answer spans with bold + high-contrast accent color + underline (`run.font.bold = True`, `run.font.underline = True`).
- When editing an existing deck in place and the User asks to reorder labeled items (such as `A/B/C` by speaking order), confirm via `ask_user` if it is ambiguous whether original option letters should travel with the sentences or be renumbered `A -> B -> C` top to bottom.

## Embedded clickable audio and pure-OOXML click animations

Never drive Windows PowerPoint through COM (`PowerPoint.Application`). Build playable audio and click-triggered entrance animations in pure `python-pptx` + `lxml`:

1. **Slice and align audio**:
   - Locate `ffmpeg` on `PATH` (preinstalled on Hosted Workers). On a Local Computer without `ffmpeg`, run via `uv run --with imageio-ffmpeg` (`import imageio_ffmpeg; ffmpeg = imageio_ffmpeg.get_ffmpeg_exe()`).
   - For long recordings (>25 MiB or multi-section exams), run `ffmpeg -i in.mp3 -af silencedetect=noise=-35dB:d=1.2 -f null -` to find section pauses, slice chunks <=25 MiB, then run `neha audio transcribe chunk.mp3 --timestamps --json` to get millisecond `segments` (if a Model returns plain text without timestamps, fall back to silence-bounded short chunks) and cut exact clips with output seeking `ffmpeg -i in.mp3 -ss <start> -to <end> -c:a libmp3lame -q:a 4 clip.mp3`.
2. **Embed clickable MP3 audio** (compatible with PowerPoint and WPS):
   - Call `shape = slide.shapes.add_movie(mp3_path, left, top, w, h, poster_frame_image=icon_png, mime_type="audio/mp3")` and wire each shape immediately with `wire_audio_click(slide, shape)`.
   - `python-pptx` writes `<a:videoFile>` with a `/video` relationship and omits `<p:timing>`. Convert it to a real clickable audio shape by replacing `<a:videoFile>` with `<a:audioFile>`, flipping its relationship type to `RT.AUDIO`, and appending an `interactiveSeq` + `<p:audio>` node:

```python
from lxml import etree
from pptx.opc.constants import RELATIONSHIP_TYPE as RT
from pptx.oxml.ns import qn

def _el(tag, attrib=None):
    return etree.Element(tag, attrib or {})

def _insert_before_ext(parent, child):
    ext = parent.find(qn("p:extLst"))
    if ext is not None:
        parent.insert(list(parent).index(ext), child)
    else:
        parent.append(child)

def _ensure_child_tn_lst(c_tn):
    child_lst = c_tn.find(qn("p:childTnLst"))
    if child_lst is None:
        child_lst = _el(qn("p:childTnLst"))
        c_tn.append(child_lst)
    return child_lst

def _ensure_timing(slide):
    sld = slide._element
    timing = sld.find(qn("p:timing"))
    if timing is None:
        timing = _el(qn("p:timing"))
        _insert_before_ext(sld, timing)
    tn_lst = timing.find(qn("p:tnLst"))
    if tn_lst is None:
        tn_lst = _el(qn("p:tnLst"))
        timing.insert(0, tn_lst)
    root_par = tn_lst.find(qn("p:par"))
    if root_par is None:
        root_par = _el(qn("p:par"))
        c_tn = _el(qn("p:cTn"), {"id": "1", "dur": "indefinite", "restart": "never", "nodeType": "tmRoot"})
        root_par.append(c_tn)
        tn_lst.append(root_par)
    root_ctn = root_par.find(qn("p:cTn"))
    if root_ctn is None:
        root_ctn = _el(qn("p:cTn"), {"id": "1", "dur": "indefinite", "restart": "never", "nodeType": "tmRoot"})
        root_par.insert(0, root_ctn)
    child_lst = _ensure_child_tn_lst(root_ctn)
    next_id = max((int(el.get("id", "0")) for el in timing.iter(qn("p:cTn"))), default=1) + 1
    return timing, child_lst, next_id

def wire_audio_click(slide, movie_shape):
    nv_pr = movie_shape._element.find(f"{qn('p:nvPicPr')}/{qn('p:nvPr')}")
    video = nv_pr.find(qn("a:videoFile"))
    if video is not None:
        r_id = video.get(qn("r:link"))
        attrib = dict(video.attrib)
        if r_id and r_id in slide.part.rels:
            target = slide.part.rels[r_id].target_part
            attrib[qn("r:link")] = slide.part.relate_to(target, RT.AUDIO)
            nv_pr.replace(video, _el(qn("a:audioFile"), attrib))
            still_used = any(
                el.get(qn("r:link")) == r_id
                for el in slide._element.iter(qn("a:videoFile"), qn("a:audioFile"))
            )
            if not still_used:
                slide.part.drop_rel(r_id)
        else:
            nv_pr.replace(video, _el(qn("a:audioFile"), attrib))
    spid = str(movie_shape.shape_id)
    _, child_lst, nid = _ensure_timing(slide)
    seq = _el(qn("p:seq"), {"concurrent": "1", "nextAc": "seek"})
    seq_ctn = _el(qn("p:cTn"), {"id": str(nid), "restart": "whenNotActive", "fill": "hold", "evtFilter": "cancelBubble", "nodeType": "interactiveSeq"}); nid += 1
    st = _el(qn("p:stCondLst")); cond = _el(qn("p:cond"), {"evt": "onClick", "delay": "0"})
    tgt = _el(qn("p:tgtEl")); tgt.append(_el(qn("p:spTgt"), {"spid": spid})); cond.append(tgt); st.append(cond); seq_ctn.append(st)
    seq_ch = _el(qn("p:childTnLst"))
    p1 = _el(qn("p:par")); c1 = _el(qn("p:cTn"), {"id": str(nid), "fill": "hold"}); nid += 1
    s1 = _el(qn("p:stCondLst")); s1.append(_el(qn("p:cond"), {"delay": "0"})); c1.append(s1); ch1 = _el(qn("p:childTnLst"))
    p2 = _el(qn("p:par")); c2 = _el(qn("p:cTn"), {"id": str(nid), "fill": "hold"}); nid += 1
    s2 = _el(qn("p:stCondLst")); s2.append(_el(qn("p:cond"), {"delay": "0"})); c2.append(s2); ch2 = _el(qn("p:childTnLst"))
    p3 = _el(qn("p:par")); c3 = _el(qn("p:cTn"), {"id": str(nid), "presetID": "1", "presetClass": "mediacall", "presetSubtype": "0", "fill": "hold", "nodeType": "clickEffect"}); nid += 1
    s3 = _el(qn("p:stCondLst")); s3.append(_el(qn("p:cond"), {"delay": "0"})); c3.append(s3); ch3 = _el(qn("p:childTnLst"))
    cmd = _el(qn("p:cmd"), {"type": "call", "cmd": "togglePause"})
    bhvr = _el(qn("p:cBhvr")); bhvr.append(_el(qn("p:cTn"), {"id": str(nid), "dur": "1", "fill": "hold"})); nid += 1
    btgt = _el(qn("p:tgtEl")); btgt.append(_el(qn("p:spTgt"), {"spid": spid})); bhvr.append(btgt)
    cmd.append(bhvr); ch3.append(cmd); c3.append(ch3); p3.append(c3); ch2.append(p3)
    c2.append(ch2); p2.append(c2); ch1.append(p2); c1.append(ch1); p1.append(c1)
    seq_ch.append(p1); seq_ctn.append(seq_ch); seq.append(seq_ctn); child_lst.append(seq)
    audio = _el(qn("p:audio")); cmn = _el(qn("p:cMediaNode"), {"vol": "80000"})
    mctn = _el(qn("p:cTn"), {"id": str(nid), "fill": "hold", "display": "0"}); nid += 1
    mst = _el(qn("p:stCondLst")); mst.append(_el(qn("p:cond"), {"delay": "indefinite"})); mctn.append(mst)
    cmn.append(mctn); mtgt = _el(qn("p:tgtEl")); mtgt.append(_el(qn("p:spTgt"), {"spid": spid})); cmn.append(mtgt)
    audio.append(cmn); child_lst.append(audio)
```

3. **Add pure-OOXML click-to-appear entrance animations** (preserving existing audio nodes):
   - Allocate unique `p:cTn/@id` values via `_ensure_timing(slide)`, insert/reuse `mainSeq`, append one `clickEffect` (`presetID="1"`, `presetClass="entr"`) setting `style.visibility` to `"visible"` on each target `shape.shape_id`, and register `<p:bldP spid="..." grpId="0"/>` inside `<p:bldLst>`:

```python
def add_click_appear(slide, shapes):
    timing, child_lst, nid = _ensure_timing(slide)
    main_seq = next(
        (s for s in child_lst.findall(qn("p:seq"))
         if (c := s.find(qn("p:cTn"))) is not None and c.get("nodeType") == "mainSeq"),
        None,
    )
    if main_seq is None:
        main_seq = _el(qn("p:seq"), {"concurrent": "1", "nextAc": "seek"})
        mctn = _el(qn("p:cTn"), {"id": str(nid), "dur": "indefinite", "nodeType": "mainSeq"}); nid += 1
        mctn.append(_el(qn("p:childTnLst"))); main_seq.append(mctn)
        prev = _el(qn("p:prevCondLst")); prev.append(_el(qn("p:cond"), {"evt": "onPrev", "delay": "0"}))
        nxt = _el(qn("p:nextCondLst")); nxt.append(_el(qn("p:cond"), {"evt": "onNext", "delay": "0"}))
        main_seq.append(prev); main_seq.append(nxt); child_lst.insert(0, main_seq)
    seq_ch = _ensure_child_tn_lst(main_seq.find(qn("p:cTn")))
    bld_lst = timing.find(qn("p:bldLst"))
    if bld_lst is None:
        bld_lst = _el(qn("p:bldLst")); _insert_before_ext(timing, bld_lst)
    for shape in shapes:
        spid = str(shape.shape_id)
        p1 = _el(qn("p:par")); c1 = _el(qn("p:cTn"), {"id": str(nid), "fill": "hold"}); nid += 1
        s1 = _el(qn("p:stCondLst")); s1.append(_el(qn("p:cond"), {"delay": "indefinite"})); c1.append(s1); ch1 = _el(qn("p:childTnLst"))
        p2 = _el(qn("p:par")); c2 = _el(qn("p:cTn"), {"id": str(nid), "fill": "hold"}); nid += 1
        s2 = _el(qn("p:stCondLst")); s2.append(_el(qn("p:cond"), {"delay": "0"})); c2.append(s2); ch2 = _el(qn("p:childTnLst"))
        p3 = _el(qn("p:par")); c3 = _el(qn("p:cTn"), {"id": str(nid), "presetID": "1", "presetClass": "entr", "presetSubtype": "0", "fill": "hold", "nodeType": "clickEffect"}); nid += 1
        s3 = _el(qn("p:stCondLst")); s3.append(_el(qn("p:cond"), {"delay": "0"})); c3.append(s3); ch3 = _el(qn("p:childTnLst"))
        set_el = _el(qn("p:set")); bhvr = _el(qn("p:cBhvr"))
        bctn = _el(qn("p:cTn"), {"id": str(nid), "dur": "1", "fill": "hold"}); nid += 1
        bst = _el(qn("p:stCondLst")); bst.append(_el(qn("p:cond"), {"delay": "0"})); bctn.append(bst); bhvr.append(bctn)
        tgt = _el(qn("p:tgtEl")); tgt.append(_el(qn("p:spTgt"), {"spid": spid})); bhvr.append(tgt)
        alst = _el(qn("p:attrNameLst")); an = _el(qn("p:attrName")); an.text = "style.visibility"; alst.append(an); bhvr.append(alst)
        to = _el(qn("p:to")); to.append(_el(qn("p:strVal"), {"val": "visible"}))
        set_el.append(bhvr); set_el.append(to)
        ch3.append(set_el); c3.append(ch3); p3.append(c3); ch2.append(p3)
        c2.append(ch2); p2.append(c2); ch1.append(p2); c1.append(ch1); p1.append(c1)
        seq_ch.append(p1); bld_lst.append(_el(qn("p:bldP"), {"spid": spid, "grpId": "0"}))
```

- Always reopen the saved `.pptx` and assert every `p:cTn/@id` in `p:timing` is unique, every `<p:spTgt spid>` matches a live `shape.shape_id`, every embedded audio uses `<a:audioFile>` (not `<a:videoFile>`), and every `ppt/media/*` clip is non-empty.
