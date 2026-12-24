"""Measure Speir at every 250,000 records up to 5 million, for small, medium and large records and for different kinds.

    docker build -t speir:bench ..
    uv run --no-project --with numpy growth.py products-small products products-large articles orders
    python3 report.py      # writes ../BENCHMARKS.md and its charts

After each step it waits for background work to finish, lowers the container's memory limit from 512 MB, for adding, to
256 MB, and times every kind of search. Results: results/growth.json, after every step. Takes 10 to 25 minutes a set.
"""
import argparse, json, os, platform, random, re, shutil, subprocess, threading, time
from concurrent.futures import ThreadPoolExecutor
import numpy as np
import bench
from bench import NAME, killed, limit, pct, restart, settle
from words import KNOWN, vocabulary

# The words in a title and in a description decide how large a record is.
SETS = {
    'products-small': dict(title=(2, 4), description=(2, 6)),
    'products': dict(title=(3, 8), description=(15, 40)),
    'products-large': dict(title=(3, 8), description=(150, 240)),
    'articles': dict(title=(5, 10), description=(20, 46), without=('brand', 'tags', 'rating')),
    'orders': dict(title=(2, 4), description=(1, 2), extra=True),
}
a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
a.add_argument('sets', nargs='+', choices=SETS); a.add_argument('--step', type=int, default=250_000); a.add_argument('--max', type=int, default=5_000_000)
a.add_argument('--min-free-gb', type=float, default=4); a.add_argument('--quiet', type=int, default=100, help='wait until other programs use less than this much of a core, in percent')
a.add_argument('--out', default=bench.ROOT / 'results/growth.json')
a = a.parse_args()
INDEX, SEARCH, LOAD = bench.IDX, '256m', ['512m', '1g']
CATEGORIES = ['Electronics', 'Kitchen', 'Garden', 'Toys', 'Books', 'Clothing', 'Sports', 'Automotive', 'Music', 'Office', 'Health', 'Beauty', 'Pets', 'Grocery', 'Tools', 'Outdoors', 'Baby', 'Furniture', 'Jewelry', 'Games']
WORDS, CUM = vocabulary(random.Random(42)); WORDS, CUM = np.array(WORDS, dtype=object), np.array(CUM) / CUM[-1]
KEYWORDS = {'status': 6, 'country': 60, 'city': 3000, 'customer': 400_000, 'warehouse': 40, 'channel': 5, 'payment': 8}
NUMBERS = ('quantity', 'weight', 'discount', 'total')


def records(rng, spec, first, n):
    """The JSON of `n` records and their ids, in bulk request form."""
    def text(low, high):
        lengths = rng.integers(low, high + 1, n); ends = np.cumsum(lengths); w = WORDS[np.searchsorted(CUM, rng.random(ends[-1]))].tolist()
        return [' '.join(w[e - k:e]).capitalize() for e, k in zip(ends.tolist(), lengths.tolist())]
    def dates(minutes): return np.datetime_as_string(np.datetime64('2020-01-01T00:00:00') + (rng.integers(0, 3_400_000, n) + minutes).astype('timedelta64[m]'), unit='s').tolist()
    words = WORDS.tolist(); without = spec.get('without', ())
    columns = {'title': ['"%s"' % t for t in text(*spec['title'])], 'description': ['"%s."' % t for t in text(*spec['description'])],
        'brand': ['"%s"' % words[5000 + i].capitalize() for i in rng.integers(0, 2000, n).tolist()], 'category': ['"%s"' % CATEGORIES[i] for i in np.minimum(rng.exponential(1 / 0.18, n), 19).astype(int).tolist()],
        'tags': ['["%s"]' % '","'.join(words[200 + i] for i in row[:k]) for row, k in zip(rng.integers(0, 300, (n, 4)).tolist(), rng.integers(1, 5, n).tolist())],
        'price': np.round(rng.lognormal(3.4, 0.9, n), 2).tolist(), 'rating': np.round(rng.uniform(1, 5, n), 1).tolist(),
        'in_stock': ['true' if x else 'false' for x in (rng.random(n) < 0.8).tolist()], 'created_at': ['"%sZ"' % d for d in dates(0)]}
    if spec.get('extra'):
        columns |= {k: ['"%s"' % (f'c{i}' if k == 'customer' else words[9000 + i]) for i in np.minimum(rng.exponential(size / 4, n), size - 1).astype(int).tolist()] for k, size in KEYWORDS.items()}
        columns |= {'quantity': rng.integers(1, 20, n).tolist()} | {k: np.round(rng.lognormal(2.5, 1, n), 2).tolist() for k in NUMBERS[1:]} | {k: ['"%sZ"' % d for d in dates(m)] for k, m in (('paid_at', 30), ('shipped_at', 2000))}
    names = [k for k in columns if k not in without]; form = '{"index":{"_id":"%s"}}\n{"id":"%s",' + ','.join(f'"{k}":%s' for k in names) + '}\n'
    ids = range(first, first + n); return [form % row for row in zip(ids, ids, *(columns[k] for k in names))]

def mapping(spec):
    fields = {k: v for k, v in bench.MAPPING['mappings']['properties'].items() if k not in spec.get('without', ())}
    if spec.get('extra'): fields |= {k: {'type': 'keyword'} for k in KEYWORDS} | {k: {'type': 'double'} for k in NUMBERS} | {'paid_at': {'type': 'date'}, 'shipped_at': {'type': 'date'}}
    return {'mappings': {'properties': fields}}

def searches(total, spare):
    """What an app asks for, from simple to heavy: name -> function(rnd) that gives (method, path, body)."""
    known = list(KNOWN.values())
    def ask(**b): return ('POST', f'/{INDEX}/_search', {'size': 10, 'track_total_hits': True, **b})
    def word(w, **o): return {'multi_match': {'query': w, 'fields': ['title', 'description'], **o}}
    def typo(w, r): i = r.randint(2, len(w) - 2); return w[:i] + w[i + 1:]
    def filters(r): return [{'term': {'category': r.choice(CATEGORIES[:5])}}, {'range': {'price': {'gte': 10, 'lte': r.randint(30, 90)}}}, {'term': {'in_stock': True}}]
    counts = {'categories': {'terms': {'field': 'category', 'size': 20}}, 'in_stock': {'terms': {'field': 'in_stock'}}}
    return {
        'get one by id': lambda r: ('GET', f'/{INDEX}/_doc/{r.randint(1, total)}', None),
        'one word': lambda r: ask(query=word(r.choice(known))),
        'two words with typos': lambda r: ask(query={'bool': {'must': [word(typo(w, r), fuzziness='AUTO') for w in r.sample(known[:6], 2)]}}),
        'filters + sort': lambda r: ask(query={'bool': {'filter': filters(r)}}, sort=[{'created_at': 'desc'}]),
        'word + filters + sort': lambda r: ask(query={'bool': {'must': [word(r.choice(known))], 'filter': filters(r)}}, sort=[{'price': 'asc'}]),
        'word + counts': lambda r: ask(query=word(r.choice(known)), aggs=counts),
        'counts over everything': lambda r: ask(size=0, query={'range': {'price': {'gt': r.randint(1, 5)}}}, aggs=counts),
        'monthly report over everything': lambda r: ask(size=0, query={'range': {'price': {'gt': r.randint(1, 5)}}}, aggs={'months': {'date_histogram': {'field': 'created_at', 'calendar_interval': 'month'}, 'aggs': {'price': {'avg': {'field': 'price'}}}}}),
        'save one record': lambda r: ('PUT', f'/{INDEX}/_doc/{r.randint(1, total)}', r.choice(spare)),
    }

def timed(client, make, rnd):
    method, path, body = make(rnd); t = time.perf_counter(); status, r = client.req(method, path, body); t = time.perf_counter() - t
    assert status in (200, 201), r
    return t

def measure(client, asked, n=60, warm=10, longest=20):
    out = {}
    for name, make in asked.items():
        rnd, times, stop = random.Random(11), [], time.time() + longest
        for i in range(n + warm):
            t = timed(client, make, rnd)
            if i >= warm: times.append(t)
            if time.time() > stop and len(times) >= 10: break
        out[name] = [pct(times, .5), pct(times, .95)]
    return out

def busy():
    """How much of a processor core other programs are using, in percent. Only macOS tells how it is right now."""
    if platform.system() != 'Darwin': return 0
    return sum(float(use) for use, name in (l.split(None, 1) for l in bench.sh('ps', '-Ao', 'pcpu=,comm=').splitlines()) if not re.search('Virtualization|docker|python|/ps$', name, re.I))

def undisturbed(look, tries=5):
    """What `look` measures while the computer has nothing else to do, or the last try if it's always busy."""
    for n in range(tries):
        until = time.time() + 600
        while busy() > a.quiet and time.time() < until: time.sleep(5)
        found = look()
        if (now := busy()) <= a.quiet: return found, None
        print(f'  other programs used {now:.0f}% of a core: once more', flush=True)
    return found, round(now)

def add(client, bodies, look_for):
    """Send a step with two connections, searching meanwhile."""
    during, done = [], threading.Event()
    def send(body):
        status, r = client.req('POST', f'/{INDEX}/_bulk', body, 'application/x-ndjson'); assert status == 200 and not r['errors'], str(r)[:300]
    def look():
        rnd = random.Random(5)
        while not done.is_set(): during.append(timed(client, look_for, rnd)); time.sleep(0.05)
    looking = ThreadPoolExecutor(1).submit(look); t = time.time()
    try:
        with ThreadPoolExecutor(2) as pool: list(pool.map(send, bodies))
        assert client.req('POST', f'/{INDEX}/_refresh')[0] == 200
    finally: done.set()
    looking.result(); return time.time() - t, during

def save(name, result):
    out = json.loads(open(a.out).read()) if os.path.exists(a.out) else {'machine': f"{bench.sh('sysctl', '-n', 'machdep.cpu.brand_string') if platform.system() == 'Darwin' else platform.processor()}, Docker {bench.docker('version', '-f', '{{.Server.Version}}')}", 'searching_limit': SEARCH, 'adding_limit': LOAD[0], 'sets': {}}
    out['sets'][name] = result; open(a.out, 'w').write(json.dumps(out, indent=1))

def grow(name):
    spec, limits, events, steps = SETS[name], LOAD[:], [], []; result = {'events': events, 'steps': steps}
    subprocess.run(['docker', 'rm', '-f', NAME], capture_output=True); subprocess.run(['docker', 'volume', 'rm', NAME], capture_output=True)
    client, _ = bench.start('speir', ['-m', limits[0], '--memory-swap', limits[0]]); assert client.req('PUT', f'/{INDEX}', mapping(spec))[0] == 200
    for total in range(a.step, a.max + 1, a.step):
        began = time.time(); lines = records(np.random.default_rng([list(SETS).index(name), total]), spec, total - a.step + 1, a.step); size = sum(map(len, lines)) / a.step
        spare = [json.loads(l.split('\n')[1]) for l in lines[:50]]; per = min(5000, int(5e6 / size)); bodies = [''.join(lines[i:i + per]) for i in range(0, a.step, per)]; bytes_ = sum(len(l) - l.index('\n') - 1 for l in lines[:5000]) / 5000; del lines
        asked = searches(total, spare)
        while True:
            undisturbed(lambda: None, 1); limit(limits[0]); sampler = bench.Sampler(NAME)
            try: seconds, during = add(client, bodies, asked['word + filters + sort']); settled = settle(); assert not killed(); peak = sampler.peak(); break
            except Exception:
                sampler.peak()
                if not killed() or len(limits) == 1: raise
                events.append({'records': total, 'event': f'ran out of memory while adding with {limits[0][:-1]} {limits[0][-1].upper()}B'}); print(events[-1], flush=True); limits.pop(0); client = restart(limits[0])
        del bodies
        try: limit(SEARCH); ms, disturbed = undisturbed(lambda: measure(client, asked))
        except Exception:
            if not killed(): raise
            # Lowering the limit under a server that still holds memory from adding can kill it: start it fresh.
            events.append({'records': total, 'event': f'ran out of memory when its limit was lowered to {SEARCH[:-1]} MB after adding'}); print(events[-1], flush=True); client = restart(SEARCH); ms, disturbed = undisturbed(lambda: measure(client, asked))
        found = bench.count('speir', client); assert found == total, f'{found} records found, expected {total}'
        steps.append({'records': total, 'bytes': round(bytes_), 'add_s': round(seconds, 1), 'settle_s': settled, 'adding_limit': limits[0], 'peak_adding_mb': peak, 'during_adding_ms': [pct(during, .5), pct(during, .95)], 'ms': ms, 'memory_mb': bench.r0(bench.mem(NAME)), 'disk_mb': round(int(client.req('GET', '/_cat/indices?format=json')[1][0]['store.size']) / 1e6)})
        if disturbed: steps[-1]['disturbed'] = disturbed
        free = shutil.disk_usage(os.path.expanduser('~')).free / 1e9; s = steps[-1]; save(name, result)
        print(f"{name} {total:>9,}  add {seconds:5.1f}s +{settled:5.1f}  " + '  '.join(f'{v[1]:.0f}' for v in ms.values()) + f"  memory {s['memory_mb']['docker']} peak {peak['docker']}  disk {s['disk_mb']}  free {free:.1f} GB  took {time.time() - began:.0f}s", flush=True)
        # Merging the index's files can briefly need as much again as the whole index, and a full disk stops everything.
        if total < a.max and free < a.min_free_gb + s['disk_mb'] / 1000: result['stopped'] = f'only {free:.1f} GB of disk was left'; save(name, result); print(result['stopped']); break
    subprocess.run(['docker', 'rm', '-f', NAME], capture_output=True); subprocess.run(['docker', 'volume', 'rm', NAME], capture_output=True)

for one in a.sets: grow(one)
