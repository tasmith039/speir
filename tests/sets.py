#!/usr/bin/env python3
"""Check synonym sets while things happen: restarts, closed indexes, sets an index can't use, and searches and writes meanwhile."""
import signal, threading
from server import Server

def index(name, **more): return {'settings': {'analysis': {'filter': {'stop': {'type': 'stop'}, 'set': {'type': 'synonym_graph', 'synonyms_set': name, 'updateable': True, **more}}, 'analyzer': {'asked': {'tokenizer': 'standard', 'filter': ['lowercase', 'stop', 'set']}}}},
                                 'mappings': {'properties': {'t': {'type': 'text', 'search_analyzer': 'asked'}}}}

with Server() as server:
    call = server.client
    def put(name, *rules): return call('PUT', f'/_synonyms/{name}', {'synonyms_set': [{'id': str(i), 'synonyms': r} for i, r in enumerate(rules)]})
    def found(q, index='a'): return sorted(h['_id'] for h in call('POST', f'/{index}/_search', {'query': {'match': {'t': q}}})[1]['hits']['hits'])
    assert put('s', 'car, auto')[0] == 201 and call('PUT', '/a', index('s'))[0] == call('PUT', '/strict', index('s', lenient=False))[0] == 200
    for i, t in enumerate(('a car', 'an auto', 'a wagon')): call('PUT', f'/a/_doc/{i}?refresh=true', {'t': t})
    assert found('car') == ['0', '1']
    # It's saved before the answer, also when Speir doesn't get to stop cleanly.
    for rule, ids in (('car, wagon', ['0', '2']), ('car => auto', ['1'])):
        assert put('s', rule)[0] == 200 and found('car') == ids
        server.stop(signal.SIGKILL); server.start(); assert found('car') == ids
    # An index that insists on rules it can use keeps the ones it had, and still opens after a restart.
    status, r = put('s', 'the, car'); assert status == 400 and '[strict]' in r['error']['reason'], r
    assert call('POST', '/strict/_close')[0] == 200 and put('s', 'the, car')[0] == 400
    server.stop(); server.start(); assert found('car') == ['1'] and call('GET', '/_synonyms/s')[1]['synonyms_set'] == [{'id': '0', 'synonyms': 'car => auto'}]
    assert call('DELETE', '/strict')[0] == 200 and put('s', 'the, car')[0] == 200
    # A closed index hears about a change when it opens.
    call('POST', '/a/_close'); put('s', 'car, wagon'); call('POST', '/a/_open'); assert found('car') == ['0', '2']
    # Changes while records and fields are added and searches run. Each search uses either the old rules or the new ones.
    wrong, done = [], threading.Event()
    def search():
        while not done.is_set():
            got = [i for i in found('car') if len(i) == 1]
            if got not in (['0', '1'], ['0', '2']): wrong.append(got)
    def write():
        for i in range(300): r = call('PUT', f'/a/_doc/w{i}', {'t': 'nothing', f'field{i % 90}': i}); wrong.extend([r] if r[0] != 201 else [])
    def make():
        for i in range(25): r = call('PUT', f'/new{i}', index('s')); wrong.extend([r] if r[0] != 200 else [])
    busy = [threading.Thread(target=f) for f in (write, make)]; looking = [threading.Thread(target=search) for _ in range(3)]
    for t in busy + looking: t.start()
    changes = 0
    while any(t.is_alive() for t in busy): assert put('s', ('car, auto', 'car, wagon')[changes % 2])[0] == 200; changes += 1
    done.set(); [t.join() for t in looking]; assert not wrong, wrong[:3]
    put('s', 'car, auto'); call('PUT', '/new7/_doc/1?refresh=true', {'t': 'auto'}); assert found('car') == ['0', '1'] and found('car', 'new7') == ['1']
    call('POST', '/a/_refresh'); assert call('GET', '/a/_count')[1]['count'] == 303 and call('GET', '/a/_mapping')[1]['a']['mappings']['properties']['field89'] == {'type': 'long'}
print(f'synonym sets: all fine ({changes} changes while writing and searching)')
