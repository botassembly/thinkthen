"""Exercise PostgreSQL thinkthen.run, dynamic thinkthen.choose, re-entrancy guards, per-call request limits, and 0.3.0->0.3.1 schema upgrade."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from contextlib import closing

import psycopg2
from migration_cases import fixture as loopback_fixture


PHI_ROUTINE = {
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

MULTI_ROUTINE = {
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


SQL_0_3_0 = r"""\echo Use "CREATE EXTENSION thinkthen" to load this file. \quit

CREATE TYPE thinkthen.status AS ENUM ('answered', 'unsure', 'failed');
COMMENT ON TYPE thinkthen.status IS 'How a record ended: answered, unsure (answer is NULL) or failed (answer is NULL and error_code says why).';

CREATE TYPE thinkthen.error_code AS ENUM ('usage.threshold', 'usage.question', 'usage.name', 'usage.settings', 'usage.backend', 'usage.url', 'usage.key-missing', 'usage.batch', 'usage.pointer', 'usage.sql-policy', 'usage.sql-selection', 'usage.abi', 'usage.closed', 'usage.function', 'usage.record-kind', 'usage.offsets', 'usage.argument', 'usage.option', 'usage.column', 'usage.sheet', 'usage.output', 'usage.table', 'usage.experiment', 'usage.held-out-spent', 'usage.saved-answers', 'usage.shell', 'usage.price', 'usage.not-allowed', 'record.json', 'record.missing', 'record.too-large', 'record.invalid', 'record.empty', 'backend.transport', 'backend.status', 'backend.reply', 'local.cancelled', 'local.io', 'local.toolbox', 'local.accounting', 'local.request-limit', 'local.eval', 'internal.bug');
COMMENT ON TYPE thinkthen.error_code IS 'The engine''s error codes, rewritten from the engine''s list when the package is built. A failed row carries one in error_code; a raised error carries one in DETAIL.';

CREATE TYPE thinkthen.source AS (question_identity text, name text, backend text, model text);
COMMENT ON TYPE thinkthen.source IS 'Which question, name, backend and model produced a row.';

CREATE TYPE thinkthen.rule AS (source text, target text, relation text, reads text, either boolean);
COMMENT ON TYPE thinkthen.rule IS 'A relation for relate to look for: its source and target kinds, the relation name, optional reading text, and whether either direction counts.';

CREATE TYPE thinkthen.span AS (text text, start_offset integer, end_offset integer);
COMMENT ON TYPE thinkthen.span IS 'Matched text and where it starts and ends, in characters from 0, end exclusive.';

CREATE TYPE thinkthen.recognized_name AS (kind text, text text, start_offset integer, end_offset integer, probability float8);
COMMENT ON TYPE thinkthen.recognized_name IS 'A name recognize found: its text, kind, character offsets (end exclusive) and probability.';

CREATE TYPE thinkthen.endpoint AS (kind text, text text, start_offset integer, end_offset integer);
COMMENT ON TYPE thinkthen.endpoint IS 'One end of a relation: its text, kind and character offsets (end exclusive).';

CREATE TYPE thinkthen.relation AS (source thinkthen.endpoint, target thinkthen.endpoint, relation text, probability float8, either boolean);
COMMENT ON TYPE thinkthen.relation IS 'A relation relate found between two names.';

CREATE FUNCTION thinkthen.decide(source_sql text, question text, threshold float8 DEFAULT NULL, low float8 DEFAULT NULL, high float8 DEFAULT NULL, field text DEFAULT NULL, yes_means text DEFAULT NULL, no_means text DEFAULT NULL, name text DEFAULT NULL, params jsonb DEFAULT '[]'::jsonb, record_column name DEFAULT 'record', id_column name DEFAULT NULL)
RETURNS TABLE("position" bigint, id jsonb, record text, answer boolean, probability float8, status thinkthen.status, error_code thinkthen.error_code, error_message text, error_http_status integer, source thinkthen.source, detail jsonb)
AS 'MODULE_PATHNAME', 'thinkthen_pg_decide' LANGUAGE C VOLATILE PARALLEL UNSAFE;
REVOKE EXECUTE ON FUNCTION thinkthen.decide(text, text, float8, float8, float8, text, text, text, text, jsonb, name, name) FROM PUBLIC;
COMMENT ON FUNCTION thinkthen.decide(text, text, float8, float8, float8, text, text, text, text, jsonb, name, name) IS 'Answer a yes-or-no question about each record of source_sql. answer is true or false, and NULL when unsure or failed, so test it with IS TRUE or IS FALSE. Example: SELECT id, answer AS is_refund FROM thinkthen.decide($$SELECT id, body AS record FROM tickets$$, ''Does the customer ask for a refund?'')';

CREATE FUNCTION thinkthen.choose(source_sql text, question text, choices text[], threshold float8 DEFAULT NULL, field text DEFAULT NULL, descriptions jsonb DEFAULT NULL, name text DEFAULT NULL, params jsonb DEFAULT '[]'::jsonb, record_column name DEFAULT 'record', id_column name DEFAULT NULL)
RETURNS TABLE("position" bigint, id jsonb, record text, answer text, probability float8, status thinkthen.status, error_code thinkthen.error_code, error_message text, error_http_status integer, source thinkthen.source, detail jsonb)
AS 'MODULE_PATHNAME', 'thinkthen_pg_choose' LANGUAGE C VOLATILE PARALLEL UNSAFE;
REVOKE EXECUTE ON FUNCTION thinkthen.choose(text, text, text[], float8, text, jsonb, text, jsonb, name, name) FROM PUBLIC;
COMMENT ON FUNCTION thinkthen.choose(text, text, text[], float8, text, jsonb, text, jsonb, name, name) IS 'Pick one of choices for each record of source_sql. answer is the choice, NULL when unsure or failed. Example: SELECT id, answer AS team FROM thinkthen.choose($$SELECT id, body AS record FROM tickets$$, ''Which team owns this?'', choices => ARRAY[''billing'',''shipping''])';

CREATE FUNCTION thinkthen.tag(source_sql text, question text, labels text[], threshold float8 DEFAULT NULL, field text DEFAULT NULL, descriptions jsonb DEFAULT NULL, name text DEFAULT NULL, params jsonb DEFAULT '[]'::jsonb, record_column name DEFAULT 'record', id_column name DEFAULT NULL)
RETURNS TABLE("position" bigint, id jsonb, record text, answer text[], probability float8, status thinkthen.status, error_code thinkthen.error_code, error_message text, error_http_status integer, source thinkthen.source, detail jsonb)
AS 'MODULE_PATHNAME', 'thinkthen_pg_tag' LANGUAGE C VOLATILE PARALLEL UNSAFE;
REVOKE EXECUTE ON FUNCTION thinkthen.tag(text, text, text[], float8, text, jsonb, text, jsonb, name, name) FROM PUBLIC;
COMMENT ON FUNCTION thinkthen.tag(text, text, text[], float8, text, jsonb, text, jsonb, name, name) IS 'Pick every label that applies to each record of source_sql. answer is the array of labels, NULL when unsure or failed. Example: SELECT id, answer AS topics FROM thinkthen.tag($$SELECT id, body AS record FROM tickets$$, ''Which topics apply?'', labels => ARRAY[''refund'',''delivery''])';

CREATE FUNCTION thinkthen.score(source_sql text, question text, levels text[], field text DEFAULT NULL, descriptions jsonb DEFAULT NULL, name text DEFAULT NULL, params jsonb DEFAULT '[]'::jsonb, record_column name DEFAULT 'record', id_column name DEFAULT NULL)
RETURNS TABLE("position" bigint, id jsonb, record text, answer float8, probability float8, status thinkthen.status, error_code thinkthen.error_code, error_message text, error_http_status integer, source thinkthen.source, detail jsonb)
AS 'MODULE_PATHNAME', 'thinkthen_pg_score' LANGUAGE C VOLATILE PARALLEL UNSAFE;
REVOKE EXECUTE ON FUNCTION thinkthen.score(text, text, text[], text, jsonb, text, jsonb, name, name) FROM PUBLIC;
COMMENT ON FUNCTION thinkthen.score(text, text, text[], text, jsonb, text, jsonb, name, name) IS 'Score each record of source_sql from 0 (the first level) to 1 (the last level). answer is the score, NULL when failed. Example: SELECT id, answer AS urgency FROM thinkthen.score($$SELECT id, body AS record FROM tickets$$, ''How urgent is this?'', levels => ARRAY[''low'',''high''])';

CREATE FUNCTION thinkthen.filter(source_sql text, question text, threshold float8 DEFAULT NULL, low float8 DEFAULT NULL, high float8 DEFAULT NULL, field text DEFAULT NULL, yes_means text DEFAULT NULL, no_means text DEFAULT NULL, failures text DEFAULT 'raise', name text DEFAULT NULL, params jsonb DEFAULT '[]'::jsonb, record_column name DEFAULT 'record', id_column name DEFAULT NULL)
RETURNS TABLE("position" bigint, id jsonb, record text, answer boolean, probability float8, status thinkthen.status, error_code thinkthen.error_code, error_message text, error_http_status integer, source thinkthen.source, detail jsonb)
AS 'MODULE_PATHNAME', 'thinkthen_pg_filter' LANGUAGE C VOLATILE PARALLEL UNSAFE;
REVOKE EXECUTE ON FUNCTION thinkthen.filter(text, text, float8, float8, float8, text, text, text, text, text, jsonb, name, name) FROM PUBLIC;
COMMENT ON FUNCTION thinkthen.filter(text, text, float8, float8, float8, text, text, text, text, text, jsonb, name, name) IS 'Return only the records of source_sql for which the answer is yes. No records are left out for being unsure: filter takes one bar only. If any record fails, the shared call raises one error after every record is judged. Example: SELECT id FROM thinkthen.filter($$SELECT id, body AS record FROM tickets$$, ''Does the customer ask for a refund?'')';

CREATE FUNCTION thinkthen.rank(source_sql text, question text, levels text[], top bigint DEFAULT NULL, field text DEFAULT NULL, descriptions jsonb DEFAULT NULL, name text DEFAULT NULL, params jsonb DEFAULT '[]'::jsonb, record_column name DEFAULT 'record', id_column name DEFAULT NULL)
RETURNS TABLE("position" bigint, id jsonb, record text, answer bigint, probability float8, status thinkthen.status, error_code thinkthen.error_code, error_message text, error_http_status integer, source thinkthen.source, detail jsonb)
AS 'MODULE_PATHNAME', 'thinkthen_pg_rank' LANGUAGE C VOLATILE PARALLEL UNSAFE;
REVOKE EXECUTE ON FUNCTION thinkthen.rank(text, text, text[], bigint, text, jsonb, text, jsonb, name, name) FROM PUBLIC;
COMMENT ON FUNCTION thinkthen.rank(text, text, text[], bigint, text, jsonb, text, jsonb, name, name) IS 'Rank the records of source_sql from the last level down; answer 1 is the highest. top keeps only that many answered rows. Failed rows follow in input order. Example: SELECT id, answer AS urgency_rank FROM thinkthen.rank($$SELECT id, body AS record FROM tickets$$, ''How urgent is this?'', levels => ARRAY[''low'',''high''], top => 3)';

CREATE FUNCTION thinkthen.find(source_sql text, question text, threshold float8 DEFAULT NULL, field text DEFAULT NULL, name text DEFAULT NULL, params jsonb DEFAULT '[]'::jsonb, record_column name DEFAULT 'record', id_column name DEFAULT NULL)
RETURNS TABLE("position" bigint, id jsonb, record text, answer thinkthen.span, probability float8, status thinkthen.status, error_code thinkthen.error_code, error_message text, error_http_status integer, source thinkthen.source, detail jsonb)
AS 'MODULE_PATHNAME', 'thinkthen_pg_find' LANGUAGE C VOLATILE PARALLEL UNSAFE;
REVOKE EXECUTE ON FUNCTION thinkthen.find(text, text, float8, text, text, jsonb, name, name) FROM PUBLIC;
COMMENT ON FUNCTION thinkthen.find(text, text, float8, text, text, jsonb, name, name) IS 'Find the line of each record of source_sql that answers the question. answer is the matched span, NULL when no line answers (status answered), when unsure, or when failed. Example: SELECT id, (answer).text AS meeting_line FROM thinkthen.find($$SELECT id, body AS record FROM notes$$, ''When is the meeting?'')';

CREATE FUNCTION thinkthen.recognize(source_sql text, kinds text[], threshold float8 DEFAULT NULL, field text DEFAULT NULL, name text DEFAULT NULL, params jsonb DEFAULT '[]'::jsonb, record_column name DEFAULT 'record', id_column name DEFAULT NULL)
RETURNS TABLE("position" bigint, id jsonb, record text, answer thinkthen.recognized_name[], probability float8, status thinkthen.status, error_code thinkthen.error_code, error_message text, error_http_status integer, source thinkthen.source, detail jsonb)
AS 'MODULE_PATHNAME', 'thinkthen_pg_recognize' LANGUAGE C VOLATILE PARALLEL UNSAFE;
REVOKE EXECUTE ON FUNCTION thinkthen.recognize(text, text[], float8, text, text, jsonb, name, name) FROM PUBLIC;
COMMENT ON FUNCTION thinkthen.recognize(text, text[], float8, text, text, jsonb, name, name) IS 'Recognize names of the given kinds in each record of source_sql. answer is the array of names found. Example: SELECT id, n.text AS person FROM thinkthen.recognize($$SELECT id, body AS record FROM notes$$, kinds => ARRAY[''person'']) r, unnest(r.answer) n';

CREATE FUNCTION thinkthen.relate(source_sql text, rules thinkthen.rule[], threshold float8 DEFAULT NULL, field text DEFAULT NULL, name text DEFAULT NULL, params jsonb DEFAULT '[]'::jsonb, record_column name DEFAULT 'record', id_column name DEFAULT NULL)
RETURNS TABLE("position" bigint, id jsonb, record text, answer thinkthen.relation[], probability float8, status thinkthen.status, error_code thinkthen.error_code, error_message text, error_http_status integer, source thinkthen.source, detail jsonb)
AS 'MODULE_PATHNAME', 'thinkthen_pg_relate' LANGUAGE C VOLATILE PARALLEL UNSAFE;
REVOKE EXECUTE ON FUNCTION thinkthen.relate(text, thinkthen.rule[], float8, text, text, jsonb, name, name) FROM PUBLIC;
COMMENT ON FUNCTION thinkthen.relate(text, thinkthen.rule[], float8, text, text, jsonb, name, name) IS 'Find the relations named by rules in each record of source_sql. answer is the array of relations found. Example: SELECT id, answer AS employment FROM thinkthen.relate($$SELECT id, body AS record FROM notes$$, rules => ARRAY[ROW(''person'',''organization'',''works_for'',NULL,false)::thinkthen.rule])';

CREATE FUNCTION thinkthen.annotate(source_sql text, questions jsonb, field text DEFAULT NULL, name text DEFAULT NULL, params jsonb DEFAULT '[]'::jsonb, record_column name DEFAULT 'record', id_column name DEFAULT NULL)
RETURNS TABLE("position" bigint, id jsonb, record text, answer jsonb, probability float8, status thinkthen.status, error_code thinkthen.error_code, error_message text, error_http_status integer, source thinkthen.source, detail jsonb)
AS 'MODULE_PATHNAME', 'thinkthen_pg_annotate' LANGUAGE C VOLATILE PARALLEL UNSAFE;
REVOKE EXECUTE ON FUNCTION thinkthen.annotate(text, jsonb, text, text, jsonb, name, name) FROM PUBLIC;
COMMENT ON FUNCTION thinkthen.annotate(text, jsonb, text, text, jsonb, name, name) IS 'Ask every question in questions about each record of source_sql. answer maps each question''s name to its bare answer, JSON null when that question is unsure or failed; detail holds each question''s full outcome. Example: SELECT id, (answer->''refund'')::boolean AS is_refund FROM thinkthen.annotate($$SELECT id, body AS record FROM tickets$$, questions => ''{"refund": {"function": "decide", "question": "Does the customer ask for a refund?"}}'')';

CREATE FUNCTION thinkthen.call(request jsonb)
RETURNS TABLE(result jsonb)
AS 'MODULE_PATHNAME', 'thinkthen_pg_call' LANGUAGE C VOLATILE PARALLEL UNSAFE;
REVOKE EXECUTE ON FUNCTION thinkthen.call(jsonb) FROM PUBLIC;
COMMENT ON FUNCTION thinkthen.call(jsonb) IS 'Run any operation the library offers, from a request written as JSON, and give each result as JSON. It runs only operations that read no file and start no program. Example: SELECT jsonb_path_query(result, ''$.operations[*].name'') FROM thinkthen.call(''{"operation": "describe"}'')';
"""


def write_locked_routines(root, definitions):
    entries = {}
    for routine_id, rel_path, spec in definitions:
        target = root / rel_path
        target.parent.mkdir(parents=True, exist_ok=True)
        payload = json.dumps(spec, sort_keys=True).encode('utf-8')
        target.write_bytes(payload)
        entries[routine_id] = {
            'path': rel_path,
            'sha256': 'sha256:' + hashlib.sha256(payload).hexdigest(),
        }
    (root / 'thinkthen.lock.json').write_text(
        json.dumps({'schema_version': 1, 'routines': entries}, sort_keys=True)
    )
    return entries


def verify(options, server, query, failure, set_settings, fixture, child_environment):
    with tempfile.TemporaryDirectory(prefix='thinkthen-pg-routines-') as scratch:
        routines_dir = Path(scratch) / 'routines'
        routines_dir.mkdir(mode=0o755)
        locked = write_locked_routines(routines_dir, [
            ('std:dq/phi-leak', 'std/dq/phi-leak.json', PHI_ROUTINE),
            ('std:dq/triage', 'std/dq/triage.json', MULTI_ROUTINE),
        ])

        # 1. thinkthen.run, thinkthen.call hard wall, REVOKE EXECUTE, dynamic choose, re-entrancy guards, lockfile fail-closed.
        with server(child_environment()) as database:
            query(database, "SET thinkthen.allowed_backends = 'stub:*'")
            query(database, "SET thinkthen.backend = 'stub'")
            query(database, "SET thinkthen.routines_dir = %s", (str(routines_dir),))
            # Hard wall (B2): thinkthen.call ALWAYS refuses operation "routine".
            for req in (
                '{"operation":"routine","action":"list"}',
                '{"operation":"routine","action":"describe","id":"std:dq/phi-leak"}',
                '{"operation":"routine","action":"run","id":"std:dq/phi-leak","records":["Patient Jane"]}',
            ):
                failure(database, "SELECT * FROM thinkthen.call(%s::jsonb)", '22023', 'usage.not-allowed', (req,))

            # Exact 10-column shape, id jsonb, source thinkthen.source, params binding, and multi-step execution without ad-hoc OS threads.
            query(database, "CREATE TABLE public.notes(id integer PRIMARY KEY, body text)")
            query(database, "INSERT INTO public.notes VALUES (10, 'Patient Jane Doe'), (20, 'Benign note')")
            cols = query(database, """SELECT a.name, format_type(a.type, NULL)
                FROM pg_proc p, unnest(p.proargnames, p.proargmodes::text[], p.proallargtypes) WITH ORDINALITY a(name, mode, type, n)
                WHERE p.pronamespace = 'thinkthen'::regnamespace AND p.proname = 'run' AND a.mode = 't'
                ORDER BY a.n""")
            expected_cols = [
                ('position', 'bigint'),
                ('id', 'jsonb'),
                ('status', 'thinkthen.status'),
                ('answer', 'jsonb'),
                ('probability', 'double precision'),
                ('detail', 'jsonb'),
                ('rule', 'jsonb'),
                ('source', 'thinkthen.source'),
                ('error_code', 'thinkthen.error_code'),
                ('error_message', 'text'),
            ]
            assert [(c, t.removeprefix('thinkthen.')) for c, t in cols] == [
                (c, t.removeprefix('thinkthen.')) for c, t in expected_cols
            ], cols

            rows = query(database, """SELECT position, id, status, answer, probability, detail, rule,
                    (r.source).routine_id, (r.source).routine_hash, (r.source).backend, (r.source).model,
                    ((r.source).service_identity).adapter_path, ((r.source).service_identity).address_digest,
                    ((r.source).service_identity).model, error_code, error_message
                FROM thinkthen.run('SELECT id, body AS record FROM notes WHERE id = $1 ORDER BY id', 'std:dq/phi-leak', '[10]'::jsonb) AS r""")
            assert len(rows) == 1 and rows[0][0] == 1 and rows[0][1] == 10 and rows[0][2] == 'answered', rows
            assert isinstance(rows[0][3], bool) and rows[0][6] is None and rows[0][14] is None and rows[0][15] is None, rows
            assert rows[0][7] == 'std:dq/phi-leak', rows
            assert rows[0][8] == locked['std:dq/phi-leak']['sha256'], rows
            assert rows[0][9] == 'stub' and rows[0][10], rows
            assert rows[0][11] == 'stub' and rows[0][12] and rows[0][12].startswith('sha256:') and rows[0][13] == rows[0][10], rows

            multi = query(database, """SELECT position, id, status, answer, detail, rule,
                    (r.source).routine_id, (r.source).routine_hash, ((r.source).service_identity).address_digest
                FROM thinkthen.run('SELECT id, body AS record FROM notes ORDER BY id', 'std:dq/triage') AS r""")
            assert len(multi) == 2 and all(
                r[2] == 'answered' and isinstance(r[3], dict) and 'flag' in r[3]
                and r[6] == 'std:dq/triage'
                and r[7] == locked['std:dq/triage']['sha256']
                and r[8] and r[8].startswith('sha256:')
                for r in multi
            ), multi

            # Sibling JOIN of two thinkthen.run calls succeeds.
            joined = query(database, """SELECT a.id, a.answer, b.answer
                FROM thinkthen.run('SELECT id, body AS record FROM notes ORDER BY id', 'std:dq/phi-leak') a
                JOIN thinkthen.run('SELECT id, body AS record FROM notes ORDER BY id', 'std:dq/phi-leak') b
                ON a.id = b.id ORDER BY a.id""")
            assert len(joined) == 2 and [row[0] for row in joined] == [10, 20], joined

            # Recursive source_sql refused with usage.not-allowed, followed by clean recovery.
            for nested in (
                "SELECT * FROM thinkthen.run($$SELECT id, answer::text AS record FROM thinkthen.run('SELECT id, body AS record FROM notes', 'std:dq/phi-leak')$$, 'std:dq/phi-leak')",
                "SELECT * FROM thinkthen.decide($$SELECT id, record FROM thinkthen.decide('SELECT id, body AS record FROM notes', 'Ready?')$$, 'Ready?')",
            ):
                failure(database, nested, '22023', 'usage.not-allowed')
            assert len(query(database, "SELECT * FROM thinkthen.run('SELECT id, body AS record FROM notes WHERE id = 10', 'std:dq/phi-leak')")) == 1

            # Dynamic thinkthen.choose overload (choices_field AND record_column + choices_column).
            query(database, "CREATE TABLE public.items(id integer PRIMARY KEY, note text, candidates text[], payload jsonb)")
            query(database, """INSERT INTO public.items VALUES
                (1, 'Double charged', ARRAY['billing','shipping'], '{"text":"Double charged","candidates":["billing","shipping"]}'::jsonb),
                (2, 'Lost package', ARRAY['shipping','billing'], '{"text":"Lost package","candidates":[{"name":"shipping","description":"delivery"},{"name":"billing","description":"invoices"}]}'::jsonb)""")
            dyn_col = query(database, """SELECT id, answer, status FROM thinkthen.choose(
                'SELECT id, note, candidates FROM items ORDER BY id', 'Which team?',
                record_column => 'note', choices_column => 'candidates')""")
            assert len(dyn_col) == 2 and all(r[2] == 'answered' and r[1] in ('billing', 'shipping') for r in dyn_col), dyn_col
            dyn_field = query(database, """SELECT id, answer, status FROM thinkthen.choose(
                'SELECT id, payload AS record FROM public.items ORDER BY id', 'Which team?',
                choices_field => '/candidates', field => '/text')""")
            assert len(dyn_field) == 2 and all(r[2] == 'answered' and r[1] in ('billing', 'shipping') for r in dyn_field), dyn_field
            # Crafted text choices_column must NOT inject sibling JSON keys or overwrite "text";
            # invalid JSON fails cleanly at the row level while valid rows in the batch still answer.
            query(database, "CREATE TABLE public.text_choices(id integer PRIMARY KEY, note text, candidates text)")
            query(database, """INSERT INTO public.text_choices VALUES
                (1, 'Double charged', '["billing","shipping"]'),
                (2, 'Keep original text', '["billing","shipping"],"text":"injected override"')""")
            safe_rows = query(database, """SELECT id, status, answer, error_code, record FROM thinkthen.choose(
                'SELECT id, note, candidates FROM public.text_choices ORDER BY id', 'Which team?',
                record_column => 'note', choices_column => 'candidates') ORDER BY id""")
            assert len(safe_rows) == 2, safe_rows
            assert safe_rows[0][0] == 1 and safe_rows[0][1] == 'answered' and safe_rows[0][2] in ('billing', 'shipping'), safe_rows
            assert safe_rows[1][0] == 2 and safe_rows[1][1] == 'failed' and safe_rows[1][2] is None and safe_rows[1][3] == 'record.invalid', safe_rows
            assert json.loads(safe_rows[1][4])['text'] == 'Keep original text', safe_rows[1][4]

            # Privilege checks: REVOKE EXECUTE FROM PUBLIC on thinkthen.run and dynamic thinkthen.choose,
            # and thinkthen.routines_dir is superuser-only.
            query(database, "CREATE ROLE routine_reader LOGIN")
            query(database, "GRANT USAGE ON SCHEMA thinkthen TO routine_reader")
            query(database, "GRANT SELECT ON public.notes, public.items TO routine_reader")
            query(database, "ALTER ROLE routine_reader SET thinkthen.allowed_backends = 'stub:*'")
            query(database, "ALTER ROLE routine_reader SET thinkthen.routines_dir = %s", (str(routines_dir),))
            # Non-superuser cannot change thinkthen.routines_dir once the extension is loaded.
            query(database, "SET ROLE routine_reader")
            failure(database, "SET thinkthen.routines_dir = '/tmp'", '42501')
            # Both new functions refused until explicitly granted.
            failure(database, "SELECT * FROM thinkthen.run('SELECT id, body AS record FROM notes', 'std:dq/phi-leak')", '42501')
            failure(database, "SELECT * FROM thinkthen.choose('SELECT id, note, candidates FROM items', 'Which?', record_column => 'note', choices_column => 'candidates')", '42501')
            query(database, "RESET ROLE")
            query(database, "GRANT EXECUTE ON FUNCTION thinkthen.run(text, text, jsonb, name, name, text, bigint, boolean) TO routine_reader")
            query(database, "GRANT EXECUTE ON FUNCTION thinkthen.choose(text, text, text, text, float8, text, boolean, name, text, jsonb, name, name) TO routine_reader")
            query(database, "GRANT EXECUTE ON FUNCTION thinkthen.call(jsonb) TO routine_reader")
            with closing(psycopg2.connect(database.dsn, user='routine_reader')) as unpriv:
                unpriv.autocommit = True
                # A placeholder SET before library load is discarded when _PG_init registers PGC_SUSET.
                query(unpriv, "SET thinkthen.routines_dir = '/tmp'")
                query(unpriv, "SET thinkthen.backend = 'stub'")
                assert len(query(unpriv, "SELECT * FROM thinkthen.run('SELECT id, body AS record FROM notes', 'std:dq/phi-leak')")) == 2
                failure(unpriv, "SET thinkthen.routines_dir = '/tmp'", '42501')
                assert len(query(unpriv, "SELECT * FROM thinkthen.choose('SELECT id, note, candidates FROM items', 'Which?', record_column => 'note', choices_column => 'candidates')")) == 2
                # Even with EXECUTE on BOTH thinkthen.run AND thinkthen.call, thinkthen.call ALWAYS refuses routine!
                failure(unpriv, "SELECT * FROM thinkthen.call('{\"operation\":\"routine\",\"action\":\"list\"}'::jsonb)", '22023', 'usage.not-allowed')

            # Missing lockfile fails closed.
            unlocked = Path(scratch) / 'unlocked'
            unlocked.mkdir(mode=0o755)
            query(database, "SET thinkthen.routines_dir = %s", (str(unlocked),))
            failure(database, "SELECT * FROM thinkthen.run('SELECT ''alpha'' AS record', 'std:dq/phi-leak')", '22023', 'usage.not-allowed')

            # T4b single-pack lockfile format (top-level "pack" + unqualified routine keys) loads cleanly
            # and refuses mismatched pack aliases.
            single_pack = Path(scratch) / 'single_pack'
            single_pack.mkdir(mode=0o755)
            (single_pack / 'dq').mkdir(parents=True)
            phi_bytes = json.dumps(PHI_ROUTINE, sort_keys=True).encode('utf-8')
            (single_pack / 'dq' / 'phi-leak.json').write_bytes(phi_bytes)
            (single_pack / 'thinkthen.lock.json').write_text(json.dumps({
                'schema_version': 1,
                'pack': 'std',
                'routines': {
                    'dq/phi-leak': {
                        'path': 'dq/phi-leak.json',
                        'sha256': 'sha256:' + hashlib.sha256(phi_bytes).hexdigest(),
                    }
                },
            }))
            query(database, "SET thinkthen.routines_dir = %s", (str(single_pack),))
            sp_rows = query(database, "SELECT position, status, answer FROM thinkthen.run('SELECT ''Patient Jane'' AS record', 'std:dq/phi-leak')")
            assert len(sp_rows) == 1 and sp_rows[0][1] == 'answered' and isinstance(sp_rows[0][2], bool), sp_rows
            failure(database, "SELECT * FROM thinkthen.run('SELECT ''Patient Jane'' AS record', 'other:dq/phi-leak')", '22023', 'usage.name')

        # 2. Fresh per-call THINKTHEN_SQL_MAX_REQUESTS: 1st & 2nd statements succeed on same connection;
        # hitting the limit returns local.request-limit and ZERO rows!
        with loopback_fixture(options.loopback, '--stress', 'healthy') as (_loopback, url):
            env = {
                **child_environment(),
                'THINKTHEN_TEST_LOOPBACK_URL': url,
                'THINKTHEN_API_KEY': 'loopback-test-key',
                'OPENAI_API_KEY': 'loopback-test-key',
                'THINKTHEN_SQL_MAX_REQUESTS': '1',
            }
            with server(env) as database:
                query(database, "SET thinkthen.allowed_backends = 'openai:*'")
                set_settings(database, {'backend': 'openai', 'batch': 1, 'retry': {'max_retries': 0}})
                assert len(query(database, "SELECT * FROM thinkthen.decide('SELECT ''first'' AS record', 'Ready?')")) == 1
                assert len(query(database, "SELECT * FROM thinkthen.decide('SELECT ''second'' AS record', 'Ready?')")) == 1
                with database.cursor() as cursor:
                    try:
                        cursor.execute("SELECT * FROM thinkthen.decide('SELECT n::text AS record FROM generate_series(1,2) n', 'Ready?')")
                        rows = cursor.fetchall()
                        raise AssertionError(f'expected local.request-limit, got rows: {rows}')
                    except psycopg2.Error as err:
                        assert err.pgcode == '58000' and err.diag.message_detail == 'local.request-limit', err

        # 3. Real CREATE EXTENSION VERSION '0.3.0' -> ALTER EXTENSION thinkthen UPDATE TO '0.3.1' test.
        shared = Path(subprocess.check_output(['pg_config', '--sharedir'], text=True).strip()) / 'extension'
        for filename in ('thinkthen.control', 'thinkthen--0.3.1.sql', 'thinkthen--0.3.0--0.3.1.sql'):
            assert (shared / filename).is_file(), f'missing installed extension file {shared / filename}'
        stage_share = Path(scratch) / 'pg_share'
        stage_ext = stage_share / 'extension'
        stage_ext.mkdir(parents=True, mode=0o755)
        for filename in ('thinkthen.control', 'thinkthen--0.3.1.sql', 'thinkthen--0.3.0--0.3.1.sql'):
            shutil.copy2(shared / filename, stage_ext / filename)
        (stage_ext / 'thinkthen--0.3.0.sql').write_text(SQL_0_3_0)
        with server(child_environment(), install=False) as database:
            query(database, "SET extension_control_path = %s", (f'{stage_share}:$system',))
            query(database, "CREATE SCHEMA thinkthen")
            query(database, "CREATE EXTENSION thinkthen VERSION '0.3.0' SCHEMA thinkthen")
            assert query(database, "SELECT extversion FROM pg_extension WHERE extname = 'thinkthen'") == [('0.3.0',)]
            pre_attrs = [r[0] for r in query(database, """SELECT attname FROM pg_attribute
                WHERE attrelid = 'thinkthen.source'::regclass AND attnum > 0 AND NOT attisdropped ORDER BY attnum""")]
            assert pre_attrs == ['question_identity', 'name', 'backend', 'model'], pre_attrs
            assert query(database, "SELECT to_regtype('thinkthen.service_identity')") == [(None,)]
            assert query(database, """SELECT count(*) FROM pg_proc
                WHERE pronamespace = 'thinkthen'::regnamespace AND proname = 'run'""") == [(0,)]
            assert query(database, """SELECT count(*) FROM pg_proc
                WHERE pronamespace = 'thinkthen'::regnamespace AND proname = 'choose'""") == [(1,)]

            query(database, "ALTER EXTENSION thinkthen UPDATE TO '0.3.1'")
            assert query(database, "SELECT extversion FROM pg_extension WHERE extname = 'thinkthen'") == [('0.3.1',)]
            src_attrs = [r[0] for r in query(database, """SELECT attname FROM pg_attribute
                WHERE attrelid = 'thinkthen.source'::regclass AND attnum > 0 AND NOT attisdropped ORDER BY attnum""")]
            assert src_attrs == ['question_identity', 'name', 'backend', 'model', 'service_identity', 'routine_id', 'routine_hash'], src_attrs

            query(database, "SET thinkthen.allowed_backends = 'stub:*'")
            query(database, "SET thinkthen.backend = 'stub'")
            query(database, "SET thinkthen.routines_dir = %s", (str(routines_dir),))
            upgraded = query(database, """SELECT r.position, r.status, r.answer,
                    (r.source).routine_id, (r.source).routine_hash, (r.source).model,
                    ((r.source).service_identity).address_digest
                FROM thinkthen.run('SELECT ''Patient Jane'' AS record', 'std:dq/phi-leak') AS r""")
            assert len(upgraded) == 1 and upgraded[0][1] == 'answered' and isinstance(upgraded[0][2], bool), upgraded
            assert upgraded[0][3] == 'std:dq/phi-leak', upgraded
            assert upgraded[0][4] == locked['std:dq/phi-leak']['sha256'], upgraded
            assert upgraded[0][5] and upgraded[0][6] and upgraded[0][6].startswith('sha256:'), upgraded

            # Existing 0.3.0 typed functions also populate the upgraded 7-field thinkthen.source.
            decided = query(database, """SELECT status, (source).model, ((source).service_identity).address_digest
                FROM thinkthen.decide('SELECT ''Patient Jane'' AS record', 'Ready?')""")
            assert len(decided) == 1 and decided[0][0] == 'answered' and decided[0][1] and decided[0][2].startswith('sha256:'), decided

            # Dynamic thinkthen.choose works after real upgrade.
            dyn_up = query(database, """SELECT status, answer FROM thinkthen.choose(
                'SELECT ''Double charged'' AS note, ARRAY[''billing'',''shipping''] AS candidates',
                'Which team?', record_column => 'note', choices_column => 'candidates')""")
            assert len(dyn_up) == 1 and dyn_up[0][0] == 'answered' and dyn_up[0][1] in ('billing', 'shipping'), dyn_up

            # Explicit-signature GRANT EXECUTE works for both choose overloads and thinkthen.run.
            query(database, "CREATE ROLE upgraded_caller LOGIN")
            query(database, "GRANT USAGE ON SCHEMA thinkthen TO upgraded_caller")
            query(database, "ALTER ROLE upgraded_caller SET thinkthen.allowed_backends = 'stub:*'")
            query(database, "ALTER ROLE upgraded_caller SET thinkthen.routines_dir = %s", (str(routines_dir),))
            query(database, "SET ROLE upgraded_caller")
            failure(database, "SELECT * FROM thinkthen.run('SELECT ''Patient Jane'' AS record', 'std:dq/phi-leak')", '42501')
            failure(database, """SELECT * FROM thinkthen.choose(
                'SELECT ''Double charged'' AS note, ARRAY[''billing'',''shipping''] AS candidates',
                'Which team?', record_column => 'note', choices_column => 'candidates')""", '42501')
            query(database, "RESET ROLE")
            query(database, "GRANT EXECUTE ON FUNCTION thinkthen.choose(text, text, text[], float8, text, jsonb, text, jsonb, name, name) TO upgraded_caller")
            query(database, "GRANT EXECUTE ON FUNCTION thinkthen.choose(text, text, text, text, float8, text, boolean, name, text, jsonb, name, name) TO upgraded_caller")
            query(database, "GRANT EXECUTE ON FUNCTION thinkthen.run(text, text, jsonb, name, name, text, bigint, boolean) TO upgraded_caller")
            with closing(psycopg2.connect(database.dsn, user='upgraded_caller')) as caller_conn:
                caller_conn.autocommit = True
                query(caller_conn, "SET thinkthen.backend = 'stub'")
                static_ok = query(caller_conn, """SELECT status, answer FROM thinkthen.choose(
                    'SELECT ''Double charged'' AS record', 'Which team?', choices => ARRAY['billing','shipping'])""")
                assert len(static_ok) == 1 and static_ok[0][0] == 'answered', static_ok
                dyn_ok = query(caller_conn, """SELECT status, answer FROM thinkthen.choose(
                    'SELECT ''Double charged'' AS note, ARRAY[''billing'',''shipping''] AS candidates',
                    'Which team?', record_column => 'note', choices_column => 'candidates')""")
                assert len(dyn_ok) == 1 and dyn_ok[0][0] == 'answered', dyn_ok
                run_ok = query(caller_conn, """SELECT (r.source).routine_id, (r.source).routine_hash
                    FROM thinkthen.run('SELECT ''Patient Jane'' AS record', 'std:dq/phi-leak') AS r""")
                assert run_ok == [('std:dq/phi-leak', locked['std:dq/phi-leak']['sha256'])], run_ok
    print('PostgreSQL routines, dynamic choose, re-entrancy guards, per-call request limits and 0.3.0->0.3.1 upgrade pass')
