"""Prepare Rust through a local mirror containing only hash-pinned archives."""
import hashlib
import os
import platform
import subprocess
import tomllib
from urllib.parse import urlparse

from native_platform import current
from release_prepare_common import ROOT, TOOLS, fetch, prepared, run


def prepare(target=None):
    config = tomllib.loads((ROOT / 'rust-toolchain.toml').read_text())['toolchain']
    channel = config['channel']
    host = 'x86_64-pc-windows-msvc' if platform.system() == 'Windows' else current()['rust']
    execute = run if platform.system() == 'Windows' else prepared
    installed = execute('rustup', 'toolchain', 'list', capture_output=True, text=True).stdout
    installed = channel + '-' + host in installed.split()
    needed = ['cargo-' + host, 'rustc-' + host, 'rust-std-' + host]
    needed += [name.removesuffix('-preview') + '-' + host for name in config['components']]
    if target: needed.append('rust-std-' + target)

    def missing_components():
        components = execute('rustup', 'component', 'list', '--installed', '--toolchain', channel,
                              capture_output=True, text=True).stdout.splitlines()
        return [name for name in needed if name not in components]

    if installed:
        try:
            if not missing_components(): return
            # Other builds on a shared machine may be using this toolchain: add, never reinstall.
            execute('rustup', 'component', 'add', '--toolchain', channel, *config['components'])
            if target: execute('rustup', 'target', 'add', '--toolchain', channel, target)
            if not missing_components(): return
        except subprocess.CalledProcessError:
            pass  # The failed query is logged; repair only this selected pin below.
    mirror = TOOLS / 'rust-dist'
    url = f'https://static.rust-lang.org/dist/channel-rust-{channel}.toml'
    manifest = fetch(url, mirror / urlparse(url).path.lstrip('/'))
    manifest.with_name(manifest.name + '.sha256').write_text(hashlib.sha256(manifest.read_bytes()).hexdigest() + '  ' + manifest.name + '\n')
    metadata = tomllib.loads(manifest.read_text())
    packages = [(name, host) for name in ('cargo', 'rustc', 'rust-std', 'clippy-preview', 'rustfmt-preview', 'llvm-tools-preview')]
    if target: packages.append(('rust-std', target))
    for name, target_platform in packages:
        archive = metadata['pkg'][name]['target'][target_platform]['xz_url']
        fetch(archive, mirror / urlparse(archive).path.lstrip('/'))
    env = dict(os.environ, RUSTUP_DIST_SERVER=mirror.as_uri())
    args = ['rustup', 'toolchain', 'install', channel, '--profile', 'minimal', '--no-self-update']
    for component in config['components']: args += ['--component', component]
    if target: args += ['--target', target]
    if installed:
        execute('rustup', 'toolchain', 'uninstall', channel)
    execute(*args, env=env)
    missing = missing_components()
    if missing:
        raise ValueError('pinned Rust toolchain is missing required components: ' + ', '.join(missing))
