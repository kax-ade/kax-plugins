The three starter script fixtures (`leaderboard.gd`, `loading.gd`, `words.gd`) are first-party
Alaya Lab test references from Gear Zero Desktop (commit 39ae325a11776b6606d2e3cee5d38a9e4f79f5a2,
under `src/game-template/starters/godot-2d`, Copyright (c) 2026 Alaya Lab). They are maintained
within Alaya Lab's private CADRE repository to exercise conservative whole-font fallback for
bundled starter helpers.

CadreCjkTest-Regular.ttf is a test-only derivative of the pinned Noto CFF fixture in
../../../game_export/fixtures/, licensed under OFL.txt beside it. It converts real CFF
outlines to quadratic TrueType using FontTools 4.68.0 Cu2QuPen(max_err=1.0),
preserving glyph order, cmap, layout and metrics. The family/PostScript names are
renamed to Cadre CJK Test Regular / CadreCjkTest-Regular. Reproduce with Python 3.12
and fonttools==4.68.0: python build-test-font.py. No font-tool product dependency.
