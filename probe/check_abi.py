"""Compare read-only interface and official SDK wire numbers, without installing anything."""
from pathlib import Path
import re
import sys

def methods(file):
    return dict(re.findall(r'int TRANSACTION_(\w+) = \(android.os.IBinder.FIRST_CALL_TRANSACTION \+ (\d+)\);', file.read_text()))

if __name__ == '__main__':
    official = methods(Path(sys.argv[1]))
    local = methods(next((Path(__file__).parent / 'build/generated').rglob('IFiscalCore.java')))
    if len(local) != 18 or not local.items() <= official.items():
        raise SystemExit('Mismatch. Do not install.')
    print('18 read methods match SDK transaction numbers')
