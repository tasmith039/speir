#!/usr/bin/env python3
"""Check that this version opens the data of every earlier one, with every record and the same answers as a new index.

    tests/upgrade.py                          check every tests/data/*.tar.gz
    tests/upgrade.py --write localhost:9200   write the records to an earlier version. Then kill it, without letting it
                                              stop cleanly, and pack its data folder: tar czf tests/data/0.1.0.tar.gz -C DATA .
"""
import argparse, os, tarfile
import compat
from server import Client, NDJSON, ROOT, Server

SETTINGS = {'analysis': {'analyzer': {'whole': {'type': 'custom', 'tokenizer': 'keyword', 'filter': ['lowercase']}, 'plain': {'tokenizer': 'whitespace', 'filter': ['lowercase', 'asciifolding', 'stop', 'porter_stem']}}}, 'refresh_interval': '-1'}
CAKES = {'settings': SETTINGS, 'mappings': {'dynamic': 'false', 'properties': {'id': {'type': 'integer'}, 'type': {'type': 'text', 'analyzer': 'whole', 'position_increment_gap': 0}, 'option': {'type': 'text', 'analyzer': 'whole', 'position_increment_gap': 0},
    'names': {'type': 'text', 'analyzer': 'plain', 'fields': {'raw': {'type': 'keyword', 'ignore_above': 12}}}, 'note': {'type': 'text', 'analyzer': 'english'}, 'day': {'type': 'date', 'format': 'yyyy-MM-dd||strict_date_optional_time'},
    'parts': {'type': 'nested', 'properties': {'key': {'type': 'keyword'}, 'word': {'type': 'keyword'}, 'n': {'type': 'double'}, 'day': {'type': 'date'}}}}}}

def steps():
    """What was done to each index, in order: (index, id, record), or None for a record that was deleted."""
    products, cakes = list(compat.products(260)), list(compat.cakes(160))
    # Its mapping is made up as it goes. Later records bring more fields than there was room for.
    loose = [{'title': d['title'], 'price': d.get('price'), 'at': d['created_at'], 'on': d['in_stock'], 'maker': d['maker'], 'tags': d['tags'], f'extra{i % 30}': d['stock'], f'word{i % 25}': d['category']} for i, d in enumerate(products)]
    put = lambda name, all, ids: ((name, str(i), all[i]) for i in ids)
    yield from put('products', products, range(200)); yield from put('cakes', cakes, range(120))
    for i in range(0, 160, 9): yield 'products', str(i), None
    for i in range(4, 160, 11): yield 'products', str(i), {**products[i], 'title': 'changed telescope', 'price': 5}
    for i in range(0, 120, 13): yield 'cakes', str(i), None
    # The last ones are only in the log. Just new records, as deleted ones would count in the scores until files are merged.
    yield from put('loose', loose, range(260)); yield from put('products', products, range(200, 260)); yield from put('cakes', cakes, range(120, 160))

def write(client, all, refresh=True):
    lines = []
    for name, id, d in all: lines += compat.lines({'delete': {'_index': name, '_id': id}}) if d is None else compat.lines({'index': {'_index': name, '_id': id}}, d)
    status, r = client('POST', f'/_bulk?refresh={str(refresh).lower()}', ''.join(lines), NDJSON); assert status == 200 and not r['errors'], str(r)[:900]

def make(client):
    for name, body in (('products', {**compat.MAPPING, 'settings': {'refresh_interval': '-1'}}), ('cakes', CAKES)):
        status, r = client('PUT', f'/{name}', body); assert status == 200, r

def searches():
    for name, _, path, body, *_ in compat.CASES:
        if path in ('/products/_search', '/cakes/_search') and isinstance(body, dict) and not {'suggest', 'pit'} & body.keys() and '_shard_doc' not in str(body) and '_seq_no' not in str(body): yield name, path, body
    text = {'match': {'title': 'telescope wireless'}}
    for i, body in enumerate(({'query': text}, {'query': {'term': {'word3.keyword': 'Toys'}}, 'aggs': {'x': {'sum': {'field': 'extra29'}}}}, {'sort': [{'at': 'desc'}, 'title.keyword'], 'size': 300, 'fields': ['*']}, {'query': {'range': {'price': {'gte': 20}}}, 'aggs': {'t': {'terms': {'field': 'tags.keyword'}}}})): yield f'loose {i}', '/loose/_search', body

def check(data):
    final = {}
    for name, id, d in steps(): final.pop((name, id), None); final |= {(name, id): d} if d is not None else {}
    count = 0
    with Server() as new:
        make(new.client); write(new.client, [(n, i, d) for (n, i), d in final.items()])
        old = Server(); os.mkdir(f'{old.dir}/data')
        with tarfile.open(data) as t: t.extractall(f'{old.dir}/data', filter='data')
        with old:
            for start in ('first', 'second'):
                for index in ('products', 'cakes', 'loose'):
                    a, b = (s.client('GET', f'/{index}/_mapping')[1][index] for s in (old, new)); assert a == b, (index, a, b)
                for (name, id), d in final.items():
                    status, r = old.client('GET', f'/{name}/_doc/{id}'); assert status == 200 and r['_source'] == d, (name, id, r)
                for name, path, body in searches():
                    # Equal records can come in another order, as they were written in another one.
                    (a, x), (b, y) = (s.client('POST', path, {**body, 'size': 1000} if body.get('size') != 0 and not {'from', 'search_after', 'rescore', 'collapse'} & body.keys() else {**body, 'size': 0}) for s in (old, new))
                    assert a == b, (name, x, y)
                    if a != 200: continue
                    hits = lambda r: sorted(({**h, '_seq_no': 0} for h in compat.whole(r)['hits']['hits']), key=lambda h: h['_id'])
                    assert compat.same(hits(x), hits(y)) and compat.same(x.get('aggregations'), y.get('aggregations')) and x['hits']['total'] == y['hits']['total'], (start, name, body, str(hits(x))[:900], str(hits(y))[:900]); count += 1
                assert old.client('GET', '/products/_doc/4')[1]['_version'] == 2, 'versions carry on'
                if start == 'first': old.stop(); old.start()
            assert old.client('PUT', '/loose/_doc/new?refresh=true', {'title': 'x', 'other': 5})[0] == 201 and old.client('GET', '/loose/_count')[1]['count'] == 261
    return count

if __name__ == '__main__':
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter); a.add_argument('--write', metavar='HOST:PORT'); a = a.parse_args()
    if a.write:
        host, port = a.write.split(':'); client = Client(int(port), host); make(client)
        all = list(steps())
        # In several goes, the last of which only reach the log.
        for i in range(0, len(all), 100): write(client, all[i:i + 100], i < 600)
        raise SystemExit(print(f'wrote {len(all)} changes; now kill it and pack its data'))
    for f in sorted((ROOT / 'tests/data').glob('*.tar.gz')): print(f'{f.name}: {check(f)} searches give the same answers as in a new index')
