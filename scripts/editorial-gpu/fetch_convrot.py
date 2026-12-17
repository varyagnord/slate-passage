"""Stage the pinned Comfy-Org candidate outside the serving model tree."""
import fcntl
import fetch

FILE = 'qwen_image_edit_2511_int8_convrot.safetensors'
REV = 'f68ace85e60b4a02a323e394253731947657b7d2'
SHA = '11b5af5ac601821d73930c84846c9a158e67177356daf927ce1c8d10f3963829'
SIZE = 20499083824

if __name__ == '__main__':
    folder = fetch.BASE.parent / 'experiments' / 'convrot' / REV
    folder.mkdir(parents=True, exist_ok=True)
    fetch.ROOT = folder
    # Single prebuilt tensor, no extraction or second copy. No change to production downloads.
    fetch.RESERVE = 25 * 1024**3
    with (folder / '.lock').open('a') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        fetch.receive(f'https://huggingface.co/Comfy-Org/Qwen-Image-Edit/resolve/{REV}/split_files/diffusion_models/{FILE}',
                      folder / FILE, SIZE, SHA)
