"""Select a pinned Cargo source checker from ThinkThen's own tools folder.

A shared machine may carry another team's copy of the same checker at another
version on its path; preparation never upgrades or replaces it, and the gate
never runs it.
"""
import os
from pathlib import Path
import subprocess
import tomllib

from runtime_floors import FLOORS

ROOT = Path(__file__).resolve().parent.parent
TOOLS = Path.home() / '.local/share/thinkthen-build-tools'


def version(name):
    return tomllib.loads((ROOT / 'Cargo.toml').read_text())['workspace']['metadata']['supply-chain'][name]


def prefix(name):
    """The install root of NAME's pinned copy on this host or in the floor image."""
    if os.environ.get('THINKTHEN_FLOOR_BUILD') == '1':
        channel = tomllib.loads((ROOT / 'rust-toolchain.toml').read_text())['toolchain']['channel']
        return TOOLS / name / f'{version(name)}-glibc{FLOORS["linux"]["glibc"]}-rust{channel}' / 'installed'
    return TOOLS / 'source-checkers' / name / version(name)


def command(name, *, prepare):
    """The pinned checker's path; preparation installs it there when it is missing."""
    tool = prefix(name) / 'bin' / name
    if not tool.is_file():
        if not prepare:
            raise SystemExit(f'{name}: prepare the pinned checker at {tool}')
        subprocess.run(['cargo', 'install', '--locked', '--version', version(name),
                        '--root', str(prefix(name)), name], check=True)
    # A copy left by another install at this path is never run as the pin.
    reported = subprocess.check_output([str(tool), '--version'], text=True).split()
    if reported[-1:] != [version(name)]:
        raise SystemExit(f'{name}: {tool} reports {" ".join(reported)}, not the pinned {version(name)}; '
                         f'remove {prefix(name)} and prepare again')
    return str(tool)
