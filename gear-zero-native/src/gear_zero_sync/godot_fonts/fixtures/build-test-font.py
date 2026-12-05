from pathlib import Path
from fontTools.ttLib import TTFont
from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.pens.cu2quPen import Cu2QuPen
root=Path(__file__).resolve().parent
# Run with Python 3.12 and fonttools==4.68.0. No product dependency.
source_path=root/'../../../game_export/fixtures/NotoSansCJKsc-Regular-Subset.otf'
font=TTFont(source_path,recalcTimestamp=False)
source=font.getGlyphSet(); glyphs={}
for name in font.getGlyphOrder():
 pen=TTGlyphPen(None)
 source[name].draw(Cu2QuPen(pen,max_err=1.0,reverse_direction=True))
 glyphs[name]=pen.glyph()
font.sfntVersion='\x00\x01\x00\x00'
del font['CFF ']
if 'VORG' in font:del font['VORG']
fb=FontBuilder(font=font);fb.isTTF=True;fb.setupMaxp();fb.setupGlyf(glyphs)
font['post'].formatType=3.0
for record in font['name'].names:
 if record.nameID in [1,3,4,6,16]:
  record.string=('CadreCjkTest-Regular' if record.nameID==6 else 'Cadre CJK Test Regular').encode(record.getEncoding())
font.save(root/'CadreCjkTest-Regular.ttf')
print('written', (root/'CadreCjkTest-Regular.ttf').stat().st_size,'glyphs',len(glyphs))
