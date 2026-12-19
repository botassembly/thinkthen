\echo Use "ALTER EXTENSION thinkthen UPDATE TO '0.3.1'" to load this file. \quit

CREATE TYPE thinkthen.service_identity AS (adapter_path text, address_digest text, model text);
COMMENT ON TYPE thinkthen.service_identity IS 'Stable service identity: wire adapter path, SHA-256 digest of the normalized base URL, and resolved model.';

ALTER TYPE thinkthen.source
    ADD ATTRIBUTE service_identity thinkthen.service_identity,
    ADD ATTRIBUTE routine_id text,
    ADD ATTRIBUTE routine_hash text;
COMMENT ON TYPE thinkthen.source IS 'Which question, name, backend, model, service identity and optional routine provenance produced a row.';

CREATE FUNCTION thinkthen.choose(source_sql text, question text, choices_field text DEFAULT NULL, none_of_the_above text DEFAULT NULL, threshold float8 DEFAULT NULL, field text DEFAULT NULL, raise_if_failed boolean DEFAULT false, choices_column name DEFAULT NULL, name text DEFAULT NULL, params jsonb DEFAULT '[]'::jsonb, record_column name DEFAULT 'record', id_column name DEFAULT NULL)
RETURNS TABLE("position" bigint, id jsonb, record text, answer text, probability float8, status thinkthen.status, error_code thinkthen.error_code, error_message text, error_http_status integer, source thinkthen.source, detail jsonb)
AS 'MODULE_PATHNAME', 'thinkthen_pg_choose_dynamic' LANGUAGE C VOLATILE PARALLEL UNSAFE;
REVOKE EXECUTE ON FUNCTION thinkthen.choose(text, text, text, text, float8, text, boolean, name, text, jsonb, name, name) FROM PUBLIC;
COMMENT ON FUNCTION thinkthen.choose(text, text, text, text, float8, text, boolean, name, text, jsonb, name, name) IS 'Pick one per-record dynamic choice from choices_field or choices_column for each record of source_sql. answer is the choice, NULL when unsure or failed.';

COMMENT ON FUNCTION thinkthen.call(jsonb) IS 'Run any operation the library offers, from a request written as JSON, and give each result as JSON. It runs only operations that read no file and start no program, and refuses routines. Example: SELECT jsonb_path_query(result, ''$.operations[*].name'') FROM thinkthen.call(''{"operation": "describe"}'')';

CREATE FUNCTION thinkthen.run(source_sql text, routine_id text, params jsonb DEFAULT '[]'::jsonb, record_column name DEFAULT 'record', id_column name DEFAULT NULL, distinct_mode text DEFAULT NULL, max_asks_per_record bigint DEFAULT NULL, raise_if_failed boolean DEFAULT false)
RETURNS TABLE("position" bigint, id jsonb, status thinkthen.status, answer jsonb, probability double precision, detail jsonb, rule jsonb, source thinkthen.source, error_code thinkthen.error_code, error_message text)
AS 'MODULE_PATHNAME', 'thinkthen_pg_run' LANGUAGE C VOLATILE PARALLEL UNSAFE;
REVOKE EXECUTE ON FUNCTION thinkthen.run(text, text, jsonb, name, name, text, bigint, boolean) FROM PUBLIC;
COMMENT ON FUNCTION thinkthen.run(text, text, jsonb, name, name, text, bigint, boolean) IS 'Run a lock-verified Tier 1 routine from thinkthen.routines_dir or THINKTHEN_SQL_ROUTINES under invoker security and thinkthen.allowed_backends.';
