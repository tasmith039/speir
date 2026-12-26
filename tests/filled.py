#!/usr/bin/env python3
"""Mapped fields that a script fills in have to behave exactly like fields that were sent with the same values. Half of the
records go in before the program is killed, and later the index is made anew for more fields."""
import json, random, signal, sys
from server import NDJSON, Server

seed = int(sys.argv[1]) if len(sys.argv) > 1 else random.randrange(10 ** 6)
rnd = random.Random(seed)
WORDS = 'red green blue Quick brown Fox lazy dog'.split()
TYPES = {'twice': 'long', 'words': 'keyword', 'low': 'keyword', 'half': 'double', 'later': 'date', 'big': 'boolean', 'net': 'ip', 'spot': 'geo_point', 'first': 'keyword', 'o.sum': 'long'}
SCRIPTS = {
    'twice': "for (def n : doc['n']) { emit(n * 2) }",
    'words': "if (params._source.t != null) { for (String w : params._source.t.splitOnToken(' ')) { emit(w) } }",
    'low': "for (def k : doc['words']) { emit(k) }",  # Another field with a script, and then a normalizer.
    'half': "for (def n : doc['twice']) { emit(n / 4.0) }",
    'later': "for (def d : doc['d']) { emit(d.toInstant().toEpochMilli() + params.more) }",
    'big': "if (doc['n'].size() > 0) { emit(doc['n'].value > 10) }",
    'net': "if (doc['n'].size() > 0) { emit('10.0.0.' + doc['n'].value) }",
    'spot': "if (doc['n'].size() > 0) { emit(doc['n'].value, -doc['n'].value) }",
    'first': "emit(doc['k'].value.substring(0, 2))",  # Fails without a value, or with a short one.
    'o.sum': "long s = 0; for (def n : params._fields.n.values) { s += n } emit(s)",
}
PLAIN = {'n': {'type': 'long', 'store': True}, 't': {'type': 'text'}, 'k': {'type': 'keyword'}, 'd': {'type': 'date'}}


def mapping(scripts):
    out = dict(PLAIN)
    for name, ty in TYPES.items():
        f = {'type': ty}
        if name == 'low': f['normalizer'] = 'lowercase'
        if name == 'later': f['format'] = 'yyyy-MM-dd'
        if scripts:
            f['script'] = {'source': SCRIPTS[name], 'params': {'more': 86400000}} if name == 'later' else SCRIPTS[name]
            if name == 'first': f['on_script_error'] = 'continue'
        out[name] = f
    return {'properties': out}


def record():
    r = {}
    if rnd.random() < .85: r['n'] = [rnd.randrange(50) for _ in range(rnd.choice([1, 1, 2, 3]))]
    if rnd.random() < .85: r['t'] = ' '.join(rnd.choices(WORDS, k=rnd.randrange(1, 5)))
    if rnd.random() < .85: r['k'] = rnd.choice(WORDS + ['x'])
    if rnd.random() < .85: r['d'] = f'2024-0{rnd.randrange(1, 10)}-1{rnd.randrange(10)}'
    return r


def worked_out(r):
    n, days = sorted(r.get('n', [])), lambda d: d[:-2] + f'{int(d[-2:]) + 1:02}'
    all = {'twice': [2 * v for v in n], 'words': r['t'].split() if 't' in r else [], 'half': [v / 2 for v in n], 'later': [days(r['d'])] if 'd' in r else [], 'big': [n[0] > 10] if n else [],
           'net': [f'10.0.0.{n[0]}'] if n else [], 'spot': [{'lat': n[0], 'lon': -n[0]}] if n else [], 'first': [r['k'][:2]] if len(r.get('k', '')) > 1 else [], 'o.sum': [sum(n)]}
    all['low'] = sorted(set(all['words']))
    return {**r, **{k: v for k, v in all.items() if v}}


def query():
    f = rnd.choice(list(TYPES)); ty = TYPES[f]; n = rnd.randrange(60)
    word = rnd.choice(WORDS)
    kinds = [{'exists': {'field': f}}]
    if ty == 'keyword': kinds += [{'term': {f: word[:2] if f == 'first' else word}}, {'prefix': {f: word[:2]}}, {'range': {f: {'gte': word}}}, {'match': {f: {'query': ' '.join(rnd.sample(WORDS, 2)), 'analyzer': rnd.choice(['standard', 'whitespace', 'keyword']), 'operator': rnd.choice(['or', 'and'])}}}]
    elif ty in ('long', 'double'): kinds += [{'term': {f: n}}, {'range': {f: {'gt': n, 'lt': n + 20}}}]
    elif ty == 'date': kinds += [{'range': {f: {'gte': f'2024-0{rnd.randrange(1, 10)}-12'}}}]
    elif ty == 'boolean': kinds += [{'term': {f: True}}]
    elif ty == 'ip': kinds += [{'term': {f: f'10.0.0.{n % 32}/27'}}, {'term': {f: f'10.0.0.{n}'}}]
    else: kinds += [{'geo_distance': {'distance': f'{rnd.randrange(100, 4000)}km', f: {'lat': n, 'lon': -n}}}]
    return rnd.choice(kinds)


def request(scores):
    q = query()
    if rnd.random() < .4: q = {'bool': {rnd.choice(['must', 'should', 'must_not']): [q, query()], 'filter': [query()] if rnd.random() < .5 else []}}
    r = {'query': q, 'size': 50, '_source': False, 'docvalue_fields': list(TYPES), 'aggs': {}}
    sorting = rnd.choice([f for f, t in TYPES.items() if t != 'geo_point'])
    r['sort'] = [{sorting: rnd.choice(['asc', 'desc'])}, {'_script': {'type': 'number', 'order': 'asc', 'script': "Integer.parseInt(doc['id'].value)"}}] if not scores or rnd.random() < .5 else ['_score', {'id': 'asc'}]
    for f, t in TYPES.items():
        r['aggs'][f] = {'geo_bounds': {'field': f}} if t == 'geo_point' else {'terms': {'field': f, 'size': 20}} if t == 'keyword' or rnd.random() < .5 else {'value_count': {'field': f}}
    return r


def main():
    server = Server().start(); c = server.client; wrong = searches = 0
    settings = {'number_of_replicas': 0}
    for name, scripts in (('filled', True), ('sent', False)):
        m = mapping(scripts); m['properties']['id'] = {'type': 'keyword'}
        s, r = c('PUT', f'/{name}', {'settings': settings, 'mappings': m}); assert s == 200, r
    records = {}

    def put(n):
        lines = {'filled': [], 'sent': []}
        for _ in range(n):
            i = str(rnd.randrange(400)); records[i] = record()
            for name, r in (('filled', records[i]), ('sent', worked_out(records[i]))): lines[name] += [json.dumps({'index': {'_index': name, '_id': i}}), json.dumps({**r, 'id': i})]
        for name in lines:
            s, r = c('POST', '/_bulk', '\n'.join(lines[name]) + '\n', NDJSON); assert s == 200 and not r['errors'], [i for i in r['items'] if i['index']['status'] > 299][:1]

    def compare(times):
        nonlocal wrong, searches
        c('POST', '/filled,sent/_refresh')
        for n in range(times):
            # Until its file is merged, a record that was replaced still counts in how common a word is, as in Elasticsearch.
            # That doesn't happen in both indexes at the same time, so scores are only the same after merging.
            if n == times // 3: s, r = c('POST', '/filled,sent/_forcemerge?max_num_segments=1'); assert s == 200, r
            q = request(n >= times // 3); searches += 1
            (a, x), (b, y) = c('POST', '/filled/_search', q), c('POST', '/sent/_search', q)
            for r in (x, y):
                for h in r.get('hits', {}).get('hits', []): del h['_index']; h.pop('_ignored', None)
                r.pop('took', None)
            if a != 200 or (a, x) != (b, y):
                wrong += 1
                if wrong < 6: print('Different:', json.dumps(q)[:900], '\n ', json.dumps(x)[:900], '\n ', json.dumps(y)[:900])
        # [fields] runs the script again.
        s, r = c('POST', '/filled/_search', {'size': 400, 'fields': list(TYPES), '_source': False, 'query': {'match_all': {}}, 'docvalue_fields': ['id']}); assert s == 200, r
        for h in r['hits']['hits']:
            i = h['fields']['id'][0]; want = {k: v for k, v in worked_out(records[i]).items() if k in TYPES}
            if 'spot' in want: want['spot'] = [{'type': 'Point', 'coordinates': [v['lon'], v['lat']]} for v in want['spot']]
            got = {k: v for k, v in h['fields'].items() if k in TYPES}
            if json.dumps(want, sort_keys=True) != json.dumps(got, sort_keys=True) and {**want, 'spot': 0} != {**got, 'spot': 0}: wrong += 1; print('Different fields:', records[i], want, got)
            if ('_ignored' in h) != ('first' not in want): wrong += 1; print('Different [_ignored]:', records[i], h)

    put(500); compare(150)
    put(300); server.stop(signal.SIGKILL); server.start(); compare(150)
    # More fields than there's room for, so that every record is read again.
    for name in ('filled', 'sent'):
        s, r = c('PUT', f'/{name}/_mapping', {'properties': {f'more{i}': {'type': t} for i, t in enumerate(['keyword', 'long', 'double'] * 40)}}); assert s == 200, r
    compare(150); put(200); compare(100)

    # What isn't allowed.
    def refused(what, got, why):
        nonlocal wrong
        if got[0] != 400 or why not in json.dumps(got[1]): wrong += 1; print('Not refused as it should be:', what, got)
    before = c('GET', '/filled/_count')[1]['count']
    refused('a value for it', c('PUT', '/filled/_doc/new', {'twice': 1}), 'Cannot index data directly into a field with a [script] parameter')
    make = lambda **fields: c('PUT', '/other', {'mappings': {'properties': fields}})
    refused('multi-fields', make(a={'type': 'long', 'script': 'emit(1)', 'fields': {'b': {'type': 'keyword'}}}), 'Cannot define multifields')
    refused('nowhere to put it', make(a={'type': 'long', 'script': 'emit(1)', 'index': False, 'doc_values': False}), 'index:false and doc_values:false')
    refused('no script', make(a={'type': 'long', 'on_script_error': 'fail'}), 'requires field [script]')
    refused('a mistake', make(a={'type': 'long', 'script': 'emit('}), 'compile error')
    refused('a type that has none', make(a={'type': 'integer', 'script': 'emit(1)'}), 'script')
    s, r = make(a={'type': 'long', 'script': "emit(doc['b'].value)"}, b={'type': 'long', 'script': "emit(doc['a'].value)"}, c={'type': 'long'}); assert s == 200, r
    refused('one that needs itself', c('PUT', '/other/_doc/1', {'c': 1}), 'Error executing script on field')
    refused('another script', c('PUT', '/other/_mapping', {'properties': {'a': {'type': 'long', 'script': 'emit(1)'}}}), 'Cannot update parameter [script]')
    c('POST', '/filled,other/_refresh')
    if c('GET', '/filled/_count')[1]['count'] != before or c('GET', '/other/_count')[1]['count']: wrong += 1; print('A refused record is there.')

    # A record that was fine before its field had a type, when the log is read again.
    c('PUT', '/late', {'settings': {'refresh_interval': '-1'}, 'mappings': {'dynamic': False}})
    c('PUT', '/late/_doc/1', {'n': 'abc', 's': 'abc'}); s, r = c('PUT', '/late/_mapping', {'properties': {'n': {'type': 'integer'}, 's': {'type': 'long', 'script': "emit(doc['n'].value)"}}}); assert s == 200, r
    server.stop(signal.SIGKILL); server.start(); c('POST', '/late/_refresh')
    if c('GET', '/late/_doc/1')[1].get('_source') != {'n': 'abc', 's': 'abc'} or c('GET', '/late/_count')[1]['count'] != 1: wrong += 1; print('A record is gone.')
    print(f'{searches} searches in fields that scripts fill in the same as when the values were sent, {wrong} wrong (seed {seed})')
    server.stop(); sys.exit(wrong > 0)


main()
