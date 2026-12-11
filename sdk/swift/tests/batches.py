"""Count the backend requests a slow reader costs, run the shared source cases, and
reach the setup and backend error classes.

Records the caller already holds go in the request, so 200 records at batch 20 take exactly 10
requests however slowly rows are read. Records from an async sequence are sent one at a time;
the count they cost a slow reader is printed, not promised.
"""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

root = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(root / 'scripts'))
from test_control import Fixture

consumer = sys.argv[1]
env = {key: value for key, value in os.environ.items()
       if key not in ('THINKTHEN_BACKEND', 'THINKTHEN_API_KEY', 'OPENAI_API_KEY')}
for source in ('array', 'sequence'):
    server = Fixture(['--stress', 'healthy'])
    try:
        rows = subprocess.check_output([consumer, 'slow-batches', server.url, source], env=env,
                                       text=True, timeout=300)
        assert rows.strip() == '200', rows
        requests = int(server.command('count'))
    finally:
        server.close()
    print(f'MEASURE backend requests, 200 records at batch 20, slow reader, {source}: {requests}', flush=True)
    if source == 'array':
        assert requests == 10, requests
cases = root / 'conformance' / 'typed'
manifest = json.loads((cases / 'manifest.json').read_text())
for backend in manifest['backends']:
    for name in manifest['source_cases']:
        server = Fixture([str(cases / name)])
        try:
            print(subprocess.check_output([consumer, 'source-case', server.url, str(cases / name), backend],
                                          env=env, text=True, timeout=300), end='', flush=True)
        finally:
            server.close()
print(subprocess.check_output([consumer, 'missing-key', 'http://127.0.0.1:9/v1'], env=env, text=True,
                              timeout=60), end='', flush=True)
with tempfile.TemporaryDirectory(prefix='thinkthen-swift-refusal-') as folder:
    case = Path(folder) / 'refusal.json'
    case.write_text(json.dumps({'replies': [{'status': 401, 'body': {'error': 'refused'}}]}))
    server = Fixture([str(case)])
    try:
        print(subprocess.check_output([consumer, 'backend-refusal', server.url], env=env, text=True,
                                      timeout=60), end='', flush=True)
    finally:
        server.close()
