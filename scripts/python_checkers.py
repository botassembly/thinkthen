#!/usr/bin/env python3
"""The Python checkers' environment, stated once. Python's check runs in it; gate preparation
warms it and exposes its Ruff, which Swift's check also runs.

Usage: python3 scripts/python_checkers.py [UV_RUN_OPTION...] -- COMMAND [ARGUMENT...]
"""
import os
import sys

OPTIONS = ('--no-project', '--python', '3.10',
           '--with', 'maturin>=1.5,<2', '--with', 'pytest>=8,<9',
           '--with', 'ruff>=0.11,<1', '--with', 'mypy>=1.19,<2',
           '--with', 'pandas>=2.2', '--with', 'pandas-stubs', '--with', 'polars>=1.0')

if __name__ == '__main__':
    if '--' not in sys.argv[1:]:
        print(__doc__, file=sys.stderr)
        raise SystemExit(2)
    split = sys.argv.index('--', 1)
    os.execvp('uv', ['uv', 'run', *sys.argv[1:split], *OPTIONS, *sys.argv[split:]])
