"""Generate an isolated probe from the production worker. No live model changes."""
from pathlib import Path
import sys

source = Path(__file__).with_name("cover.py").read_text()
assert source.count("416 + i") == 3
source = source.replace("416 + i", "416 + i % 3")
source = source.replace("    for i, (w, h) in enumerate(sizes):", '''    from torch.nn.attention import SDPBackend, sdpa_kernel
    from contextlib import nullcontext
    import torch.nn.functional as F
    default = F.scaled_dot_product_attention
    def probe(query, key, value, *args, **kw):
        q,k,v=query,key,value
        F.scaled_dot_product_attention = default
        print("attention", q.shape, q.dtype, "backend", torch._fused_sdp_choice(q,k,v,attn_mask=kw.get("attn_mask")), flush=True)
        return default(q,k,v,*args,**kw)
    F.scaled_dot_product_attention = probe
    for i, (w, h) in enumerate(sizes):''')
source = source.replace("        torch.manual_seed(416 + i % 3)",'''        if i == 6:
            print("regional compile", flush=True)
            pipe.transformer.compile_repeated_blocks(fullgraph=False)
        torch.manual_seed(416 + i % 3)''')
source = source.replace("            image = pipe(",'''            with sdpa_kernel([SDPBackend.EFFICIENT_ATTENTION, SDPBackend.MATH]) if 3 <= i < 6 else nullcontext():
                image = pipe(''')
source = source.replace("    import torch\n",'''    os.environ.update(CPATH=str(home/"experiments/pyheaders/usr/include/python3.13")+":"+str(home/"experiments/pyheaders/usr/include"),TORCHINDUCTOR_COMPILE_THREADS="2", TORCHINDUCTOR_CACHE_DIR=str(home/"experiments/inductor"))
    import torch
''',1)
Path(sys.argv[1]).write_text(source)
