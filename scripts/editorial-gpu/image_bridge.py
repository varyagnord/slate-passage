"""Private, authenticated EasyTokens worker on the WireGuard interface only."""
import base64
import hmac
import io
import json
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
import sys

from PIL import Image, ImageOps

sys.path.insert(0,str(Path(__file__).resolve().parent))
import art_queue

ROOT = Path.home() / "miro-art"
Image.MAX_IMAGE_PIXELS = 4096 * 4096


def raster(data, mask=False):
    raw = base64.b64decode(data, validate=True)
    if not 1 <= len(raw) <= 4194304:
        raise ValueError("Invalid file")
    formats = ["PNG"] if mask else ["PNG","JPEG","WEBP"]
    with Image.open(io.BytesIO(raw), formats=formats) as img:
        if img.n_frames != 1 or max(img.size)>4096 or min(img.size)<64:
            raise ValueError("Invalid dimensions")
        if mask and "A" not in img.getbands():
            raise ValueError("Alpha channel required")
        image = ImageOps.exif_transpose(img)
        size = image.size
        channel = image.getchannel("A") if mask else image.convert("RGB")
        image = ImageOps.pad(channel,(1280,720),color=255 if mask else "white",
                             method=Image.Resampling.NEAREST if mask else Image.Resampling.LANCZOS)
        if mask and image.getextrema()[0] == 255:
            raise ValueError("Empty edit region")
        out = io.BytesIO()
        image.save(out,format="PNG",compress_level=2)
        return size, out.getvalue()


def normalize(data):
    if isinstance(data,str):
        return raster(data)[1]
    sources=data["images"]
    quality=data["quality"]
    if not isinstance(sources,list) or not 1 <= len(sources) <= 3 or quality not in ("high","medium","low"):
        raise ValueError("Invalid settings")
    size, main = raster(sources[0])
    images=[main]+[raster(v)[1] for v in sources[1:]]
    alpha=None
    if data.get("mask") is not None:
        shape, alpha = raster(data["mask"], True)
        if shape != size:
            raise ValueError("Misaligned mask")
    encode=lambda raw:base64.b64encode(raw).decode("ascii")
    return json.dumps(dict(images=list(map(encode,images)),mask=encode(alpha) if alpha else None,
                           steps={"low":4,"medium":8,"high":40}[quality])).encode()


class Server(HTTPServer):
    def verify_request(self,request,address):
        request.settimeout(12)
        return address[0] in {"10.88.0.1","10.88.0.2","10.88.0.4"}


class Handler(BaseHTTPRequestHandler):
    def log_message(self,*args):
        pass

    def reply(self,status,data):
        self.send_response(status)
        self.send_header("Content-Type","application/json")
        self.send_header("Cache-Control","no-store")
        self.send_header("Content-Length",str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_POST(self):
        if self.path!="/private/images" or not hmac.compare_digest(
            self.headers.get("Authorization","").encode(), self.server.auth):
            self.reply(403,b'{}')
            return
        try:
            n=int(self.headers["Content-Length"])
            if not 0<n<=22*1024*1024 or self.headers.get("Transfer-Encoding"):
                raise ValueError()
            payload=json.loads(self.rfile.read(n))
            action=payload["action"]
            if action not in ("submit","status","result","cancel"):
                raise ValueError()
            if payload.get("source") is not None:
                payload["source"]=normalize(payload["source"])
            if action=="submit" and not payload["prompt"].isprintable():
                raise ValueError()
            value=art_queue.command(ROOT,**payload)
            if isinstance(value,bytes):
                with Image.open(io.BytesIO(value),formats=["AVIF","PNG"]) as img:
                    out=io.BytesIO()
                    img.convert("RGB").save(out,format="PNG",compress_level=2)
                    value=base64.b64encode(out.getvalue()).decode()
            result=json.dumps({"value":value}).encode()
        except (ValueError,KeyError,TypeError,OSError,Image.DecompressionBombError) as exc:
            code={"Idempotency conflict":409,"Queue full":429,"Unavailable":404}.get(str(exc),400)
            self.reply(code,b'{}')
            return
        self.reply(200,result)


if __name__=="__main__":
    secret=(ROOT/".bridge-key").read_bytes().strip()
    if len(secret)!=64:
        raise RuntimeError("Bridge credential unavailable")
    server=Server(("10.88.0.5",19681),Handler)
    server.auth=b"Bearer "+secret
    server.serve_forever()
