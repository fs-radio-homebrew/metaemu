# stdin: "ID URL [x0 y0 x1 y1]" (ritaglio in frazioni 0-1); --angolate salva in _angolate/. Non sovrascrive mai.
import sys,os,io,subprocess
from PIL import Image,ImageChops
S=os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
D=os.path.join(S,"_angolate") if "--angolate" in sys.argv else S
for l in sys.stdin:
    if not l.strip(): continue
    a=l.split();i,u=a[:2];c=[float(x) for x in a[2:6]]; p=f"{D}/{i}.png"
    if os.path.exists(p): print(i,"ESISTE, salto"); continue
    b=subprocess.run(["curl","-sL","-m","40","-A","Mozilla/5.0",u],capture_output=True).stdout
    try: m=Image.open(io.BytesIO(b)).convert("RGBA")
    except Exception as e: print(i,"ERRORE",len(b)); continue
    if c: m=m.crop((int(c[0]*m.width),int(c[1]*m.height),int(c[2]*m.width),int(c[3]*m.height)))
    f=Image.new("RGBA",m.size,"white"); f.alpha_composite(m); r=f.convert("RGB")
    bb=ImageChops.difference(r,Image.new("RGB",r.size,"white")).convert("L").point(lambda v:255*(v>12)).getbbox()
    if bb:
        k=max(4,m.width//100); m=m.crop((max(0,bb[0]-k),max(0,bb[1]-k),min(m.width,bb[2]+k),min(m.height,bb[3]+k)))
    m.thumbnail((1200,1200),Image.LANCZOS)
    with open(p,"xb") as o: m.save(o,"PNG")
    print(i,m.size)
