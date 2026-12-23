#!/usr/bin/env python3
"""Send random searches to a real Elasticsearch and to microsearch, and compare the records, scores and counts.

    tests/fuzz.py localhost:9200 localhost:9201 -n 3000 --seed 1

Both get an index called `fz`, replacing any there. Made for the parts with the most room for mistakes: nested, intervals,
phrases, lists, dates, bool and filter aggregations. An error from microsearch is fine; another answer isn't.
"""
import argparse, collections, json, random, urllib.error, urllib.request
a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
a.add_argument('elasticsearch', metavar='ELASTICSEARCH'); a.add_argument('microsearch', metavar='MICROSEARCH'); a.add_argument('-n', type=int, default=3000); a.add_argument('--seed', type=int, default=1)
a = a.parse_args()
N, R, E, M = a.n, random.Random(a.seed), f'http://{a.elasticsearch}', f'http://{a.microsearch}'
def call(h, method, path, body=None, ct='application/json'):
    data = body.encode() if isinstance(body, str) else json.dumps(body).encode() if body is not None else None
    rq = urllib.request.Request(h + path, data=data, method=method, headers={'content-type': ct})
    try:
        with urllib.request.urlopen(rq) as r: return r.status, json.loads(r.read() or b'null')
    except urllib.error.HTTPError as e: return e.code, json.loads(e.read() or b'null')
W = ['red', 'blue', 'lamp', 'desk', 'oak', 'the', 'of', 'small', 'running', 'chair', 'box', 'pine']
K = ['size', 'colour', 'grade', 'Origin']; KV = ['big', 'small', 'Red', 'blue']
ix = '/fz'
mapping = {'settings': {'number_of_replicas': 0, 'analysis': {'analyzer': {'one': {'type': 'custom', 'tokenizer': 'keyword', 'filter': ['lowercase']}}}},
 'mappings': {'properties': {
  'tags': {'type': 'text'}, 'near': {'type': 'text', 'position_increment_gap': 2}, 'flat': {'type': 'text', 'position_increment_gap': 0},
  'eng': {'type': 'text', 'analyzer': 'english', 'position_increment_gap': 3}, 'note': {'type': 'text', 'fields': {'e': {'type': 'text', 'analyzer': 'english'}}},
  'sa': {'type': 'text', 'analyzer': 'one', 'position_increment_gap': 0}, 'sb': {'type': 'text', 'analyzer': 'one', 'position_increment_gap': 0},
  'id': {'type': 'integer'}, 'day': {'type': 'date'},
  'parts': {'type': 'nested', 'properties': {'k': {'type': 'keyword'}, 'v': {'type': 'keyword'}, 'n': {'type': 'long'}, 'f': {'type': 'double'}, 'b': {'type': 'boolean'}, 'd': {'type': 'date'}, 'in': {'properties': {'x': {'type': 'integer'}}}}},
  'other': {'type': 'nested', 'properties': {'k': {'type': 'keyword'}, 'n': {'type': 'short'}}}}}}
phrase = lambda a=1, b=4: ' '.join(R.choice(W) for _ in range(R.randint(a, b)))
def texts():
    r = R.random()
    if r < .1: return None
    if r < .3: return phrase()
    return [phrase() if R.random() > .06 else R.choice(['', None, 'the', 'the of']) for _ in range(R.randint(0, 4))]
def part():
    p = {}
    if R.random() < .9: p['k'] = R.choice(K)
    if R.random() < .7: p['v'] = R.choice(KV) if R.random() < .8 else [R.choice(KV), R.choice(KV)]
    if R.random() < .6: p['n'] = R.randint(-3, 9) if R.random() < .85 else [R.randint(-3, 9), R.randint(-3, 9)]
    if R.random() < .5: p['f'] = R.choice([0.5, 1, 1.5, 2.25, -1])
    if R.random() < .5: p['b'] = R.choice([True, False, 'true'])
    if R.random() < .4: p['d'] = f'2026-0{R.randint(1,4)}-{R.randint(10,20)}' + R.choice(['', 'T10:00:00Z'])
    if R.random() < .3: p['in'] = R.choice([{'x': R.randint(0, 3)}, {}, None, [{'x': 1}, {'x': 2}]])
    if R.random() < .05: p['new' + str(R.randint(1, 3))] = R.choice(KV)
    return p
def doc(i):
    d = {'id': i, 'day': f'2026-0{R.randint(1,4)}-{R.randint(10,20)}' + R.choice(['', 'T10:00:00Z']), 'tags': texts(), 'near': texts(), 'flat': texts(), 'eng': texts(), 'note': texts()}
    n = R.randint(0, 6); s = [(R.choice('ABCD') + ' x', R.choice('PQRS')) for _ in range(n)]
    d['sa'], d['sb'] = [a for a, _ in s], [b for _, b in s]
    r = R.random()
    if r < .8: d['parts'] = [part() for _ in range(R.randint(0, 4))]
    elif r < .9: d['parts'] = part()
    elif r < .95: d['parts'] = None
    if R.random() < .5: d['other'] = [{'k': R.choice(K), 'n': R.randint(0, 5)} for _ in range(R.randint(1, 3))]
    return d
def both(*a, **k):
    e, m = call(E, *a, **k), call(M, *a, **k)
    if (e[0] < 300) != (m[0] < 300): print('SETUP DIFFERS', a[:2], str(a[2:])[:300], e[0], m[0], json.dumps(m[1])[:300])
    return e, m
for h in (E, M): call(h, 'DELETE', ix)
both('PUT', ix, mapping)
docs = {i: doc(i) for i in range(900)}
lines = ''.join(json.dumps({'index': {'_id': str(i)}}) + '\n' + json.dumps(d) + '\n' for i, d in docs.items())
e, m = both('POST', ix + '/_bulk?refresh=true', lines, ct='application/x-ndjson'); print('bulk errors', e[1]['errors'], m[1].get('errors'))
em, mm = both('GET', ix + '/_mapping'); print('mapping same', em[1]['fz'] == mm[1]['fz'])

TX = ['tags', 'near', 'flat', 'eng', 'note', 'note.e']
def rule(field, depth=0):
    r = R.random(); seqf = field in ('sa', 'sb')
    if depth > 2 or r < .55:
        o = {'query': (R.choice('abcd') + ' x' if field == 'sa' else R.choice('pqrs')) if seqf else phrase(1, 3)}
        if R.random() < .35 and not seqf: o['ordered'] = R.choice([True, False])
        if R.random() < .35 and not seqf: o['max_gaps'] = R.choice([-1, 0, 1, 2, 5])
        if seqf and R.random() < .4: f = R.choice(['sa', 'sb']); o['use_field'] = f; o['query'] = R.choice('abcd') + ' x' if f == 'sa' else R.choice('pqrs')
        return {'match': o}
    subs = [rule(field, depth + 1) for _ in range(R.randint(1, 3))]
    if r < .75: return {'any_of': {'intervals': subs}}
    o = {'intervals': subs}
    if R.random() < .6: o['ordered'] = R.choice([True, True, False])
    if R.random() < .5: o['max_gaps'] = R.choice([-1, -1, 0, 1, 3])
    return {'all_of': o}
def intervals():
    f = R.choice(TX + ['sa', 'sa', 'sb']); b = rule(f)
    if R.random() < .15: b['boost'] = R.choice([2, 0.5])
    return {'intervals': {f: b}}
def rng(vals):
    o = {}
    if R.random() < .7: o[R.choice(['gte', 'gt'])] = R.choice(vals)
    if R.random() < .7 or not o: o[R.choice(['lte', 'lt'])] = R.choice(vals)
    return o
def inner(p, depth=0):
    fs = {'k': K + ['none'], 'n': [-1, 0, 2, 3, 5, 7.5, '4']}
    if p == 'parts': fs |= {'v': KV, 'f': [0.5, 1, 1.5, 2, 2.25], 'b': [True, False, 'true'], 'd': ['2026-01', '2026-02-12', '2026-03-15T10:00:00Z', '2026-02||+1M/M', 1770940800000], 'in.x': [0, 1, 2, 3], 'new1.keyword': KV, 'absent': ['x']}
    r = R.random()
    if depth < 3 and r < .4:
        b = {}
        for c in ('must', 'filter', 'should', 'must_not'):
            if R.random() < .45: b[c] = [inner(p, depth + 1) for _ in range(R.randint(1, 3))]
        if 'should' in b and R.random() < .3: b['minimum_should_match'] = R.choice([0, 1, 2])
        return {'bool': b}
    f = R.choice(list(fs)); v = fs[f]; full = f'{p}.{f}'
    if r < .6: return {'term': {full: R.choice(v)}}
    if r < .75: return {'terms': {full: R.sample(v, min(len(v), R.randint(1, 2)))}}
    if r < .9 and f not in ('k', 'v', 'b', 'new1.keyword', 'absent'): return {'range': {full: rng([x for x in v])}}
    if r < .96: return {'exists': {'field': full}}
    return R.choice([{'match_all': {}}, {'constant_score': {'filter': inner(p, 3)}}, {'exists': {'field': 'id'}}, {'term': {'id': 5}}, {'match': {full: R.choice(v)}}])
def nested(scored=False):
    p = R.choice(['parts', 'parts', 'parts', 'other']); q = {'nested': {'path': p, 'query': inner(p)}}
    if scored: q['nested']['score_mode'] = 'none'
    return q
def top():
    r = R.random()
    if r < .35: return intervals()
    if r < .4: return {'nested': nested(True)['nested']}
    if r < .7: 
        b = {'filter': [nested() for _ in range(R.randint(1, 2))]}
        if R.random() < .4: b['must_not'] = [nested()]
        if R.random() < .3: b['must'] = [R.choice([intervals(), {'match': {'tags': phrase(1, 2)}}])]
        return {'bool': b}
    if r < .9:
        f = R.choice(TX); o = {'query': phrase(2, 3)}
        if R.random() < .5: o['slop'] = R.choice([1, 2, 3, 6, 60, 101, 104])
        return {R.choice(['match_phrase', 'match_phrase', 'match_phrase_prefix']): {f: o}}
    if r < .95: return {'constant_score': {'filter': R.choice([nested(), intervals()])}}
    days = ['2026-01', '2026-02-12', '2026-03-15T10:00:00Z', '2026-02||+1M/M', 1770940800000]
    if R.random() < .4: return R.choice([{'terms': {'day': R.sample(days, 2)}}, {'term': {'day': R.choice(days)}}, {'range': {'day': rng(days)}}])
    return R.choice([{'exists': {'field': 'parts'}}, {'exists': {'field': 'parts.k'}}, {'term': {'parts.k': 'size'}}, {'range': {'parts.n': {'gte': 0}}}, {'nested': {'path': 'nope', 'query': {'match_all': {}}}}, {'nested': {'path': 'nope', 'ignore_unmapped': True, 'query': {'match_all': {}}}}, {'nested': {'path': 'tags', 'query': {'match_all': {}}}}])
def groups(r):
    g = collections.OrderedDict()
    for h in r['hits']['hits']: g.setdefault(None if h['_score'] is None else float(f"{h['_score']:.4g}"), []).append(h['_id'])
    return r['hits']['total']['value'], [(k, sorted(v)) for k, v in g.items()], {h['_id']: h['_score'] for h in r['hits']['hits']}
def close(a, b):
    # Each engine sorts by its own scores, so equal scores for every record mean the same order.
    return a[0] == b[0] and a[2].keys() == b[2].keys() and all(x == b[2][i] or abs(x - b[2][i]) <= 1e-5 * abs(x) for i, x in a[2].items())
tally, reasons, shown, found = collections.Counter(), collections.Counter(), 0, 0
scores = True
for i in range(N):
    if i == N * 2 // 3:
        # Deleted records count in scores until the engine tidies up, so from here on compare only which records are found.
        scores = False
        for i in R.sample(range(900), 80):
            r = R.random()
            if r < .4: both('DELETE', f'{ix}/_doc/{i}')
            elif r < .7: both('PUT', f'{ix}/_doc/{i}', doc(i))
            else: both('POST', f'{ix}/_update/{i}', {'doc': {'parts': [part()], 'tags': texts()}})
        both('POST', ix + '/_refresh')
    q = top(); body = {'query': q, 'size': 1000, 'track_total_hits': True}
    if R.random() < .3:
        sub = {'aggs': {'most': {'max': {'field': 'id'}}, 'days': {'terms': {'field': 'day', 'size': 3}}}} if R.random() < .5 else {}
        f = {'filters': {'filters': {k: top() for k in 'abc'[:R.randint(1, 3)]}}} if R.random() < .7 else {'filter': top()}
        body = {'query': q if R.random() < .6 else {'match_all': {}}, 'size': 0, 'aggs': {'x': {**f, **sub}}}; q = body
        e, m = call(E, 'POST', ix + '/_search', body), call(M, 'POST', ix + '/_search', body)
        kind = 'aggs same' if e[0] == m[0] == 200 and e[1]['aggregations'] == m[1]['aggregations'] else 'both error' if e[0] != 200 and m[0] != 200 else 'clear error' if m[0] != 200 else 'WRONG aggs'
        tally[kind] += 1
        if kind == 'WRONG aggs' and shown < 6: shown += 1; print(kind, json.dumps(body)); print('  es   ', json.dumps(e[1])[-500:]); print('  micro', json.dumps(m[1])[-500:])
        continue
    e, m = call(E, 'POST', ix + '/_search', body), call(M, 'POST', ix + '/_search', body)
    if e[0] == 200 and m[0] == 200:
        a, b = groups(e[1]), groups(m[1]); ok = close(a, b) if scores else a[0] == b[0] and sorted(x for g in a[1] for x in g[1]) == sorted(x for g in b[1] for x in g[1]); found += ok and e[1]['hits']['total']['value'] > 0
        kind = 'same' if ok else 'WRONG'
    elif e[0] != 200 and m[0] != 200: kind = 'both error'
    elif m[0] != 200: kind = 'clear error'; reasons[m[1]['error']['reason'][:90]] += 1
    else: kind = 'WRONG (es refuses)'
    tally[kind] += 1
    if kind.startswith('WRONG') and shown < 6:
        shown += 1; print(kind, json.dumps(q)); a, b = (groups(x[1]) if x[0] == 200 else x[1]['error'].get('root_cause', x[1]) for x in (e, m)); print('  es   ', str(a)[:400]); print('  micro', str(b)[:400])
for h in (E, M): call(h, 'DELETE', ix)
print(', '.join(f'{n} {k}' for k, n in tally.most_common()), f'({found} of the same found something)')
for reason, n in reasons.most_common(12): print(f'{n:6} {reason}')
raise SystemExit(any(k.startswith('WRONG') for k in tally))
