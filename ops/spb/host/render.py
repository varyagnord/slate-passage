"""Render a recovery directory only. Never edit live files or read environment secrets."""
import argparse
import ipaddress
from pathlib import Path
import re

HERE = Path(__file__).resolve().parent
FILES = {
    'backup.sh': 'usr/local/sbin/miropencart-backup',
    'cloudpayments-smoke.sh.reference': 'usr/local/sbin/miropencart-cloudpayments-smoke',
    'miropencart-backup.service': 'etc/systemd/system/miropencart-backup.service',
    'miropencart-backup.timer': 'etc/systemd/system/miropencart-backup.timer',
    'miropencart-monitor.container': 'etc/containers/systemd/miropencart-monitor.container',
    'miropencart.container.in': 'etc/containers/systemd/miropencart.container',
    'miropencart-db.container.in': 'etc/containers/systemd/miropencart-db.container',
    'miropencart.network.in': 'etc/containers/systemd/miropencart.network',
    'miropencart.caddy.in': 'etc/caddy/miropencart.caddy',
}


def render(subnet, ownership, dictionary, destination):
    network = ipaddress.IPv4Network(subnet)
    if network.prefixlen != 24 or not any(network.subnet_of(ipaddress.IPv4Network(r))
            for r in ('10.0.0.0/8', '172.16.0.0/12', '192.168.0.0/16')):
        raise ValueError('expected a private /24 network')
    if not re.fullmatch(r'zen_[a-zA-Z0-9_-]{64}', ownership):
        raise ValueError('invalid site verification name')
    if not re.fullmatch('auto-[a-f0-9]{24}', dictionary):
        raise ValueError('invalid dictionary bundle')
    prefix = str(network.network_address).rsplit('.', 1)[0]
    destination.mkdir(mode=0o700, exist_ok=False)
    for name, target in FILES.items():
        data = (HERE / name).read_text(encoding='utf-8')
        if name.endswith('.in'):
            data = (data.replace('__SUBNET_PREFIX__', prefix)
                    .replace('__OWNERSHIP_NAME__', ownership)
                    .replace('__DICTIONARY__', dictionary))
            if re.search(r'__[A-Z_]+__', data):
                raise ValueError(f'unresolved variable in {name}')
        out = destination / target
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(data, encoding='utf-8')
        # Both operational scripts require an explicit operator decision to install.
        out.chmod(0o600 if target.startswith('usr/') else 0o644)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('destination', type=Path)
    parser.add_argument('--subnet', required=True)
    parser.add_argument('--ownership', required=True)
    parser.add_argument('--dictionary', required=True)
    args = parser.parse_args()
    render(args.subnet, args.ownership, args.dictionary, args.destination)
