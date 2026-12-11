"""Check the Windows candidate's inventory and run its installed CLI and C stub cases."""
from production_native import check as production_native
from release_records import command_output, encode_records
import hashlib
import json
import os
import shutil
from pathlib import Path
import struct
import subprocess
import tempfile
import zipfile


def pe(data, *, dll):
    """Require a complete x86-64 PE32+ image of the requested kind."""
    production_native(data, "Windows PE image")
    assert len(data) >= 64 and data[:2] == b'MZ', 'not a Windows image'
    offset = struct.unpack_from('<I', data, 60)[0]
    assert offset + 26 <= len(data) and data[offset:offset + 4] == b'PE\0\0', 'incomplete PE header'
    machine = struct.unpack_from('<H', data, offset + 4)[0]
    flags = struct.unpack_from('<H', data, offset + 22)[0]
    assert machine == 0x8664 and struct.unpack_from('<H', data, offset + 24)[0] == 0x20b, 'not x86-64 PE32+'
    assert flags & 2 and bool(flags & 0x2000) == dll, 'wrong Windows image kind'


def inventory(folder):
    rows = (folder / 'SHA256SUMS').read_text().splitlines()
    expected = {}
    for row in rows:
        digest, name = row.split('  ', 1)
        assert name not in expected and not Path(name).is_absolute() and '..' not in Path(name).parts
        expected[name] = digest
    actual = {p.relative_to(folder).as_posix() for p in folder.rglob('*') if p.is_file() and p != folder / 'SHA256SUMS'}
    assert actual == set(expected), ('candidate inventory differs', actual ^ set(expected))
    for name, digest in expected.items():
        path = folder / name
        assert not path.is_symlink() and hashlib.sha256(path.read_bytes()).hexdigest() == digest, name
    build = json.loads((folder / 'build.json').read_text())
    assert build['platform'] == 'windows-x86_64'
    packages = build['packages']
    assert set(packages) == {'command', 'c', 'cpp', 'python', 'typescript', 'go', 'java', 'kotlin', 'csharp', 'r', 'ruby', 'zig', 'swift', 'duckdb', 'sqlite'}
    from release_notice_check import verify
    for surface, name in packages.items():
        assert name in actual, (surface, name)
        verify(folder / name)
    for jar in (folder / 'kotlin/dependencies').glob('thinkthen-java-*.jar'): verify(jar)
    with zipfile.ZipFile(folder / packages['command']) as archive:
        assert {p for p in archive.namelist() if 'THIRD-PARTY-NOTICES' not in p.split('/')} == {'thinkthen.exe', 'thinkthen.1', 'README.md', 'LICENSE'}
        pe(archive.read('thinkthen.exe'), dll=False)
        assert f'"thinkthen {build["version"]}"'.encode() in archive.read('thinkthen.1')
    with zipfile.ZipFile(folder / packages['c']) as archive:
        pe(archive.read('bin/thinkthen_ffi.dll'), dll=True)
    pe((folder / 'checks/c-consumer.exe').read_bytes(), dll=False)
    return build


def smoke(folder, *, core_only=False):
    if os.name != 'nt':
        raise RuntimeError('Windows execution qualification requires native Windows')
    folder = Path(folder).resolve()
    build = inventory(folder)
    with tempfile.TemporaryDirectory(prefix='thinkthen-windows-check-') as temporary:
        scratch = Path(temporary)
        for name in ('command', 'c'):
            with zipfile.ZipFile(folder / build['packages'][name]) as archive:
                archive.extractall(scratch / name)
        shutil.copy2(folder / 'checks/c-consumer.exe', scratch / 'c/bin/c-consumer.exe')
        env = {key: value for key, value in os.environ.items() if key in ('PATH', 'HOME', 'LANG', 'SYSTEMROOT', 'TEMP', 'TMP')}
        from release_windows_sdks import runtime_environment
        env = runtime_environment(scratch, env)
        def run(binary, *args, payload=None, code=0, stderr_empty=False):
            result = subprocess.run([str(binary), *args], input=payload, stdout=subprocess.PIPE,
                                    stderr=subprocess.PIPE, env=env, cwd=scratch, timeout=120)
            assert result.returncode == code and (not stderr_empty or not result.stderr), {
                'binary': str(binary), 'sha256': hashlib.sha256(binary.read_bytes()).hexdigest(),
                'returncode': result.returncode, 'stdout': result.stdout.decode(errors='replace'),
                'stderr': result.stderr.decode(errors='replace')[-2000:]}
            return result.stdout.decode()
        command = scratch / 'command/thinkthen.exe'
        banner = run(command, '--version', stderr_empty=True)
        assert banner == 'thinkthen ' + build['version'] + '\n', {
            'binary': str(command), 'sha256': hashlib.sha256(command.read_bytes()).hexdigest(),
            'expected_version': build['version'], 'stdout': banner}
        cases = json.loads((folder / 'checks/stub.json').read_text(encoding='utf-8'))
        import importlib.util
        spec = importlib.util.spec_from_file_location('native_cases', folder / 'checks/native_cases.py')
        native_cases = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(native_cases)
        registry = json.loads((folder / 'checks/contract.json').read_text(encoding='utf-8'))
        for case in cases:
            output = run(scratch / 'c/bin/c-consumer.exe', json.dumps(case['request']), json.dumps(case['client']))
            native_cases.compare(output, case, registry)
        first = next(case for case in cases if case['request']['question']['function'] == 'decide')
        request = first['request']
        record = request['records'][0]
        question = request['question']['question']
        expected = command_output(first)[0]
        output = run(command, 'decide', '--backend', 'stub', question, '--from', 'jsonl', '--json',
                     payload=encode_records([record]))
        actual = json.loads(output)
        assert actual == expected, json.dumps({'expected': expected, 'actual': actual})[:8000]
    print('Windows candidate: checked inventory; installed CLI and C ABI shared stub cases pass')
    if not core_only:
        from release_windows_sdks import full
        full(folder, build)
