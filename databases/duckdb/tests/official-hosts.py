"""Load the delivered extension in the official command and Python wheel."""
import json
import os
import re
from pathlib import Path
import subprocess
import sys
import tempfile
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from testing import child_environment
from cases import quote

package, deps = map(Path, sys.argv[1:])
root = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(root / 'scripts'))
from duckdb_release import VERSION
from release_metadata import version as extension_version
sys.path.insert(0, str(root / 'scripts'))
from package_inventory import INPUTS, DUCKDB_TERMS
from runtime_floors import FLOORS
wheel = deps / (deps / 'python-wheel').read_text().strip()
python_tag, abi_tag = wheel.name.split('-')[2:4]
if (abi_tag != 'abi3' and python_tag != f'cp{sys.version_info.major}{sys.version_info.minor}') or (abi_tag == 'abi3' and sys.version_info[:2] < (int(python_tag[2]), int(python_tag[3:]))):
    # The prepared Linux image carries the interpreters for its pinned wheels.
    interpreter = Path('/opt/python') / f'{python_tag}-{abi_tag}' / 'bin/python3'
    os.execv(str(interpreter), [str(interpreter), *sys.argv])
extension = package / 'thinkthen.duckdb_extension'
env = child_environment()
# The authored SET openai example resolves credentials but sends no question.
env['OPENAI_API_KEY'] = 'loopback-test-key'
assert {p.name for p in package.iterdir()} == {
    extension.name, *DUCKDB_TERMS, *(destination for _, destination in INPUTS['duckdb'])}
# Inspect the same installed file that each official host will load.
if sys.platform == 'darwin':
    dependencies = subprocess.check_output(['otool', '-L', str(extension)], env=env, text=True)
    sections = subprocess.check_output(['otool', '-l', str(extension)], env=env, text=True)
    symbols = subprocess.check_output(['nm', '-gU', str(extension)], env=env, text=True)
    assert '__debug_' not in sections
else:
    dependencies = subprocess.check_output(['readelf', '-d', str(extension)], env=env, text=True)
    sections = subprocess.check_output(['readelf', '-S', str(extension)], env=env, text=True)
    symbols = subprocess.check_output(['nm', '-D', '--defined-only', str(extension)], env=env, text=True)
    assert '.debug_' not in sections
    versions = subprocess.check_output(['readelf', '-V', str(extension)], env=env, text=True)
    libc = max(tuple(map(int, value.split('.'))) for value in re.findall(r'GLIBC_([0-9.]+)', versions))
    cxx = max(tuple(map(int, value.split('.'))) for value in re.findall(r'GLIBCXX_([0-9.]+)', versions))
    floor = tuple(map(int, FLOORS['linux']['glibc'].split('.')))
    assert libc <= floor, f'package exceeds the glibc {FLOORS["linux"]["glibc"]} floor: {libc}'
    print('Linux symbol requirements: GLIBC_' + '.'.join(map(str, libc))
          + ', GLIBCXX_' + '.'.join(map(str, cxx)))
assert 'libduckdb' not in dependencies.lower(), dependencies
exported = [line.split()[-1].lstrip('_') for line in symbols.splitlines() if line.split()]
assert exported == ['thinkthen_duckdb_cpp_init'], exported
print(dependencies)
cli = deps / 'cli/duckdb'
assert subprocess.check_output([str(cli), '--version'], env=env, text=True).startswith('v' + VERSION + ' ')


prefix = f"LOAD {quote(str(extension))}; SET thinkthen_backend = 'stub';"
prefix += " SET thinkthen_model='temporary'; RESET thinkthen_model; RESET thinkthen_batch; RESET thinkthen_max_retries; RESET thinkthen_initial_backoff_ms; RESET thinkthen_attempt_timeout_ms;"
version_query = "SELECT extension_version FROM duckdb_extensions() WHERE extension_name = 'thinkthen'"
reported = json.loads(subprocess.check_output([str(cli), '-unsigned', '-json', '-init', '/dev/null', ':memory:', prefix + version_query], env=env, text=True))
assert reported == [{'extension_version': extension_version()}], reported
query = "SELECT position,status,error_code::VARCHAR AS error_code FROM thinkthen_decide((SELECT NULL::VARCHAR AS record), 'Ready?')"
output = subprocess.check_output([str(cli), '-unsigned', '-json', '-init', '/dev/null', ':memory:', prefix + query], env=env, text=True)
actual = json.loads(output)
assert len(actual) == 1 and actual[0]['status'] == 'failed' and actual[0]['error_code'] == 'record.missing', actual
# The extension gives nested columns their types with DuckDB's own JSON functions.
json_query = "SELECT json_transform('{\"a\":[1,2]}', '{\"a\":[\"INTEGER\"]}').a[2] AS transformed, ('{\"a\":[1,2]}'::JSON::STRUCT(a INTEGER[])).a[2] AS converted"
output = subprocess.check_output([str(cli), '-unsigned', '-json', '-init', '/dev/null', ':memory:', prefix + json_query], env=env, text=True)
assert json.loads(output) == [{'transformed': 2, 'converted': 2}], output
# Nested text is right when freed memory is overwritten at once. DuckDB's JSON cast keeps its
# text in memory it frees with its local state, so a value read later comes back as filler.
# An annotate answer takes the plain cast; its detail leaves fields out and takes the second.
choices = ['the billing and refunds team', 'the shipping and returns team']
questions = {'team': {'function': 'choose', 'question': 'Which team owns this?', 'choices': choices}}
nested = ("SELECT to_json(t)::VARCHAR AS result FROM (SELECT answer, detail, source FROM thinkthen_annotate("
          "(SELECT 'Please refund the duplicate charge.' AS record), questions := " + quote(json.dumps(questions)) + '::JSON)) t')
overwrite, confirmation = (({'MallocScribble': '1', 'MallocDebugReport': 'stderr'}, 'scribbl') if sys.platform == 'darwin' else
                           ({'DUCKDB_JE_MALLOC_CONF': 'junk:true,confirm_conf:true'}, 'junk:true'))
overwritten = subprocess.run([str(cli), '-unsigned', '-json', '-init', '/dev/null', ':memory:', prefix + nested],
                             env={**env, **overwrite}, capture_output=True, text=True, errors='replace')
# The allocator names the setting it took, so a renamed one fails here.
assert confirmation in overwritten.stderr, overwritten.stderr
assert overwritten.returncode == 0, (overwritten.returncode, overwritten.stderr)
nested_row = json.loads(json.loads(overwritten.stdout)[0]['result'])
team = nested_row['detail']['team']
assert nested_row['answer']['team'] in choices and team['answer'] == nested_row['answer']['team'], nested_row
assert sorted(team['detail']['labels']) == choices and team['function'] == 'choose', nested_row
assert re.fullmatch('[0-9a-f]{64}', nested_row['source']['question_identity']), nested_row
statements = (root / 'databases/duckdb/examples/all-ten.sql').read_text().splitlines()
counts = (1, 1, 1, 1, 0, 2, 1, 1, 1, 1)
for statement, count in zip(statements, counts, strict=True):
    output = subprocess.check_output([str(cli), '-unsigned', '-json', '-init', '/dev/null', ':memory:', prefix + statement], env=env, text=True)
    result = json.loads(output)
    assert len(result) == count and all(row['status'] != 'failed' for row in result), result
with tempfile.TemporaryDirectory() as temporary:
    venv = Path(temporary) / 'venv'
    subprocess.run([sys.executable, '-m', 'venv', '--without-pip', str(venv)], env=env, check=True)
    python = venv / 'bin/python3'
    site = Path(subprocess.check_output([str(python), '-c', 'import sysconfig; print(sysconfig.get_path("purelib"))'], env=env, text=True).strip())
    with zipfile.ZipFile(wheel) as archive:
        archive.extractall(site)
    script = """import duckdb,json,sys
with duckdb.connect(config={'allow_unsigned_extensions': 'true'}) as connection:
    connection.execute(sys.argv[1])
    rows = connection.execute(sys.argv[2]).fetchall()
    assert len(rows) == 1 and rows[0][1] == 'failed' and rows[0][2] == 'record.missing', rows
    assert connection.execute(sys.argv[4]).fetchall() == [(2, 2)]
    for statement,count in zip(json.loads(sys.argv[3]),(1,1,1,1,0,2,1,1,1,1),strict=True):
        cursor = connection.execute(statement)
        status = [column[0] for column in cursor.description].index('status')
        rows = cursor.fetchall()
        assert len(rows) == count and all(row[status] != 'failed' for row in rows), rows
"""
    subprocess.run([str(python), '-I', '-c', script, prefix, query, json.dumps(statements), json_query], env=env, cwd=temporary, check=True)
    print('Official CLI and Python execute all ten functions and retain local NULL failures')
print('Official DuckDB command and Python load the packaged canonical ABI')
