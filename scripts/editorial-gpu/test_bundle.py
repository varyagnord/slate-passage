import base64
import io
import json
import unittest
from PIL import Image
from image_bridge import normalize

def png(size=(128,128), mode="RGB", color=0):
    out=io.BytesIO()
    Image.new(mode,size,color).save(out,"PNG")
    return base64.b64encode(out.getvalue()).decode()

class Bundle(unittest.TestCase):
    def test_mask(self):
        for quality,steps in zip(("high","medium","low"),(40,8,4)):
            data=json.loads(normalize(dict(images=[png()]*3,mask=png(mode="RGBA"),quality=quality)))
            self.assertEqual((steps,3),(data["steps"],len(data["images"])))
            alpha=Image.open(io.BytesIO(base64.b64decode(data["mask"])))
            self.assertEqual((255,0),(alpha.getpixel((0,0)),alpha.getpixel((640,360))))

    def test_bad_mask(self):
        for mask in [png((128,129),"RGBA"),png(),png(mode="RGBA",color="white")]:
            with self.assertRaises(ValueError):
                normalize(dict(images=[png()],mask=mask,quality="low"))
        for files in [[],[png()]*4]:
            with self.assertRaises(ValueError):
                normalize(dict(images=files,quality="high"))
