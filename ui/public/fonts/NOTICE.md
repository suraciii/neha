# Fonts

The browser client self-hosts its fonts. They are licensed under the SIL Open
Font License, Version 1.1. The full license text is in `OFL.txt`.

- **Inter** — Copyright 2016 The Inter Project Authors
  (https://github.com/rsms/inter). The bundled file is the latin variable
  subset served by Google Fonts (font family Inter v20), with the right arrow
  glyph added from the Inter 4.1 variable font.
- **Geist Mono** — Copyright 2024 The Geist Project Authors
  (https://github.com/vercel/geist-font).
- **Noto Sans SC** — Copyright 2014-2021 Adobe (http://www.adobe.com/),
  with Reserved Font Name "Source". Noto is a trademark of Google LLC.
  The bundled file is a subset of Noto Sans CJK SC Regular (the SC face at
  index 2 of the system `/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc`)
  that covers the client's Chinese catalog and date labels. It was rebuilt with
  fontTools 4.61.1 from the 832 code points of the previous bundled subset
  (`6dd199b58:ui/public/fonts/NotoSansSC-subset.woff2`) plus U+6BD4 `比` for the
  image-group "展开对比" copy: 833 code points, no previous code point dropped.
  It holds 1,500 glyphs (the previous 1,497 plus only `cid22850`, `cid22851`,
  and `cid22852` added for U+6BD4 and its preserved layout closure; none
  removed) and keeps every GSUB feature (`aalt`, `ccmp`, `dlig`, `fwid`,
  `hwid`, `locl`, `pwid`, `vert`, `vrt2`) and GPOS feature (`halt`, `kern`,
  `palt`, `vhal`, `vpal`) the previous subset carried. All its tables (CFF,
  OS/2, name, vertical metrics) stay as the previous subset had them; its name
  table matches the previous subset's `Noto Sans CJK SC` names. The WOFF2 is
  250,884 bytes with CFF outlines from the installed TTC face above. The face
  remains under the SIL Open Font License 1.1 in `OFL.txt`.

  It is reproducible with fontTools 4.61.1 and the pre-change subset:

  ```bash
  git show 6dd199b58:ui/public/fonts/NotoSansSC-subset.woff2 > /tmp/NotoSansSC-subset-previous.woff2
  python3 - <<'PY'
  from fontTools.ttLib import TTCollection, TTFont
  col = TTCollection('/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc')
  col.fonts[2].save('/tmp/NotoSansSC-Regular.otf')  # TTC index 2 = Noto Sans CJK SC
  old = TTFont('/tmp/NotoSansSC-subset-previous.woff2')
  points = sorted(set(old.getBestCmap()) | {0x6BD4})
  open('/tmp/noto-sc-unicodes.txt', 'w').write(','.join(f'U+{c:04X}' for c in points))
  PY
  python3 -m fontTools.subset /tmp/NotoSansSC-Regular.otf \
    --unicodes-file=/tmp/noto-sc-unicodes.txt \
    --layout-features='*' --name-IDs='*' --flavor=woff2 \
    --output-file=ui/public/fonts/NotoSansSC-subset.woff2
  ```

The Space serves these files from its own origin. The client does not request
fonts from a third-party network.
