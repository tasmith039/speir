"""Keep adding records to Speir until searching gets too slow, and measure it at every step.

    docker build -t speir:bench ..
    python3 stress.py [--step 150000] [--max 30000000]
    python3 stress.py --resume      # carry on from the last run's records and results

After each step it waits for background work to finish, then times every kind of search twice: with the container
limited to 256 MB of memory and to 1 GB. It stops when ordinary searches take over 100 ms (95th percentile, at 1 GB)
three steps in a row, at --max records, or when the disk is nearly full. Results: results/stress.json, after every step.
"""
import argparse, http.client, json, os, random, shutil, socket, subprocess, sys, threading, time
from concurrent.futures import ThreadPoolExecutor
import bench

a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
a.add_argument('--step', type=int, default=150_000); a.add_argument('--max', type=int, default=30_000_000)
a.add_argument('--slow-ms', type=float, default=100); a.add_argument('--min-free-gb', type=float, default=3.5); a.add_argument('--resume', action='store_true')
a = a.parse_args()
OUT, NAME, INDEX, CAPS, BATCH = bench.ROOT / 'results/stress.json', 'bench-speir', bench.IDX, ('256m', '1g'), 5000
# Counting categories and brands over every record is the worst case, so it doesn't decide when to stop.
WORST = 'facets over all 1M'
QUERIES = {('counts over all records' if k == WORST else k): f for k, f in bench.queries('speir').items()}
ORDINARY = [k for k in QUERIES if k != 'counts over all records']


def docker(*args): return subprocess.run(['docker', *args], capture_output=True, text=True, check=True).stdout.strip()
def limit(cap): docker('update', '--memory', cap, '--memory-swap', cap, NAME)
def killed(): return docker('inspect', '-f', '{{.State.OOMKilled}} {{.State.Running}}', NAME) != 'false true'
def pct(times, p): times = sorted(times); return round(times[min(len(times) - 1, int(len(times) * p))] * 1000, 2)

def cpu_seconds():
    s = socket.socket(socket.AF_UNIX); s.connect(bench.SOCK); c = http.client.HTTPConnection('localhost'); c.sock = s
    c.request('GET', f'/containers/{NAME}/stats?stream=false&one-shot=true'); r = json.loads(c.getresponse().read()); c.close()
    return r['cpu_stats']['cpu_usage']['total_usage'] / 1e9

def settle(longest=240):
    """Wait until merging is done: under 5% of one CPU for 3 seconds."""
    start, quiet = time.time(), 0
    while time.time() - start < longest and quiet < 3:
        before = cpu_seconds(); time.sleep(1); quiet = quiet + 1 if cpu_seconds() - before < 0.05 else 0
    return round(time.time() - start, 1)

def timed(client, make, rnd):
    method, path, body = make(rnd); t = time.perf_counter(); status, r = client.req(method, path, body); t = time.perf_counter() - t
    assert status == 200, r
    return t

def measure(client, n=50):
    out = {}
    for name, make in QUERIES.items():
        rnd, times, stop = random.Random(11), [], time.time() + 25
        for i in range(n + 12):
            t = timed(client, make, rnd)
            if i >= 12: times.append(t)
            if time.time() > stop and len(times) >= 10: break
        out[name] = [pct(times, .5), pct(times, .95)]
    return out

def send(client, lines):
    body = ''.join('{"index":{"_id":"%s"}}\n%s' % (l[7:l.index('"', 7)], l) for l in lines)
    status, r = client.req('POST', f'/{INDEX}/_bulk', body, 'application/x-ndjson')
    assert status == 200 and not r['errors'], str(r)[:300]

def load(client, lines):
    """Send a step with two connections, searching meanwhile."""
    during, done = [], threading.Event()
    def look():
        rnd = random.Random(5)
        while not done.is_set():
            during.append(timed(client, QUERIES['word + filters + sort'], rnd)); time.sleep(0.05)
    looker = ThreadPoolExecutor(1); looking = looker.submit(look); t = time.time()
    try:
        with ThreadPoolExecutor(2) as pool: list(pool.map(lambda i: send(client, lines[i:i + BATCH]), range(0, len(lines), BATCH)))
        assert client.req('POST', f'/{INDEX}/_refresh')[0] == 200
    finally: done.set()
    looking.result(); return time.time() - t, during


def restart(cap):
    limit(cap); docker('start', NAME); client = bench.Client(bench.ENG['speir'])
    for _ in range(1200):
        try:
            if client.req('GET', '/_cluster/health')[0] == 200: return client
        except OSError: pass
        time.sleep(0.25)
    raise RuntimeError('the server did not start again')


ladder = ['256m', '512m', '1g', '2g']; events = []; steps = []; total = slow = 0; reason = f'reached {a.max:,} records'
if a.resume:
    before = json.load(OUT.open()); events, steps = before['events'], before['steps']; ladder = ladder[ladder.index(steps[-1]['load_limit']):]
    client = restart(ladder[0]); total = bench.count('speir', client); print(f'carrying on from {total:,} records', flush=True)
else:
    subprocess.run(['docker', 'rm', '-f', NAME], capture_output=True); subprocess.run(['docker', 'volume', 'rm', NAME], capture_output=True)
    client, _ = bench.start('speir', ['-m', ladder[0], '--memory-swap', ladder[0]]); assert bench.create('speir', client)[0] == 200
source = subprocess.Popen([sys.executable, bench.ROOT / 'gen.py', str(a.max), '/dev/stdout'], stdout=subprocess.PIPE, text=True, bufsize=1 << 20)
for _ in range(total): source.stdout.readline()
try:
    while total < a.max:
        lines = [source.stdout.readline() for _ in range(a.step)]; began = time.time()
        while True:
            limit(ladder[0]); sampler = bench.Sampler(NAME)
            try: seconds, during = load(client, lines); settled = settle(); assert not killed(); peak = sampler.peak(); break
            except Exception as e:
                sampler.peak()
                if not killed() or len(ladder) == 1: raise
                events.append({'records': total, 'event': f'ran out of memory while loading with {ladder[0]}'}); print(events[-1], flush=True)
                ladder.pop(0); client = restart(ladder[0])
        total += a.step
        step = {'records': total, 'load_s': round(seconds, 1), 'settle_s': settled, 'load_limit': ladder[0], 'peak_loading_mb': peak, 'during_load_ms': [pct(during, .5), pct(during, .95)], 'ms': {}, 'mem': {}}
        for cap in CAPS:
            try: limit(cap); step['ms'][cap] = measure(client)
            except Exception:
                if not killed(): raise
                # Lowering the limit under a server that still holds memory from loading can kill it: start it fresh.
                events.append({'records': total, 'event': f'ran out of memory when its limit was lowered to {cap} after loading'}); print(events[-1], flush=True)
                client = restart(cap); step['ms'][cap] = measure(client)
            step['mem'][cap] = bench.r0(bench.mem(NAME))
        one = json.loads(lines[0]); times = []
        for i in range(10):
            t = time.perf_counter(); assert client.req('PUT', f"/{INDEX}/_doc/{one['id']}?refresh=true", {**one, 'price': i})[0] == 200; times.append(time.perf_counter() - t)
        step['write_ms'] = pct(times, .5); step['count'] = bench.count('speir', client); step['disk_mb'] = round(int(client.req('GET', '/_cat/indices?format=json')[1][0]['store.size']) / 1e6)
        steps.append(step); worst = max(step['ms']['1g'][q][1] for q in ORDINARY); free = shutil.disk_usage(os.path.expanduser('~')).free / 1e9
        json.dump({'step': a.step, 'slow_ms': a.slow_ms, 'events': events, 'steps': steps}, OUT.open('w'), indent=1)
        print(f"{total:>10,}  load {seconds:5.1f}s +{settled:5.1f}  " + '  '.join(f"{c}: ordinary p95 {max(step['ms'][c][q][1] for q in ORDINARY):7.1f}  counts {step['ms'][c]['counts over all records'][0]:6.1f}" for c in CAPS) + f"  peak {peak['docker']} MB  disk {step['disk_mb']} MB  free {free:.1f} GB  step {time.time() - began:.0f}s", flush=True)
        assert step['count'] == total, f"{step['count']} records found, expected {total}"
        slow = slow + 1 if worst > a.slow_ms else 0
        if slow == 3: reason = f'ordinary searches took over {a.slow_ms:.0f} ms three steps in a row'; break
        # Merging the index's files can briefly need a few more GB, and running out of disk stops Docker.
        if free < a.min_free_gb + step['disk_mb'] / 3000: reason = f'only {free:.1f} GB of disk left'; break
except Exception as e: reason = f'failed: {e!r}'[:400]
source.kill()
json.dump({'step': a.step, 'slow_ms': a.slow_ms, 'stopped': reason, 'events': events, 'steps': steps}, OUT.open('w'), indent=1); print('stopped at', f'{total:,}:', reason)
