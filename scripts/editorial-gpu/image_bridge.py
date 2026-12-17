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


def normalize(data):
    raw = base64.b64decode(data,validate=True)
    if not 1 <= len(raw) <= 4194304:
        raise ValueError("Invalid file")
    with Image.open(io.BytesIO(raw),formats=["PNG","JPEG","WEBP"]) as img:
        if img.n_frames != 1 or max(img.size)>4096 or min(img.size)<64:
            raise ValueError("Invalid dimensions")
        rgb=ImageOps.exif_transpose(img).convert("RGB")
        image=ImageOps.pad(rgb,(1280,720),color="white",method=Image.Resampling.LANCZOS)
        out=io.BytesIO()
        image.save(out,format="AVIF",quality=95)
        return out.getvalue()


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
            if not 0<n<=6*1024*1024 or self.headers.get("Transfer-Encoding"):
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
                with Image.open(io.BytesIO(value),formats=["AVIF"]) as img:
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
