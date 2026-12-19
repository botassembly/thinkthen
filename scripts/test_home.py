#!/usr/bin/env python3
"""Run a command whose configuration, state, data and cache folders are fresh and hold no ThinkThen files.

Usage: test_home.py [--broken-outside] COMMAND [ARG ...]

Tests must not read the developer's configuration file
(~/.config/thinkthen/config.json), freeze-lock state (~/.local/state/thinkthen),
installed routine packs (~/.local/share/thinkthen) or loader cache
(~/.cache/thinkthen), or their results depend on the machine. Every
gate stage runs through this (scripts/gate-stage); run a lone test the same way,
such as `scripts/test_home.py cargo test -p thinkthen --test thinkthen decide::`.

The command gets XDG_CONFIG_HOME, XDG_STATE_HOME, XDG_DATA_HOME and
XDG_CACHE_HOME set to new folders in a new temporary folder. Each new folder
links to every entry of the real one except the `thinkthen` folder the library
and the language loaders use, so git, Go, uv and the other tools keep their
settings and caches, and a test that writes ThinkThen files writes them in the
new folder. HOME stays as it is: the build scripts find their tools under it
and hand it to containers by path. A test harness that gives a child process
its own environment passes these four variables on, or sets its own
(scripts/test-home-test checks the lists). A bare `cargo test` reads them under
target/test-home when they are unset (.cargo/config.toml). The temporary folder
is deleted when the command ends.

--broken-outside is the proof that nothing reads past these folders. It runs the
command with HOME set to a new home, under target/, that links to every entry of the real one,
holding instead a broken configuration file, a freeze-lock state file, a data
folder file and a loader cache file:
`scripts/test_home.py --broken-outside scripts/interface-source-gate` must pass.
"""
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
from contextlib import contextmanager

# The folder name the library (crates/thinkthen/src/config.rs) and the language
# loaders' native caches use under the configuration, state and cache folders.
NAME = 'thinkthen'
# Each variable a test reads ThinkThen files through, and its folder under HOME.
FOLDERS = {
    'XDG_CONFIG_HOME': '.config',
    'XDG_STATE_HOME': '.local/state',
    'XDG_CACHE_HOME': '.cache',
    'XDG_DATA_HOME': '.local/share',
}
BROKEN = {
    '.config/thinkthen/config.json': '{ "backend": ',
    '.local/state/thinkthen/frozen': 'not a folder\n',
    '.local/share/thinkthen': 'not a folder\n',
    '.cache/thinkthen': 'not a folder\n',
    'Library/Caches/thinkthen': 'not a folder\n',
}


def link_entries(origin, destination, skip=()):
    """Make destination a new folder that links to each entry of origin but NAME and skip."""
    destination.mkdir(mode=0o700, parents=True, exist_ok=True)
    try:
        entries = sorted(origin.iterdir()) if origin.is_dir() else []
    except OSError:
        entries = []
    for entry in entries:
        # casefold: a ThinkThen folder on a case-insensitive disk answers to any case.
        if entry.name.casefold() != NAME and entry.name not in skip:
            # One hop to the real entry, so a container that mounts it can follow the link.
            (destination / entry.name).symlink_to(entry.resolve())


def real_folder(variable, home):
    moved = os.environ.get(variable)
    return Path(moved) if moved and Path(moved).is_absolute() else home / FOLDERS[variable]


@contextmanager
def scratch(parent=None):
    folder = Path(tempfile.mkdtemp(prefix='thinkthen-home-', dir=parent)).resolve()
    try:
        yield folder
    finally:
        # Links are removed, never followed.
        shutil.rmtree(folder, ignore_errors=True)


@contextmanager
def fresh_home():
    """The environment for a command whose ThinkThen folders are new; they are deleted afterwards."""
    home = Path(os.environ.get('HOME') or Path.home())
    with scratch() as root:
        environment = dict(os.environ)
        for variable, folder in FOLDERS.items():
            link_entries(real_folder(variable, home), root / folder)
            environment[variable] = str(root / folder)
        yield environment


@contextmanager
def broken_outside():
    """The environment for a command whose HOME holds broken ThinkThen files."""
    real = Path(os.environ.get('HOME') or Path.home())
    # Release preparation refuses a HOME in temporary storage (scripts/release_home.py).
    parent = Path(__file__).resolve().parent.parent / 'target'
    parent.mkdir(exist_ok=True)
    with scratch(parent) as home:
        # Folders rebuilt entry by entry, so ThinkThen's entries can be replaced.
        rebuilt = {'.local': ('state', 'share'), 'Library': ('Caches',)}
        link_entries(real, home, skip={'.config', '.cache', *rebuilt})
        for folder, children in rebuilt.items():
            if folder == '.local' or (real / folder).is_dir():
                link_entries(real / folder, home / folder, skip=children)
        for variable, folder in FOLDERS.items():
            link_entries(real_folder(variable, real), home / folder)
        if (real / 'Library/Caches').is_dir():
            link_entries(real / 'Library/Caches', home / 'Library/Caches')
        for path, text in BROKEN.items():
            if path.startswith('.') or (home / path).parent.is_dir():
                (home / path).parent.mkdir(parents=True, exist_ok=True)
                (home / path).write_text(text)
        environment = {name: value for name, value in os.environ.items() if name not in FOLDERS}
        environment['HOME'] = str(home)
        yield environment


def main(argv):
    broken = argv[:1] == ['--broken-outside']
    command = argv[1:] if broken else argv
    if not command or command[0].startswith('-'):
        print(__doc__, file=sys.stderr)
        raise SystemExit(2)
    with (broken_outside() if broken else fresh_home()) as environment:
        process = subprocess.Popen(command, env=environment)

        def forward(number, _frame):
            process.send_signal(number)

        for number in (signal.SIGHUP, signal.SIGINT, signal.SIGTERM):
            signal.signal(number, forward)
        status = process.wait()
    raise SystemExit(128 - status if status < 0 else status)


if __name__ == '__main__':
    main(sys.argv[1:])
