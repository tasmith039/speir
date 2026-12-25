#!/usr/bin/env python3
"""Kill Speir without warning in the middle of writing, again and again, and check that nothing it confirmed is lost."""
import argparse, json, os, random, signal, threading, time
from server import Client, NDJSON, Server

a = argparse.ArgumentParser(description=__doc__); a.add_argument('--rounds', type=int, default=15); a.add_argument('--binary'); a = a.parse_args()
r, confirmed, unsure, refused, writes = random.Random(1), {}, {}, 0, 0  # id -> value (None: deleted)
fields = [5]  # How many different extra fields records may have: it grows, so the index has to be rebuilt with more room.

def place(k, v): return [*map(float, k.split('-')), float(v), 1.0]  # Every record has a place of its own.
def merger(stop):
    """Puts the files together all the time, also while there are writes."""
    c = Client(server.port)
    while not stop.is_set():
        try: status, answer = c('POST', '/crash/_forcemerge?' + r.choice(['max_num_segments=1', 'max_num_segments=3', 'only_expunge_deletes=true'])); assert status == 200, answer
        except OSError: return
        except Exception as e:
            if type(e).__module__ == 'http.client': return
            raise
        time.sleep(r.uniform(0, .3))

def writer(n, stop):
    """Each writer has its own ids, so the last confirmed value of each is known. One in flight at the kill may or may not survive."""
    global writes, refused
    i = 0
    while not stop.is_set():
        i += 1
        batch = {f'{n}-{r.randrange(400)}': r.choice([None, i, i, i]) for _ in range(r.choice([1, 1, 20, 300]))}
        body = ''.join(json.dumps({'delete': {'_id': k}}) + '\n' if v is None else json.dumps({'index': {'_id': k}}) + '\n' + json.dumps({'v': v, 'text': f'word{v} ' * 50, 'at': place(k, v), **({f'new{r.randrange(fields[0])}': f'x{v}'} if r.random() < 0.02 else {})}) + '\n' for k, v in batch.items())
        for k, v in batch.items(): unsure.setdefault(k, set()).add(v)
        try: status, answer = server.client('POST', '/crash/_bulk' + r.choice(['', '', '?refresh=true']), body, NDJSON)
        except OSError: return
        except Exception as e:
            if type(e).__module__ == 'http.client': return
            raise
        assert status == 200, answer
        for (k, v), item in zip(batch.items(), answer['items']):
            result, = item.values()
            if 'error' not in result: confirmed[k] = v
            else: refused += 1; assert result['error']['reason'].startswith('Limit of total fields'), result  # After about 120 rounds.
            unsure[k] = set()
        writes += len(batch)

current, trying = 0, 0  # The number of the index that the alias `now` is for, and the one it may be for already.
def swapper(stop):
    """A new index takes the place of the one before it, in one go: the alias goes to it and the old one is gone. As after changing a mapping."""
    global current, trying, writes
    c = Client(server.port)
    def call(*request):
        status, answer = c(*request); assert status in (200, 201), (request, answer); return answer
    while not stop.is_set():
        n = trying = current + 1
        try:
            c('DELETE', f'/made-{n}')  # Left over from before the kill.
            call('PUT', '/_index_template/made', {'index_patterns': ['made-*'], 'template': {'mappings': {'properties': {f'n{n}': {'type': 'integer'}}}}, 'version': n})
            call('PUT', f'/made-{n}/_doc/1', {f'n{n}': n})
            call('POST', '/_aliases', {'actions': [{'add': {'index': f'made-{n}', 'alias': 'now', 'filter': {'term': {f'n{n}': n}}}}] + [{'remove_index': {'index': f'made-{n - 1}'}}] * (n > 1)})
        except OSError: return
        except Exception as e:
            if type(e).__module__ == 'http.client': return
            raise
        current = n; writes += 1

def check_swap(n):
    """Exactly one index has the alias, with its record, and it's the last one that was confirmed or the one after it."""
    global current, lost
    s, d = server.client('GET', '/_alias/now'); there = [int(k.split('-')[1]) for k in d] if s == 200 else []
    all = sorted(int(k.split('-')[1]) for k in server.client('GET', '/made-*/_alias')[1])
    s, t = server.client('GET', '/_index_template/made'); version = t['index_templates'][0]['index_template']['version'] if s == 200 else 0
    if (there and there[0] or 0) not in (current, trying) or len(there) > 1 or version not in (current, trying) or [k for k in all if k not in there + [trying]]:
        lost += 1; print(f'round {n}: the alias is for {there} of {all}, confirmed {current}, trying {trying}, template {version}')
    current = there[0] if there else 0
    if there:
        server.client('POST', '/now/_refresh'); hits = server.client('POST', '/now/_search', {})[1]['hits']['hits']
        if [h['_source'] for h in hits] != [{f'n{current}': current}]: lost += 1; print(f'round {n}: made-{current} has {hits}')
    odd = [f for f in os.listdir(f'{server.dir}/data') if f.startswith('.new') or f.startswith('made-') and int(f.split('-')[1]) not in all]
    if odd: lost += 1; print(f'round {n}: left behind: {odd}')

server = Server(a.binary).start()
# The analyzer makes every new field commit first, also while the log is being read back.
server.client('PUT', '/crash', {'mappings': {'properties': {'v': {'type': 'integer'}, 'text': {'type': 'text', 'analyzer': 'english'}, 'at': {'type': 'dense_vector', 'dims': 4, 'similarity': 'l2_norm'}}}})
lost = 0
def failed(e):
    global lost
    lost += 1; threading.__excepthook__(e)
threading.excepthook = failed  # Otherwise a writer that finds something wrong only stops.
for n in range(a.rounds):
    fields[0] += 6
    stop = threading.Event(); threads = [threading.Thread(target=writer, args=(w, stop)) for w in range(4)] + [threading.Thread(target=t, args=(stop,)) for t in (swapper, merger)]
    for t in threads: t.start()
    time.sleep(r.uniform(0.05, 2.5)); server.process.send_signal(signal.SIGKILL); server.process.wait(); stop.set()
    for t in threads: t.join()
    for _ in range(r.randrange(4)):  # And again while it is recovering.
        server.launch(); time.sleep(r.uniform(0, 0.25)); server.process.send_signal(signal.SIGKILL); server.process.wait()
    server.start()
    server.client('POST', '/crash/_refresh'); check_swap(n)
    for k in {*confirmed, *unsure}:
        s, d = server.client('GET', f'/crash/_doc/{k}'); have = d['_source']['v'] if s == 200 else None
        if have != confirmed.get(k) and have not in unsure.get(k, ()): lost += 1; print(f'round {n}: {k} is {have}, confirmed {confirmed.get(k)}, in flight {unsure.get(k)}')
        confirmed[k] = have; unsure[k] = set()
    assert server.client('POST', '/crash/_search', {'query': {'exists': {'field': 'v'}}, 'size': 0})[1]['hits']['total']['value'] == sum(v is not None for v in confirmed.values())
    alive = {k for k, v in confirmed.items() if v is not None}
    s, d = server.client('POST', '/crash/_search', {'size': 10000, '_source': False}); found = [h['_id'] for h in d['hits']['hits']]
    for k in r.sample(sorted(alive), min(30, len(alive))):
        d = server.client('POST', '/crash/_search', {'knn': {'field': 'at', 'query_vector': place(k, confirmed[k]), 'k': 1, 'num_candidates': 9}, '_source': {'exclude_vectors': False}})[1]['hits']['hits']
        if [(h['_id'], h['_score'], h['_source']['at']) for h in d] != [(k, 1.0, place(k, confirmed[k]))]: lost += 1; print(f'round {n}: the nearest to {k} is {d}')
    if len(found) != len(set(found)) or set(found) != alive: lost += 1; print(f'round {n}: search finds {len(found)} records ({len(set(found))} different), expected {len(alive)}')
server.stop(); print(f'{writes - refused} confirmed writes and {current} swaps of an index, {a.rounds} kills, {lost} problems' + f' ({refused} writes refused: too many fields)' * (refused > 0)); server.__exit__()
raise SystemExit(lost > 0)
