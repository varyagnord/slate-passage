"""Check transaction numbers, return types and argument order against generated SDK."""
from pathlib import Path
import re
import sys

def methods(file):
    text = file.read_text()
    numbers = dict(re.findall(r'int TRANSACTION_(\w+) = \(android.os.IBinder.FIRST_CALL_TRANSACTION \+ (\d+)\);',text))
    signatures = {name:(ret,tuple(arg.strip().split()[0] for arg in args.split(',') if arg.strip()))
                  for ret,name,args in re.findall(r'@Override public ([\w.\[\]]+) (\w+)\(([^)]*)\) throws android.os.RemoteException',text)}
    return {name:(number,signatures.get(name)) for name,number in numbers.items()}

if __name__ == '__main__':
    official = methods(Path(sys.argv[1]))
    paths = list((Path(__file__).parent / 'build/generated').rglob('IFiscalCore.java'))
    if not paths:
        raise SystemExit('Build first')
    for path in paths:
        local = methods(path)
        if len(local)!=47 or any(sig is None for num,sig in local.values()) or not local.items() <= official.items():
            raise SystemExit('Mismatch. Do not install.')
    print('47 read methods match SDK transaction numbers and signatures')
