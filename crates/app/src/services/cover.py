"""Private subprocess. Only the server supplies the image bytes and layout."""

import os
import subprocess
import sys
import tempfile

os.environ.update(MAGICK_THREAD_LIMIT="1", OMP_NUM_THREADS="1")
title, subtitle, brand, shape, quality, custom = sys.argv[1:]
width, height = {"wide": (1280,720), "social": (1200,630),
                 "square": (1080,1080), "portrait": (1080,1350)}[shape]

def run(*args, data=None):
    return subprocess.run(args, input=data, check=True, stdout=subprocess.PIPE,
                          timeout=9).stdout

with tempfile.TemporaryDirectory() as work:
    os.chdir(work)
    vertical = height >= width
    margin = 68
    box = width-2*margin if vertical else width//2
    limit = (height-560 if vertical else height-202)
    import ctypes as ct
    lib = ct.CDLL("libpangocairo-1.0.so.0")
    ptr, num, string = ct.c_void_p, ct.c_int, ct.c_char_p
    def call(name, result, types, *args):
        f=getattr(lib,name)
        f.argtypes, f.restype=types,result
        return f(*args)
    def label(text, size, name, bold=True):
        surface=call("cairo_image_surface_create",ptr,[num,num,num],0,box,limit+1)
        cr=call("cairo_create",ptr,[ptr],surface)
        layout=call("pango_cairo_create_layout",ptr,[ptr],cr)
        font=call("pango_font_description_from_string",ptr,[string],b"DejaVu Sans Bold" if bold else b"DejaVu Sans")
        call("pango_font_description_set_absolute_size",None,[ptr,ct.c_double],font,size*1024)
        call("pango_layout_set_font_description",None,[ptr,ptr],layout,font)
        call("pango_layout_set_width",None,[ptr,num],layout,box*1024)
        call("pango_layout_set_wrap",None,[ptr,num],layout,2)
        call("pango_layout_set_text",None,[ptr,string,num],layout,text.encode(),-1)
        w,h=num(),num()
        call("pango_layout_get_pixel_size",None,[ptr,ptr,ptr],layout,ct.byref(w),ct.byref(h))
        if call("pango_layout_get_unknown_glyphs_count",num,[ptr],layout):
            sys.exit("Unsupported glyph")
        if h.value<=limit and w.value<=box:
            call("cairo_set_source_rgb",None,[ptr]+[ct.c_double]*3,cr,20/255,33/255,61/255)
            call("pango_cairo_show_layout",None,[ptr,ptr],cr,layout)
            if call("cairo_surface_write_to_png",num,[ptr,string],surface,name.encode()):
                sys.exit("PNG failed")
        for func,value in [('pango_font_description_free',font),('g_object_unref',layout),('cairo_destroy',cr),('cairo_surface_destroy',surface)]:
            call(func,None,[ptr],value)
        return h.value if w.value<=box else limit+1
    for size in (68,60,54,48,42,36,32,28,24):
        a = label(title,size,'title.png')
        b = label(subtitle,max(21,size*2//3),'sub.png',False)+18 if subtitle else 0
        if a+b <= limit:
            break
    else:
        sys.exit('Caption too long')
    y = (90 if vertical else 98)+(limit-a-b)//2
    bg=run('magick','avif:-','-auto-orient','-resize','1280x720^','-gravity','center',
           '-extent','1280x720','-background','white','-alpha','remove','png:-',data=sys.stdin.buffer.read())
    args=['magick','png:-']
    if vertical:
        args+=['-gravity','East','-crop','600x720+0+0','+repage','-resize','550x520',
               '-gravity','SouthEast','-background','#f7f9ff','-extent',f'{width}x{height}']
    else:
        args+=['-resize',f'{width}x{height}!']
    if custom=='1' or vertical:
        args+=['-fill','#ffffffef','-draw',f'roundrectangle 36,40 {box+98},{limit+130} 24,24']
    args+=['-gravity','NorthWest','-fill','#2452d2','-draw','rectangle 68,62 168,72',
           'title.png','-geometry',f'+{margin}+{y}','-composite']
    if subtitle:
        args+=['sub.png','-geometry',f'+{margin}+{y+a+18}','-composite']
    if brand:
        label(brand,28,'brand.png')
        args+=['brand.png','-geometry',f'+{margin}+{height-80}','-composite']
    run(*args,'-alpha','remove','-depth','8','png24:out.png',data=bg)
    run('avifenc','-j','2','-s','8','--qcolor',quality,'-y','444','out.png','out.avif')
    sys.stdout.buffer.write(open('out.avif','rb').read())
