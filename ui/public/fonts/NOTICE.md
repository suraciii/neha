# Fonts

The browser client self-hosts its fonts. They are licensed under the SIL Open
Font License, Version 1.1. The full license text is in `OFL.txt`.

- **Inter** — Copyright 2016 The Inter Project Authors
  (https://github.com/rsms/inter). The bundled file is the latin variable
  subset served by Google Fonts (font family Inter v20), with the right arrow
  glyph added from the Inter 4.1 variable font.
- **Geist Mono** — Copyright 2024 The Geist Project Authors
  (https://github.com/vercel/geist-font).
- **Neha Sans SC** — Modified Version derived from IBM Plex Sans SC v1.1.0
  (`@ibm/plex-sans-sc@1.1.0`, https://github.com/IBM/plex),
  Copyright © 2017 IBM Corp. with Reserved Font Name "Plex".
  Per SIL Open Font License 1.1 Conditions 2–4, this modified subset does not
  use the Reserved Font Name "Plex" in its family, full, PostScript, or unique
  identifier names, nor in its filenames; its family name is **Neha Sans SC**
  (`NehaSansSC-{Regular,Medium,SemiBold}-{core,common,ext}.woff2`). The license
  fields retain the upstream copyright and license notices.
  Built from `fonts/complete/woff2/hinted/IBMPlexSansSC-{Regular,Medium,SemiBold}.woff2`
  (TrueType `glyf` outlines with font-level hinting tables).
  Each of the three interface weights (`400` Regular, `500` Medium, `600`
  SemiBold) is subsetted with `fontTools.subset` (`--layout-features=*
  --hinting --flavor=woff2`) into three non-overlapping `unicode-range` tiers
  declared in `ui/src/shared/styles/fonts.css`:
  - `core` (1,021 code points): every non-ASCII CJK character in the Chinese UI
    catalog, generated date/vendor labels, document-preview font notices, and
    CJK fullwidth punctuation not already owned by `Inter-latin.woff2`.
    Precached by the service worker. `差` (U+5DEE) joined `core` for the Office
    preview's substituted-font notice, `优` (U+4F18) joined `core` for the Web
    search Settings label, `套` (U+5957) joined `core` for the Skill save
    card's copy, and `脱` (U+8131), `敏` (U+654F), `隐` (U+9690), and
    `藏` (U+85CF) joined `core` for the coding conversation's hidden-copy
    notice. `段` (U+6BB5) joined `core` for the coding conversation's running-count
    copy, and `均` (U+5747) joined `core` for the Settings notice about both
    channels on Smart sync. `介`, `旅`, `票`, `酒`, `店`, `神`, and `扮` moved
    from `common` to `core` for the New Bot form and picture controls. `积`
    (U+79EF), `扣` (U+6263), and `耗` (U+8017) moved from `common` to `core`
    for Account Credits copy. `剪` (U+526A), `核` (U+6838), `涉` (U+6D89), and
    `尽` (U+5C3D) moved from `common` to `core` for the Auto review approval
    copy. `细` (U+7EC6) moved from `common` to `core` for the coding
    conversation's missing-details copy. `轮` (U+8F6E) moved from `common` to
    `core` for the Board's "replied this round" Task subline. `特` (U+7279) and `弹` (U+5F39) moved from
    `common` to `core` for the approval preferences and saved-permissions copy. `宽` (U+5BBD) moved from
    `common` to `core` for the Thread pane's resize label. `序` (U+5E8F) moved from `common` to `core`
    for the Active work list's `前序未完` queue reason. `精` (U+7CBE) moved from `common` to
    `core` for the Activity page's exact-count copy. `逐` (U+9010), `尾` (U+5C3E), `剩` (U+5269),
    `晓` (U+6653), `捷` (U+6377), and `顺` (U+987A) moved from `common` to `core` for the
    morning triage deck copy. `辅` (U+8F85) moved from `common` to `core` for the macOS
    Accessibility permission copy. `便` (U+4FBF), `池` (U+6C60), `睡` (U+7761), and
    `防` (U+9632) moved from `common` to `core` for the desktop power switches
    copy and the unlock hint. `驻` (U+9A7B) moved from `common` to `core` for
    the Work progress clear-confirmation copy.
  - `common` (2,866 code points): remaining GB2312 Level-1 Simplified Chinese
    characters (3,887 combined with `core`). Loaded on demand.
  - `ext` (2,999 code points): GB2312 Level-2 Simplified Chinese characters
    (6,886 combined across all three tiers). Loaded on demand.
    In `@ibm/plex-sans-sc@1.1.0`, `IBMPlexSansSC-Medium.woff2` contains the glyph
    `uni9752` (`青`) in its `glyf` table but omits the `U+9752` `cmap` entry
    present in `Regular` and `SemiBold`; the `U+9752 -> uni9752` mapping is
    restored when generating `NehaSansSC-Medium-core.woff2` so all three weights
    share an identical character set. All files remain under the SIL Open Font
    License 1.1 in `OFL.txt`.

The Space serves these files from its own origin. The client does not request
fonts from a third-party network.
