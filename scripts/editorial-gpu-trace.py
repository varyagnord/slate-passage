"""Offline gate for canary traces. No SSH, no model control and no live routing.
Each JSON line records a state after a transition, never prompts or API tokens.
"""
import json
import sys
import unittest

PHASES = {
    'healthy': {'drain'},
    'drain': {'isolated', 'restore'},
    'isolated': {'draw', 'restore'},
    'draw': {'restore'},
    'restore': {'probe', 'quarantine'},
    'quarantine': {'restore'},
    'probe': {'healthy', 'quarantine'},
}


def verify(rows):
    last = None
    cycles = 0
    epoch = 0
    for number, row in enumerate(rows, 1):
        phase = row['phase']

        def require(condition, reason):
            if not condition:
                raise ValueError(f'line {number}: {reason}')

        require(phase in PHASES and (phase == 'healthy' if last is None else phase in PHASES[last]),
                'invalid transition')
        if phase == 'drain':
            require(row['epoch'] > epoch, 'old lease')
            epoch = row['epoch']
        elif last is not None:
            require(row['epoch'] == epoch, 'lease changed within cycle')
        require(row['lost'] == 0 and row['duplicates'] == 0, 'request loss or duplication')
        require(row['gpu1_ok'] is True, 'backup route unavailable')
        if phase != 'healthy':
            require(row['gateway0'] is False and row['consultant0'] is False, 'traffic admitted too early')
        if phase in ('isolated', 'draw'):
            require(row['inflight0'] == 0 and row['queue0'] == 0, 'slot still in use')
            require(row['lease_valid'] is True and row['all_routes_ack'] is True, 'unconfirmed drain')
        if phase == 'draw':
            require(row['qwen0'] is False and row['picture0'] is True, 'model conflict')
            require(row['swap_delta'] == 0, 'swap during rendering')
        else:
            require(row['picture0'] is False, 'renderer still resident')
        if phase in ('healthy', 'probe'):
            require(row['qwen0'] is True and row['embed0'] is True, 'incomplete recovery')
        if phase == 'healthy':
            require(row['gateway0'] is True and row['consultant0'] is True, 'route not restored')
            if last:
                require(probed, 'canary tests missing')
                cycles += 1
        probed = phase == 'probe' and all(row[x] is True for x in ('stream', 'tools', 'kv', 'embed', 'consultant'))
        last = phase
    if not cycles or last != 'healthy':
        raise ValueError('incomplete recovery')
    return cycles


class Contract(unittest.TestCase):
    def trace(self, path='healthy drain isolated draw restore probe healthy'):
        for i, phase in enumerate(path.split()):
            yield dict(phase=phase, epoch=int(i>0), lost=0, duplicates=0, gpu1_ok=True,
                       gateway0=phase=='healthy', consultant0=phase=='healthy', inflight0=0,
                       queue0=0, lease_valid=True, all_routes_ack=True, qwen0=phase!='draw',
                       picture0=phase=='draw', swap_delta=0, embed0=True, stream=True,
                       tools=True, kv=True, embed=True, consultant=True)

    def test_normal(self):
        self.assertEqual(verify(self.trace()), 1)

    def test_recovery(self):
        for path in ('healthy drain restore probe healthy',
                     'healthy drain isolated restore quarantine restore probe healthy'):
            self.assertEqual(verify(self.trace(path)), 1)

    def test_prohibited(self):
        for idx, key, bad in [(1,'epoch',0),(2,'inflight0',1),(3,'qwen0',True),
                              (3,'lease_valid',False),(3,'gpu1_ok',False),(3,'all_routes_ack',False),
                              (3,'swap_delta',2),(4,'gateway0',True),(4,'picture0',True),
                              (5,'consultant',False),(5,'tools',False),(5,'embed',False),
                              (6,'duplicates',1),(6,'lost',1),(6,'embed0',False)]:
            with self.subTest(key=key):
                rows=list(self.trace())
                rows[idx][key]=bad
                with self.assertRaises(ValueError):
                    verify(rows)
        with self.assertRaises(ValueError):
            verify(list(self.trace())[:-1])


if __name__ == '__main__':
    if sys.argv[1:] == ['--verify']:
        print('Complete recoveries:', verify(json.loads(line) for line in sys.stdin))
    else:
        unittest.main()
