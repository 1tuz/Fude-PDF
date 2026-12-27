#!/usr/bin/env python3
"""Independent PDF.js / Poppler round-trip; temporary output is removed.
Run: python3 -I tests/roundtrip_signatures.py
Requires installed pikepdf, Pillow, Node, pdfjs-dist and pdftoppm.
"""
from pathlib import Path
from tempfile import TemporaryDirectory
import math
import subprocess
import pikepdf
from PIL import Image
ROOT = Path(__file__).resolve().parents[1]

def fixture(path):
    pdf = pikepdf.Pdf.new()
    font = pdf.make_indirect(pikepdf.Dictionary(Type=pikepdf.Name.Font, Subtype=pikepdf.Name.Type1, BaseFont=pikepdf.Name.Helvetica))
    fields = []
    for i in range(4):
        page = pdf.add_blank_page(page_size=(500, 700))
        page.obj.CropBox = pikepdf.Array([30, 40, 470, 660])
        page.obj.Resources = pikepdf.Dictionary(Font=pikepdf.Dictionary(F1=font))
        page.obj.Contents = pdf.make_stream(f"BT /F1 14 Tf 60 600 Td (PAGE{i+1}) Tj ET".encode())
        link = pdf.make_indirect(pikepdf.Dictionary(Type=pikepdf.Name.Annot, Subtype=pikepdf.Name.Link, Rect=pikepdf.Array([70,520,170,545]), Border=pikepdf.Array([0,0,0]), A=pikepdf.Dictionary(S=pikepdf.Name.URI, URI=pikepdf.String(f"https://example.com/{i+1}"))))
        field = pdf.make_indirect(pikepdf.Dictionary(Type=pikepdf.Name.Annot, Subtype=pikepdf.Name.Widget, FT=pikepdf.Name.Tx, T=pikepdf.String(f"field{i+1}"), V=pikepdf.String(f"value{i+1}"), Rect=pikepdf.Array([70,100,200,125]), P=page.obj))
        fields.append(field); page.obj.Annots = pikepdf.Array([link, field])
    pdf.Root.AcroForm = pikepdf.Dictionary(Fields=pikepdf.Array(fields), DA=pikepdf.String("/F1 12 Tf 0 g"), DR=pikepdf.Dictionary(Font=pikepdf.Dictionary(F1=font)))
    pdf.save(path)

def rotate_point(x,y,angle,cx,cy):
    a=math.radians(angle); x-=cx; y-=cy
    return (cx+x*math.cos(a)-y*math.sin(a),cy+x*math.sin(a)+y*math.cos(a))
def view_point(x,y,angle):
    return {0:(x,y),90:(620-y,x),180:(440-x,620-y),270:(y,440-x)}[angle]
def bounds(points):
    return (min(x for x,y in points),min(y for x,y in points),max(x for x,y in points),max(y for x,y in points))
def pixels(image, colour):
    im=image.convert("RGB"); selected=[]
    for i,(r,g,b) in enumerate(im.get_flattened_data()):
        if (colour == "red" and r>180 and r>g*1.6 and r>b*1.6) or (colour == "blue" and b>150 and b>g*1.4 and b>r*1.4):
            selected.append((i%im.width,i//im.width))
    assert len(selected)>50, (colour,len(selected))
    return bounds(selected)
def main():
    with TemporaryDirectory(prefix="roundtrip-",dir=ROOT/"target") as temp:
        tmp=Path(temp); fixture(tmp/"in.pdf")
        subprocess.run(["node",str(ROOT/"tests/roundtrip-signatures.mjs"),str(tmp/"in.pdf"),str(tmp/"out.pdf")],check=True,cwd=ROOT/"web")
        xmin=60+4*140/110; xmax=60+106*140/110
        ymin=180+4*50/40; ymax=180+36*50/40
        frame=[rotate_point(x,y,30,130,205) for x in (xmin,xmax) for y in (ymin,ymax)]
        for scale in (1,2):
            subprocess.run(["pdftoppm","-f","1","-l","4","-r",str(72*scale),"-cropbox","-png",str(tmp/"out.pdf"),str(tmp/f"s{scale}")],check=True,stdout=subprocess.DEVNULL)
            for i,angle in enumerate((270,0,90,180),1):
                with Image.open(tmp/f"s{scale}-{i}.png") as image:
                    assert image.size == ((620*scale,440*scale) if angle in (90,270) else (440*scale,620*scale)), image.size
                    got=pixels(image,"red"); blue=pixels(image,"blue")
                expected=bounds([view_point(x,y,angle) for x,y in frame])
                for actual,want in zip(got,expected):
                    assert abs(actual/scale-want)<3.0, (i,scale,got,expected)
                text_frame=[rotate_point(x,y,-20,140,320) for x in (58,222) for y in (298,342)]
                outer=bounds([view_point(x,y,angle) for x,y in text_frame])
                assert blue[0]/scale>=outer[0]-2 and blue[1]/scale>=outer[1]-2 and blue[2]/scale<=outer[2]+2 and blue[3]/scale<=outer[3]+2,(i,scale,blue,outer)
        print("Poppler: vector and typed signature bounds and rotation, CropBox, 4 rotations × 2 scales: OK")
if __name__ == "__main__": main()
