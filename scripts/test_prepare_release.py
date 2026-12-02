"""Exercise release preparation against real, isolated Git histories."""

import importlib.util
import os
import subprocess
from pathlib import Path
import tempfile
import tomllib
import unittest

SCRIPT = Path(__file__).with_name('prepare-release.py').resolve()
spec = importlib.util.spec_from_file_location('prepare_release', SCRIPT)
release = importlib.util.module_from_spec(spec)
spec.loader.exec_module(release)


class ReleaseTest(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.previous = Path.cwd()
        os.chdir(self.directory.name)
        self.addCleanup(self.restore)
        release.git('init', '--quiet')
        # Fixture identities only; never modify the caller's repository/config.
        release.git('config', 'user.name', 'Release Test')
        release.git('config', 'user.email', 'release-test@example.invalid')
        self.write_version('0.19.0')
        self.commit()

    def restore(self):
        os.chdir(self.previous)
        self.directory.cleanup()

    def write_version(self, value):
        Path('Cargo.toml').write_text(
            f'[package]\nname = "nxf"\nversion = "{value}"\n')
        Path('Cargo.lock').write_text(
            'version = 4\n\n[[package]]\nname = "dependency"\n'
            'version = "1.2.3"\n\n[[package]]\nname = "nxf"\n'
            f'version = "{value}"\n')

    def commit(self):
        release.git('add', '.')
        release.git('commit', '--quiet', '--allow-empty', '-m', 'Source change')
        return release.git('rev-parse', 'HEAD')

    def test_first_release_and_retry(self):
        source = release.git('rev-parse', 'HEAD')
        self.assertEqual(release.prepare(), ('v0.19.0', source))
        self.assertEqual(release.prepare(), ('v0.19.0', source))

    def test_patch_and_retry_from_original_source(self):
        release.git('tag', 'v0.19.0')
        source = self.commit()
        tag, commit = release.prepare()
        self.assertEqual(tag, 'v0.19.1')
        self.assertEqual(release.git('rev-parse', 'HEAD^'), source)
        self.assertEqual(tomllib.loads(Path('Cargo.toml').read_text())['package']['version'],
                         '0.19.1')
        packages = tomllib.loads(Path('Cargo.lock').read_text())['package']
        self.assertEqual([p['version'] for p in packages], ['1.2.3', '0.19.1'])
        release.git('checkout', '--quiet', source)
        self.assertEqual(release.prepare(), (tag, commit))
        self.assertEqual(release.git('tag', '--list').splitlines(), ['v0.19.0', 'v0.19.1'])

    def test_explicit_minor_version(self):
        release.git('tag', 'v0.19.0')
        self.write_version('0.20.0')
        source = self.commit()
        self.assertEqual(release.prepare(), ('v0.20.0', source))

    def test_numeric_tag_order_and_stale_manifest(self):
        release.git('tag', 'v0.19.9')
        release.git('tag', 'v0.19.10')
        self.commit()
        self.assertEqual(release.prepare()[0], 'v0.19.11')

    def test_push_outputs_and_clean_checkout_guard(self):
        release.git('tag', 'v0.19.0')
        source = self.commit()
        with tempfile.TemporaryDirectory() as external:
            remote = str(Path(external) / 'remote.git')
            release.git('init', '--bare', '--quiet', remote)
            release.git('remote', 'add', 'origin', remote)
            output = Path(external) / 'output'
            env = dict(os.environ, GITHUB_OUTPUT=str(output),
                       GIT_AUTHOR_NAME='github-actions[bot]',
                       GIT_AUTHOR_EMAIL='41898282+github-actions[bot]@users.noreply.github.com',
                       GIT_COMMITTER_NAME='github-actions[bot]',
                       GIT_COMMITTER_EMAIL='41898282+github-actions[bot]@users.noreply.github.com')
            subprocess.run(['python3', str(SCRIPT)], env=env, check=True,
                           capture_output=True)
            values = dict(line.split('=', 1) for line in output.read_text().splitlines())
            self.assertEqual(values['tag'], 'v0.19.1')
            self.assertEqual(release.git('show', '-s', '--format=%an|%ae|%cn|%ce',
                                         values['commit']),
                             'github-actions[bot]|41898282+github-actions[bot]@users.noreply.github.com|'
                             'github-actions[bot]|41898282+github-actions[bot]@users.noreply.github.com')
            self.assertIn(values['commit'], release.git('ls-remote', 'origin', 'refs/tags/v0.19.1'))
            release.git('checkout', '--quiet', source)
            subprocess.run(['python3', str(SCRIPT)], env=env, check=True,
                           capture_output=True)
            self.assertEqual(output.read_text().count('tag=v0.19.1'), 2)
            Path('uncommitted').touch()
            result = subprocess.run(['python3', str(SCRIPT)], env=env,
                                    capture_output=True, text=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn('clean checkout', result.stderr)

    def test_reject_prerelease(self):
        self.write_version('0.20.0-rc.1')
        self.commit()
        with self.assertRaises(ValueError):
            release.prepare()


if __name__ == '__main__':
    unittest.main()
