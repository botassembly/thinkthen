#!/usr/bin/env python3
"""Write the README a package ships: its guide, then its tracked README's tail.

Each guide is committed once, in docs/surfaces/. The README tracked in the package
folder is its title, one paragraph that says what the package is and links to the
guide, and then the tail: what only that package's README says. Every packaging step
calls package_readme(); `package_readme.py NAME FILE` writes it for CMake and shell.
"""
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parent.parent
# Package name: its tracked README and its guide.
PACKAGES = {
    'c': ('sdk/c/README.md', 'c'),
    'cpp': ('sdk/cpp/README.md', 'cpp'),
    'go': ('sdk/go/README.md', 'go'),
    'python': ('sdk/python/README.md', 'python'),
    'r': ('sdk/r/README.md', 'r'),
    'ruby': ('sdk/ruby/README.md', 'ruby'),
    'swift': ('sdk/swift/README.md', 'swift'),
    'typescript': ('sdk/typescript/README.md', 'typescript'),
    'rust': ('crates/thinkthen/README.md', 'rust'),
    'duckdb': ('databases/duckdb/README.md', 'duckdb'),
    'sqlite': ('extensions/sqlite/README.md', 'sqlite'),
    'postgres': ('extensions/postgres/README.md', 'postgresql'),
}


def package_readme(name, root=ROOT):
    readme, guide = PACKAGES[name]
    _title, _lead, tail = (root / readme).read_text(encoding='utf-8').split('\n\n', 2)
    return (root / 'docs/surfaces' / (guide + '.md')).read_text(encoding='utf-8').rstrip('\n') + '\n\n' + tail


if __name__ == '__main__':
    if len(sys.argv) != 3 or sys.argv[1] not in PACKAGES:
        raise SystemExit('usage: package_readme.py ' + '|'.join(PACKAGES) + ' FILE')
    Path(sys.argv[2]).write_text(package_readme(sys.argv[1]), encoding='utf-8')
