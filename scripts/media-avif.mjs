import createEncoder from '@jsquash/avif/codec/enc/avif_enc.js';
import { defaultOptions } from '@jsquash/avif/meta.js';

self.onmessage = async ({ data: { file, wasmUrl, parallel, privateShot=false, quality=60, speed=5, maxSide=1920 } }) => {
  let bitmap;
  let decoded;
  try {
    bitmap = await createImageBitmap(file);
    if (bitmap.width * bitmap.height > (privateShot?12_000_000:4_000_000)) return self.postMessage(null);
    if (privateShot && (![quality,speed,maxSide].every(Number.isInteger) ||
        quality<30 || quality>100 || speed<4 || speed>10 || maxSide<640 || maxSide>3072)) return self.postMessage(null);
    const scale=privateShot?Math.min(1,maxSide/Math.max(bitmap.width,bitmap.height),Math.sqrt(6000000/(bitmap.width*bitmap.height))):1;
    const canvas = new OffscreenCanvas(Math.max(1,Math.round(bitmap.width*scale)), Math.max(1,Math.round(bitmap.height*scale)));
    let native=false;
    try{
      const probeCanvas = new OffscreenCanvas(2, 2);
      probeCanvas.getContext('2d').fillRect(0, 0, 2, 2);
      native=(await probeCanvas.convertToBlob({type:'image/avif',quality:1})).type==='image/avif';
    }catch{ /* No native encoder. */ }
    // A small public file without a native encoder is always passed through.
    // Avoid allocating pixel buffers and reading back the canvas in that case.
    if (!native && !privateShot && file.size < 1024 * 1024) return self.postMessage(null);
    let reference,context;
    if(privateShot&&!native&&scale>=0.5&&scale<1)reference=acceleratedResize(bitmap,canvas.width,canvas.height);
    if(!reference){
      // A single readback. Let the browser use its accelerated backing store.
      try{
        context=canvas.getContext('2d',{willReadFrequently:!privateShot});
        context.imageSmoothingQuality='high';
        context.drawImage(bitmap,0,0,canvas.width,canvas.height);
        if(native&&privateShot){
          const direct=await nativeShot(canvas,quality);
          if(direct&&!context.isContextLost?.())return self.postMessage(direct);
        }
        reference=context.getImageData(0,0,canvas.width,canvas.height).data;
        if(context.isContextLost?.())throw Error();
      }catch{
        const cpu=new OffscreenCanvas(canvas.width,canvas.height).getContext('2d',{willReadFrequently:true});
        cpu.imageSmoothingQuality='high';
        cpu.drawImage(bitmap,0,0,canvas.width,canvas.height);
        reference=cpu.getImageData(0,0,canvas.width,canvas.height).data;
        context=cpu;
      }
    }
    let candidate;
    if(native&&!privateShot){
      candidate = await canvas.convertToBlob({ type: 'image/avif', quality: 1 });
      if (candidate.type !== 'image/avif') return self.postMessage(null);
    } else {
      // The compressed encoder itself costs about 0.8 MiB on a cold connection.

      const threaded=privateShot && parallel && self.crossOriginIsolated && typeof SharedArrayBuffer==='function';
      const encoder = threaded ? await parallelEncoder(parallel) : await createEncoder({ locateFile: () => wasmUrl });
      const bytes = encoder.encode(new Uint8Array(reference.buffer), canvas.width, canvas.height, {
        ...defaultOptions, ...(threaded?tiles(canvas.width,canvas.height):{}), speed: privateShot?speed:9, subsample: 3, lossless: !privateShot, quality: privateShot?quality:100, qualityAlpha: -1,
      });
      if (!bytes) return self.postMessage(null);
      candidate = new Blob([bytes], { type: 'image/avif' });
    }
    if (!privateShot && candidate.size >= file.size) return self.postMessage(null);
    decoded = await createImageBitmap(candidate);
    if (decoded.width !== canvas.width || decoded.height !== canvas.height) return self.postMessage(null);
    if(privateShot)return self.postMessage(candidate);
    context.clearRect(0, 0, bitmap.width, bitmap.height);
    context.drawImage(decoded, 0, 0);
    const roundtrip = context.getImageData(0, 0, canvas.width, canvas.height).data;
    self.postMessage(reference.every((byte, index) => byte === roundtrip[index]) ? candidate : null);
  } catch {
    self.postMessage(null);
  } finally {
    bitmap?.close();
    decoded?.close();
  }
};

// Use the browser GPU for moderate downscales. For larger ratios keep the
// high-quality multi-pass canvas resampler instead of one bilinear pass.
function acceleratedResize(bitmap,width,height) {
  let gl;
  try {
    gl=new OffscreenCanvas(width,height).getContext('webgl2',{
      failIfMajorPerformanceCaveat:true,antialias:false,depth:false,stencil:false,
      premultipliedAlpha:true,powerPreference:'low-power'
    });
    if(!gl || Math.max(bitmap.width,bitmap.height)>gl.getParameter(gl.MAX_TEXTURE_SIZE))return null;
    const texture=gl.createTexture(),read=gl.createFramebuffer();
    if(!texture||!read)return null;
    gl.bindTexture(gl.TEXTURE_2D,texture);
    gl.texImage2D(gl.TEXTURE_2D,0,gl.RGBA,gl.RGBA,gl.UNSIGNED_BYTE,bitmap);
    gl.bindFramebuffer(gl.READ_FRAMEBUFFER,read);
    gl.framebufferTexture2D(gl.READ_FRAMEBUFFER,gl.COLOR_ATTACHMENT0,gl.TEXTURE_2D,texture,0);
    if(gl.checkFramebufferStatus(gl.READ_FRAMEBUFFER)!==gl.FRAMEBUFFER_COMPLETE)return null;
    gl.blitFramebuffer(0,0,bitmap.width,bitmap.height,0,0,width,height,gl.COLOR_BUFFER_BIT,gl.LINEAR);
    gl.bindFramebuffer(gl.READ_FRAMEBUFFER,null);
    const pixels=new Uint8Array(width*height*4);
    gl.readPixels(0,0,width,height,gl.RGBA,gl.UNSIGNED_BYTE,pixels);
    if(gl.isContextLost()||gl.getError()!==gl.NO_ERROR)return null;
    // Keep transparent images on the normal unpremultiplied canvas path.
    for(let i=3;i<pixels.length;i+=4)if(pixels[i]!==255)return null;
    return pixels;
  }catch{return null}
  finally{gl?.getExtension('WEBGL_lose_context')?.loseContext()}
}

async function nativeShot(canvas,quality){
  try{
    const blob=await canvas.convertToBlob({type:'image/avif',quality:quality/100});
    if(blob.type!=='image/avif'||!blob.size||blob.size>1048576)return null;
    const header=new Uint8Array(await blob.slice(4,12).arrayBuffer());
    if(String.fromCharCode(...header)!=='ftypavif')return null;
    const check=await createImageBitmap(blob);
    try{return check.width===canvas.width&&check.height===canvas.height?blob:null}
    finally{check.close()}
  }catch{return null}
}

// libaom distributes work within each tile as well as across tiles.
// Avoid splitting tiny text regions where tile headers dominate.
function tiles(width,height){
  let x=0,y=0;
  const threads=navigator.hardwareConcurrency||1;
  while(2**(x+y+1)<=threads){
    const w=width/2**x,h=height/2**y;
    if(Math.max(w,h)<512)break;
    if(w>=h)x++;else y++;
  }
  return {tileColsLog2:x,tileRowsLog2:y};
}

async function parallelEncoder(paths){
  function asset(path,name){
    const url=new URL(path,self.location.href);
    if(url.origin!==location.origin||!/^\/static\/(v\/[a-f0-9]{24}\/)?image-editor\/$/.test(url.pathname.slice(0,-name.length))||
       !url.pathname.endsWith('/'+name)||url.search||url.hash)throw Error('Invalid encoder asset');
    return url.href;
  }
  const main=asset(paths.module,'avif-mt.js');
  const wasm=asset(paths.wasm,'avif-mt.wasm');
  const thread=asset(paths.worker,'avif-thread.js');
  const {default:init}=await import(main);
  const encoder=await init({mainScriptUrlOrBlob:main,locateFile:f=>f.endsWith('.wasm')?wasm:thread});
  self.postMessage({initialized:true});
  return encoder;
}
