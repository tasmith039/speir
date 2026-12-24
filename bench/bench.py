#!/usr/bin/env python3
"""Load 1M records into a search engine in Docker and measure its memory, disk use and speed.

    python3 gen.py 1000000 data/docs.ndjson
    docker build -t speir:bench ..
    python3 bench.py speir     (es: Elasticsearch, ts: Typesense, ss: SeaSearch, built from seasearch/)

Results go to results/<engine>.json. The container and its volume (bench-<engine>) are left running.
"""
import base64, http.client, json, os, pathlib, random, socket, subprocess, sys, threading, time
from concurrent.futures import ThreadPoolExecutor

ROOT = pathlib.Path(__file__).resolve().parent; DATA = ROOT / 'data/docs.ndjson'; IDX = 'products'
SOCK = os.path.expanduser('~/.docker/run/docker.sock')
AUTH = 'Basic ' + base64.b64encode(b'admin:benchpass').decode()
ENG = {
    'speir': dict(name='bench-speir', port=19201, prefix='', hdr={}, vol='/data', run=['-p', '127.0.0.1:19201:9200', 'speir:bench'], ready='/_cluster/health'),
    'es': dict(name='bench-es', port=19200, prefix='', hdr={}, vol='/usr/share/elasticsearch/data', run=[
        '-p', '127.0.0.1:19200:9200', '-e', 'discovery.type=single-node', '-e', 'xpack.security.enabled=false',
        '-e', 'ES_JAVA_OPTS=-Xms512m -Xmx512m', 'docker.elastic.co/elasticsearch/elasticsearch:9.6.0'], ready='/_cluster/health'),
    'ss': dict(name='bench-ss', port=14080, prefix='/es', hdr={'Authorization': AUTH}, vol='/data', run=[
        '-p', '127.0.0.1:14080:4080', '-e', 'ZINC_FIRST_ADMIN_USER=admin', '-e', 'ZINC_FIRST_ADMIN_PASSWORD=benchpass',
        '-e', 'SS_DATA_PATH=/data', '-e', 'SS_LOG_TO_STDOUT=true', '-e', 'ZINC_TELEMETRY=false', '-e', 'ZINC_SENTRY=false',
        '-e', 'ZINC_PLUGIN_ES_VERSION=8.17.0', 'bench-seasearch:1.0.9-arm64'], ready='/healthz'),
    'ts': dict(name='bench-ts', port=18108, prefix='', hdr={'X-TYPESENSE-API-KEY': 'bench'}, vol='/data', run=[
        '-p', '127.0.0.1:18108:8108', 'typesense/typesense:30.2', '--data-dir', '/data', '--api-key=bench'], ready='/health'),
}
MAPPING = {'mappings': {'properties': {
    'id': {'type': 'keyword'}, 'title': {'type': 'text'}, 'description': {'type': 'text'}, 'brand': {'type': 'keyword'},
    'category': {'type': 'keyword'}, 'tags': {'type': 'keyword'}, 'price': {'type': 'double'}, 'rating': {'type': 'double'},
    'in_stock': {'type': 'boolean'}, 'created_at': {'type': 'date'}}}}

def sh(*a, check=True): return subprocess.run(a, check=check, capture_output=True, text=True).stdout.strip()

class Client:
    """One keep-alive connection per thread."""
    def __init__(s, e): s.e = e; s.l = threading.local()
    def req(s, method, path, body=None, ctype='application/json', timeout=300):
        if body is not None and not isinstance(body, (bytes, str)): body = json.dumps(body)
        if isinstance(body, str): body = body.encode()
        for attempt in (0, 1):
            c = getattr(s.l, 'c', None)
            if c is None: c = s.l.c = http.client.HTTPConnection('127.0.0.1', s.e['port'], timeout=timeout); c.connect(); c.sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            try:
                c.request(method, path, body, {**s.e['hdr'], 'Content-Type': ctype}); r = c.getresponse(); raw = r.read(); break
            except (http.client.HTTPException, OSError):
                c.close(); s.l.c = None
                if attempt: raise
        try: return r.status, json.loads(raw)
        except ValueError: return r.status, raw.decode(errors='replace')

def mem(name):
    """cgroup v2 numbers in MB. anon = the process's own memory; docker = what `docker stats` shows."""
    s = socket.socket(socket.AF_UNIX); s.connect(SOCK); c = http.client.HTTPConnection('localhost'); c.sock = s
    c.request('GET', f'/containers/{name}/stats?stream=false&one-shot=true'); m = json.loads(c.getresponse().read())['memory_stats']; c.close()
    st = m['stats']; return {'anon': st['anon'] / 2**20, 'docker': (m['usage'] - st.get('inactive_file', 0)) / 2**20, 'cache': st['file'] / 2**20}

class Sampler(threading.Thread):
    def __init__(s, name): super().__init__(daemon=True); s.name_, s.stop, s.rows = name, False, []; s.start()
    def run(s):
        while not s.stop:
            try: s.rows.append(mem(s.name_))
            except Exception: pass
            time.sleep(0.5)
    def peak(s): s.stop = True; s.join(); return {k: round(max(r[k] for r in s.rows)) for k in ('anon', 'docker')}

def start(k, extra=()):
    e = ENG[k]; sh('docker', 'rm', '-f', e['name'], check=False)
    i = next(i for i, a in enumerate(e['run']) if ':' in a and not a.startswith('127') and '=' not in a)  # image position
    sh('docker', 'run', '-d', '--name', e['name'], '-v', f"{e['name']}:{e['vol']}", *extra, *e['run'][:i], *e['run'][i:])
    c = Client(e); t = time.time()
    while time.time() - t < 240:
        try:
            if c.req('GET', e['ready'], timeout=5)[0] == 200: return c, time.time() - t
        except Exception: pass
        if sh('docker', 'inspect', '-f', '{{.State.Running}}', e['name'], check=False) != 'true': break
        time.sleep(0.25)
    raise SystemExit(f"{k} did not start:\n" + subprocess.run(['docker', 'logs', '--tail', '25', e['name']], capture_output=True, text=True).stdout[-3000:])

def count(k, c):
    if k == 'ts': return c.req('GET', f'/collections/{IDX}')[1]['num_documents']
    s, r = c.req('POST', ENG[k]['prefix'] + f'/{IDX}/_search', {'size': 0, 'track_total_hits': True, 'query': {'match_all': {}}})
    return r['hits']['total']['value'] if s == 200 else -1

def create(k, c):
    if k == 'ts':
        F = lambda n, t, **o: {'name': n, 'type': t, **o}
        # Typesense has no date type: created_at is loaded as a unix timestamp.
        return c.req('POST', '/collections', {'name': IDX, 'fields': [F('title', 'string'), F('description', 'string'), F('brand', 'string', facet=True),
            F('category', 'string', facet=True), F('tags', 'string[]', facet=True), F('price', 'float', facet=True), F('rating', 'float', facet=True), F('in_stock', 'bool', facet=True), F('created_at', 'int64')]})
    return c.req('PUT', ENG[k]['prefix'] + f'/{IDX}', MAPPING)

def batches(n=5000):
    b = []
    with open(DATA) as f:
        for line in f:
            b.append(line)
            if len(b) == n: yield b; b = []
    if b: yield b

def load(k, c):
    import calendar
    errs = []
    def send(b):
        if k == 'ts':
            out = []
            for l in b:
                d = json.loads(l); d['created_at'] = calendar.timegm(time.strptime(d['created_at'], '%Y-%m-%dT%H:%M:%SZ')); out.append(json.dumps(d))
            s, r = c.req('POST', f'/collections/{IDX}/documents/import?action=create', '\n'.join(out), 'text/plain')
            if s != 200 or '"success":false' in str(r): errs.append((s, str(r)[:300]))
        else:
            body = ''.join('{"index":{"_index":"%s","_id":"%s"}}\n%s' % (IDX, l[7:l.index('"', 7)], l) for l in b)
            s, r = c.req('POST', ENG[k]['prefix'] + '/_bulk', body, 'application/x-ndjson')
            if s != 200 or (isinstance(r, dict) and r.get('errors')): errs.append((s, str(r)[:300]))
    t = time.time()
    with ThreadPoolExecutor(2) as ex: list(ex.map(send, batches()))
    sent = time.time() - t
    if k != 'ts': c.req('POST', ENG[k]['prefix'] + f'/{IDX}/_refresh')
    n = -1
    while time.time() - t < 3000:
        n = count(k, c)
        if n >= 1_000_000: break
        time.sleep(2)
    return {'send_s': round(sent, 1), 'searchable_s': round(time.time() - t, 1), 'count': n, 'errors': len(errs), 'first_error': errs[:1]}

T = ['wireless', 'keyboard', 'bluetooth', 'stainless', 'ergonomic', 'headphones', 'waterproof', 'mechanical', 'telescope', 'accordion']
def queries(k):
    """name -> function(rng) giving (method, path, body)."""
    CATS = ['Electronics', 'Kitchen', 'Garden', 'Toys', 'Books']
    typo = lambda w, r: (lambda i: w[:i] + w[i + 1:])(r.randint(2, len(w) - 2))
    if k == 'ts':
        def q(**p): return ('POST', '/multi_search', {'searches': [{'collection': IDX, 'num_typos': 0, 'drop_tokens_threshold': 0, 'prefix': False, 'per_page': 10, **p}]})
        both = dict(query_by='title,description', query_by_weights='1,1')
        return {
            'one word': lambda r: q(q=r.choice(T), **both),
            'two words (both)': lambda r: q(q=' '.join(r.sample(T[:6], 2)), **both),
            'word + filters + sort': lambda r: q(q=r.choice(T), **both, filter_by=f'category:={r.choice(CATS)} && price:[10..{r.randint(30, 90)}] && in_stock:=true', sort_by='price:asc'),
            'typo': lambda r: q(q=typo(r.choice(T), r), **{**both, 'num_typos': 1}),
            'autocomplete prefix': lambda r: q(q=(lambda w: w[:r.randint(3, 5)])(r.choice(T)), query_by='title', prefix=True),
            'facets over all 1M': lambda r: q(q='*', facet_by='category,brand', per_page=0, filter_by=f'price:>{r.randint(1, 5)}'),
            'word + facets': lambda r: q(q=r.choice(T), **both, facet_by='category,brand'),
        }
    def q(**b): return ('POST', ENG[k]['prefix'] + f'/{IDX}/_search' + ('?request_cache=false' if k == 'es' else ''), {'size': 10, 'track_total_hits': True, **b})
    mm = lambda w, **o: {'multi_match': {'query': w, 'fields': ['title', 'description'], **o}}
    aggs = {'cat': {'terms': {'field': 'category', 'size': 10}}, 'brand': {'terms': {'field': 'brand', 'size': 10}}}
    return {
        'one word': lambda r: q(query=mm(r.choice(T))),
        'two words (both)': lambda r: q(query={'bool': {'must': [mm(w) for w in r.sample(T[:6], 2)]}}),
        'word + filters + sort': lambda r: q(query={'bool': {'must': [mm(r.choice(T))], 'filter': [{'term': {'category': r.choice(CATS)}}, {'range': {'price': {'gte': 10, 'lte': r.randint(30, 90)}}}, {'term': {'in_stock': True}}]}}, sort=[{'price': 'asc'}]),
        'typo': lambda r: q(query={'match': {'title': {'query': typo(r.choice(T), r), 'fuzziness': 1}}}),
        'autocomplete prefix': lambda r: q(query={'prefix': {'title': {'value': (lambda w: w[:r.randint(3, 5)])(r.choice(T))}}}),
        'facets over all 1M': lambda r: q(size=0, query={'range': {'price': {'gt': r.randint(1, 5)}}}, aggs=aggs),
        'word + facets': lambda r: q(query=mm(r.choice(T)), aggs=aggs),
    }

def latency(k, c, n=150):
    out = {}
    for name, fn in queries(k).items():
        r = random.Random(7); ts, bad, budget = [], None, time.time() + 60
        for i in range(n + 10):
            m, p, b = fn(r); t = time.perf_counter(); s, resp = c.req(m, p, b); d = (time.perf_counter() - t) * 1000
            inner = resp['results'][0] if k == 'ts' and s == 200 else resp
            if s != 200 or (isinstance(inner, dict) and inner.get('error')): bad = str(inner)[:250]; break
            if i >= 10: ts.append(d)
            if time.time() > budget and ts: break
        ts.sort(); out[name] = {'error': bad} if bad else {'p50': round(ts[len(ts) // 2], 1), 'p95': round(ts[int(len(ts) * .95) - 1], 1), 'n': len(ts)}
    return out

def hits(k, c, w, field):
    if k == 'ts':
        return c.req('GET', f'/collections/{IDX}/documents/search?q={w}&query_by={field}&num_typos=0&prefix=false&drop_tokens_threshold=0&per_page=0')[1].get('found')
    s, r = c.req('POST', ENG[k]['prefix'] + f'/{IDX}/_search', {'size': 0, 'track_total_hits': True, 'query': {'match': {field: w}}}); return r['hits']['total']['value'] if s == 200 else str(r)[:100]

def r0(m): return {a: round(b) for a, b in m.items()}

# What stress.py and growth.py share. They change the memory limit of a running Speir.
NAME = ENG['speir']['name']

def docker(*args): return subprocess.run(['docker', *args], capture_output=True, text=True, check=True).stdout.strip()
def limit(cap): docker('update', '--memory', cap, '--memory-swap', cap, NAME)
def killed(): return docker('inspect', '-f', '{{.State.OOMKilled}} {{.State.Running}}', NAME) != 'false true'
def pct(times, p): times = sorted(times); return round(times[min(len(times) - 1, int(len(times) * p))] * 1000, 2)

def cpu_seconds():
    s = socket.socket(socket.AF_UNIX); s.connect(SOCK); c = http.client.HTTPConnection('localhost'); c.sock = s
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

def restart(cap):
    limit(cap); docker('start', NAME); client = Client(ENG['speir'])
    for _ in range(1200):
        try:
            if client.req('GET', '/_cluster/health')[0] == 200: return client
        except OSError: pass
        time.sleep(0.25)
    raise RuntimeError('the server did not start again')

if __name__ == '__main__':
    k = sys.argv[1]; e = ENG[k]; res = {'engine': k}
    sh('docker', 'rm', '-f', e['name'], check=False); sh('docker', 'volume', 'rm', e['name'], check=False)
    c, up = start(k); res['cold_start_s'] = round(up, 1); time.sleep(15); res['mem_empty'] = r0(mem(e['name']))
    s, r = create(k, c); print('create', s, str(r)[:300], flush=True)
    smp = Sampler(e['name']); res['load'] = load(k, c); res['mem_peak_loading'] = smp.peak(); print(json.dumps(res), flush=True)
    time.sleep(45); res['mem_loaded'] = r0(mem(e['name']))
    res['hit_counts'] = {f'{w}/{f}': hits(k, c, w, f) for w in ('wireless', 'telescope', 'accordion') for f in ('title', 'description')}
    smp = Sampler(e['name']); res['latency_ms'] = latency(k, c); res['mem_peak_querying'] = smp.peak()
    sh('docker', 'restart', e['name']); t = time.time()
    while True:
        try:
            if c.req('GET', e['ready'], timeout=5)[0] == 200 and count(k, c) >= 1_000_000: break
        except Exception: pass
        if time.time() - t > 600: break
        time.sleep(0.25)
    res['restart_ready_s'] = round(time.time() - t, 1); latency(k, c, 40); time.sleep(20); res['mem_after_restart_warm'] = r0(mem(e['name']))
    res['disk_mb'] = int(sh('docker', 'run', '--rm', '-v', f"{e['name']}:/v", 'busybox', 'du', '-sm', '/v').split()[0])
    json.dump(res, open(ROOT / f'results/{k}.json', 'w'), indent=1); print(json.dumps(res, indent=1))
