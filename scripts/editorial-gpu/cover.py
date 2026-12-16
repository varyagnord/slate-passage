"""Offline FLUX and Z-Image generation and profiling. Run only on an isolated RTX 3090."""
import json
import os
from pathlib import Path
import time
import re
import sys

os.environ.update(HF_HUB_OFFLINE="1", TRANSFORMERS_OFFLINE="1", CUDA_VISIBLE_DEVICES="0", USE_HUB_KERNELS="NO")


def job(home, name):
    if name == "compare":
        if (home/"results"/name).exists():
            raise ValueError("Benchmark already attempted")
        return name, "z", [
            "an isometric miniature storefront assembled from modular blocks, one missing piece fitting into a slot, professional 3D product photography",
            "a shopping cart with a speedometer in its basket on a miniature racetrack, visual metaphor for faster checkout, professional 3D product photography",
        ]
    if name == "smoke":
        return str(time.time_ns()), "flux", []
    if not re.fullmatch("[a-f0-9]{32}",name):
        raise ValueError("Invalid job ID")
    path = home / "jobs" / (name+".json")
    if not path.is_file() or path.is_symlink() or path.stat().st_size>32768:
        raise ValueError("Invalid job file")
    items=json.loads(path.read_bytes())
    profile="flux"
    if isinstance(items,dict):
        if set(items)!={"profile","briefs"} or items["profile"] not in ("flux","z"):
            raise ValueError("Invalid profile")
        profile,items=items["profile"],items["briefs"]
    if not isinstance(items,list) or not 1<=len(items)<=6 or not all(
        isinstance(q,str) and 8<=len(q.strip())<=900 for q in items
    ) or (home / "results" / name).exists():
        raise ValueError("Expected new batch of 1–6 briefs")
    return name, profile, items


def batch(home, name):
    key, _, items = job(home, name)
    return key, items


def styled(scene):
    return ("Editorial illustration for an ecommerce engineering blog, "+scene+
            ", cobalt blue and emerald, navy outlines, ivory backdrop, gold accents, "
            "clear silhouette, soft studio shadows, no lettering")


def main():
    home = Path.home() / "miro-art"
    name, profile, briefs=job(home,sys.argv[1])
    run = home / "results" / name
    start=time.monotonic()
    plan = next(m for m in json.loads((home / "bin/models.lock.json").read_text()) if m["profile"] == profile)
    path = home / "models" / profile / plan["revision"]
    if (path / ".ready").read_text().strip()!=plan["revision"] or not (home / "models/.runtime").is_file():
        raise RuntimeError("Incomplete offline snapshot")
    if sys.argv[2:]==["--check"]:
        return
    import torch
    from diffusers import Flux2KleinPipeline
    from PIL import ImageStat
    if "3090" not in torch.cuda.get_device_name(0) or torch.cuda.mem_get_info()[0] < 21 * 2**30:
        raise RuntimeError("GPU0 unavailable")
    run.mkdir(mode=0o700,parents=True)
    t = time.monotonic()
    phases={"imports_and_cuda":round(t-start,3)}
    last=t
    def mark(key):
        nonlocal last
        torch.cuda.synchronize()
        now=time.monotonic()
        phases[key]=round(now-last,3)
        last=now
    if profile=="flux":
        from transformers import Qwen3ForCausalLM
        encoder=Qwen3ForCausalLM.from_pretrained(path/"text_encoder",dtype=torch.bfloat16,
            local_files_only=True,use_safetensors=True,use_kernels=False,device_map="cuda")
        mark("encoder_load")
        pipe=Flux2KleinPipeline.from_pretrained(path,text_encoder=encoder,torch_dtype=torch.bfloat16,local_files_only=True,
            use_safetensors=True,low_cpu_mem_usage=True,device_map="cuda")
    else:
        import gc
        from diffusers import ZImagePipeline,ZImageTransformer2DModel
        from transformers import Qwen3Model
        encoder=Qwen3Model.from_pretrained(path/"text_encoder",dtype=torch.bfloat16,
            local_files_only=True,use_safetensors=True,use_kernels=False,device_map="cuda")
        mark("encoder_load")
        pipe=ZImagePipeline.from_pretrained(path,transformer=None,text_encoder=encoder,torch_dtype=torch.bfloat16,
            local_files_only=True,use_safetensors=True,low_cpu_mem_usage=True)
        del encoder
        mark("pipeline_init")
        with torch.inference_mode():
            encoded=[pipe.encode_prompt(styled(q),device=torch.device("cuda"),
                    do_classifier_free_guidance=False,max_sequence_length=256)[0] for q in briefs]
        mark("encode_batch")
        pipe.text_encoder=None
        gc.collect()
        torch.cuda.empty_cache()
        mark("encoder_release")
        pipe.transformer=ZImageTransformer2DModel.from_pretrained(path/"transformer",local_files_only=True,
            use_safetensors=True,torch_dtype=torch.bfloat16,device_map={"":"cuda:0"},low_cpu_mem_usage=True)
        pipe.vae.to("cuda")
    mark("remaining_weights")
    load_seconds=round(time.monotonic()-t,2)
    print("load_seconds",load_seconds,run.name,flush=True)
    (run/"load.json").write_text(json.dumps({"profile":profile,"seconds":load_seconds,"stages_s":phases,
        "peak_allocated_mib":torch.cuda.max_memory_allocated()//2**20}))
    prompt=("Editorial illustration for an ecommerce engineering blog, a small cobalt blue shopping cart "
            "carrying a luminous green and blue globe, surrounded by three interlocking modular components, "
            "fine navy outlines, white porcelain, warm gold accents, soft studio shadows, ivory backdrop, "
            "single clear silhouette, professional 3D product photography, no text or lettering")
    sizes = [(1280,720)]*len(briefs) if briefs else [(768,432),(1280,720),(1280,720)]
    # Record events on the current stream without synchronizing each denoising step.
    events={}
    def track(module, label):
        def stamp():
            event=torch.cuda.Event(enable_timing=True)
            event.record()
            return event
        def enter(*_):
            events.setdefault(label,[]).append([stamp()])
        def leave(*_):
            events[label][-1].append(stamp())
        module.register_forward_pre_hook(enter)
        module.register_forward_hook(leave)
    track(pipe.transformer,"transformer")
    track(pipe.vae.decoder,"decoder")
    if profile=="flux":
        track(pipe.text_encoder.model,"text")
    for i,(w,h) in enumerate(sizes):
        events.clear()
        if briefs:
            prompt=styled(briefs[i])
        torch.cuda.reset_peak_memory_stats()
        t=time.monotonic()
        with torch.inference_mode():
            params=dict(prompt=prompt,guidance_scale=1.0,num_inference_steps=4) if profile=="flux" else dict(
                prompt_embeds=encoded[i],guidance_scale=0.0,num_inference_steps=9)
            image=pipe(**params,width=w,height=h,
                       generator=torch.Generator(device="cuda").manual_seed(416+i if briefs else 416),
                       max_sequence_length=256).images[0]
        torch.cuda.synchronize()
        stats=dict(profile=profile,width=w,height=h,seconds=round(time.monotonic()-t,3),
                   allocated_mib=torch.cuda.max_memory_allocated()//2**20,
                   reserved_mib=torch.cuda.max_memory_reserved()//2**20,
                   free_mib=torch.cuda.mem_get_info()[0]//2**20)
        stats["stream_ms"]={label:[round(a.elapsed_time(b),2) for a,b in pairs]
                            for label,pairs in events.items()}
        stats["seed"]=416+i if briefs else 416
        save_start=time.monotonic()
        if image.size != (w,h) or max(ImageStat.Stat(image).stddev)<4:
            raise RuntimeError("Invalid image")
        image.save(run / f"cover-{i}.avif",quality=83)
        stats["validate_avif_ms"]=round((time.monotonic()-save_start)*1000,2)
        stats["bytes"]=(run/f"cover-{i}.avif").stat().st_size
        (run/f"timing-{i}.json").write_text(json.dumps(stats))
        print(json.dumps(stats),flush=True)
    if name=="compare":
        baseline=next((home/"results"/f.stem for f in (home/"jobs").glob("*.json")
                       if re.fullmatch("[a-f0-9]{32}", f.stem)
                       and (home/"results"/f.stem/".complete").is_file()
                       and json.loads(f.read_bytes())==briefs),None)
        if baseline:
            def summary(folder):
                rows=[json.loads((folder/f"timing-{i}.json").read_bytes()) for i in range(len(briefs))]
                return {"mean_seconds":sum(r["seconds"] for r in rows)/len(rows),
                        "peak_allocated_mib":max(r["allocated_mib"] for r in rows),
                        "peak_reserved_mib":max(r["reserved_mib"] for r in rows)}
            (run/"comparison.json").write_text(json.dumps({"flux":summary(baseline),"z":summary(run)},indent=2))
    (run / ".complete").write_text(plan["revision"])

if __name__=="__main__":
    main()
