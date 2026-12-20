"""Remove and replace read-only packs repeatedly; count refusals by case and by error."""
import collections, concurrent.futures as cf, os, shutil, stat, subprocess, sys, tempfile, time
try: import fcntl
except ImportError: fcntl = None
from pathlib import Path
prog = sys.argv[1]; N = int(sys.argv[2]); W = int(sys.argv[3])
def writable(p):
    for r, d, f in os.walk(p):
        os.chmod(r, 0o700)
        for x in f: os.chmod(os.path.join(r, x), 0o600)
def tree(p):
    (p/'dq').mkdir(parents=True); (p/'dq/a.json').write_text('{}'); (p/'lock').write_text('{}')
    for f in (p/'dq/a.json', p/'lock'): f.chmod(0o400)
    (p/'dq').chmod(0o500); p.chmod(0o500)
def raw(planted):
    with tempfile.TemporaryDirectory() as t:
        t = Path(t); tree(t/'extra'); old = t/'.old'
        if planted:
            old.mkdir(); (old/'lock').write_text('{}'); old.chmod(0o555); old.chmod(0o700); shutil.rmtree(old)
        try: os.rename(t/'extra', old); r = 'ok'
        except OSError as e: r = f'errno {e.errno}'
        writable(t); return r
def home():
    t = Path(tempfile.mkdtemp()); env = {k: v for k, v in os.environ.items() if not k.startswith(('THINKTHEN', 'XDG'))}
    env.update(HOME=str(t), USERPROFILE=str(t), LOCALAPPDATA=str(t/'data'), APPDATA=str(t/'config'), XDG_CONFIG_HOME=str(t/'config'), XDG_DATA_HOME=str(t/'data'), XDG_CACHE_HOME=str(t/'cache'))
    return t, env
def run(env, *a): return subprocess.run([prog, 'routine', *a], env=env, capture_output=True, text=True, cwd=env['HOME'])
def product(case):
    t, env = home()
    try:
        a = run(env, 'add', 'std')
        if a.returncode: return 'install failed: ' + a.stderr.strip()[-90:]
        packs = t/'data/thinkthen/packs'
        if case == 'replace': r = run(env, 'add', 'std')
        elif case == 'remove': r = run(env, 'remove', 'std')
        else:
            with open(t/'config/thinkthen/trust.lock', 'a') as lock:
                fcntl.flock(lock, fcntl.LOCK_EX)
                p = subprocess.Popen([prog, 'routine', 'remove', 'std'], env=env, stdout=-1, stderr=-1, text=True, cwd=t)
                old = packs/f'.old-std-{p.pid}'; old.mkdir(); (old/'thinkthen.lock.json').write_text('{}'); old.chmod(0o555)
                fcntl.flock(lock, fcntl.LOCK_UN)
            o, e = p.communicate(); r = subprocess.CompletedProcess([], p.returncode, o, e)
        if r.returncode == 0:
            left = [x.name for x in packs.iterdir()]
            return 'ok' if left == (['std'] if case == 'replace' else []) else f'exit 0 but left {left}'
        left = sorted((x.name.split('-')[0], oct(x.stat().st_mode & 0o777)) for x in packs.iterdir())
        again = run(env, 'remove', 'std').returncode
        return f"exit {r.returncode}: {r.stderr.strip()[-45:]} | left {left} | again exit {again}"
    finally: writable(t); shutil.rmtree(t, ignore_errors=True)
cases = {'raw rename': lambda: raw(False), 'raw rename after leftover': lambda: raw(True), 'remove': lambda: product('remove'),
         'remove with leftover': lambda: product('leftover'), 'replace': lambda: product('replace')}
if fcntl is None: del cases['remove with leftover']
for name, call in cases.items():
    began = time.time(); c = collections.Counter()
    with cf.ThreadPoolExecutor(W) as pool:
        for r in pool.map(lambda _: call(), range(N)): c[r] += 1
    print(f'RESULT {sys.platform} {name}, {W} at once: {dict(c)} ({time.time()-began:.0f}s)', flush=True)
