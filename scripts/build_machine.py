"""List every tool the all-language check needs, and which are missing here.

Run through scripts/build-machine check, which selects the prepared tools first.
"""
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import tomllib

from csharp_dependencies import sdk_version
from release_host_tools import HOST_PINS
from release_images import TAGS
from release_prepare_common import ROOT, TOOLS, PINS
import release_go
import source_checkers

MAC = platform.system() == 'Darwin'
TARGET = {('Darwin', 'arm64'): 'macos-arm64', ('Linux', 'x86_64'): 'linux-x86_64',
          ('Linux', 'aarch64'): 'linux-arm64'}.get((platform.system(), platform.machine()))
PREPARE = 'scripts/build-machine prepare'
HOST = f'scripts/release-workflow prepare {TARGET}'


def pinned(path, pattern):
    return re.search(pattern, (ROOT / path).read_text())[1]


def output(*command):
    try:
        return subprocess.run(command, capture_output=True, text=True, check=True).stdout
    except (OSError, subprocess.CalledProcessError):
        return ''


def file(path):
    return lambda: str(path) if Path(path).exists() else ''


def command(name):
    return lambda: shutil.which(name) or ''


def version(found, wanted):
    """Found when the version a probe reports is the pinned one."""
    return lambda: wanted.strip() if wanted in found() else ''


def at_least(found, minimum):
    def probe():
        text = re.search(r'[0-9]+(\.[0-9]+)+', found())
        numbers = lambda value: tuple(map(int, value.split('.')))
        return text[0] if text and numbers(text[0]) >= numbers(minimum) else ''
    return probe


def image(tag):
    return lambda: tag if output('docker', 'image', 'inspect', tag, '--format', '{{.Id}}') else ''


def tools():
    """Each row: name, version needed, probe, command that restores it."""
    prefix = Path(os.environ['THINKTHEN_RUNTIME_PREFIX'])
    jansson = Path(os.environ['THINKTHEN_JANSSON_ROOT'])
    sqlite = Path(os.environ['THINKTHEN_SQLITE_ROOT'])
    rust = tomllib.loads((ROOT / 'rust-toolchain.toml').read_text())['toolchain']['channel']
    duckdb = PINS['duckdb']
    zig = pinned('sdk/zig/build.zig.zon', r'minimum_zig_version = "([^"]+)"')
    gitleaks = pinned('scripts/secrets', r'gitleaks/([0-9.]+)/')
    jdk = pinned('scripts/jvm-prepare', r'java_folder=jdk-([0-9.]+)\+')
    maven = pinned('scripts/jvm-prepare', r'apache-maven-([0-9.]+)/bin/mvn')
    steep = pinned('scripts/ruby-dev-prepare', r'steep --version ([0-9.]+)')
    jansson_version = pinned('scripts/floors/prepare-macos' if MAC else 'scripts/floors/prepare-linux',
                             r'jansson/archive/refs/tags/v([0-9.]+)\.tar')
    sqlites = re.findall(r"^\s*(?:for release in )?'([0-9.]+) [0-9]{4} ", (ROOT / 'scripts/sqlite-prepare').read_text(), re.M)
    jsonlite = pinned('scripts/floors/prepare-macos' if MAC else 'scripts/floors/prepare-linux', r'jsonlite_([0-9.]+)\.tar')
    nlohmann = pinned('scripts/cpp-prepare', r'nlohmann-json/([0-9.]+)')
    rows = [
        ('git', 'any', command('git'), 'the system package manager'),
        ('curl', 'any', command('curl'), 'the system package manager'),
        ('rustup', 'any', command('rustup'), 'https://rustup.rs'),
        ('Rust toolchain', rust, version(lambda: output('rustup', 'toolchain', 'list'), rust), HOST),
        ('uv', PINS['uv'], command('uv'), HOST),
        ('Python', '3.10', version(lambda: output('uv', 'python', 'find', '--offline', '3.10'), '3.10'), HOST),
        ('Python', '3.13', version(lambda: output('uv', 'python', 'find', '--offline', '3.13'), '3.13'), HOST),
        *[(name, 'any', command(name), HOST) for name in ('cc', 'make', 'cmake', 'pkg-config', 'zsh')],
        ('Node', HOST_PINS['node'], version(lambda: output('node', '--version'), 'v' + HOST_PINS['node']), HOST),
        ('Ruby', '3.3 or later', at_least(lambda: output('ruby', '-e', 'print RUBY_VERSION'), '3.3'), HOST),
        ('Go', HOST_PINS['go'], version(lambda: output(release_go.command(), 'version'), 'go' + HOST_PINS['go'] + ' '), HOST),
        *[(name, source_checkers.version(name), file(source_checkers.prefix(name) / 'bin' / name), 'scripts/qualification-gate-prepare')
          for name in ('cargo-deny', 'cargo-machete')],
        ('gitleaks', gitleaks, file(TOOLS / 'gitleaks' / gitleaks / 'gitleaks'), 'scripts/qualification-gate-prepare'),
        ('JDK', jdk, file(Path(os.environ['JAVA_HOME']) / 'bin/java'), 'scripts/jvm-prepare'),
        ('Maven', maven, file(TOOLS / f'jvm/apache-maven-{maven}/bin/mvn'), 'scripts/jvm-prepare'),
        ('.NET SDK', sdk_version(), file(TOOLS / 'dotnet10/sdk' / sdk_version()), 'scripts/csharp-prepare'),
        ('Ruby steep', steep, file(TOOLS / f'ruby/dev/gems/steep-{steep}'), 'scripts/ruby-dev-prepare'),
        ('Zig', zig, file(TOOLS / 'zig' / zig / 'zig'), HOST),
        ('C JSON library jansson', jansson_version, file(jansson / 'lib/pkgconfig/jansson.pc'), HOST),
        *[('SQLite', release, file(sqlite / f'sqlite-{release}/libsqlite3.a'), 'scripts/sqlite-prepare --refresh')
          for release in sqlites],
        ('R package jsonlite', jsonlite, file(prefix / 'r-frames/library/jsonlite/DESCRIPTION'), HOST),
        ('C++ JSON library nlohmann_json', nlohmann,
         file(TOOLS / f'nlohmann-json/{nlohmann}/share/cmake/nlohmann_json/nlohmann_jsonConfig.cmake'), 'scripts/cpp-prepare'),
        ('DuckDB sources', duckdb, file(TOOLS / 'duckdb' / duckdb / 'python-wheel'), 'scripts/duckdb-prepare'),
        ('DuckDB community checkout', duckdb,
         lambda: duckdb if subprocess.run([sys.executable, ROOT / 'databases/duckdb/community-prepare.py', '--check', duckdb],
                                         capture_output=True).returncode == 0 else '',
         'scripts/duckdb-prepare --community ' + duckdb),
    ]
    if MAC:
        swift = pinned('sdk/swift/Package.swift', r'swift-tools-version:\s*([0-9.]+)')
        rows += [
            ('Xcode command line tools', 'any', lambda: output('xcrun', '--show-sdk-path').strip(), 'xcode-select --install'),
            ('R', pinned('scripts/floors/prepare-macos', r'/R-([0-9.]+)-arm64\.pkg'), file(prefix / 'bin/Rscript'), HOST),
            ('C++ compiler', 'LLVM ' + PINS['macos_llvm'], file(TOOLS / 'macos-cpp/bin/c++'), HOST),
            ('Swift', swift + ' or later', at_least(lambda: output('swift', '--version').split('Swift version', 1)[-1], swift), HOST),
            ('DuckDB static library', duckdb, file(prefix / 'duckdb/static/libduckdb_static.a'), HOST),
        ]
    else:
        postgres = pinned('scripts/postgres-prepare', r'-t (thinkthen-postgres-build:[0-9.]+)')
        swift = pinned('scripts/floors/prepare-swift', r'\$tools/swift/([^"/]+)/usr/bin/swift')
        rows += [
            ('Docker', 'any', lambda: output('docker', 'info', '--format', '{{.ServerVersion}}').strip(),
             'install Docker and add this user to the docker group'),
            ('Swift toolchain', swift, file(TOOLS / 'swift' / swift / 'usr/bin/swift'), HOST),
            *[(name + ' image', tag.split(':')[1], image(tag), HOST) for name, tag in TAGS.items()],
            ('postgres image', postgres.split(':')[1], image(postgres), 'scripts/postgres-prepare'),
        ]
    return rows


def main():
    if TARGET is None:
        sys.exit('build-machine: the all-language check runs on macOS arm64 or Linux x86_64 and arm64')
    missing = 0
    for name, wanted, probe, restore in tools():
        found = probe()
        missing += not found
        state = 'found ' + found if found else 'MISSING; restore with ' + restore
        print(f'{name} {wanted}: {state}', flush=True)
    if missing:
        sys.exit(f'build-machine: {missing} missing; run {PREPARE} to restore them all')
    print('build-machine: every tool the all-language check needs is here')


if __name__ == '__main__':
    main()
