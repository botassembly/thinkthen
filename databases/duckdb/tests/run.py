"""Exercise the installed DuckDB SQL host with the canonical ABI."""
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time
from types import SimpleNamespace

from argument_cases import argument_order
from join_cases import joins
from union_cases import unions, benchmark
from interface_cases import interface, blank_inputs
from cases import canonical, invocation, quote
from migration_cases import read_line, child_environment, command, fixture, forbidden_settings, run_cases, options_cases, call_cases, SqlError
from typed_api import admission, contract_row
from streaming_cases import first_response, streaming, rank_wide_memory

argument_order()

PACKAGE, LOOPBACK = map(Path, sys.argv[1:3])
IDEAL_ONLY = sys.argv[3:] == ['--ideal-guides']
LIMIT_ONLY = sys.argv[3:] == ['--limit-only']
STREAMING_ONLY = sys.argv[3:] == ['--streaming-only']
ADMISSION_ONLY = sys.argv[3:] == ['--admission-only']
UNION_ONLY = sys.argv[3:] == ['--union-only']
UNION_BENCHMARK = sys.argv[3:] == ['--union-benchmark']
RETENTION_ONLY = sys.argv[3:] == ['--retention-only']
WIDE_ONLY = sys.argv[3:] == ['--wide-only']
INTERFACE_ONLY = sys.argv[3:] == ['--interface-only']
assert not sys.argv[3:] or IDEAL_ONLY or ADMISSION_ONLY or STREAMING_ONLY or LIMIT_ONLY or UNION_ONLY or UNION_BENCHMARK or INTERFACE_ONLY or WIDE_ONLY or RETENTION_ONLY, sys.argv[3:]


class Host:
    surface = "duckdb"
    def __init__(self, url=None, environment=None):
        env = {**child_environment(), **(environment or {})}
        if url:
            env.update(THINKTHEN_TEST_LOOPBACK_URL=url, THINKTHEN_API_KEY='loopback-test-key', OPENAI_API_KEY='loopback-test-key')
        self.process = subprocess.Popen([str(PACKAGE / 'sql'), str(PACKAGE / 'thinkthen.duckdb_extension')],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, env=env)

    def query(self, statement, *, timeout=30):
        self.process.stdin.write(json.dumps(statement) + '\n')
        self.process.stdin.flush()
        result = json.loads(read_line(self.process.stdout, timeout=timeout))
        if 'error' in result:
            raise SqlError(result['error'])
        return result['rows']

    def configure(self, settings):
        for key, value in settings.items():
            for name, item in (value.items() if key == 'retry' else [(key, value)]):
                literal = quote(item) if isinstance(item, str) else str(item)
                self.query('SET thinkthen_' + name + ' = ' + literal)

    def configure_failure(self, settings, code):
        for key, value in settings.items():
            if key == 'backend':
                continue
            self.failure('SET thinkthen_' + key + ' = ' + ('NULL' if value is None else quote(value) if isinstance(value, str) else str(value)),
                         code if key == 'max_retries' else None)

    def failure(self, statement, text=None):
        self.process.stdin.write(json.dumps(statement) + '\n')
        self.process.stdin.flush()
        result = json.loads(read_line(self.process.stdout))
        assert 'error' in result and (text is None or text in result['error']), result
        return result['error']

    def general(self, request):
        return [json.loads(row['result']) for row in self.query('SELECT result FROM thinkthen_call(' + quote(json.dumps(request)) + ')')]

    def general_failure(self, request, code):
        return self.failure('SELECT result FROM thinkthen_call(' + quote(json.dumps(request)) + ')', code + ':')

    def form(self, questions):
        row, = self.query("SELECT to_json(answer) AS answer, to_json(detail) AS detail, to_json(source) AS source "
                          "FROM thinkthen_annotate((SELECT 'x' AS record), questions := " + quote(json.dumps(questions)) + '::JSON)')
        return [json.loads(row[name]) for name in ('answer', 'detail', 'source')]

    def call_failure(self, request, code):
        self.failure('SELECT * FROM ' + invocation(request), code)

    def native_failure(self, request):
        self.failure('SELECT * FROM ' + invocation(request))

    def call(self, request):
        call = invocation(request)
        rows = self.query('SELECT to_json(t) AS result FROM ' + call + ' AS t')
        output = []
        for item in rows:
            native = json.loads(item['result'])
            contract_row(native, request['question']['function'])
            row = canonical(native, request['question']['function'])
            if request['question']['function'] == 'filter':
                row['kept'] = row['status'] == 'answered' and row.get('answer') is True
            output.append(tuple(row.get(name) if name in ('position', 'status', 'probability', 'kept') else
                                json.dumps(row[name]) if name in row else None
                                for name in ('position','status','answer','probability','error','detail','kept','id','source')))
        return output

    def __enter__(self):
        return self

    def __exit__(self, *failure):
        self.process.stdin.close()
        try:
            assert self.process.wait(timeout=30) == 0
        finally:
            if self.process.poll() is None:
                self.process.kill()
                self.process.wait()


if IDEAL_ONLY:
    from ideal_guides import run
    run(PACKAGE, LOOPBACK)
    interface(Host)
    blank_inputs(Host, LOOPBACK)
    admission(SimpleNamespace(package=PACKAGE))
    sys.exit(0)

if UNION_BENCHMARK:
    benchmark(Host)
    sys.exit(0)
if RETENTION_ONLY:
    streaming(Host, PACKAGE, LOOPBACK)
    unions(Host)
    sys.exit(0)
if WIDE_ONLY:
    rank_wide_memory(PACKAGE)
    sys.exit(0)
if INTERFACE_ONLY:
    interface(Host)
    blank_inputs(Host, LOOPBACK)
    sys.exit(0)
if UNION_ONLY:
    unions(Host)
    sys.exit(0)
if LIMIT_ONLY:
    first_response(Host, LOOPBACK)
    sys.exit(0)
if not STREAMING_ONLY and not ADMISSION_ONLY:
    with Host() as host:
        host.configure({'backend': 'stub'})
        # Speed, for the record: one decide over 20,000 stub rows.
        started = time.monotonic()
        counted = host.query("SELECT count(*) AS n FROM thinkthen_decide((SELECT 'x' AS record FROM range(20000)), 'Ready?')")
        assert counted == [{'n': '20000'}], counted
        print(f'DuckDB decide over 20000 stub rows: {time.monotonic() - started:.2f} s', flush=True)
        # Feature: a mistyped argument gets the host's usage.argument message.
        host.failure("SELECT * FROM thinkthen_decide((SELECT 'x' AS record), 'Ready?', threshold := 'high')",
                     'usage.argument: threshold must be a number')
        # Feature: a filter frees each input chunk once the library has settled its rows,
        # so a large table it almost all declines holds a few chunks, not all of them.
        host.query('SELECT thinkthen_test_held_chunks()')
        kept = host.query("SELECT count(*) AS n FROM thinkthen_filter((SELECT range::VARCHAR AS record FROM range(100000)), 'Ready?', threshold := 0.99)")
        held = int(host.query('SELECT thinkthen_test_held_chunks() AS held')[0]['held'])
        print(f'DuckDB filter over 100000 stub rows kept {kept[0]["n"]} and held at most {held} of 49 input chunks', flush=True)
        assert int(kept[0]['n']) < 5000 and held <= 16, (kept, held)
    call_cases(Host)
if not STREAMING_ONLY:
    admission(SimpleNamespace(package=PACKAGE))
    if ADMISSION_ONLY:
        sys.exit(0)
streaming(Host, PACKAGE, LOOPBACK)
if STREAMING_ONLY:
    sys.exit(0)

with Host() as host:
    forbidden_settings(host)
    assert host.query('SELECT 1 AS alive') == [{'alive': '1'}]
unions(Host)
interface(Host)
blank_inputs(Host, LOOPBACK)
joins(Host, LOOPBACK)
options_cases(Host)
run_cases(Host, LOOPBACK)
for case in json.loads((Path(__file__).resolve().parents[3] / 'construction/stub.json').read_text()):
    function = case['request']['question']['function']
    for mode in ('headers', 'body', 'refusal-body'):
        with fixture(LOOPBACK, '--held', mode) as (server, url):
            env = dict(child_environment(), THINKTHEN_TEST_LOOPBACK_URL=url, THINKTHEN_API_KEY='loopback-test-key')
            statement = "SET thinkthen_attempt_timeout_ms=120000; SELECT * FROM " + invocation(case['request'])
            with subprocess.Popen([str(PACKAGE / 'sql'), str(PACKAGE / 'thinkthen.duckdb_extension'), 'cancel', statement],
                stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, env=env) as process:
                try:
                    assert command(server, 'arrived') == 'arrived'
                    paid = int(command(server, 'count'))
                    assert paid > 0
                    started = time.monotonic()
                    process.stdin.write('c'); process.stdin.flush()
                    assert command(server, 'closed', timeout=2) == 'closed'
                    assert time.monotonic() - started < 2, (function, mode)
                    assert 'interrupt' in json.loads(read_line(process.stdout, timeout=2))['error'].lower()
                    assert process.wait(timeout=2) == 0
                    assert int(command(server, 'count')) == paid, (function, mode)
                finally:
                    if process.poll() is None:
                        process.kill(); process.wait()


# Native DuckDB parameters, typed result layouts and position-bound source values.
with Host() as host:
    host.configure({'backend': 'stub'})
    def query(sql):
        return [json.loads(row['result']) for row in host.query('SELECT to_json(t) AS result FROM (' + sql + ') t')]
    rows = query("SELECT * FROM thinkthen_decide((SELECT 42 AS document_id, NULL::VARCHAR AS record, [1,2] AS marks), '{literal?', name := 'audit')")
    assert len(rows) == 1 and rows[0]['document_id'] == 42 and rows[0]['marks'] == [1, 2]
    assert rows[0]['position'] == 1 and rows[0]['status'] == 'failed' and rows[0]['error_code'] == 'record.missing'
    assert rows[0]['source']['name'] == 'audit'
    for column in ('id', 'Answer', 'POSITION', 'source', 'detail'):
        host.failure('SELECT * FROM thinkthen_decide((SELECT \'evidence\' AS record, 1 AS "' + column + '"), \'Ready?\')', 'usage.sql-selection')
    assert host.query("SELECT kept FROM thinkthen_filter((SELECT 'evidence' AS record, true AS kept), 'Ready?')") in ([], [{'kept': 'true'}])
    host.failure("SELECT * FROM thinkthen_choose((SELECT 'evidence' AS record), 'Ready?')", 'usage.question')
    host.failure("SELECT * FROM thinkthen_decide((SELECT 'evidence' AS record), 'Ready?', threshold := 0.7, low := 0.2, high := 0.8)", 'usage.threshold')
    host.failure("SELECT * FROM thinkthen_annotate((SELECT 'evidence' AS record), questions := '{\"bad\":{\"function\":\"rank\",\"question\":\"Order?\",\"levels\":[\"low\",\"high\"]}}'::JSON)", 'usage.question')
    ranked = query("SELECT * FROM thinkthen_rank((SELECT range AS document_id, range::VARCHAR AS record, struct_pack(copy := range) AS original FROM range(20)), 'Order?', levels := ['low','medium','high'])")
    assert [row['document_id'] for row in ranked] != list(range(20)), ranked
    assert len(ranked) == 20 and {row['position'] for row in ranked} == set(range(1, 21))
    assert all(row['document_id'] + 1 == row['position'] and row['original']['copy'] == row['document_id'] for row in ranked)
    literal = query("SELECT * FROM thinkthen_decide((SELECT 'null' AS body), '{literal?', record := 'body')")
    assert len(literal) == 1 and literal[0]['status'] == 'answered', literal
    types = host.query("DESCRIBE SELECT * FROM thinkthen_choose((SELECT 'evidence' AS record), 'Ready?', choices := ['yes','no'])")
    columns = {row['column_name']: row['column_type'] for row in types}
    assert columns['answer'] == 'VARCHAR' and columns['probability'] == 'DOUBLE'
    assert columns['status'] == 'thinkthen_status' and columns['error_code'] == 'thinkthen_error_code'
    assert columns['detail'].startswith('STRUCT(') and columns['source'].startswith('STRUCT(')
    host.query("PREPARE reusable AS SELECT * FROM thinkthen_decide((SELECT 'evidence' AS record), $1)")
    # Governed SQL ask cap (32 by default) refuses a 40-label tag pre-send with record.too-large.
    labels_40 = ','.join(f"'l{i}'" for i in range(40))
    capped = query(f"SELECT status, error_code FROM thinkthen_tag((SELECT 'evidence' AS record), 'Labels?', labels := [{labels_40}])")
    assert len(capped) == 1 and capped[0]['status'] == 'failed' and capped[0]['error_code'] == 'record.too-large', capped
    assert len(host.query("EXECUTE reusable('Ready?')")) == 1
    host.query("2:SET thinkthen_backend='stub'")
    host.query("2:SET thinkthen_model='second-model'")
    host.query("SET thinkthen_model='snapshot-model'")
    first = host.query("SELECT current_setting('thinkthen_model') AS model")
    assert first == [{'model': 'snapshot-model'}], first
    assert host.query('2:SELECT current_setting(\'thinkthen_model\') AS model') == [{'model': 'second-model'}]
    for option in ('api_key', 'url', 'settings', 'adapter', 'mode', 'key_source'):
        host.failure('SET thinkthen_' + option + '=NULL')
    for option in ('model', 'batch', 'max_retries', 'initial_backoff_ms', 'attempt_timeout_ms'):
        host.query('RESET thinkthen_' + option)
    host.failure("SET thinkthen_backend='unregistered'")
    host.failure("SET GLOBAL thinkthen_batch=2", 'session-only')
    host.failure("SET thinkthen_batch=18446744073709551615", 'usage.')
    host.failure("SELECT * FROM thinkthen_decide((SELECT 'evidence' AS record), 'Ready?', name := '')", 'usage.name')
    continued = query("SELECT count(*) AS count, count(*) FILTER (WHERE document_id + 1 != position) AS misplaced FROM thinkthen_decide((SELECT range AS document_id, range::VARCHAR AS record FROM range(4099)), 'Ready?')")
    assert continued == [{'count': 4099, 'misplaced': 0}], continued
    host.query('SELECT 1 AS alive')

# A backend the server's configuration file names is chosen with SET, as in SQLite.
with tempfile.TemporaryDirectory(prefix='thinkthen-duckdb-config-') as scratch:
    owned = Path(scratch) / 'owned.json'
    owned.write_text(json.dumps({'backends': {'owned': {'format': 'openai', 'address': 'http://127.0.0.1:9/v1',
                                                        'model': 'owned-model', 'key_variable': 'OWNED_SERVICE_KEY'}}}))
    with Host(environment={'THINKTHEN_SQL_CONFIG': str(owned), 'OWNED_SERVICE_KEY': 'synthetic-owned'}) as host:
        host.query("SET thinkthen_backend = 'owned'")
        assert host.query("SELECT current_setting('thinkthen_backend') AS backend") == [{'backend': 'owned'}]
        host.failure("SET thinkthen_backend = 'unregistered'", 'usage.backend')
# Feature: DuckDB thinkthen_run (native typed columns, item_id pass-through, bind-time snapshot),
# dynamic thinkthen_choose (record + choices_column), and fresh per-call THINKTHEN_SQL_MAX_REQUESTS.
with tempfile.TemporaryDirectory(prefix='thinkthen-duckdb-routines-') as scratch:
    routines_dir = Path(scratch) / 'routines'
    routines_dir.mkdir(mode=0o755)
    phi_routine = {
        'schema_version': 1,
        'name': 'dq/phi-leak',
        'description': 'Detect identifying patient data in text.',
        'tags': ['dq'],
        'input': {'text_field': '/text', 'required_fields': ['/text'], 'optional_fields': []},
        'distinct': True,
        'step': {
            'question': {
                'function': 'decide',
                'question': 'Contains personal data?',
                'field': '/text',
            }
        },
    }
    multi_routine = {
        'schema_version': 1,
        'name': 'dq/triage',
        'description': 'Flag and classify a record.',
        'tags': ['dq'],
        'input': {'text_field': '/text', 'required_fields': ['/text'], 'optional_fields': []},
        'steps': [
            {
                'name': 'flag',
                'question': {
                    'function': 'decide',
                    'question': 'Flag this record?',
                    'field': '/text',
                },
            },
            {
                'name': 'category',
                'when': {'step': 'flag', 'answer': True},
                'question': {
                    'function': 'choose',
                    'question': 'Which category?',
                    'choices': ['billing', 'shipping'],
                    'field': '/text',
                },
            },
        ],
    }
    lock_entries = {}
    for routine_id, rel_path, spec in (
        ('std:dq/phi-leak', 'std/dq/phi-leak.json', phi_routine),
        ('std:dq/triage', 'std/dq/triage.json', multi_routine),
    ):
        target = routines_dir / rel_path
        target.parent.mkdir(parents=True, exist_ok=True)
        payload = json.dumps(spec, sort_keys=True).encode('utf-8')
        target.write_bytes(payload)
        lock_entries[routine_id] = {'path': rel_path, 'sha256': 'sha256:' + hashlib.sha256(payload).hexdigest()}
    (routines_dir / 'thinkthen.lock.json').write_text(json.dumps({'schema_version': 1, 'routines': lock_entries}, sort_keys=True))

    with Host(environment={'THINKTHEN_SQL_ROUTINES': str(routines_dir)}) as host:
        host.query("SET thinkthen_backend = 'stub'")
        # Native typed scalar output + item_id pass-through + distinct := true.
        desc = {row['column_name']: row['column_type'] for row in host.query(
            "DESCRIBE SELECT * FROM thinkthen_run((SELECT 1 AS item_id, 'Patient Jane' AS record), 'std:dq/phi-leak', distinct_mode := true)"
        )}
        assert desc['item_id'] == 'INTEGER' and desc['answer'] == 'BOOLEAN' and desc['rule'].startswith('STRUCT('), desc
        rows = host.query(
            "SELECT item_id, answer, status, source.routine_id AS routine_id FROM "
            "thinkthen_run((SELECT 10 AS item_id, 'Patient Jane' AS record UNION ALL SELECT 20, 'Patient Jane'), 'std:dq/phi-leak', distinct_mode := true) "
            "ORDER BY item_id"
        )
        assert len(rows) == 2 and [row['item_id'] for row in rows] == ['10', '20'], rows
        assert all(row['routine_id'] == 'std:dq/phi-leak' and row['status'] == 'answered' for row in rows), rows
        # Multi-step routine returns native typed STRUCT in answer and detail.
        multi_desc = {row['column_name']: row['column_type'] for row in host.query(
            "DESCRIBE SELECT * FROM thinkthen_run((SELECT 1 AS item_id, 'Refund please' AS record), 'std:dq/triage')"
        )}
        assert multi_desc['answer'].startswith('STRUCT(') and 'flag BOOLEAN' in multi_desc['answer'] and 'category VARCHAR' in multi_desc['answer'], multi_desc
        multi_rows = host.query(
            "SELECT item_id, answer.flag AS flag, status FROM thinkthen_run((SELECT 7 AS item_id, 'Refund please' AS record), 'std:dq/triage')"
        )
        assert len(multi_rows) == 1 and multi_rows[0]['item_id'] == '7' and multi_rows[0]['status'] == 'answered', multi_rows
        # Prepared statement snapshots verified routine handle at bind time: swapping routine on disk does NOT change execution or crash schema decoding.
        host.query("PREPARE snap AS SELECT item_id, answer, status FROM thinkthen_run((SELECT 99 AS item_id, 'Patient Jane' AS record), 'std:dq/phi-leak')")
        swapped = {
            'schema_version': 1,
            'name': 'dq/phi-leak',
            'description': 'Changed to choose after prepare.',
            'tags': ['dq'],
            'input': {'text_field': '/text', 'required_fields': ['/text'], 'optional_fields': []},
            'step': {'question': {'function': 'choose', 'question': 'Which?', 'choices': ['a', 'b'], 'field': '/text'}},
        }
        (routines_dir / 'std/dq/phi-leak.json').write_text(json.dumps(swapped))
        snap_rows = host.query("EXECUTE snap")
        assert len(snap_rows) == 1 and snap_rows[0]['item_id'] == '99' and snap_rows[0]['answer'] in ('true', 'false') and snap_rows[0]['status'] == 'answered', snap_rows
        # Newly bound query sees the tamper and fails closed!
        host.failure("SELECT * FROM thinkthen_run((SELECT 'Patient Jane' AS record), 'std:dq/phi-leak')", 'usage.not-allowed')
        # thinkthen_call refuses operation "routine".
        host.general_failure({'operation': 'routine', 'action': 'list'}, 'usage.not-allowed')
        # Dynamic thinkthen_choose with native record + choices_column (VARCHAR[] and LIST(STRUCT)) and choices_field.
        dyn = host.query(
            "SELECT item_id, answer, status FROM thinkthen_choose(("
            "SELECT 1 AS item_id, 'Charged twice' AS note, ['billing', 'shipping'] AS candidates "
            "UNION ALL SELECT 2, 'Lost box', ['shipping', 'billing']"
            "), 'Which team?', record := 'note', choices_column := 'candidates') ORDER BY item_id"
        )
        assert len(dyn) == 2 and all(row['status'] == 'answered' and row['answer'] in ('billing', 'shipping') for row in dyn), dyn
        dyn_struct = host.query(
            "SELECT item_id, answer, status FROM thinkthen_choose(("
            "SELECT 1 AS item_id, 'Charged twice' AS note, [{'name': 'billing', 'description': 'invoices'}, {'name': 'shipping', 'description': 'delivery'}] AS candidates"
            "), 'Which team?', record := 'note', choices_column := 'candidates')"
        )
        assert len(dyn_struct) == 1 and dyn_struct[0]['status'] == 'answered' and dyn_struct[0]['answer'] in ('billing', 'shipping'), dyn_struct
        dyn_json = host.query(
            "SELECT item_id, answer, status FROM thinkthen_choose(("
            "SELECT 1 AS item_id, '{\"text\":\"Charged twice\",\"candidates\":[\"billing\",\"shipping\"]}'::JSON AS payload"
            "), 'Which team?', record := 'payload', field := '/text', choices_field := '/candidates')"
        )
        assert len(dyn_json) == 1 and dyn_json[0]['status'] == 'answered' and dyn_json[0]['answer'] in ('billing', 'shipping'), dyn_json

    # Fresh per-call THINKTHEN_SQL_MAX_REQUESTS in DuckDB.
    case_file = Path(scratch) / 'limit-replies.json'
    case_file.write_text(json.dumps({'replies': [{'probability': 0.9}]}))
    with fixture(LOOPBACK, case_file) as (server, url), Host(url, {'THINKTHEN_SQL_MAX_REQUESTS': '1'}) as host:
        host.configure({'backend': 'openai', 'batch': 1, 'retry': {'max_retries': 0}})
        assert len(host.query("SELECT * FROM thinkthen_decide((SELECT 'one' AS record), 'Ready?')")) == 1
        assert len(host.query("SELECT * FROM thinkthen_decide((SELECT 'two' AS record), 'Ready?')")) == 1
        host.failure("SELECT * FROM thinkthen_decide((SELECT 'a' AS record UNION ALL SELECT 'b'), 'Ready?')", 'local.request-limit')

for lifecycle in ('--cold', '--abandon'):
    result = subprocess.run([str(PACKAGE / 'sql'), str(PACKAGE / 'thinkthen.duckdb_extension'), lifecycle],
                            env=child_environment(), capture_output=True, text=True, timeout=30)
    assert result.returncode == 0, (lifecycle, result.stdout, result.stderr)

print('DuckDB typed rows, both wire formats, native values, isolation, ownership and cancellation pass')
