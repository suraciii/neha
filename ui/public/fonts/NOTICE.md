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
  The bundled file is a subset of Noto Sans CJK SC Regular that covers the
  client's Chinese catalog and date labels. It was rebuilt from the upstream
  Noto Sans SC Regular OpenType face with fontTools (`pyftsubset`, WOFF2)
  from the union of the previous subset's code points and the current Chinese
  catalog: 825 code points, a superset of the previous 816, with none dropped.
  The face remains under the SIL Open Font License 1.1 in `OFL.txt`.

The Space serves these files from its own origin. The client does not request
fonts from a third-party network.
