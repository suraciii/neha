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
  fontTools 4.61.1 from the 842 code points of the upstream bundled subset
  (`origin/main@169744494:ui/public/fonts/NotoSansSC-subset.woff2`) plus the
  current Chinese catalog: 865 code points, no previous code point dropped. It
  holds 1,569 glyphs (the upstream 1,517 plus 52 for the 23 added characters;
  none removed) and keeps every GSUB feature (`aalt`, `ccmp`, `dlig`, `fwid`,
  `hwid`, `locl`, `pwid`, `vert`, `vrt2`) and GPOS feature (`halt`, `kern`,
  `palt`, `vhal`, `vpal`) the upstream subset carried. All its tables (CFF,
  OS/2, name, vertical metrics) stay as the upstream subset had them; its name
  table matches the upstream subset's `Noto Sans CJK SC` names. The WOFF2 is
  265,004 bytes with CFF outlines from the installed TTC face above. The face
  remains under the SIL Open Font License 1.1 in `OFL.txt`.

  It can be rebuilt with fontTools 4.61.1 from the upstream 842-code-point
  subset plus every non-ASCII character in `ui/src/shared/i18n/messages/zh`
  and `ui/src/shared/lib/domain`; the glyph set and cmap reproduce, while the
  WOFF2 bytes can differ slightly with the encoder:
  take `origin/main@169744494:ui/public/fonts/NotoSansSC-subset.woff2`, add
  U+514B `克`、U+56CA `囊`、U+64CE `擎`、U+6697 `暗`、U+6846 `框`、U+6DF7 `混`、
  U+6E29 `温`、U+6ED1 `滑`、U+80F6 `胶`、U+87BA `螺`、U+9760 `靠`、U+9EA6 `麦`、
  U+6717 `朗`、U+7E41 `繁`、U+81F4 `致`、U+62C9 `拉`、U+8BC4 `评`、U+96C6 `集`、
  U+80CC `背`、U+666F `景`、U+6302 `挂`、U+76D8 `盘`、U+94AE `钮` and the rest
  of the current Chinese catalog, and subset the SC face at index 2
  with `--layout-features='*' --name-IDs='*' --flavor=woff2`.

The Space serves these files from its own origin. The client does not request
fonts from a third-party network.
