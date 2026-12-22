# Fonts of the smooth text

| File | Font | Copyright | SHA-256 |
|---|---|---|---|
| `Inter.ttf` | Inter (variable) | 2020 The Inter Project Authors, https://github.com/rsms/inter | 29160a80ff49ddcab2c97711247e08b1fab27a484a329ce8b813d820dc559031 |
| `NotoSansThai.ttf` | Noto Sans Thai (variable) | 2022 The Noto Project Authors, https://github.com/notofonts/thai | 5a1c559bb539583c8a1fd99d1c5b9491e5e14478c9cd2bd0970d5c3096cc9ef8 |

Unchanged files from https://github.com/google/fonts (`ofl/inter`, `ofl/notosansthai`, 2026-12-22), SIL Open Font License 1.1:
`OFL-Inter.txt`, `OFL-NotoSansThai.txt`.

`python tools/make_art.py fonts` draws the letters the OS needs into `src/font_smooth.bin` and `third_party/netsurf/myos/font_web.bin`
(made from both fonts, so those files are under the OFL as well).
