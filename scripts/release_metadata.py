"""Check, or with --set write, every file that names the release against Cargo.toml's version."""
import argparse
import json
from pathlib import Path
import re
import subprocess
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parent.parent


def version(root=ROOT):
    return tomllib.loads((root / 'Cargo.toml').read_text())['workspace']['package']['version']


VERSION = r'([0-9]+\.[0-9]+\.[0-9]+)'
# Files outside Cargo.toml's package section that name the release, and where: each
# pattern's one group is the version. `--set` writes each one; check() reads each one.
HEADER = 'crates/thinkthen-ffi/include/thinkthen.h'
FIXED = {
    'sdk/python/pyproject.toml': r'(?m)^version = "' + VERSION,
    'sdk/typescript/package.json': r'\A\{\n  "name": "thinkthen",\n  "version": "' + VERSION,
    'sdk/typescript/package-lock.json': r'(?m)^ {2}(?: {4})?"name": "thinkthen",\n *"version": "' + VERSION,
    'sdk/ruby/lib/thinkthen/version.rb': r'(?m)^\s*VERSION = "' + VERSION,
    'sdk/r/DESCRIPTION': r'(?m)^Version: ' + VERSION + '$',
    'sdk/zig/build.zig.zon': r'(?m)^\s*\.version = "' + VERSION,
    'extensions/postgres/thinkthen.control': r"(?m)^default_version = '" + VERSION,
    'schemas/contract.json': r'"package_version": "' + VERSION,
    HEADER: r'#define THINKTHEN_VERSION "' + VERSION,
}
JAVA = r'<groupId>io\.github\.botassembly</groupId><artifactId>[^<]+</artifactId><version>' + VERSION
# A release named in text a reader copies: a tag, an archive, a Go module, a Swift or C#
# package line, or the program's own version line.
NAMED = r'(?:[/"@ ]v|thinkthen-[a-z]+-|thinkthen |exact: "|<Version>|Include="Botassembly\.ThinkThen" Version=")' + VERSION
TEXT = ['docs/surfaces/zig.md', 'sdk/c/README.md', 'sdk/cpp/README.md', 'sdk/go/README.md', 'sdk/zig/README.md',
        'site/examples/lang-csharp/run.sh', 'site/examples/lang-go/build-only', 'site/examples/lang-go/go.mod',
        'site/examples/lang-go/run.sh', 'site/examples/lang-swift/Package.swift', 'site/examples/man-page/output.txt',
        'site/examples/sdk-go-failure/build-only', 'site/examples/sdk-go-failure/go.mod',
        'site/examples/version/output.txt']
# The C++ inline namespace names the major and minor version.
NAMESPACE = r'inline namespace (v[0-9]+_[0-9]+) \{'
# The C header also names each part of the release, as the part's position in X.Y.Z.
PARTS = {f'#define THINKTHEN_VERSION_{part} ([0-9]+)u': at for at, part in enumerate(('MAJOR', 'MINOR', 'PATCH'))}


def stated(root=ROOT):
    """Return (file, pattern) for every place beside Cargo.toml that names the release."""
    workspace = tomllib.loads((root / 'Cargo.toml').read_text())['workspace']
    members = '|'.join(tomllib.loads((root / member / 'Cargo.toml').read_text())['package']['name']
                       for member in workspace['members'])
    places = [('Cargo.toml', r'(?m)^version = "' + VERSION),
              ('Cargo.toml', r'thinkthen = \{ path = "crates/thinkthen", version = "' + VERSION),
              ('Cargo.lock', r'name = "(?:' + members + ')"\nversion = "' + VERSION),
              ('fuzz/Cargo.lock', r'name = "thinkthen"\nversion = "' + VERSION),
              *FIXED.items(), *((HEADER, part) for part in PARTS), *((name, NAMED) for name in TEXT)]
    tracked = subprocess.check_output(['git', 'ls-files', 'sdk', 'site/examples'], cwd=root, text=True).split()
    for name in tracked:
        if name.endswith('pom.xml'):
            places.append((name, JAVA))
        elif name.endswith('.csproj') and re.search(NAMED, (root / name).read_text()):
            places.append((name, NAMED))
        elif name.startswith('sdk/cpp/include/') and re.search(NAMESPACE, (root / name).read_text()):
            places.append((name, NAMESPACE))
    return places


def written(pattern, release):
    """The text PATTERN's group holds for RELEASE."""
    if pattern in PARTS:
        return release.split('.')[PARTS[pattern]]
    return 'v{}_{}'.format(*release.split('.')[:2]) if pattern == NAMESPACE else release


def set_version(release, root=ROOT):
    """Write RELEASE wherever the release is named, and name the PostgreSQL install script for it."""
    if not re.fullmatch(VERSION, release):
        raise ValueError(f'not a release version: {release}; give X.Y.Z')
    old = version(root)
    for name, pattern in stated(root):
        path = root / name
        value = written(pattern, release)
        path.write_text(re.sub(pattern, lambda found: found[0][:found.start(1) - found.start()] + value +
                               found[0][found.end(1) - found.start():], path.read_text()))
    sql = root / 'extensions/postgres'
    (sql / f'thinkthen--{old}.sql').rename(sql / f'thinkthen--{release}.sql')
    # The crate notices record the manifests they were read from; a version adds no crate.
    from release_notices import inputs
    (root / 'licenses/inputs.json').write_text(json.dumps(inputs(root), sort_keys=True, indent=2) + '\n')


def source_tags(tag):
    """Return the root and nested Go module tags for one release."""
    return tag, 'sdk/go/thinkthen/' + tag


def check(root=ROOT):
    expected = version(root)

    def equal(path, actual):
        if actual != expected:
            raise ValueError(f'{path}: package version {actual!r} differs from Cargo.toml {expected}')

    workspace = tomllib.loads((root / 'Cargo.toml').read_text())['workspace']
    for member in workspace['members']:
        path = root / member / 'Cargo.toml'
        data = tomllib.loads(path.read_text())
        declared = data['package']['version']
        equal(path.relative_to(root), expected if declared == {'workspace': True} else declared)
        for section in ('dependencies', 'build-dependencies'):
            for name, dependency in data.get(section, {}).items():
                if isinstance(dependency, dict) and dependency.get('workspace'):
                    dependency = workspace['dependencies'][name]
                if isinstance(dependency, dict) and 'path' in dependency:
                    if data['package'].get('publish') is not False or 'version' in dependency:
                        equal(f'{path.relative_to(root)} dependency {name}', dependency.get('version'))
    for name, pattern in stated(root):
        found = re.findall(pattern, (root / name).read_text())
        if not found:
            raise ValueError(f'{name}: names no release version')
        for actual in found:
            if actual != written(pattern, expected):
                raise ValueError(f'{name}: package version {actual!r} differs from Cargo.toml {expected}')
    # CMake derives PROJECT_VERSION from the workspace manifest during configuration.
    c_template = (root / 'sdk/c/cmake/thinkthen-c.pc.in').read_text()
    if re.search(r'^Version: (.+)$', c_template, re.MULTILINE)[1] != '@PROJECT_VERSION@':
        raise ValueError('C pkg-config version must use its configured workspace version')
    pg_sql = sorted(path.name for path in (root / 'extensions/postgres').glob('thinkthen--*.sql'))
    install_scripts = [name for name in pg_sql if re.fullmatch(r'thinkthen--' + VERSION + r'\.sql', name)]
    upgrade_scripts = [name for name in pg_sql if re.fullmatch(r'thinkthen--' + VERSION + r'--' + VERSION + r'\.sql', name)]
    if install_scripts != [f'thinkthen--{expected}.sql'] or len(install_scripts) + len(upgrade_scripts) != len(pg_sql):
        raise ValueError('PostgreSQL SQL filename differs from the release version')
    source_versions(root, expected)


def source_versions(root, expected):
    from runtime_floors import check_sources
    check_sources(root)
    for name in ('sdk/c/CMakeLists.txt', 'sdk/cpp/CMakeLists.txt', 'databases/duckdb/CMakeLists.txt'):
        text = (root / name).read_text()
        declaration = re.search(r'(?im)^project\(([^\n]+)\)', text)
        version_field = re.search(r'\bVERSION\s+("[^"]+"|\S+)', declaration[1])
        # DuckDB's host supplies its extension version; it declares no project version.
        if version_field is None:
            if name.startswith('sdk/'): raise ValueError(name + ': missing package version')
            continue
        # Let CMake evaluate the real version derivation, including Cargo.toml reads.
        with tempfile.TemporaryDirectory(prefix='thinkthen-cmake-version-') as temporary:
            script = Path(temporary) / 'version.cmake'
            script.write_text('set(CMAKE_CURRENT_SOURCE_DIR "${PACKAGE_SOURCE_DIR}")\n' +
                              text[:declaration.start()] + '\nfile(WRITE "${OUTPUT}" ' + version_field[1] + ')\n')
            output = Path(temporary) / 'version'
            subprocess.run(['cmake', '-DPACKAGE_SOURCE_DIR=' + str((root / name).parent),
                            '-DOUTPUT=' + str(output), '-P', str(script)], check=True, capture_output=True)
            if output.read_text() != expected:
                raise ValueError(name + ': CMake package version differs from Cargo.toml')
    name = 'scripts/sqlite-package'
    sqlite = re.search(r'sqlite="\$THINKTHEN_SQLITE_ROOT/sqlite-([0-9.]+)"', (root / name).read_text())
    prepared = re.search(r"for release in '([0-9.]+) ", (root / 'scripts/sqlite-prepare').read_text())
    if sqlite is None or sqlite[1] != prepared[1]:
        raise ValueError(name + ': SQLite package does not use the prepared runtime floor')
    name = 'databases/duckdb/community-versions.json'
    versions = json.loads((root / name).read_text())
    selected = json.loads((root / 'scripts/release-tools.json').read_text())['duckdb']
    if selected not in versions:
        raise ValueError(name + ': DuckDB package runtime has no community revision')
    for release, pins in versions.items():
        if not re.fullmatch(r'[0-9]+\.[0-9]+\.[0-9]+', release) or set(pins) != {'duckdb', 'extension-ci-tools'}:
            raise ValueError(name + ': invalid DuckDB version declaration')
        if any(not re.fullmatch(r'[0-9a-f]{40}', pin) for pin in pins.values()):
            raise ValueError(name + ': invalid upstream revision')
    indexed = subprocess.check_output(['git', 'ls-files', '--stage', 'duckdb', 'extension-ci-tools'], cwd=root, text=True)
    pins = {line.split('\t')[1]: line.split()[1] for line in indexed.splitlines()}
    if pins != versions[selected]:
        raise ValueError(name + ': DuckDB runtime revisions differ from source gitlinks')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--version', action='store_true', help='print the release version')
    parser.add_argument('--set', metavar='X.Y.Z', help='write the release version everywhere it is named')
    arguments = parser.parse_args()
    if arguments.version:
        print(version())
    elif arguments.set:
        set_version(arguments.set)
        check()
        print(f'release: package versions set to {arguments.set}')
    else:
        check()
        print('release: package versions agree with Cargo.toml')
