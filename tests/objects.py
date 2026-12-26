#!/usr/bin/env python3
"""Searches in nested objects against the same searches in an index that has each object as a record of its own. Elasticsearch
keeps them that way, so each object has to be found by the same queries, and to score the same. The objects have others inside
them, which are searched and counted both through the ones they're in and straight from the record.

    python3 tests/objects.py [seconds] [seed]
"""
import json, random, sys, time
from server import NDJSON, Server

SECONDS, SEED = float(sys.argv[1]) if len(sys.argv) > 1 else 15, int(sys.argv[2]) if len(sys.argv) > 2 else random.randrange(10**6)
rnd = random.Random(SEED)
WORDS = 'red green blue bright brighter quick quickly fox foxes cat cats dog the of and a lamp lampshade tv television set run running ran'.split()
RARE = ['zebra', 'zebras', 'quartz', 'blu', 'grean', 'lamps']
text = lambda n: ' '.join(rnd.choice(RARE if rnd.random() < .05 else WORDS) for _ in range(rnd.randrange(n)))
TEXTS = ['o.t', 'o.e', 'o.s', 'o.m']
FIELDS = {'t': {'type': 'text', 'fields': {'k': {'type': 'keyword'}}}, 'e': {'type': 'text', 'analyzer': 'english'}, 's': {'type': 'text', 'analyzer': 'same'}, 'm': {'type': 'match_only_text'},
          'k': {'type': 'keyword'}, 'n': {'type': 'integer'}, 'b': {'type': 'boolean'}}
WITHIN = {'t': {'type': 'text'}, 'k': {'type': 'keyword'}, 'n': {'type': 'integer'}}
SETTINGS = {'analysis': {'analyzer': {'same': {'tokenizer': 'standard', 'filter': ['lowercase', 'same']}}, 'filter': {'same': {'type': 'synonym', 'synonyms': ['tv, television', 'red, crimson']}}}}


def thing():
    o = {}
    for f in 'tesm':
        if rnd.random() < .8: o[f] = text(12) if rnd.random() < .8 else [text(6) for _ in range(rnd.randrange(3))]
    if rnd.random() < .8: o['k'] = rnd.choice(WORDS) if rnd.random() < .7 else rnd.sample(WORDS, 2)
    if rnd.random() < .8: o['n'] = rnd.randrange(10)
    if rnd.random() < .5: o['b'] = rnd.random() < .5
    if rnd.random() < .7: o['p'] = [within() for _ in range(rnd.randrange(4))] if rnd.random() < .9 else within()
    return dict(rnd.sample(list(o.items()), len(o)))
def within():
    o = {}
    if rnd.random() < .8: o['t'] = text(8)
    if rnd.random() < .8: o['k'] = rnd.choice(WORDS[:6])
    if rnd.random() < .8: o['n'] = rnd.randrange(10)
    return o


def smaller(deep=0):
    """A query on the objects within the others."""
    boost = {'boost': rnd.choice([2, 0.5])} if rnd.random() < .2 else {}
    kinds = {
        'match': lambda: {'o.p.t': {'query': ' '.join(rnd.sample(WORDS, 2)), **boost}},
        'match_phrase': lambda: {'o.p.t': {'query': ' '.join(rnd.sample(WORDS, 2)), 'slop': 2, **boost}},
        'term': lambda: {'o.p.k': {'value': rnd.choice(WORDS[:6]), **boost}},
        'range': lambda: {'o.p.n': {'lt': rnd.randrange(10), **boost}},
        'exists': lambda: {'field': rnd.choice(['o.p.t', 'o.p.k', 'o.k']), **boost},
        'match_all': lambda: boost,
        'bool': lambda: {k: [smaller(deep + 1) for _ in range(rnd.randrange(1, 3))] for k in rnd.sample(['must', 'should', 'filter', 'must_not'], rnd.randrange(1, 3))} | boost,
    }
    kind = rnd.choice([k for k in kinds if not deep or k != 'bool'])
    return {kind: kinds[kind]()}


def query(deep=0):
    q = lambda n=4: ' '.join(rnd.choice(RARE if rnd.random() < .1 else WORDS) for _ in range(rnd.randrange(1, n)))
    f, word = rnd.choice(TEXTS), rnd.choice(WORDS + RARE)
    boost = {'boost': rnd.choice([2, 0.5, 1.3])} if rnd.random() < .2 else {}
    several = lambda: [n + rnd.choice(['', '', '^2', '^0.3']) for n in rnd.sample([t for t in TEXTS if t != 'o.m'], rnd.randrange(1, 4))]
    kinds = {
        'match': lambda: {f: {'query': q(), **rnd.choice([{}, {}, {'operator': 'and'}, {'minimum_should_match': rnd.choice([1, 2, '50%'])}, {'zero_terms_query': 'all'}]), **boost}},
        'fuzzy match': lambda: {rnd.choice(['o.t', 'o.e']): {'query': q(), 'fuzziness': rnd.choice([1, 'AUTO']), **boost}},
        'match_phrase': lambda: {f: {'query': ' '.join(rnd.sample(WORDS, rnd.randrange(1, 4))), 'slop': rnd.choice([0, 0, 1, 3]), **boost}},
        'match_phrase_prefix': lambda: {f: {'query': ' '.join(rnd.sample(WORDS, rnd.randrange(1, 3))) + rnd.choice([' b', ' qu', ' f', '']), **boost}},
        'match_bool_prefix': lambda: {f: {'query': q() + rnd.choice([' b', ' qu', '']), **boost}},
        'multi_match': lambda: {'query': q(), 'fields': several(), 'type': rnd.choice(['best_fields', 'most_fields', 'phrase', 'phrase_prefix', 'bool_prefix']), **rnd.choice([{}, {'tie_breaker': 0.3}]), **boost},
        'cross multi_match': lambda: {'query': q(), 'fields': rnd.choice([['o.t'], ['o.t^2', 'o.t']]), 'type': 'cross_fields', **boost},
        'query_string': lambda: {'query': rnd.choice([f'{word} AND {q(2)}', f'{word} -{q(2)}', f'"{q()}"', f'{f}:{word} OR o.k:{q(2)}', f'{word[:2]}*', f'o.n:[2 TO 5] {word}', f'_exists_:{f}', f'({word} {q()}) AND NOT o.b:true', f'o.t:{word}~1', '*', f'NOT {word}']), 'default_field': rnd.choice(['o.t', 'o.e']), **boost},
        'simple_query_string': lambda: {'query': rnd.choice([f'{word} + {q(2)}', f'{word} -{q(2)}', f'"{q()}"', f'{word[:2]}*', f'({word} | {q(2)})']), 'fields': several(), **rnd.choice([{}, {'default_operator': 'and'}]), **boost},
        'prefix': lambda: {rnd.choice([f, 'o.k', 'o.t.k']): {'value': word[:rnd.randrange(1, 4)], **boost}},
        'wildcard': lambda: {rnd.choice([f, 'o.k']): {'value': rnd.choice([word[:2] + '*', '*' + word[-2:], word[:1] + '?' + word[2:]]), 'case_insensitive': rnd.random() < .3, **boost}},
        'regexp': lambda: {rnd.choice([f, 'o.k']): {'value': rnd.choice(['[a-c].*', word[:2] + '.*', '(red|blue)', 'lamp(s|shade)?']), **boost}},
        'fuzzy': lambda: {rnd.choice(['o.t', 'o.k']): {'value': word, **boost}},
        'term': lambda: rnd.choice([{f: {'value': word, **boost}}, {'o.k': {'value': word, **boost}}, {'o.n': {'value': rnd.randrange(10), **boost}}, {'o.b': {'value': True, **boost}}]),
        'terms': lambda: {rnd.choice([f, 'o.k']): rnd.sample(WORDS, 3), **boost},
        'range': lambda: {'o.n': {'gte': rnd.randrange(10), **boost}},
        'exists': lambda: {'field': rnd.choice(TEXTS + ['o.k', 'o.n']), **boost},
        'bool': lambda: {k: [query(deep + 1) for _ in range(rnd.randrange(1, 3))] for k in rnd.sample(['must', 'should', 'filter', 'must_not'], rnd.randrange(1, 4))} | boost,
        'dis_max': lambda: {'queries': [query(deep + 1) for _ in range(2)], 'tie_breaker': rnd.choice([0, .4]), **boost},
        'nested': lambda: {'path': 'o.p', 'query': smaller(), 'score_mode': rnd.choice(['max', 'min', 'sum', 'avg', 'none']), **boost},
        'constant_score': lambda: {'filter': query(deep + 1), **boost},
    }
    kind = 'nested' if rnd.random() < .1 else rnd.choice([k for k in kinds if deep < 2 or k not in ('bool', 'dis_max', 'constant_score')])
    return {kind.split()[-1]: kinds[kind]()}


def near(a, b): return a == b or abs(a - b) <= 2e-6 * max(abs(a), abs(b), 1e-3)

with Server() as server:
    c = server.client
    mapping = lambda kind, inner: {'settings': SETTINGS, 'mappings': {'properties': {'o': {**kind, 'properties': {**FIELDS, 'p': {**inner, 'properties': WITHIN}}}}}}
    for name, kind, inner in (('nested', {'type': 'nested'}, {'type': 'nested'}), ('apart', {}, {'type': 'nested'}), ('inner', {}, {})): status, why = c('PUT', f'/{name}', mapping(kind, inner)); assert status == 200, why
    records, lines = [[thing() for _ in range(rnd.randrange(6))] for _ in range(300)], []
    for i, things in enumerate(records):
        lines += [{'index': {'_index': 'nested', '_id': str(i)}}, {'o': things if len(things) != 1 or rnd.random() < .5 else things[0]}]
        for n, o in enumerate(things):
            lines += [{'index': {'_index': 'apart', '_id': f'{i}/{n}'}}, {'o': o}]
            for m, p in enumerate(o['p'] if isinstance(o.get('p'), list) else [o['p']] if 'p' in o else []): lines += [{'index': {'_index': 'inner', '_id': f'{i}/{n}/{m}'}}, {'o': {'p': p}}]
        if i % 100 == 99:
            got = c('POST', '/_bulk?refresh=true', ''.join(json.dumps(l) + '\n' for l in lines), NDJSON); lines = []
            assert not got[1]['errors'], got
    done, found, refused, wrong, until = 0, 0, {}, 0, time.time() + SECONDS
    def differ(what, *more):
        global wrong
        wrong += 1
        if wrong < 12: print('Different:', what, *more)
    def number(i):
        """Which object a hit is: its number in the record, and within that one."""
        n = i['_nested']; assert n['field'] == 'o', n
        if '_nested' in n: assert n['_nested']['field'] == 'p', n
        return f"{n['offset']}/{n['_nested']['offset']}" if '_nested' in n else str(n['offset'])
    def further():
        """Straight from the record to the objects within objects, those shown within the ones they're in, and counting them."""
        global done, found
        q, mode, kind = smaller(), rnd.choice(['max', 'min', 'sum', 'avg']), rnd.randrange(3)
        nested = lambda path, q, **more: {'nested': {'path': path, 'query': q, 'score_mode': mode, 'inner_hits': {'size': 100, '_source': False, **more}}}
        search = lambda index, **body: c('POST', f'/{index}/_search', {'size': 2000, '_source': False, **body})
        done += 1
        if kind == 0:
            (a, one), (b, many) = search('inner', query=q), search('nested', query=nested('o.p', q))
            assert a == b == 200, (q, one, many)
            want = {h['_id']: h['_score'] for h in one['hits']['hits']}
            got = {f"{h['_id']}/{number(i)}": i['_score'] for h in many['hits']['hits'] for i in h['inner_hits']['o.p']['hits']['hits']}
            found += len(want)
            if want.keys() != got.keys() or not all(near(want[k], got[k]) for k in want): return differ(json.dumps(q), 'straight to the inner objects', len(want), len(got))
            for h in many['hits']['hits']:
                s = [v for k, v in want.items() if k.startswith(h['_id'] + '/')]
                if not near({'max': max, 'min': min, 'sum': sum, 'avg': lambda s: sum(s) / len(s)}[mode](s), h['_score']): differ(json.dumps(q), mode, h['_score'], s)
        elif kind == 1:
            own = {'bool': {'must': [nested('o.p', q, docvalue_fields=['o.p.k', 'o.p.n'])], 'should': [{'term': {'o.k': rnd.choice(WORDS)}}]}}
            (a, one), (b, many) = search('apart', query=own, fields=['o.k']), search('nested', query=nested('o', own, fields=['o.k']))
            assert a == b == 200, (own, one, many)
            short = lambda hits: [((i['_nested'].get('_nested') or i['_nested'])['offset'], i['_score'], i.get('fields')) for i in hits]
            def alike(a, b): return near(a, b) if isinstance(a, float) and isinstance(b, float) else len(a) == len(b) and all(map(alike, a, b)) if isinstance(a, (list, tuple)) and isinstance(b, (list, tuple)) else a == b
            want = {h['_id']: (h['_score'], h.get('fields', {}).get('o.k'), short(h['inner_hits']['o.p']['hits']['hits'])) for h in one['hits']['hits']}
            got = {f"{h['_id']}/{number(i)}": (i['_score'], i.get('fields', {'o': [{}]})['o'][0].get('k'), short(i['inner_hits']['o.p']['hits']['hits'])) for h in many['hits']['hits'] for i in h['inner_hits']['o']['hits']['hits']}
            found += len(want)
            bad = [(k, want.get(k), got.get(k)) for k in want.keys() | got.keys() if not alike(want.get(k), got.get(k))]
            if bad: differ(json.dumps(own), 'inner_hits in inner_hits', len(want), len(got), bad[:2])
        else:
            some = query(2)
            counts = {'terms': {'field': 'o.p.k'}, 'aggs': {'n': {'stats': {'field': 'o.p.n'}}, 'back': {'reverse_nested': None, 'aggs': {'k': {'terms': {'field': 'o.k', 'size': 50}}, 'm': {'sum': {'field': 'o.n'}}}}}}
            for_ = lambda back: {'some': {'filter': some, 'aggs': {'p': {'nested': {'path': 'o.p'}, 'aggs': {'f': {'filter': q, 'aggs': {'k': {**counts, 'aggs': {**counts['aggs'], 'back': {**counts['aggs']['back'], 'reverse_nested': back}}}}}}}}}}
            (a, one), (b, many) = search('apart', size=0, aggs=for_({})), search('nested', size=0, aggs={'o': {'nested': {'path': 'o'}, 'aggs': for_({'path': 'o'})}})
            if a != 200 or b != 200: assert 'Speir' in str(many) and a == b, (some, one, many); return
            found += one['aggregations']['some']['p']['f']['doc_count']
            if one['aggregations']['some'] != many['aggregations']['o']['some']: differ(json.dumps(some), json.dumps(q), 'aggregations', json.dumps(one['aggregations']['some'])[:600], json.dumps(many['aggregations']['o']['some'])[:600])
    while time.time() < until:
        if rnd.random() < .3: further(); continue
        q = query(); mode = rnd.choice(['max', 'min', 'sum', 'avg', 'none'])
        a, one = c('POST', '/apart/_search', {'query': q, 'size': 2000, '_source': False})
        b, many = c('POST', '/nested/_search', {'query': {'nested': {'path': 'o', 'query': q, 'score_mode': mode, 'inner_hits': {'size': 100, '_source': False}}}, 'size': 1000, '_source': False})
        if a != 200 or b != 200:
            why = str((many if b != 200 else one)['error']['reason'])
            if (a == 200) != (b == 200) and 'Speir' not in why: wrong += 1; print('Only one fails:', json.dumps(q), a, b, why)
            refused[why] = refused.get(why, 0) + 1; continue
        want = {h['_id']: h['_score'] for h in one['hits']['hits']}
        got = {f"{h['_id']}/{i['_nested']['offset']}": i['_score'] for h in many['hits']['hits'] for i in h['inner_hits']['o']['hits']['hits']}
        done += 1; found += len(want)
        bad = [(k, want.get(k), got.get(k)) for k in sorted(want.keys() | got.keys()) if k not in want or k not in got or mode != 'none' and not near(want[k], got[k])]
        if not bad and mode != 'none':
            for h in many['hits']['hits']:
                s = [v for k, v in want.items() if k.startswith(h['_id'] + '/')]
                s = {'max': max, 'min': min, 'sum': sum, 'avg': lambda s: sum(s) / len(s)}[mode](s)
                if not near(s, h['_score']): bad.append((h['_id'], s, h['_score']))
        if bad:
            wrong += 1
            if wrong < 12: print('Different:', json.dumps(q), mode, len(want), len(got), bad[:3])
    print(f'{done} searches in nested objects ({found} found) the same as in records of their own, {wrong} wrong, {sum(refused.values())} refused (seed {SEED})')
    for why, n in sorted(refused.items(), key=lambda r: -r[1])[:12]: print(f'  {n} {why[:220]}')
    sys.exit(wrong > 0)
