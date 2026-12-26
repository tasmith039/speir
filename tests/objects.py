#!/usr/bin/env python3
"""Searches in nested objects against the same searches in an index that has each object as a record of its own. Elasticsearch
keeps them that way, so each object has to be found by the same queries, and to score the same.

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
SETTINGS = {'analysis': {'analyzer': {'same': {'tokenizer': 'standard', 'filter': ['lowercase', 'same']}}, 'filter': {'same': {'type': 'synonym', 'synonyms': ['tv, television', 'red, crimson']}}}}


def thing():
    o = {}
    for f in 'tesm':
        if rnd.random() < .8: o[f] = text(12) if rnd.random() < .8 else [text(6) for _ in range(rnd.randrange(3))]
    if rnd.random() < .8: o['k'] = rnd.choice(WORDS) if rnd.random() < .7 else rnd.sample(WORDS, 2)
    if rnd.random() < .8: o['n'] = rnd.randrange(10)
    if rnd.random() < .5: o['b'] = rnd.random() < .5
    return o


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
        'constant_score': lambda: {'filter': query(deep + 1), **boost},
    }
    kind = rnd.choice([k for k in kinds if deep < 2 or k not in ('bool', 'dis_max', 'constant_score')])
    return {kind.split()[-1]: kinds[kind]()}


def near(a, b): return a == b or abs(a - b) <= 2e-6 * max(abs(a), abs(b), 1e-3)

with Server() as server:
    c = server.client
    mapping = lambda kind: {'settings': SETTINGS, 'mappings': {'properties': {'o': {**kind, 'properties': FIELDS}}}}
    for name, kind in (('nested', {'type': 'nested'}), ('apart', {})): status, why = c('PUT', f'/{name}', mapping(kind)); assert status == 200, why
    records, lines = [[thing() for _ in range(rnd.randrange(6))] for _ in range(300)], []
    for i, all in enumerate(records):
        lines += [{'index': {'_index': 'nested', '_id': str(i)}}, {'o': all if len(all) != 1 or rnd.random() < .5 else all[0]}]
        for n, o in enumerate(all): lines += [{'index': {'_index': 'apart', '_id': f'{i}/{n}'}}, {'o': o}]
        if i % 100 == 99:
            got = c('POST', '/_bulk?refresh=true', ''.join(json.dumps(l) + '\n' for l in lines), NDJSON); lines = []
            assert not got[1]['errors'], got
    done, found, refused, wrong, until = 0, 0, {}, 0, time.time() + SECONDS
    while time.time() < until:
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
