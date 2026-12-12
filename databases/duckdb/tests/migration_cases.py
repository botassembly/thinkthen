"""Run the canonical SQL corpus through installed hosts and private test routes."""
from contextlib import contextmanager
import json
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'databases'))
from testing import child_environment, read_line
SOURCE = json.loads((ROOT / 'schemas/row.schema.json').read_text())['$defs']['Source']


class SqlError(AssertionError):
    """The real native SQL host rejected a statement."""


def command(server, value, timeout=30):
    server.stdin.write(value + '\n')
    server.stdin.flush()
    return read_line(server.stdout, timeout=timeout).strip()


@contextmanager
def fixture(loopback, *arguments):
    with subprocess.Popen([str(loopback), *map(str, arguments)], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, text=True, env=child_environment()) as server:
        try:
            port = int(read_line(server.stdout))
            yield server, f'http://127.0.0.1:{port}/v1'
            command(server, 'shutdown')
            assert server.wait(timeout=30) == 0
        finally:
            if server.poll() is None:
                server.kill()
                server.wait()


def expected_row(row):
    result = {key: value for key, value in row.items() if key != 'source'}
    if row.get('function') == 'annotate' and isinstance(row.get('answer'), dict):
        result['answer'] = {name: expected_row(child) for name, child in row['answer'].items()}
    return result


def strict_equal(actual, expected):
    """Compare JSON values without Python's Boolean/number equivalence."""
    if isinstance(expected, dict):
        return (isinstance(actual, dict) and actual.keys() == expected.keys()
                and all(strict_equal(actual[key], value) for key, value in expected.items()))
    if isinstance(expected, list):
        return (isinstance(actual, list) and len(actual) == len(expected)
                and all(strict_equal(left, right) for left, right in zip(actual, expected)))
    if isinstance(expected, bool) or isinstance(actual, bool):
        return type(actual) is type(expected) and actual == expected
    return actual == expected


def validate_source(source):
    assert isinstance(source, dict), source
    assert set(SOURCE['required']) <= source.keys() <= SOURCE['properties'].keys(), source
    assert all(isinstance(source[key], str) for key in SOURCE['required']), source
    assert len(source['question_identity']) == 64, source
    assert source.get('name') is None or isinstance(source['name'], str), source


def semantic(row, expected=None, *, annotation=False):
    if annotation:
        assert 'source' not in row, row
    source = row.pop('source', None)
    if not annotation:
        validate_source(source)
    if expected is not None and 'source' in expected:
        compared = {key: value for key, value in expected['source'].items() if key != 'question_identity'}
        assert {key: source[key] for key in compared} == compared, (source, expected['source'])
    if 'error' in row:
        assert row['error']['message']
        row['error'].pop('message')
    if row.get('function') == 'annotate' and 'answer' in row:
        for name, child in row['answer'].items():
            semantic(child, None if expected is None else expected.get('answer', {}).get(name), annotation=True)
    return row


def decode(native, function, backend, model, name=None, expected=None):
    position, status, answer, probability, error, detail, kept, identifier, source = native
    source = json.loads(source) if isinstance(source, str) else source
    assert source['backend'] == backend and source['model'] == model, source
    assert len(source['question_identity']) == 64, source
    assert source.get('name') == name, source
    row = {'function': function, 'position': int(position), 'status': status, 'source': source}
    for name, value in [('id', identifier), ('answer', answer), ('error', error), ('detail', detail)]:
        if value is not None:
            row[name] = json.loads(value) if isinstance(value, str) else value
    if probability is not None:
        row['probability'] = float(probability)
    if function == 'filter':
        expected_kept = status == 'answered' and row.get('answer') is True
        assert kept in (expected_kept, str(expected_kept).lower()), (kept, row)
    return semantic(row, expected)


def settled_either(row):
    """The SQL host says either way for every relation; the typed cases leave a false one out."""
    if row.get('function') == 'relate':
        for relation in (row.get('answer') or []) + ((row.get('detail') or {}).get('pairs') or []):
            # DuckDB's typed answer already leaves a false either out.
            if relation.get('either', True) is False:
                relation.pop('either')
    return row


# SQL arguments refuse a top below 1 as usage.argument before any question is built
# (the SQL host's sql_arguments_that_ask_nothing_valid test).
SQL_ARGUMENT_ERRORS = {'rank-top-zero.json': 'usage.argument'}


def run_cases(factory, loopback):
    directory = ROOT / 'conformance/typed'
    manifest = json.loads((directory / 'manifest.json').read_text())
    covered = set()
    for file in manifest['cases']:
        case = json.loads((directory / file).read_text())
        function = case['request']['question']['function']
        if case.get('cancelled'):
            reason = case.get('not_applicable', {}).get(factory.surface)
            assert isinstance(reason, str) and reason.strip(), (file, factory.surface)
            print(f'{factory.surface} {file}: not applicable: {reason}')
            continue
        for backend in manifest['backends']:
            settings = {**manifest['client'], **case.get('client', {}), 'backend': backend}
            with fixture(loopback, directory / file) as (server, url), factory(url) as host:
                if isinstance(case['expected'], dict):
                    try:
                        host.configure(settings)
                    except SqlError as error:
                        assert case['expected']['error'] in str(error), (file, error)
                    else:
                        host.call_failure(case['request'], SQL_ARGUMENT_ERRORS.get(file, case['expected']['error']))
                    assert int(command(server, 'count')) == case['requests'], file
                    continue
                host.configure(settings)
                expected_rows = case['expected']
                if function == 'filter':
                    expected_rows = [row for row in expected_rows if row['status'] == 'failed' or (row['status'] == 'answered' and row.get('answer') is True)]
                backend_only = bool(case['expected']) and all(row['status'] == 'failed' and row['error']['code'].startswith('backend.') for row in case['expected'])
                if factory.surface in ('duckdb', 'sqlite') and function == 'filter' and any(row['status'] == 'failed' for row in expected_rows):
                    host.call_failure(case['request'], 'records failed')
                    assert int(command(server, 'count')) == case['requests'], file
                    covered.add((function, backend))
                    continue
                if backend_only and factory.surface not in ('duckdb', 'sqlite'):
                    host.call_failure(case['request'], expected_rows[0]['error']['code'])
                    assert int(command(server, 'count')) == case['requests'], file
                    covered.add((function, backend))
                    continue
                try:
                    native = host.call(case['request'])
                except SqlError as error:
                    raise AssertionError((file, backend, str(error))) from error
                assert len(native) == len(expected_rows), (file, backend, len(native), len(case['expected']))
                actual = [settled_either(decode(row, function, backend, settings['model'], case['request'].get('name'), expected))
                          for row, expected in zip(native, expected_rows)]
                expected = [expected_row(row) for row in expected_rows]
                assert strict_equal(actual, expected), (file, backend, actual, expected)
                requests = int(command(server, 'count'))
                assert requests == case['requests'], (file, backend, requests, case['requests'])
                missing = host.call({'question': {'function': 'decide', 'question': 'Ready?'}, 'records': [None]})
                assert len(missing) == 1 and missing[0][1] == 'failed', missing
                failure = json.loads(missing[0][4]) if isinstance(missing[0][4], str) else missing[0][4]
                assert failure['code'] == 'record.missing', failure
                assert int(command(server, 'count')) == requests, file
            covered.add((function, backend))
    assert len(covered) == 20, covered


def call_cases(factory):
    """Feature: the general table function runs a request and refuses one a database may not run.

    A host gives general(request), the parsed JSON of each result row;
    general_failure(request, code), which expects the statement to fail with code and
    gives its message; and form(questions), the answer, detail and source columns of a
    typed annotate call, as JSON.
    """
    with factory() as host:
        host.configure({'backend': 'stub'})
        described = host.general({'operation': 'describe'})
        assert len(described) == 1, described
        names = {operation['name'] for operation in described[0]['operations']}
        assert {'ask', 'describe'} <= names, names
        host.general_failure({'operation': 'experiment', 'action': 'run', 'spec': 'refund.json'}, 'usage.not-allowed')
        host.general_failure({'question': {'function': 'decide', 'question': 'Ready?'}}, 'usage.question')
        # Feature: SQL runs no fitted route. Describe leaves route out, and a two-service
        # route fails with an error that sends the caller to an SDK or the command line.
        assert 'route' not in names, names
        rule = {'version': 1, 'question': {'function': 'decide', 'question': 'Urgent?'},
                'candidates': [{'backend': 'stub', 'model': 'stub'}, {'backend': 'openai', 'model': 'strong'}],
                'policy': 'cascade', 'low': 0.2, 'high': 0.8}
        message = host.general_failure({'operation': 'route', 'rule': rule, 'records': ['Order 7']}, 'usage.not-allowed')
        assert 'fitted routing is not supported in SQL' in message and 'SDK' in message, message
        # Feature: a form returns exactly the questions it asks, even one named like a
        # field of a source, and the row's source still has its name, null here. Labels
        # named like a relation's fields keep exactly their own keys too.
        relation_labels = {'source', 'target', 'relation'}
        answer, detail, source = host.form({'question_identity': {'function': 'decide', 'question': 'Ready?'},
                                            'kinds': {'function': 'tag', 'question': 'Which?', 'labels': sorted(relation_labels)}})
        assert answer.keys() == detail.keys() == {'question_identity', 'kinds'}, (answer, detail)
        assert detail['kinds']['detail']['labels'].keys() == relation_labels, detail
        assert 'name' in source and source['name'] is None, source
    print(f'{factory.surface} general call: describe answers, experiment and route refused; a form keeps its keys', flush=True)


def forbidden_settings(host):
    host.configure({'backend': 'stub'})
    for field in ('url', 'api_key', 'key_source'):
        host.configure_failure({'backend': 'stub', field: None}, 'usage.settings')
    for field, value in [('adapter', 'stub'), ('mode', 'proxy')]:
        host.configure_failure({field: value}, 'usage.settings')


def options_cases(factory):
    """Exercise the shared option corpus at the public native SQL boundary."""
    for case in json.loads((ROOT / 'construction/options.json').read_text()):
        with factory() as host:
            settings = {key: value for key, value in case['client'].items()
                        if value is not None}
            host.configure(settings)
            reason = case.get('not_applicable', {}).get(factory.surface)
            if reason is not None:
                assert isinstance(reason, str) and reason.strip(), (case['name'], factory.surface)
                assert 'expected_error' in case, case['name']
                print(f"{factory.surface} {case['name']}: canonical diagnostic not applicable: {reason}")
                host.native_failure(case['request'])
            elif 'expected_error' in case:
                host.call_failure(case['request'], case['expected_error'])
            else:
                request = case.get('equivalent_request', case['request'])
                function = request['question']['function']
                actual = [decode(row, function, 'stub', 'stub', request.get('name')) for row in host.call(request)]
                expected = [semantic(json.loads(json.dumps(row))) for row in case['expected'] if function != 'filter' or row['status'] == 'failed' or (row['status'] == 'answered' and row.get('answer') is True)]
                assert strict_equal(actual, expected), (case['name'], actual, expected)
    with factory() as host:
        host.configure({'backend': 'stub'})
        host.configure_failure({'max_retries': 4}, 'usage.settings')
