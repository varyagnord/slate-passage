"""Offline release checks. No external repository, Docker daemon or SPB access."""
import os
from pathlib import Path
import runpy
import subprocess as sp
import tempfile
import unittest
from unittest.mock import patch

mod = runpy.run_path(str(Path(__file__).resolve().parents[2] / 'ops/spb/main_release.py'))
scope = mod['clean_main'].__globals__


class Main(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        home = Path(tmp.name)
        self.root = home / "repo"
        self.root.mkdir()
        self.out = home / 'snapshot'
        self.out.mkdir()
        self.remote = home / 'remote'
        self.cmd = lambda *a: sp.check_output(['git', '-c', 'user.name=QA',
            '-c', 'user.email=qa@example.invalid', '-c', 'commit.gpgsign=false',
            '-c', 'core.hooksPath=/dev/null', *a], cwd=self.root)
        self.cmd('init', '-q', '--initial-branch=main')
        self.cmd('init', '-q', '--bare', '--initial-branch=main', str(self.remote))
        self.cmd('remote','add','origin',str(self.remote))
        (self.root/'.gitignore').write_text('ignored\n')
        (self.root/'tracked').write_text('base')
        self.cmd('add','.')
        self.cmd('commit','-qm','base')
        self.cmd('push','-q','-u','origin','main')
        self.sha = self.cmd('rev-parse','HEAD').decode().strip()
        self.mock = patch.dict(scope,ROOT=self.root,ORIGINS={str(self.remote)})
        self.mock.start()
        self.addCleanup(self.mock.stop)

    def test_exact_snapshot(self):
        (self.root/'ignored').write_text('not a release input')
        sha = mod['clean_main']()
        self.assertEqual(sha,self.sha)
        out = mod['snapshot'](sha,self.out)
        self.assertEqual({p.name for p in out.iterdir()}, {'.gitignore','tracked'})
        self.assertEqual((out/'tracked').read_text(),'base')
        with self.assertRaisesRegex(ValueError, 'HEAD changed'):
            mod['clean_main']('0'*40)

    def test_private_umask_does_not_hide_assets(self):
        static = self.root/'static'/'editorial'
        static.mkdir(parents=True)
        (static/'cover.avif').write_bytes(b'fixture')
        self.cmd('add','static')
        self.cmd('commit','-qm','nested static assets')
        mask = os.umask(0o077)
        try:
            tree = mod['snapshot']('HEAD', self.out)
        finally:
            os.umask(mask)
        self.assertEqual(tree.stat().st_mode & 0o077, 0)
        for folder in (tree/'static', tree/'static'/'editorial'):
            self.assertEqual(folder.stat().st_mode & 0o777, 0o755)
        self.assertEqual((tree/'static/editorial/cover.avif').stat().st_mode & 0o777, 0o644)

    def test_other_branch(self):
        self.cmd('switch','-q','-c','wrong')
        with self.assertRaisesRegex(ValueError,'requires main'):
            mod['clean_main']()

    def test_untracked_staged_modified_unpushed(self):
        new = self.root/'new.sql'
        new.touch()
        with self.assertRaisesRegex(ValueError,'dirty'):
            mod['clean_main']()
        new.unlink()
        (self.root/'tracked').write_text('edited')
        with self.assertRaisesRegex(ValueError,'dirty'):
            mod['clean_main']()
        self.cmd('add','tracked')
        with self.assertRaisesRegex(ValueError,'dirty'):
            mod['clean_main']()
        self.cmd('commit','-qm','changed')
        with self.assertRaisesRegex(ValueError,'local origin/main'):
            mod['clean_main']()
        self.cmd('update-ref','refs/remotes/origin/main','HEAD')
        with self.assertRaisesRegex(ValueError,'GitHub main differs'):
            mod['clean_main']()

    def test_hidden_index(self):
        self.cmd('update-index','--assume-unchanged','tracked')
        with self.assertRaisesRegex(ValueError,'hidden index'):
            mod['clean_main']()

    def test_archive_omissions(self):
        (self.root/'.gitattributes').write_text('tracked export-ignore\n')
        self.cmd('add','.gitattributes')
        self.cmd('commit','-qm','omit')
        with self.assertRaisesRegex(ValueError,'missing'):
            mod['snapshot']('HEAD',self.out)

    def test_origin_and_skip_worktree(self):
        self.cmd('remote','set-url','origin','https://example.invalid/repo')
        with self.assertRaisesRegex(ValueError,'unexpected origin'):
            mod['clean_main']()
        self.cmd('remote','set-url','origin',str(self.remote))
        self.cmd('update-index','--skip-worktree','tracked')
        with self.assertRaisesRegex(ValueError,'hidden index'):
            mod['clean_main']()

    def test_live_requires_both_containers_and_current_revision(self):
        image = '1' * 64
        good = 'true ' + image
        labels = {mod['LABEL']: self.sha}
        rows = [good,good,image]
        def inspect(args,**kw):
            if args[0] == 'docker':
                return mod['json'].dumps(labels)
            self.assertEqual(args[0],'ssh')
            return '\n'.join(rows)
        with patch.dict(scope, clean_main=lambda:self.sha, docker_id=lambda tag:'sha256:'+image,
                        snapshot=lambda head, tmp:tmp, migrations=lambda f:{1:'a'},
                        check_database=lambda local,live:self.assertTrue(live)), \
                patch.object(sp,'check_output',side_effect=inspect):
            mod['verify_live'](image)
            for i in range(len(rows)):
                original = rows[i]
                rows[i] = 'stale'
                with self.assertRaisesRegex(ValueError,'running image mismatch'):
                    mod['verify_live'](image)
                rows[i] = original
            labels.clear()
            with self.assertRaisesRegex(ValueError,'incorrect revision'):
                mod['verify_live'](image)

    def test_database(self):
        check = mod['compare_migrations']
        check({1:'aa'},'1|t|aa',live=True)
        check({1:'aa',2:'bb'},'1|t|aa')
        for data in ['', '1|f|aa', '1|t|changed', '2|t|bb', '1|t|aa\n1|t|aa', '1|t|aa\n3|t|cc']:
            with self.subTest(data=data), self.assertRaises(ValueError):
                check({1:'aa',2:'bb'},data)
        with self.assertRaisesRegex(ValueError, 'unapplied'):
            check({1:'aa',2:'bb'},'1|t|aa',live=True)
        for name in ['001_first.sql','001_second.sql']:
            (self.out/name).touch()
        with self.assertRaisesRegex(ValueError,'duplicate'):
            mod['migrations'](self.out)

    def test_mislabeled_build(self):
        with patch.dict(scope, check_database=lambda x:None, migrations=lambda f:{1:'a'},
                        docker_id=lambda tag:'sha256:'+'1'*64):
            def fake_build(args,**kw):
                Path(args[args.index('--iidfile')+1]).write_text('sha256:'+'2'*64)
            original = sp.run
            def command(args,**kw):
                if args[0] == 'git':
                    return original(args,**kw)
                self.assertEqual(args[:2],['docker','build'])
                self.assertNotEqual(kw['cwd'],self.root)
                fake_build(args,**kw)
            with patch.object(sp,'run',side_effect=command), self.assertRaisesRegex(ValueError,'image differs'):
                mod['build']('miropencart:wrong')


if __name__ == '__main__':
    unittest.main()
