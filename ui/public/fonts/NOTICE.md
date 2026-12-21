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
  fontTools 4.61.1 from the 835 code points of the upstream bundled subset
  (`origin/main@3f6caa260:ui/public/fonts/NotoSansSC-subset.woff2`) plus the
  current Chinese catalog: 848 code points, no previous code point dropped. It
  holds 1,533 glyphs (the upstream 1,502 plus 31 for the 13 added characters;
  none removed) and keeps every GSUB feature (`aalt`, `ccmp`, `dlig`, `fwid`,
  `hwid`, `locl`, `pwid`, `vert`, `vrt2`) and GPOS feature (`halt`, `kern`,
  `palt`, `vhal`, `vpal`) the upstream subset carried. All its tables (CFF,
  OS/2, name, vertical metrics) stay as the upstream subset had them; its name
  table matches the upstream subset's `Noto Sans CJK SC` names. The WOFF2 is
  257,388 bytes with CFF outlines from the installed TTC face above. The face
  remains under the SIL Open Font License 1.1 in `OFL.txt`.

  It is reproducible with fontTools 4.61.1 from the upstream 835-code-point
  subset plus every non-ASCII character in `ui/src/shared/i18n/messages/zh`:
  take `origin/main@3f6caa260:ui/public/fonts/NotoSansSC-subset.woff2`, add those
  code points, and subset the SC face at index 2 with `--layout-features='*'
  --name-IDs='*' --flavor=woff2`.

The Space serves these files from its own origin. The client does not request
fonts from a third-party network.
