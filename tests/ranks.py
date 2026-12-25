#!/usr/bin/env python3
"""Check `rrf` and `linear` against their documentation. Elasticsearch only has them in its paid versions, so `compat.py` can't.

First the example of Elasticsearch's own guide with the numbers it gives there, then random ones against a few lines of
Python that put separate searches together the way the guide says.

    tests/ranks.py [seed]
"""
import json, math, random, sys, urllib.error, urllib.request
from server import Server

R = random.Random(int(sys.argv[1]) if len(sys.argv) > 1 else 1)
def call(method, path, body=None, ok=True):
    r = urllib.request.Request(f'http://127.0.0.1:{server.port}{path}', None if body is None else (body if isinstance(body, str) else json.dumps(body)).encode(), {'content-type': 'application/json'}, method=method)
    try:
        with urllib.request.urlopen(r) as x: return json.loads(x.read())
    except urllib.error.HTTPError as e:
        text = e.read().decode(); assert not ok, (method, path, body, text); return json.loads(text)
def search(index, **body): return call('POST', f'/{index}/_search', body)
def ids(r): return [h['_id'] for h in r['hits']['hits']]
def near(a, b): return math.isclose(a, b, rel_tol=1e-5, abs_tol=1e-4) # Scores have 32 bits, also while they are added up.

def example():
    call('PUT', '/example', {'mappings': {'properties': {'text': {'type': 'text'}, 'vector': {'type': 'dense_vector', 'dims': 1, 'index': True, 'similarity': 'l2_norm', 'index_options': {'type': 'hnsw'}}, 'integer': {'type': 'integer'}}}})
    for i, d in enumerate(({'text': 'rrf', 'vector': [5], 'integer': 1}, {'text': 'rrf rrf', 'vector': [4], 'integer': 2}, {'text': 'rrf rrf rrf', 'vector': [3], 'integer': 1}, {'text': 'rrf rrf rrf rrf', 'integer': 2}, {'vector': [0], 'integer': 1})): call('PUT', f'/example/_doc/{i + 1}?refresh=true', d)
    words, vectors = {'standard': {'query': {'term': {'text': 'rrf'}}}}, {'knn': {'field': 'vector', 'query_vector': [3], 'k': 5, 'num_candidates': 5}}
    r = search('example', retriever={'rrf': {'retrievers': [words, vectors], 'rank_window_size': 5, 'rank_constant': 1}}, size=3, aggs={'int_count': {'terms': {'field': 'integer'}}})
    assert [(h['_id'], round(h['_score'], 7)) for h in r['hits']['hits']] == [('3', .8333334), ('2', .5833334), ('4', .5)], r['hits']
    assert r['hits']['total'] == {'value': 5, 'relation': 'eq'} and [(b['key'], b['doc_count']) for b in r['aggregations']['int_count']['buckets']] == [(1, 3), (2, 2)], r
    # Pages: which records there are depends on the window, not on the page.
    for i, d in enumerate(({'a': 5, 'b': 4}, {'a': 4, 'b': 2}, {'a': 3, 'b': 1}, {'a': 2, 'b': 5}, {'a': 1, 'b': 3})): call('PUT', f'/pages/_doc/{i + 1}?refresh=true', d)
    lists = [{'standard': {'query': {'function_score': {'query': {'match_all': {}}, 'field_value_factor': {'field': f}, 'boost_mode': 'replace'}}}} for f in 'ab']
    for window in (5, 2):
        for start in range(0, window, 2):
            got = ids(search('pages', retriever={'rrf': {'retrievers': lists, 'rank_window_size': window, 'rank_constant': 1}}, **{'from': start}, size=min(2, window))); expected = combine('rrf', [(1, None, rank('pages', l, window)) for l in lists], window, 1)
            assert got == [i for i, _ in expected][start:start + 2], (window, start, got, expected)

def rank(index, retriever, most):
    """The best of one list, from a search of its own: equal scores come in the order they have there."""
    return [(h['_id'], h['_score']) for h in search(index, retriever=retriever, size=most)['hits']['hits']]
def combine(kind, lists, window, constant):
    sums, order = {}, []
    for weight, normal, found in lists:
        scores = [s or 0 for _, s in found]; low, high, long = min(scores, default=0), max(scores, default=0), math.sqrt(sum(s * s for s in scores))
        for place, (i, s) in enumerate(found):
            worth = 1 / (constant + place + 1) if kind == 'rrf' else {None: s, 'none': s, 'minmax': 1 if high - low < 1e-6 else (s - low) / ((high - low) or 1), 'l2_norm': s / (long or 1)}[normal]
            sums[i] = sums.get(i, 0) + weight * worth
    return sorted(sums.items(), key=lambda x: -x[1])[:window]

def random_ones(times):
    topics = 'news food art sea sky'.split(); way = lambda: [round(R.uniform(-2, 2), 4) for _ in range(4)]
    call('PUT', '/some', {'mappings': {'properties': {'t': {'type': 'text'}, 'k': {'type': 'keyword'}, 'n': {'type': 'integer'}, 'v': {'type': 'dense_vector', 'dims': 4}, 's': {'type': 'sparse_vector'}}}})
    docs = {str(i): {'t': ' '.join(R.choice(topics) for _ in range(R.randint(1, 9))), 'k': R.choice('abc'), 'n': i, 'v': way(), 's': {t: round(R.uniform(.1, 5), 3) for t in R.sample(topics, 3)}} for i in range(400)}
    call('POST', '/some/_bulk?refresh=true', ''.join(json.dumps({'index': {'_id': i}}) + '\n' + json.dumps(d) + '\n' for i, d in docs.items()))
    done = 0
    for _ in range(times):
        def one():
            f = {'filter': {'term': {'k': R.choice('abc')}}} if R.random() < .4 else {}
            return R.choice([lambda: {'standard': {'query': {'match': {'t': ' '.join(R.sample(topics, 2))}}, **f}}, lambda: {'knn': {'field': 'v', 'query_vector': way(), 'k': R.choice([5, 40, 100]), 'num_candidates': 400, **f}}, lambda: {'standard': {'query': {'sparse_vector': {'field': 's', 'query_vector': {t: R.uniform(.1, 3) for t in R.sample(topics, 2)}}}, **f}}, lambda: {'standard': {'query': {'range': {'n': {'gte': 200}}}, 'sort': [{'n': 'desc'}]}}])()
        kind, window, constant = R.choice(['rrf', 'linear']), R.choice([5, 20, 60, 400]), R.choice([1, 20, 60]); parts = [one() for _ in range(R.randint(1, 4))]
        if kind == 'linear': parts = [p for p in parts if 'sort' not in p.get('standard', {})] or [{'knn': {'field': 'v', 'query_vector': way(), 'k': 9, 'num_candidates': 99}}]
        weights = [round(R.uniform(0, 4), 2) if R.random() < .5 else 1 for _ in parts]; normals = [R.choice([None, 'none', 'minmax', 'l2_norm']) for _ in parts]
        if kind == 'rrf': spec = {'retrievers': [{'retriever': p, 'weight': w} if w != 1 else p for p, w in zip(parts, weights)], 'rank_constant': constant}
        else: spec = {'retrievers': [{'retriever': p, 'weight': w, **({'normalizer': n} if n else {})} for p, w, n in zip(parts, weights, normals)]}
        want = combine(kind, [(w, n, rank('some', p, window)) for p, w, n in zip(parts, weights, normals)], window, constant)
        r = search('some', retriever={kind: {**spec, 'rank_window_size': window}}, size=window, aggs={'k': {'terms': {'field': 'k'}}}); got = [(h['_id'], h['_score']) for h in r['hits']['hits']]
        # Those that score the same, or as good as, may change places, and at the end others may come instead.
        assert len(got) == len(want) and all(near(a[1], b[1]) for a, b in zip(got, want)), (spec, window, got[:9], want[:9])
        last = want[-1][1] if want else 0; clear = lambda l: {i for i, s in l if s > last + 2e-4}; assert clear(got) == clear(want), (spec, clear(got) ^ clear(want))
        # The total and the aggregations are about everything that any of them found: of a `knn`, what's in its list. (The
        # guide doesn't say that part. It's what Elasticsearch does for `rescorer`, which isn't a paid one.)
        union = set().union(*(ids(search('some', retriever=p, size=window if 'knn' in p else 400)) for p in parts))
        assert r['hits']['total']['value'] == len(union) and {b['key']: b['doc_count'] for b in r['aggregations']['k']['buckets']} == {k: n for k in 'abc' if (n := sum(docs[i]['k'] == k for i in union))}, (spec, r['hits']['total'], len(union)); done += 1
        # A page of it is a part of it.
        start, size = R.randint(0, window - 1), R.randint(1, 9)
        if size <= window: assert ids(search('some', retriever={kind: {**spec, 'rank_window_size': window}}, size=size, **{'from': start})) == [i for i, _ in got][start:start + size], (spec, start, size)
    return done

with Server() as server:
    example(); print('the examples of the guide come out as they do there')
    print(random_ones(300), 'random ones the same as lists put together by hand')
