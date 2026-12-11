"""Measure the installed Swift consumer's streams, and prove the layer starts no thread of its own.

Counts every thread start in a run of 100 open streams, by the image that starts it: the
library's own workers and Swift's runtime may start threads, Foundation and the consumer
(which holds the layer) may not. Then 100 reads wait on a held backend while other tasks run.
"""
from collections import Counter
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

root = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(root / 'scripts'))
from test_control import Fixture, read_line

consumer = Path(sys.argv[1]).resolve()
env = {key: value for key, value in os.environ.items() if key != 'THINKTHEN_BACKEND'}
with tempfile.TemporaryDirectory(prefix='thinkthen-swift-threads-') as temporary:
    folder = Path(temporary)
    library = folder / ('audit.dylib' if sys.platform == 'darwin' else 'audit.so')
    flags = ['-dynamiclib'] if sys.platform == 'darwin' else ['-shared', '-fPIC', '-ldl']
    subprocess.run([shutil.which('cc') or 'clang', '-Wall', '-Wextra', '-Werror', *flags,
                    str(root / 'scripts/tests/thread-start-audit.c'), '-o', str(library)], check=True)
    log = folder / 'starts.log'
    audited = dict(env, THINKTHEN_THREAD_AUDIT=str(log))
    audited['DYLD_INSERT_LIBRARIES' if sys.platform == 'darwin' else 'LD_PRELOAD'] = str(library)
    result = subprocess.run([str(consumer), 'measure-streams'], env=audited, capture_output=True,
                            text=True, timeout=300)
    print(result.stdout, end='', flush=True)
    assert result.returncode == 0, result.stderr
    starts = Counter(Path(line.split('\t')[1]).name for line in log.read_text().splitlines()
                     if line.startswith('start\t'))
    print('MEASURE thread starts by image:', dict(starts), flush=True)
    own = {image: count for image, count in starts.items()
           if image in ('Foundation', 'libFoundation.so', consumer.name)}
    assert not own, ('the layer started threads of its own', own)

held = Fixture(['--held', 'body'])
try:
    child = subprocess.Popen([str(consumer), 'measure-waiting', held.url], env=env, stdin=subprocess.PIPE,
                             stdout=subprocess.PIPE, text=True)
    try:
        assert read_line(child.stdout, timeout=60) == 'reading\n'
        assert held.command('arrived 100', timeout=60) == 'arrived'
        child.stdin.write('c')
        child.stdin.flush()
        output, _ = child.communicate(timeout=120)
        print(output, end='', flush=True)
        assert child.returncode == 0, child.returncode
    finally:
        if child.poll() is None:
            child.kill()
            child.wait(timeout=30)
finally:
    held.close()
