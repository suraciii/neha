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
  fontTools 4.61.1 from the 835 code points of the previous bundled subset
  (`3f6caa260:ui/public/fonts/NotoSansSC-subset.woff2`) plus U+5E7B `幻`,
  U+6559 `教`, U+6821 `校`, U+6837 `样`, U+6848 `案`, U+6F14 `演`, and
  U+8BFE `课` for the Office plugin's Chinese search aliases and feature
  copy: 842 code points, no previous code point dropped. It holds 1,517
  glyphs (the previous 1,502 plus 15 glyphs for those seven code points; none
  removed)
  and keeps every GSUB feature (`aalt`, `ccmp`, `dlig`, `fwid`,
  `hwid`, `locl`, `pwid`, `vert`, `vrt2`) and GPOS feature (`halt`, `kern`,
  `palt`, `vhal`, `vpal`) the previous subset carried. All its tables (CFF,
  OS/2, name, vertical metrics) stay as the previous subset had them; its name
  table matches the previous subset's `Noto Sans CJK SC` names. The WOFF2 is
  253,808 bytes with CFF outlines from the installed TTC face above. The face
  remains under the SIL Open Font License 1.1 in `OFL.txt`.

  It is reproducible with fontTools 4.61.1 and the pre-change subset:

  ```bash
  git show 3f6caa260:ui/public/fonts/NotoSansSC-subset.woff2 > /tmp/NotoSansSC-subset-previous.woff2
  python3 - <<'PY'
  from fontTools.ttLib import TTCollection, TTFont
  col = TTCollection('/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc')
  col.fonts[2].save('/tmp/NotoSansSC-Regular.otf')  # TTC index 2 = Noto Sans CJK SC
  old = TTFont('/tmp/NotoSansSC-subset-previous.woff2')
  points = sorted(set(old.getBestCmap()) | {0x5E7B, 0x6559, 0x6821, 0x6837, 0x6848, 0x6F14, 0x8BFE})
  open('/tmp/noto-sc-unicodes.txt', 'w').write(','.join(f'U+{c:04X}' for c in points))
  PY
  python3 -m fontTools.subset /tmp/NotoSansSC-Regular.otf \
    --unicodes-file=/tmp/noto-sc-unicodes.txt \
    --layout-features='*' --name-IDs='*' --flavor=woff2 \
    --output-file=ui/public/fonts/NotoSansSC-subset.woff2
  ```

The Space serves these files from its own origin. The client does not request
fonts from a third-party network.
