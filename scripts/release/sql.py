"""Run shared construction rows through standard database commands."""
import hashlib
import json
import math
import os
import subprocess
import sys
import tempfile
from pathlib import Path

SQLITE_ROUTINE = {
    'schema_version': 1,
    'name': 'dq/phi-leak',
    'description': 'Detect whether text is ready under deterministic stub evaluation.',
    'tags': ['dq'],
    'input': {
        'text_field': '/text',
        'required_fields': ['/text'],
        'optional_fields': [],
    },
    'distinct': True,
    'step': {
        'question': {
            'function': 'decide',
            'question': 'Ready?',
            'field': '/text',
        },
    },
}


def quote(kind, value):
    carriage_return = 'char(13)' if kind == 'sqlite' else 'chr(13)'
    return (' || ' + carriage_return + ' || ').join(
        "'" + part.replace("'", "''") + "'" for part in value.split('\r'))


def scalar(kind, value):
    if value is None:
        return 'NULL'
    if isinstance(value, bool):
        return 'true' if value else 'false'
    return quote(kind, value) if isinstance(value, str) else repr(value)


def arguments(kind, question):
    result = []
    for name, value in question.items():
        if name == 'function':
            continue
        if name == 'threshold' and isinstance(value, dict):
            result.extend((bound, scalar(kind, number)) for bound, number in value.items())
            continue
        if name == 'questions':
            value = quote(kind, json.dumps(value)) + ('::jsonb' if kind == 'postgres' else '::JSON')
        elif name in ('choices', 'labels', 'levels', 'kinds'):
            value = ('ARRAY' if kind == 'postgres' else '') + '[' + ','.join(quote(kind, item) for item in value) + ']'
        elif name == 'rules':
            rules = []
            for rule in value:
                fields = [(key, rule.get(key, False if key == 'either' else None))
                          for key in ('source', 'target', 'relation', 'reads', 'either')]
                if kind == 'postgres':
                    rules.append('ROW(' + ','.join(scalar(kind, item) for _, item in fields) + ')::thinkthen.rule')
                else:
                    rules.append('struct_pack(' + ','.join(key + ' := ' + scalar(kind, item) for key, item in fields) + ')')
            value = ('ARRAY' if kind == 'postgres' else '') + '[' + ','.join(rules) + ']'
        else:
            value = scalar(kind, value)
        result.append((name, value))
    return result


def settings_sql(kind, client):
    statements = []
    if kind == 'postgres':
        statements.append('SET thinkthen.allowed_backends = ' + quote(kind, client['backend'] + ':*'))
    for key, value in client.items():
        if key in ('url', 'api_key'):
            assert value is None, ('SQL cannot configure', key)
            continue
        for name, item in (value.items() if key == 'retry' else [(key, value)]):
            if item is None:
                continue
            if kind == 'sqlite':
                statements.append('SELECT thinkthen_set(' + quote(kind, name) + ',' + scalar(kind, item) + ')')
            else:
                prefix = 'thinkthen.' if kind == 'postgres' else 'thinkthen_'
                statements.append('SET ' + prefix + name + ' = ' + scalar(kind, item))
    return '; '.join(statements) + ';\n'


def compact(value):
    if isinstance(value, list):
        return [compact(child) for child in value]
    if isinstance(value, dict):
        return {{'start_offset': 'start', 'end_offset': 'end'}.get(key, key): compact(child)
                for key, child in value.items()
                if (child is not None or key == 'answer' and value.get('status') == 'answered')
                and not (key == 'either' and child is False)}
    return value


def normalize(kind, row, function):
    value = {'function': function, 'position': row['position'], 'status': row['status']}
    for name in ('id', 'source', 'detail'):
        item = row.get(name)
        if item is not None:
            value[name] = compact(json.loads(item) if kind == 'sqlite' and name != 'id' else item)
            if name == 'source' and value[name].get('name') is None:
                value[name].pop('name', None)
    if row.get('probability') is not None:
        value['probability'] = row['probability']
    if row['status'] != 'answered':
        assert row['answer'] is None, row
    if row['status'] != 'failed':
        assert all(row[name] is None for name in ('error_code', 'error_message', 'error_http_status')), row
    if row['status'] == 'failed':
        value['error'] = {'code': row['error_code'], 'message': row['error_message']}
        if row['error_http_status'] is not None:
            value['error']['http_status'] = row['error_http_status']
    elif row['status'] == 'answered':
        answer = row.get('answer')
        if kind == 'sqlite' and answer is not None:
            if function in ('decide', 'filter'):
                assert type(answer) is int and answer in (0, 1), row
                answer = bool(answer)
            elif function in ('tag', 'find', 'recognize', 'relate', 'annotate'):
                answer = json.loads(answer)
        if function == 'annotate' and 'detail' in value:
            outcomes = value.pop('detail')
            bare = {name: compact(child) for name, child in answer.items()}
            assert bare == {name: child.get('answer') if child['status'] == 'answered' else None
                              for name, child in outcomes.items()}, row
            answer = outcomes
        else:
            answer = compact(answer)
        value['answer'] = answer
    if function == 'filter':
        assert row['status'] == 'answered' and value.get('answer') is True, row
    return value


def sqlite_routine_check(executable, extension):
    """Exercise SQLite thinkthen_run with lockfile verification, tamper refusal and reparse refusal."""
    load_path = json.dumps(str(extension).replace('\\', '/'), ensure_ascii=False)

    def run_sqlite(sql_body, routines_dir):
        script = (
            '.bail on\n.load ' + load_path + '\n.output ' + json.dumps(os.devnull) + '\n'
            + "SELECT thinkthen_set('backend', 'stub');\n.output\n.mode json\n"
            + sql_body
        )
        env = {key: value for key, value in os.environ.items() if key != 'THINKTHEN_SQL_MAX_REQUESTS'}
        env['THINKTHEN_SQL_ROUTINES'] = str(routines_dir)
        return subprocess.run([str(executable), ':memory:'], input=script, text=True,
                              encoding='utf-8', capture_output=True, env=env, timeout=120)

    with tempfile.TemporaryDirectory(prefix='thinkthen-sqlite-routine-') as temporary:
        base = Path(temporary).resolve()
        routines_dir = base / 'routines'
        (routines_dir / 'dq').mkdir(parents=True)
        if os.name != 'nt':
            os.chmod(routines_dir, 0o755)
            os.chmod(routines_dir / 'dq', 0o755)
        routine_bytes = (json.dumps(SQLITE_ROUTINE, indent=2) + '\n').encode('utf-8')
        routine_path = routines_dir / 'dq/phi-leak.json'
        routine_path.write_bytes(routine_bytes)
        digest = 'sha256:' + hashlib.sha256(routine_bytes).hexdigest()
        lock = {
            'schema_version': 1,
            'pack': 'std',
            'routines': {
                'dq/phi-leak': {
                    'path': 'dq/phi-leak.json',
                    'sha256': digest,
                },
            },
        }
        (routines_dir / 'thinkthen.lock.json').write_text(json.dumps(lock, indent=2) + '\n', encoding='utf-8')

        query = (
            'CREATE TABLE notes(id INTEGER PRIMARY KEY, body TEXT);\n'
            "INSERT INTO notes VALUES (1, 'alpha'), (2, 'beta'), (3, 'gamma'), (4, 'delta'), (5, 'epsilon'), (6, 'zeta');\n"
            'SELECT r.id AS id, typeof(r.answer) AS answer_type, r.answer AS run_answer, '
            'd.answer AS decide_answer, r.status AS status, r.source AS source '
            "FROM thinkthen_run('SELECT id, body AS record FROM notes ORDER BY id', 'std:dq/phi-leak') r "
            'JOIN ('
            'SELECT id, answer FROM thinkthen_decide '
            "WHERE source_sql = 'SELECT id, json_object(''text'', body) AS record FROM notes ORDER BY id' "
            "AND format = 'json' AND question = 'Ready?' AND field = '/text'"
            ') d ON r.id = d.id ORDER BY r.id;\n'
        )
        completed = run_sqlite(query, routines_dir)
        if completed.returncode != 0:
            code = completed.returncode
            raise RuntimeError(
                f'sqlite thinkthen_run: exit code {code} (0x{code & 0xFFFFFFFF:08X})\n'
                f'standard output:\n{completed.stdout}\nstandard error:\n{completed.stderr}'
            )
        rows = json.loads(completed.stdout)
        assert len(rows) == 6, rows
        assert [row['id'] for row in rows] == [1, 2, 3, 4, 5, 6], rows
        for row in rows:
            assert row['status'] == 'answered', row
            assert row['answer_type'] == 'integer', row
            assert type(row['run_answer']) is int and row['run_answer'] in (0, 1), row
            assert row['run_answer'] == row['decide_answer'], row
            source = json.loads(row['source'])
            assert source['routine_id'] == 'std:dq/phi-leak', source
            assert source['routine_hash'] == digest, source
        assert {row['run_answer'] for row in rows} == {0, 1}, rows

        refusal_query = "SELECT * FROM thinkthen_run('SELECT 1 AS id, ''alpha'' AS record', 'std:dq/phi-leak');\n"
        link_dir = base / 'routines-link'
        try:
            if os.name == 'nt':
                subprocess.run([os.environ.get('COMSPEC', 'cmd.exe'), '/d', '/c', 'mklink', '/J',
                                str(link_dir), str(routines_dir)], capture_output=True, text=True, check=True)
            else:
                link_dir.symlink_to(routines_dir)
            reparse = run_sqlite(refusal_query, link_dir)
            assert reparse.returncode != 0 and 'usage.not-allowed' in (reparse.stdout + reparse.stderr), (
                reparse.returncode, reparse.stdout, reparse.stderr)
        finally:
            if link_dir.exists() or link_dir.is_symlink():
                if os.name == 'nt':
                    os.rmdir(link_dir)
                else:
                    link_dir.unlink()

        tampered_routine = dict(SQLITE_ROUTINE, description='Tampered routine body')
        routine_path.write_text(json.dumps(tampered_routine, indent=2) + '\n', encoding='utf-8')
        tampered = run_sqlite(refusal_query, routines_dir)
        assert tampered.returncode != 0 and 'usage.not-allowed' in (tampered.stdout + tampered.stderr), (
            tampered.returncode, tampered.stdout, tampered.stderr)
    print('candidate sqlite: thinkthen_run routine check passes')


def main(argv=None):
    kind, executable, extension, fixture = (sys.argv[1:] if argv is None else argv)
    cases = [(case, False) for case in json.loads(Path(fixture).read_text(encoding='utf-8'))]
    for case, _ in tuple(cases):
        if case['request']['question']['function'] != 'filter':
            continue
        # Keep the canonical failed-record case; also consume its valid prefix and
        # its first (not kept) record without changing the question or positions.
        first_failed = next(row['position'] for row in case['expected'] if row['status'] == 'failed')
        assert case['expected'][0]['answer'] is False, case
        for count in (first_failed - 1, 1):
            cases.append(({**case, 'request': {**case['request'],
                'records': case['request']['records'][:count]}, 'expected': case['expected'][:count]}, False))
    if kind == 'sqlite':
        shared = cases[0][0]
        request = shared['request']
        cases.append(({**shared, 'request': {**request,
            'question': {**request['question'], 'field': '/body'},
            'records': [{'body': record} for record in request['records']]}}, True))

    for case, selected_field in cases:
        request = case['request']
        question = request['question']
        function = question['function']
        settings = settings_sql(kind, case['client'])
        if kind == 'sqlite':
            cells = [quote(kind, json.dumps(record)) for record in request['records']]
            source = ' UNION ALL '.join('SELECT ' + cell + ' AS record' for cell in cells) if cells else 'SELECT NULL AS record WHERE 0'
            constraints = ['source_sql = ' + quote(kind, source), "format = 'json'"]
            for name, item in question.items():
                if name == 'function':
                    continue
                if name == 'threshold' and isinstance(item, dict):
                    constraints.extend(bound + ' = ' + scalar(kind, number) for bound, number in item.items())
                else:
                    constraints.append(name + ' = ' + (quote(kind, json.dumps(item)) if isinstance(item, (dict, list)) else scalar(kind, item)))
            if 'name' in request:
                constraints.append('name = ' + quote(kind, request['name']))
            statement = 'SELECT * FROM thinkthen_' + function + ' WHERE ' + ' AND '.join(constraints) + ';'
            load_path = json.dumps(extension.replace('\\', '/'), ensure_ascii=False)
            sql = ('.bail on\n.load ' + load_path + '\n.output ' + json.dumps(os.devnull) + '\n'
                   + settings + '.output\n.mode json\n' + statement)
            command = [executable, ':memory:']
        else:
            args = arguments(kind, question)
            if 'name' in request:
                args.append(('name', quote(kind, request['name'])))
            if kind.startswith('duckdb'):
                values = ','.join(f'({i},{quote(kind, json.dumps(record))}::JSON)' for i, record in enumerate(request['records']))
                source = (f'(SELECT value AS record FROM (VALUES {values}) input(n,value) ORDER BY n)'
                          if values else '(SELECT NULL::JSON AS record WHERE false)')
                ordered = [value for key, value in args if key == 'question']
                ordered.extend(key + ' := ' + value for key, value in args if key != 'question')
                invocation = 'thinkthen_' + function + '(' + source + ''.join(', ' + value for value in ordered) + ')'
                sql = 'LOAD ' + quote(kind, extension) + '; ' + settings + 'SELECT to_json(t)::VARCHAR AS row FROM ' + invocation + ' t;'
                command = [executable, '-unsigned', '-json', ':memory:']
            else:
                assert kind == 'postgres', kind
                source = 'SELECT value AS record FROM jsonb_array_elements(' + quote(kind, json.dumps(request['records'])) + '::jsonb) WITH ORDINALITY input(value,n) ORDER BY n'
                invocation = 'thinkthen.' + function + '(' + quote(kind, source) + ''.join(', ' + key + ' => ' + value for key, value in args) + ')'
                sql = settings + "SELECT coalesce(json_agg(row_to_json(t)), '[]') FROM " + invocation + ' t;'
                command = [executable, '-X', '-A', '-t', '-v', 'ON_ERROR_STOP=1']
        failed = [row for row in case['expected'] if row['status'] == 'failed'] if function == 'filter' else []
        expected_failure = None
        if failed:
            first = failed[0]
            expected_failure = (f"{len(failed)} of {len(case['expected'])} records failed; "
                                f"the first, at position {first['position']}, failed with "
                                f"{first['error']['code']}: {first['error']['message']}")
        failure = None
        if kind == 'duckdb-python':
            import duckdb
            try:
                with duckdb.connect(config={'allow_unsigned_extensions': True}) as connection:
                    result = connection.execute(sql)
                    columns = [column[0] for column in result.description]
                    result = [dict(zip(columns, row)) for row in result.fetchall()]
            except duckdb.Error as error:
                failure = str(error)
        else:
            completed = subprocess.run(command, input=sql, text=True, encoding='utf-8', capture_output=True)
            if code := completed.returncode:
                # A native crash on Windows exits with an NTSTATUS such as 0xC0000005 and no message.
                failure = (f'exit code {code} (0x{code & 0xFFFFFFFF:08X})\n'
                           f'standard output:\n{completed.stdout}\nstandard error:\n{completed.stderr}')
        if expected_failure is not None:
            assert failure is not None and expected_failure in failure, (kind, function, expected_failure, failure)
            continue
        if failure is not None:
            raise RuntimeError(f'{kind} {function}: {failure}')
        if kind != 'duckdb-python':
            lines = completed.stdout.strip().splitlines()
            if kind == 'sqlite':
                # JSON mode prints nothing for zero rows; any nonempty output must
                # be a complete JSON result, rather than an ignored diagnostic.
                result = json.loads(completed.stdout) if lines else []
            else:
                start = next(i for i, line in enumerate(lines) if line.lstrip().startswith('['))
                result = json.loads('\n'.join(lines[start:]))
        if kind.startswith('duckdb'):
            result = [json.loads(row['row']) for row in result]
        actual = [normalize(kind, row, function) for row in result]
        expected = [row for row in case['expected'] if function != 'filter'
                    or (row['status'] == 'answered' and row.get('answer') is True)]
        if selected_field:
            for row, wanted in zip(actual, expected, strict=True):
                identity = row['source']['question_identity']
                assert len(identity) == 64 and all(character in '0123456789abcdef' for character in identity), identity
                assert identity != wanted['source']['question_identity'], identity
                assert {key: value for key, value in row['source'].items() if key != 'question_identity'} == {
                    key: value for key, value in wanted['source'].items() if key != 'question_identity'}, row
            actual = [{key: value for key, value in row.items() if key != 'source'} for row in actual]
            expected = [{key: value for key, value in row.items() if key != 'source'} for row in expected]
        if kind == 'sqlite':
            for row, wanted in zip(actual, expected, strict=True):
                if 'probability' in row and 'probability' in wanted:
                    assert math.isclose(row['probability'], wanted['probability'], rel_tol=0,
                                        abs_tol=math.ulp(wanted['probability'])), (kind, function, row, wanted)
                    row['probability'] = wanted['probability']
        assert actual == expected, (kind, function, actual, expected)
    print(f'candidate {kind}: {len(cases)} stub cases pass')
    if kind == 'sqlite':
        sqlite_routine_check(executable, extension)


if __name__ == '__main__':
    main()
