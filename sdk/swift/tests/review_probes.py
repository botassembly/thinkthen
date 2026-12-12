"""Public witnesses for held input and byte-distinct saved names."""
import os
import subprocess
import sys

consumer = sys.argv[1]
env = dict(os.environ)
result = subprocess.run([consumer, 'saved-name-probe'], env=env, text=True, capture_output=True, timeout=30)
print('saved-name witness:', result.returncode, result.stdout.strip(), result.stderr.strip(), flush=True)
result.check_returncode()
assert result.stdout.strip() == 'saved name collision refused', result.stdout
for mode in ('drop', 'cancel', 'unread'):
    result = subprocess.run([consumer, 'held-input-cleanup', mode], env=env, text=True, capture_output=True, timeout=60)
    print(f'held-input {mode}:', result.returncode, result.stdout.strip(), result.stderr.strip(), flush=True)
    result.check_returncode()
    assert result.stdout.strip() == 'held input released after the call stopped', result.stdout
