"""Generate a PDF table and inspect XML exported by the real Node/WASM engine."""
import subprocess
import tempfile
import zipfile
from pathlib import Path
from xml.etree import ElementTree as ET

from reportlab.pdfgen.canvas import Canvas

web = Path(__file__).resolve().parents[1] / 'web'
with tempfile.TemporaryDirectory(dir=web) as folder:
    test = Path(folder)
    pdf = Canvas(str(test / "table.pdf"))
    values = {"A1": "Item name", "B1": "Qty", "C1": "Total",
              "A2": "Blue ink", "B2": "10", "C2": "100",
              "A3": "Paper", "C3": "15"}
    for cell, value in values.items():
        pdf.drawString(40 + "ABC".index(cell[0]) * 150, 750 - int(cell[1]) * 27, value)
    pdf.showPage()
    pdf.drawString(40, 750, "Second page")
    pdf.save()
    subprocess.run(["node", "-e", """
      const fs=require('node:fs'), wasm=require('./src/wasm-node/fude.cjs');
      wasm.init();
      const path=process.argv[1]+'/';
      const engine=wasm.Engine.open(fs.readFileSync(path+'table.pdf'));
      fs.writeFileSync(path+'table.docx',engine.toDocx('Table'));
      fs.writeFileSync(path+'table.xlsx',engine.toXlsx());
    """, folder], cwd=web, check=True)
    with zipfile.ZipFile(test / 'table.docx') as document:
        body = ET.fromstring(document.read('word/document.xml'))
        text = ' '.join(body.itertext())
        assert all(term in text for term in [*values.values(), "Second page"]), text
        assert text.index('Blue ink') < text.index('Paper') < text.index('Second page')
    with zipfile.ZipFile(test / 'table.xlsx') as book:
        def sheet(number):
            xml = ET.fromstring(book.read(f'xl/worksheets/sheet{number}.xml'))
            return {cell.get('r'): ''.join(cell.itertext()) for cell in xml.findall('./{*}sheetData/{*}row/{*}c')}
        assert sheet(1) == values, sheet(1)
        assert sheet(2) == {'A1': 'Second page'}, sheet(2)
print('DOCX text order and XLSX coordinates including empty B3, two pages OK')
