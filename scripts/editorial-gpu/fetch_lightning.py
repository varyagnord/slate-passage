import sys,pathlib
sys.path.insert(0,str(pathlib.Path.cwd()/'bin'))
from fetch import receive
for steps,h in [(4,'22226e8d05d354bb356627d428809f5afd7819399b077238a2b70a82883a904f'),(8,'a9e81a58a78f260f67b337a6f615e8fa4cd3bc79847c77b7d61a581b789b1ba8')]:
 name=f'Qwen-Image-Edit-2511-Lightning-{steps}steps-V1.0-bf16.safetensors'
 receive('https://huggingface.co/lightx2v/Qwen-Image-Edit-2511-Lightning/resolve/107d238d68b8387e32843d0b4a2e24ceb0d3ad86/'+name,pathlib.Path.cwd()/pathlib.Path('models/lightning')/name,849608296,h)
