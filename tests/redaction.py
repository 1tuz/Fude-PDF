"""Inspect image streams in the exported PDF, independently of the editor and its renderer."""
import io
import subprocess
import tempfile
from pathlib import Path

import pikepdf
from PIL import Image

web = Path(__file__).resolve().parents[1] / "web"
with tempfile.TemporaryDirectory(dir=web) as folder:
    root = Path(folder)
    for jpeg in (False, True):
        pdf = pikepdf.Pdf.new()
        page = pdf.add_blank_page(page_size=(200, 200))
        pixels = Image.new("RGB", (64, 64), "blue")
        pixels.paste((255, 0, 0), (0, 0, 64, 32))
        buf = io.BytesIO()
        pixels.save(buf, "JPEG", quality=95, subsampling=0)
        stream = pdf.make_stream(buf.getvalue() if jpeg else pixels.tobytes())
        stream.Type, stream.Subtype = pikepdf.Name.XObject, pikepdf.Name.Image
        stream.ColorSpace = pikepdf.Name.DeviceRGB
        stream.Width = stream.Height = 64
        stream.BitsPerComponent = 8
        if jpeg:
            stream.Filter = pikepdf.Name.DCTDecode
        page.Resources = pikepdf.Dictionary(XObject=pikepdf.Dictionary(Im=stream))
        page.Contents = pdf.make_stream(b"q 200 0 0 200 0 0 cm /Im Do Q")
        pdf.save(root / "input.pdf")
        subprocess.run(["node", "-e", """
          const fs=require('node:fs'), wasm=require('./src/wasm-node/fude.cjs');
          wasm.init();
          const dir=process.argv[1]+'/';
          for (const h of [100,200]) {
            const engine=wasm.Engine.open(fs.readFileSync(dir+'input.pdf'));
            engine.apply(JSON.stringify({op:'redact',args:{regions:[{pageId:1,rects:[{x:0,y:0,w:200,h}]}]}}));
            fs.writeFileSync(dir+h+'.pdf',engine.export('{}'));
          }
        """, folder], cwd=web, check=True)
        for h in (100, 200):
            with pikepdf.open(root / f"{h}.pdf") as out:
                images = [o for o in out.objects if isinstance(o, pikepdf.Stream)
                          and o.get("/Subtype") == pikepdf.Name.Image]
                assert len(images) == (1 if h == 100 else 0), (h, len(images))
                if h == 100:
                    raw = images[0].read_bytes()
                    assert raw[:64*32*3] == b"\xff" * (64*32*3)
                    assert raw[-1] > 240 and raw[-3] < 10
print("JPEG and Flate: top half blank, bottom retained, full removal leaves no image objects")
