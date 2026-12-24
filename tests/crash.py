#!/usr/bin/env python3
"""Kill Speir without warning in the middle of writing, again and again, and check that nothing it confirmed is lost."""
import argparse, json, random, signal, threading, time
from server import NDJSON, Server

a = argparse.ArgumentParser(description=__doc__); a.add_argument('--rounds', type=int, default=15); a.add_argument('--binary'); a = a.parse_args()
r, confirmed, unsure, refused, writes = random.Random(1), {}, {}, 0, 0  # id -> value (None: deleted)
fields = [5]  # How many different extra fields records may have: it grows, so the index has to be rebuilt with more room.

def writer(n, stop):
    """Each writer has its own ids, so the last confirmed value of each is known. One in flight at the kill may or may not survive."""
    global writes, refused
    i = 0
    while not stop.is_set():
        i += 1
        batch = {f'{n}-{r.randrange(400)}': r.choice([None, i, i, i]) for _ in range(r.choice([1, 1, 20, 300]))}
        body = ''.join(json.dumps({'delete': {'_id': k}}) + '\n' if v is None else json.dumps({'index': {'_id': k}}) + '\n' + json.dumps({'v': v, 'text': f'word{v} ' * 50, **({f'new{r.randrange(fields[0])}': f'x{v}'} if r.random() < 0.02 else {})}) + '\n' for k, v in batch.items())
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

server = Server(a.binary).start()
# The analyzer makes every new field commit first, also while the log is being read back.
server.client('PUT', '/crash', {'mappings': {'properties': {'v': {'type': 'integer'}, 'text': {'type': 'text', 'analyzer': 'english'}}}})
lost = 0
def failed(e):
    global lost
    lost += 1; threading.__excepthook__(e)
threading.excepthook = failed  # Otherwise a writer that finds something wrong only stops.
for n in range(a.rounds):
    fields[0] += 6
    stop = threading.Event(); threads = [threading.Thread(target=writer, args=(w, stop)) for w in range(4)]
    for t in threads: t.start()
    time.sleep(r.uniform(0.05, 2.5)); server.process.send_signal(signal.SIGKILL); server.process.wait(); stop.set()
    for t in threads: t.join()
    for _ in range(r.randrange(4)):  # And again while it is recovering.
        server.launch(); time.sleep(r.uniform(0, 0.25)); server.process.send_signal(signal.SIGKILL); server.process.wait()
    server.start()
    server.client('POST', '/crash/_refresh')
    for k in {*confirmed, *unsure}:
        s, d = server.client('GET', f'/crash/_doc/{k}'); have = d['_source']['v'] if s == 200 else None
        if have != confirmed.get(k) and have not in unsure.get(k, ()): lost += 1; print(f'round {n}: {k} is {have}, confirmed {confirmed.get(k)}, in flight {unsure.get(k)}')
        confirmed[k] = have; unsure[k] = set()
    assert server.client('POST', '/crash/_search', {'query': {'exists': {'field': 'v'}}, 'size': 0})[1]['hits']['total']['value'] == sum(v is not None for v in confirmed.values())
    alive = {k for k, v in confirmed.items() if v is not None}
    s, d = server.client('POST', '/crash/_search', {'size': 10000, '_source': False}); found = [h['_id'] for h in d['hits']['hits']]
    if len(found) != len(set(found)) or set(found) != alive: lost += 1; print(f'round {n}: search finds {len(found)} records ({len(set(found))} different), expected {len(alive)}')
server.stop(); print(f'{writes - refused} confirmed writes, {a.rounds} kills, {lost} problems' + f' ({refused} writes refused: too many fields)' * (refused > 0)); server.__exit__()
raise SystemExit(lost > 0)
