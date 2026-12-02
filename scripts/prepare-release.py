"""Prepare an idempotent release tag; run only in a clean CI checkout."""

import os
import re
import subprocess
import tomllib


def git(*args):
    return subprocess.check_output(['git', *args], text=True).strip()


def version(value):
    if not re.fullmatch(r'\d+\.\d+\.\d+', value):
        raise ValueError(f'Expected a stable major.minor.patch version, got {value!r}')
    return tuple(map(int, value.split('.')))


def prepare():
    source = git('rev-parse', 'HEAD')
    tags = git('tag', '--list', 'v*').splitlines()
    releases = {tag: version(tag[1:]) for tag in tags
                if re.fullmatch(r'v\d+\.\d+\.\d+', tag)}
    # A previous attempt may already have pushed the tag before packaging failed.
    for tag in sorted(releases, key=releases.get, reverse=True):
        commit = git('rev-parse', f'{tag}^{{commit}}')
        parents = git('show', '-s', '--format=%P', commit).split()
        message = git('show', '-s', '--format=%B', commit)
        if commit == source or (parents == [source] and
                                f'Release-Source: {source}' in message.splitlines()):
            return tag, commit

    with open('Cargo.toml', 'rb') as manifest:
        current = version(tomllib.load(manifest)['package']['version'])
    latest = max(releases.values(), default=(-1, -1, -1))
    selected = current if current > latest else (*latest[:2], latest[2] + 1)
    selected = '.'.join(map(str, selected))
    if version(selected) != current:
        # Change only nxf's version, never a dependency's version.
        for path, section in [('Cargo.toml', r'\[package\]'),
                              ('Cargo.lock', r'\[\[package\]\]\nname = "nxf"')]:
            with open(path) as file:
                text = file.read()
            text, count = re.subn(
                rf'({section}\n(?:(?!\[)[^\n]*\n)*?version = ")[^"]+(")',
                lambda match: match[1] + selected + match[2],
                text, count=1)
            if count != 1:
                raise ValueError(f'Could not update the package version in {path}')
            with open(path, 'w') as file:
                file.write(text)
        git('add', 'Cargo.toml', 'Cargo.lock')
        git('commit', '-m', f'Release v{selected}\n\nRelease-Source: {source}')
    tag = f'v{selected}'
    git('tag', tag)
    return tag, git('rev-parse', 'HEAD')


if __name__ == '__main__':
    if git('status', '--porcelain'):
        raise SystemExit('Release preparation requires a clean checkout')
    tag, commit = prepare()
    git('push', 'origin', f'refs/tags/{tag}')
    with open(os.environ['GITHUB_OUTPUT'], 'a') as output:
        output.write(f'tag={tag}\ncommit={commit}\n')
