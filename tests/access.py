#!/usr/bin/env python3
"""Check that an API key gives away nothing about the records it can't see: every request that can read, on random records.

The answers with a key must be the same, byte for byte apart from the time taken, as those of a server that never had the
hidden records. Only scores may differ, because how rare a word is counts every record, as in Elasticsearch.
"""
import base64, http.client, json, random, sys
from server import Server

R = random.Random(int(sys.argv[1]) if len(sys.argv) > 1 else 1)
WORDS = 'budget contract invoice lunch merger payroll picnic report salary travel'.split()
PEOPLE = ['ann', 'bob', 'cat', 'dan']
MAPPING = {'mappings': {'properties': {'title': {'type': 'text'}, 'readers': {'type': 'keyword'}, 'team': {'type': 'keyword'}, 'size': {'type': 'integer'}, 'sent': {'type': 'date'}, 'parts': {'type': 'nested', 'properties': {'k': {'type': 'keyword'}, 'n': {'type': 'integer'}, 'at': {'type': 'geo_point'}, 'v': {'type': 'dense_vector', 'dims': 3, 'similarity': 'l2_norm', 'index_options': {'type': 'flat'}}, 'w': {'type': 'dense_vector', 'dims': 3, 'similarity': 'cosine', 'index_options': {'type': 'hnsw'}}}}, 'typed': {'type': 'completion'},
    'at': {'type': 'geo_point'}, 'area': {'type': 'geo_shape'}, 'ip': {'type': 'ip'}, 'span': {'type': 'integer_range'}, 'days': {'type': 'date_range'},
    'near': {'type': 'dense_vector', 'dims': 3, 'similarity': 'cosine', 'index_options': {'type': 'flat'}}, 'far': {'type': 'dense_vector', 'dims': 3, 'similarity': 'l2_norm', 'index_options': {'type': 'hnsw'}}, 'raw': {'type': 'dense_vector', 'dims': 2, 'index': False}, 'weights': {'type': 'sparse_vector'}, 'rank': {'type': 'rank_feature'}, 'topics': {'type': 'rank_features'}}}}
ADMIN = 'Basic ' + base64.b64encode(b'elastic:secret').decode()


def call(server, auth, method, path, body=None):
    c = getattr(server, 'line', None) or http.client.HTTPConnection('127.0.0.1', server.port, timeout=30); server.line = c
    data = body if isinstance(body, str) or body is None else json.dumps(body)
    c.request(method, path, data, {'Content-Type': 'application/json', **({'Authorization': auth} if auth else {})})
    r = c.getresponse(); raw = r.read().decode()
    if r.status == 401: server.line = None # That ends the connection: the server doesn't read what a stranger sends.
    try: return r.status, json.loads(raw)
    except ValueError: return r.status, raw

def key(server, name, indices, **more):
    status, made = call(server, ADMIN, 'POST', '/_security/api_key', {'name': name, 'role_descriptors': {'r': {'indices': indices}}, **more})
    assert status == 200, made
    return 'ApiKey ' + made['encoded'], made['id']

def plain(answer):
    """Without what may differ: times, scores and the numbers of writes."""
    if isinstance(answer, dict): return {k: plain(v) for k, v in answer.items() if k not in ('took', '_score', 'max_score', '_seq_no', 'score', 'skipped')}
    return [plain(v) for v in answer] if isinstance(answer, (list, tuple)) else answer

def apart(a, b, at=''):
    """Where two answers differ first."""
    if isinstance(a, dict) and isinstance(b, dict) and a.keys() == b.keys(): return next((apart(a[k], b[k], f'{at}/{k}') for k in a if a[k] != b[k]), None)
    if isinstance(a, (list, tuple)) and isinstance(b, (list, tuple)) and len(a) == len(b): return next((apart(x, y, f'{at}/{i}') for i, (x, y) in enumerate(zip(a, b)) if x != y), None)
    return at, a, b

def spot(): return {'lat': round(R.uniform(45, 55), 3), 'lon': round(R.uniform(0, 10), 3)}
def way(n=3): return [round(R.uniform(-3, 3), 5) for _ in range(n)]
def record(): return {'title': ' '.join(R.sample(WORDS, 3)), 'readers': R.sample(PEOPLE, R.randint(0, 3)), 'team': R.choice(['x', 'y']), 'size': R.randint(1, 50), 'sent': f'2026-0{R.randint(1, 9)}-11', 'parts': [{'k': R.choice('pqr'), 'n': R.randint(1, 5), 'at': spot(), 'v': way(), 'w': way()} for _ in range(R.randint(0, 3))], 'typed': R.choice(WORDS),
    'at': spot(), 'area': 'BBOX (%d, %d, 55, 45)' % (low := R.randint(0, 5), low + R.randint(1, 5)), 'ip': f'10.0.{R.randint(0, 3)}.{R.randint(0, 9)}', 'span': {'gte': (low := R.randint(0, 40)), 'lte': low + R.randint(0, 9)}, 'days': {'gte': f'2026-0{R.randint(1, 4)}', 'lte': f'2026-0{R.randint(5, 9)}'},
    'near': way(), 'far': way(), 'raw': way(2), 'weights': {w: round(R.uniform(.1, 5), 3) for w in R.sample(WORDS, 4)}, 'rank': R.randint(1, 99), 'topics': {w: R.randint(1, 9) for w in R.sample(WORDS, 3)}}

def queries():
    word = R.choice(WORDS)
    some = [None, {'match_all': {}}, {'match': {'title': word}}, {'match': {'title': {'query': word[:-1], 'fuzziness': 'AUTO'}}}, {'term': {'team': 'x'}}, {'range': {'size': {'gte': R.randint(1, 50)}}},
            {'bool': {'should': [{'match': {'title': word}}, {'match_all': {}}]}}, {'bool': {'must_not': [{'term': {'team': 'x'}}]}}, {'bool': {'must_not': [{'match_all': {}}]}}, {'ids': {'values': [str(i) for i in range(0, 300, 7)]}},
            {'constant_score': {'filter': {'exists': {'field': 'readers'}}}}, {'dis_max': {'queries': [{'match': {'title': word}}, {'term': {'readers': R.choice(PEOPLE)}}]}}, {'wildcard': {'readers': '*'}}, {'terms': {'readers': PEOPLE}}]
    for q in some:
        yield 'POST', '_count', {'query': q} if q else {}
        body = {'size': R.choice([0, 5, 400]), 'sort': [{'size': 'desc'}, {'number': 'asc'}], 'aggs': {'who': {'terms': {'field': 'readers', 'size': 9}, 'aggs': {'most': {'max': {'field': 'size'}}}}, 'n': {'cardinality': {'field': 'size'}}, 'none': {'missing': {'field': 'readers'}}, 'f': {'filters': {'filters': {'x': {'term': {'team': 'x'}}, 'all': {'match_all': {}}}}}, 's': {'stats': {'field': 'size'}}, 'm': {'date_histogram': {'field': 'sent', 'calendar_interval': 'month'}}}, **({'query': q} if q else {})}
        yield 'POST', '_search', body
        yield 'POST', '_search', {**body, 'post_filter': {'term': {'readers': R.choice(PEOPLE)}}}
        yield 'POST', '_search', {**body, 'size': 3, 'search_after': [R.randint(1, 50), '']}
        yield 'POST', '_msearch', '{}\n' + json.dumps(body) + '\n'
        filled = {'source': json.dumps(body).replace(json.dumps(word), '"{{w}}"'), 'params': {'w': word}}
        yield 'POST', '_search/template', filled
        yield 'POST', '_msearch/template', '{}\n' + json.dumps(filled) + '\n'
    # What came after 0.1.0. Sorted, as scores can differ.
    word, another = R.sample(WORDS, 2); by = [{'number': 'asc'}]; part = {'term': {'parts.k': 'p'}}
    named = {'bool': {'should': [{'match': {'title': {'query': word, '_name': 'a'}}}, {'term': {'readers': {'value': 'bob', '_name': 'b'}}}, {'match_all': {}}]}}
    marks = {'fields': {'title': {}, 'readers': {}}, 'highlight_query': named}
    near = {'span_near': {'clauses': [{'span_term': {'title': word}}, {'span_multi': {'match': {'prefix': {'title': another[:2]}}}}], 'slop': 2, 'in_order': False}}
    for body in ({'query': named, 'highlight': marks, 'fields': ['*'], 'docvalue_fields': ['size'], 'stored_fields': ['_source'], 'version': True}, {'query': named, 'collapse': {'field': 'team', 'inner_hits': {'name': 'all', 'size': 100, 'sort': by, 'highlight': marks, 'version': True}}},
                 {'collapse': {'field': 'size', 'inner_hits': [{'name': 'x', 'size': 100, 'sort': by, 'collapse': {'field': 'number'}}]}}, {'query': {'nested': {'path': 'parts', 'query': part, 'inner_hits': {'sort': [{'parts.n': 'asc'}]}}}}, {'query': {'query_string': {'query': f'{word} OR {another[:3]}* OR team:y OR _exists_:nope', 'fields': ['title', 'readers']}}},
                 {'query': {'simple_query_string': {'query': f'{word} | -{another}', 'fields': ['title', 'readers']}}}, {'query': {'function_score': {'query': {'match_all': {}}, 'functions': [{'filter': {'term': {'team': 'y'}}, 'weight': 3}, {'field_value_factor': {'field': 'size'}}], 'min_score': 20}}},
                 {'query': {'boosting': {'positive': {'match_all': {}}, 'negative': {'term': {'readers': 'bob'}}, 'negative_boost': .1}}}, {'query': near}, {'query': {'span_not': {'include': {'span_term': {'title': word}}, 'exclude': near}}}, {'query': {'regexp': {'title': '[a-m].*'}}}):
        yield 'POST', '_search?rest_total_hits_as_int=true', {'size': 400, 'sort': by, 'track_scores': True, **body}
    yield 'POST', '_search', {'query': {'function_score': {'query': {'match_all': {}}, 'field_value_factor': {'field': 'size'}}}, 'rescore': {'window_size': 9, 'query': {'rescore_query': {'function_score': {'field_value_factor': {'field': 'number.nope', 'missing': 3}}}}}, 'size': 400, 'aggs': {'x': {'filter': {'match_all': {}}}}, 'collapse': {'field': 'number'}}
    # Every kind of aggregation: some look further than the records that were found.
    hits = {'top_hits': {'size': 3, 'sort': by, 'highlight': {'fields': {'title': {}}}}}; on = lambda field, **more: {'field': field, **more}
    kinds = {'percentiles': on('size'), 'percentile_ranks': on('size', values=[9, 20]), 'median_absolute_deviation': on('size'), 'boxplot': on('size'), 'extended_stats': on('size'), 'string_stats': on('readers', show_distribution=True), 'weighted_avg': {'value': on('size'), 'weight': on('size')},
             'top_metrics': {'metrics': on('readers'), 'sort': {'size': 'desc'}, 'size': 4}, 'matrix_stats': {'fields': ['size']}, 'top_hits': hits['top_hits']}
    groups = {'terms': on('readers', min_doc_count=0, size=20), 'significant_terms': on('readers', min_doc_count=1, percentage={}), 'significant_text': on('title', min_doc_count=1, percentage={}, size=50), 'rare_terms': on('number', max_doc_count=2), 'multi_terms': {'terms': [on('readers'), on('team')]},
              'composite': {'sources': [{'a': {'terms': on('readers')}}, {'b': {'date_histogram': on('sent', calendar_interval='month')}}], 'size': 9}, 'date_histogram': on('sent', calendar_interval='month', time_zone='Europe/Amsterdam'), 'auto_date_histogram': on('sent', buckets=4), 'histogram': on('size', interval=7, min_doc_count=0),
              'date_range': on('sent', ranges=[{'to': '2026-04'}, {'from': '2026-04'}]), 'adjacency_matrix': {'filters': {'a': {'term': {'readers': 'bob'}}, 'b': {'term': {'team': 'y'}}, 'c': {'match': {'title': word}}}}, 'global': {}, 'diversified_sampler': {'shard_size': 400, 'field': 'size', 'max_docs_per_value': 400}, 'filters': {'filters': [{'term': {'team': 'y'}}], 'other_bucket': True}}
    for q in ({'match': {'title': word}}, {'match_none': {}}):
        yield 'POST', '_search', {'size': 0, 'query': q, 'aggs': {k: {k: v} for k, v in kinds.items()}}
        yield 'POST', '_search', {'size': 0, 'query': q, 'aggs': {k: {k: v, 'aggs': {'most': {'max': on('size')}, 'hits': hits if k != 'global' else {'top_hits': {'sort': by}}}} for k, v in groups.items()}}
    yield 'POST', '_search?typed_keys=true', {'size': 0, 'query': {'term': {'readers': 'bob'}}, 'aggs': {'p': {'nested': {'path': 'parts'}, 'aggs': {k: {t: on('parts.k', min_doc_count=m, **more), 'aggs': {'back': {'reverse_nested': {}, 'aggs': {'who': {'terms': on('readers', min_doc_count=0)}}}, 'top': {'top_hits': {'sort': [{'parts.n': 'asc'}], 'size': 1}}} if t != 'terms' else {}} for k, t, m, more in (('a', 'terms', 0, {}), ('b', 'significant_terms', 1, {'percentage': {}}))}},
                                                                         'months': {'date_histogram': on('sent', calendar_interval='month'), 'aggs': {'n': {'sum': on('size')}, 'd': {'derivative': {'buckets_path': 'n'}}, 'all': {'cumulative_sum': {'buckets_path': '_count'}}, 'b': {'bucket_sort': {'sort': [{'n': 'desc'}], 'size': 4}}}}, 'best': {'max_bucket': {'buckets_path': 'months>n'}}}}
    # Places, ranges and addresses.
    here, box = spot(), {'top': 53, 'left': 2, 'bottom': 47, 'right': 8}; close = {'geo_distance': {'distance': '300km', 'parts.at': here}}
    for q in ({'geo_distance': {'distance': '200km', 'at': here}}, {'geo_bounding_box': {'at': box}}, {'geo_shape': {'area': {'shape': 'BBOX (1, 3, 52, 47)', 'relation': R.choice(['intersects', 'disjoint', 'within', 'contains'])}}}, {'geo_shape': {'at': {'shape': 'POLYGON ((2 46, 9 47, 5 54, 2 46))'}}}, {'geo_grid': {'at': {'geotile': '5/16/10'}}}, {'nested': {'path': 'parts', 'query': close, 'inner_hits': {'sort': [{'parts.n': 'asc'}]}}},
              {'range': {'span': {'gte': 9, 'lte': 20, 'relation': R.choice(['intersects', 'within', 'contains'])}}}, {'term': {'days': '2026-05-01'}}, {'term': {'ip': '10.0.1.0/24'}}, {'range': {'ip': {'gt': '10.0.1.3'}}}, {'exists': {'field': 'area'}}, {'distance_feature': {'field': 'at', 'origin': here, 'pivot': '50km'}}, {'function_score': {'gauss': {'at': {'origin': here, 'scale': '90km'}}}}):
        yield 'POST', '_search', {'size': 400, 'query': q, 'sort': [{'_geo_distance': {'parts.at': here, 'nested': {'path': 'parts', 'filter': close}}}, {'_geo_distance': {'at': [here, spot()], 'mode': 'avg', 'order': 'desc'}}, 'number'], 'fields': ['at', 'area', 'ip', 'span', 'days', 'parts.at'], 'docvalue_fields': ['at', 'span', 'ip']}
    most = {'aggs': {'most': {'max': on('size')}, 'mid': {'geo_centroid': on('at')}}}
    groups = {'geohash_grid': on('at', precision=3), 'geotile_grid': on('at', precision=5, bounds=box), 'geo_distance': on('at', origin=here, unit='km', ranges=[{'to': 200}, {'from': 200}]), 'ip_range': on('ip', ranges=[{'mask': '10.0.1.0/24'}, {'from': '10.0.2.0'}]), 'ip_prefix': on('ip', prefix_length=24, min_doc_count=1), 'terms': on('ip', min_doc_count=0, size=50),
              'histogram': on('span', interval=10), 'date_histogram': on('days', calendar_interval='month'), 'composite': {'sources': [{'t': {'geotile_grid': on('at', precision=6)}}, {'ip': {'terms': on('ip')}}], 'size': 30}, 'missing': on('span')}
    for q in ({'match_all': {}}, {'match': {'title': word}}):
        yield 'POST', '_search', {'size': 0, 'query': q, 'aggs': {**{k: {k: v, **most} for k, v in groups.items()}, 'box': {'geo_bounds': on('at')}, 'boxes': {'geo_bounds': on('area')}, 'mid': {'geo_centroid': on('at')}, 'spans': {'value_count': on('span')}, 'ips': {'cardinality': on('ip')}, 'inner': {'nested': {'path': 'parts'}, 'aggs': {'g': {'geohash_grid': on('parts.at', precision=2)}, 'b': {'geo_bounds': on('parts.at')}}}}}
    # Vectors and ranks. What's hidden may not take the place of what isn't, whether it's the best of a few or of a list.
    some = lambda: R.choice([{'term': {'team': 'x'}}, {'term': {'readers': 'bob'}}, {'range': {'size': {'gte': 25}}}, {'bool': {'must_not': [{'term': {'readers': 'dan'}}]}}, {'match': {'title': word}}])
    knn = lambda field, k=5, **more: {'field': field, 'query_vector': way(), 'k': k, 'num_candidates': 300, **more}
    weigh = {'sparse_vector': {'field': 'weights', 'query_vector': {word: 2.5, another: 1.1}}}; std = lambda q, **more: {'standard': {'query': q, **more}}; objects = {'nested': {'path': 'parts', 'query': {'knn': knn('parts.w', 7)}, 'inner_hits': {'size': 9}}}
    for body in ({'knn': knn('near')}, {'knn': knn('far', 9, filter=some())}, {'knn': [knn('near', 3, boost=2), knn('far', 4, filter=[some()], similarity=2.5)]}, {'knn': knn('parts.v', 6, inner_hits={'size': 9})}, {'knn': knn('parts.w', 6, filter=[some(), {'term': {'parts.k': 'p'}}], inner_hits={})}, {'knn': knn('far', 3), 'query': some(), 'collapse': {'field': 'team'}},
                 {'query': {'knn': knn('far')}}, {'query': {'knn': knn('near', filter=some())}}, {'query': {'bool': {'must_not': [{'knn': knn('far', 30)}]}}}, {'query': objects}, {'query': some(), 'post_filter': {'knn': knn('far', 40)}}, {'query': {'dense_vector': {'field': 'raw', 'query_vector': way(2), 'similarity_function': 'cosine'}}}, {'query': weigh}, {'query': {'rank_feature': {'field': 'rank'}}},
                 {'query': {'rank_feature': {'field': f'topics.{word}', 'saturation': {}}}}, {'query': {'match_all': {}}, 'rescore': {'window_size': 300, 'query': {'rescore_query': {'knn': knn('far', 4)}}}}):
        yield 'POST', '_search', {'size': 400, 'sort': by, 'aggs': {'n': {'stats': on('size')}}, '_source': {'exclude_vectors': False}, **body} if 'rescore' not in body else {'size': 400, **body}
    for r in ({'knn': knn('near')}, std({'knn': knn('far', 8)}, filter=some()), {'rrf': {'retrievers': [std(weigh), {'knn': knn('near', 6)}, {'knn': knn('far', 6, filter=some())}], 'rank_window_size': 12}}, {'linear': {'retrievers': [{'retriever': std(weigh), 'weight': 2, 'normalizer': 'minmax'}, {'retriever': {'knn': knn('far', 9)}, 'normalizer': 'l2_norm'}], 'rank_window_size': 10, 'filter': some()}},
              {'pinned': {'ids': [str(i) for i in R.sample(range(300), 8)], 'retriever': std(weigh), 'rank_window_size': 20}}, {'rescorer': {'retriever': {'pinned': {'docs': [{'_index': 'mail', '_id': str(i)} for i in R.sample(range(300), 8)], 'retriever': std(objects), 'rank_window_size': 20}}, 'rescore': {'window_size': 10, 'query': {'rescore_query': {'knn': knn('far', 30)}}}}}):
        yield 'POST', '_search', {'size': 10, 'retriever': r, 'aggs': {'n': {'stats': on('size')}, 'who': {'terms': {'field': 'readers'}}}}
    yield 'GET', f'_search?q=title:{word}&sort=number&size=400', None
    yield 'POST', '_validate/query?explain=true', {'query': {'match': {'title': word}}}


# Scripts that fail for a record that the key can't see: that they don't shows that they never ran for one.
GUARD = "if (!doc['readers'].contains('ann') || doc['team'].value != 'x') throw new IllegalStateException('seen: ' + doc['number'].value); "
INSIDE = "if (doc['parts.n'].value > 99) throw new IllegalStateException('seen: ' + doc['parts.n'].value); "
def scripted():
    word, another = R.sample(WORDS, 2); by = [{'number': 'asc'}]; n = R.randint(5, 45); source = lambda s, **params: {'script': {'source': s, 'params': params}}
    guard = lambda s, **params: source(GUARD + s, **params); inside = lambda s: source(INSIDE + s); size = "doc['size'].value"
    some = lambda: R.choice([{'match_all': {}}, {'match': {'title': word}}, {'range': {'size': {'gte': n}}}, {'bool': {'must_not': [{'term': {'title': another}}]}}])
    test = {'script': guard(f'return {size} > params.n;', n=n)}; score = {'script_score': {'query': some(), **guard(f'return {size} * 2;')}}
    runtime = {'who': {'type': 'keyword', **guard("for (def r : doc['readers']) emit(r + '!');")}, 'twice': {'type': 'long', **guard(f'emit({size} * 2);')}, 'when': {'type': 'date', **guard("emit(doc['sent'].value.toInstant().toEpochMilli());")}, 'big': {'type': 'boolean', **guard(f'emit({size} > 20);')},
        'from': {'type': 'keyword', 'script': "if (!params._source.readers.contains('ann')) throw new IllegalStateException('seen'); emit(params._source.title);"}, 'spot': {'type': 'geo_point', **guard("emit(doc['at'].value.lat, 1);")}, 'net': {'type': 'ip', **guard("emit(doc['ip'].value);")}, 'x': {'type': 'double', **guard(f'emit({size} / 3.0);')}}
    made = lambda **more: {'runtime_mappings': runtime, **more}; own = {'map_script': GUARD + f"state.all.add({size});", 'init_script': 'state.all = [];', 'combine_script': 'long n = 0; for (x in state.all) n += x; return [state.all.size(), n];', 'reduce_script': 'long n = 0, s = 0; for (x in states) { n += x[0]; s += x[1]; } return [n, s];'}
    for body in ({'query': test}, {'query': {'bool': {'must_not': [test]}}}, {'query': {'bool': {'should': [test, some()], 'filter': [some()]}}}, {'query': {'constant_score': {'filter': test}}}, {'query': score}, {'query': {**score, 'script_score': {**score['script_score'], 'min_score': n}}}, {'post_filter': test}, {'query': {'dis_max': {'queries': [test, some()]}}},
                 {'query': {'function_score': {'query': some(), 'functions': [{'script_score': guard(f'return {size};')}, {'filter': test, 'weight': 3}]}}}, {'query': {'terms_set': {'readers': {'terms': PEOPLE, 'minimum_should_match_script': guard("return Math.min(params.num_terms, 2);")['script']}}}},
                 {'query': {'intervals': {'title': {'match': {'query': word, 'filter': {'script': {'source': 'if (interval.start > 9) throw new Exception(); return interval.start < 2'}}}}}}}, {'query': {'nested': {'path': 'parts', 'query': {'script': inside("return doc['parts.n'].value > 2;")}, 'inner_hits': {'size': 9, 'script_fields': {'a': inside("return doc['parts.n'].value;")}}}}},
                 {'query': {'nested': {'path': 'parts', 'score_mode': 'max', 'query': {'script_score': {'query': {'match_all': {}}, **inside("return doc['parts.n'].value;")}}}}}, {'query': some(), 'script_fields': {'a': guard(f'return {size};'), 'b': source("if (!params._source.readers.contains('ann')) throw new IllegalStateException('seen'); return params._source.title;")}},
                 {'sort': [{'_script': {'type': 'number', **guard(f'return -{size};')}}, *by]}, {'sort': [{'_script': {'type': 'string', 'order': 'desc', **guard("return doc['number'].value;")}}], 'size': 5}, {'collapse': {'field': 'size', 'inner_hits': {'name': 'x', 'size': 9, 'sort': by, 'script_fields': {'a': guard(f'return {size};')}}}},
                 {'aggs': {'a': {'terms': {'size': 90, **guard(f'return {size} % 7;')}}, 'b': {'stats': guard(f'return {size};')}, 'c': {'histogram': {'interval': 5, **guard(f'return {size};')}}, 'd': {'scripted_metric': own}, 'e': {'filter': test}, 'f': {'cardinality': guard(f'return {size};')}, 'g': {'terms': {'field': 'readers'}, 'aggs': {'h': {'scripted_metric': own}, 'i': {'top_hits': {'size': 3, 'sort': by, 'script_fields': {'a': guard(f'return {size};')}}}}},
                     'j': {'nested': {'path': 'parts'}, 'aggs': {'k': {'sum': inside("return doc['parts.n'].value;")}}}, 'l': {'composite': {'size': 5, 'sources': [{'s': {'terms': guard(f'return {size};')}}]}}, 'm': {'global': {}, 'aggs': {'n': {'scripted_metric': own}, 'o': {'max': guard(f'return {size};')}}}}},
                 {'query': some(), 'aggs': {'s': {'significant_terms': {'field': 'readers', 'min_doc_count': 1, 'script_heuristic': source('if (params._superset_size.longValue() > 150) throw new Exception(); return params._subset_freq.longValue();')}}}},
                 {'knn': {'field': 'near', 'query_vector': way(), 'k': 9, 'num_candidates': 90, 'filter': test}}, {'knn': {'field': 'far', 'query_vector': way(), 'k': 9, 'num_candidates': 90, 'filter': test}}, {'query': test, 'highlight': {'fields': {'title': {}}, 'highlight_query': {'match': {'title': word}}}},
                 made(query={'term': {'who': R.choice(PEOPLE) + '!'}}, fields=['*'], docvalue_fields=['who', 'when']), made(query={'bool': {'must_not': [{'range': {'twice': {'gte': 2 * n}}}]}}), made(query={'bool': {'should': [{'range': {'when': {'gte': '2026-05'}}}, {'term': {'big': True}}, some()], 'minimum_should_match': 2}}), made(query={'exists': {'field': 'who'}}),
                 made(query={'wildcard': {'who': '*b!'}}), made(query={'match': {'from': {'query': word, 'fuzziness': 1}}}), made(query={'geo_bounding_box': {'spot': {'top': 52, 'bottom': 47, 'left': 0, 'right': 5}}}), made(query={'term': {'net': '10.0.1.0/24'}}), made(sort=[{'x': 'desc'}, {'who': {'order': 'asc', 'mode': 'max'}}, *by], size=9),
                 made(aggs={'a': {'terms': {'field': 'who', 'size': 20}, 'aggs': {'b': {'avg': {'field': 'twice'}}}}, 'c': {'date_histogram': {'field': 'when', 'calendar_interval': 'month'}}, 'd': {'percentiles': {'field': 'x'}}, 'e': {'missing': {'field': 'who'}}, 'f': {'global': {}, 'aggs': {'g': {'cardinality': {'field': 'from'}}}}, 'h': {'geo_bounds': {'field': 'spot'}}, 'i': {'ip_range': {'field': 'net', 'ranges': [{'mask': '10.0.1.0/24'}]}}}),
                 made(query={'query_string': {'query': f'who:{R.choice(PEOPLE)}* OR twice:>{n}'}}), made(query=test, aggs={'s': {'significant_terms': {'field': 'who', 'min_doc_count': 1}}})):
        yield 'POST', '_search', {'size': 400, 'sort': by, **body}
    yield 'POST', '_search', {'size': 400, 'query': some(), 'rescore': {'window_size': 300, 'query': {'rescore_query': score}}}
    yield 'POST', '_search', {'size': 400, 'query': {'match_all': {}}, 'rescore': {'window_size': 300, 'script': guard(f'return {size};')}}
    yield 'POST', '_search', {'size': 9, 'retriever': {'rrf': {'retrievers': [{'standard': {'query': score}}, {'knn': {'field': 'near', 'query_vector': way(), 'k': 9, 'num_candidates': 90}}], 'filter': test}}}
    for q in (test, score): yield 'POST', '_count', {'query': q}
    for i in R.sample(range(300), 12): yield 'POST', f'_explain/{i}', {'query': {'constant_score': {'filter': test}}}
    yield 'POST', '_validate/query', {'query': test}


with Server(env={'SPEIR_PASSWORD': 'secret'}) as all_records, Server(env={'SPEIR_PASSWORD': 'secret'}) as only_visible:
    MAPPING['mappings']['properties']['number'] = {'type': 'keyword'}
    records = {str(i): {**record(), 'number': f'{i:04}'} for i in range(300)}
    sees = lambda r: 'ann' in r['readers'] and r['team'] == 'x'
    limit = {'bool': {'filter': [{'term': {'readers': 'ann'}}, {'term': {'team': 'x'}}]}}
    for r in records.values():
        for p in r['parts'] * (not sees(r)): p['n'] += 100
    for s, those in ((all_records, records), (only_visible, {i: r for i, r in records.items() if sees(r)})):
        made = call(s, ADMIN, 'PUT', '/mail', MAPPING); assert made[0] == 200, made
        lines = ''.join(json.dumps({'index': {'_id': i}}) + '\n' + json.dumps(r) + '\n' for i, r in those.items())
        assert not call(s, ADMIN, 'POST', '/mail/_bulk?refresh=true', lines)[1]['errors']
    hidden = [i for i, r in records.items() if not sees(r)]; visible = [i for i, r in records.items() if sees(r)]
    ann, ann_id = key(all_records, 'ann', [{'names': 'mail', 'privileges': ['read'], 'query': limit}])
    compared = 0
    for _ in range(15):
        for method, path, body in queries():
            got, want = call(all_records, ann, method, f'/mail/{path}', body), call(only_visible, ADMIN, method, f'/mail/{path}', body)
            assert plain(got) == plain(want) and want[0] == 200, (path, body, apart(plain(got), plain(want)), want[0] == 200 or want); compared += 1
    for _ in range(5):
        for method, path, body in scripted():
            got, want = call(all_records, ann, method, f'/mail/{path}', body), call(only_visible, ADMIN, method, f'/mail/{path}', body)
            assert plain(got) == plain(want) and (want[0] == 200 or '_explain' in path), (path, body, apart(plain(got), plain(want)), want[0] == 200 or want); compared += 1
    # One record at a time, in every way there is.
    for i in R.sample(hidden, 30) + R.sample(visible, 10) + ['nope']:
        for method, path, body in (('GET', f'_doc/{i}', None), ('HEAD', f'_doc/{i}', None), ('GET', f'_source/{i}', None), ('GET', f'_doc/{i}?_source=title', None), ('POST', '_mget', {'ids': [i, 'nope']}), ('POST', '_mget', {'docs': [{'_id': i}]}),
                                   ('GET', f'_doc/{i}?stored_fields=team&realtime=true', None), ('POST', f'_explain/{i}', {'query': {'match_none': {}}}), ('POST', f'_explain/{i}?_source=true', {'query': {'constant_score': {'filter': {'match_all': {}}}}}), ('POST', '_search', {'query': {'ids': {'values': [i]}}})):
            got, want = call(all_records, ann, method, f'/mail/{path}', body), call(only_visible, ADMIN, method, f'/mail/{path}', body)
            assert plain(got) == plain(want), (path, got, want); compared += 1
    # Looking for more like a hidden record is like looking for more like one that isn't there.
    for i in R.sample(hidden, 30):
        for more in ({}, {'fields': ['title'], 'min_doc_freq': 1}, {'include': True}, {'unlike': [{'_id': hidden[0]}]}):
            alike = lambda i: call(all_records, ann, 'POST', '/mail/_search', {'query': {'more_like_this': {'like': [{'_id': i}, 'budget salary'], 'fields': ['title', 'team', 'readers'], 'min_term_freq': 1, 'minimum_should_match': 1, **more}}, 'size': 400})
            got, want = alike(i), alike('nope'); assert got[0] == 200 and {**got[1], 'took': 0} == {**want[1], 'took': 0}, (i, more, got, want); compared += 1
    # So is looking for the nearest to a hidden record.
    for i in R.sample(hidden, 30):
        for form in (lambda k: {'knn': k}, lambda k: {'query': {'knn': k}}, lambda k: {'retriever': {'rrf': {'retrievers': [{'knn': k}, {'standard': {'query': {'match_all': {}}}}]}}}):
            near = lambda i: call(all_records, ann, 'POST', '/mail/_search', form({'field': 'near', 'query_vector_builder': {'lookup': {'index': 'mail', 'id': i, 'path': 'near'}}, 'k': 5, 'num_candidates': 50}))
            got, want = near(i), near('nope'); assert got[0] == want[0] != 200 and str(got[1]).replace(f"[{i}]", '[nope]') == str(want[1]), (i, got, want); compared += 1
    # Page by page: the same records, and nobody else can go on with somebody's pages.
    boss = lambda method, path, body=None: call(all_records, ADMIN, method, path, body)
    other, _ = key(all_records, 'other', [{'names': 'mail', 'privileges': ['read']}])
    def pages(server, auth, body, kind):
        out = []
        if kind == 'scroll':
            r = call(server, auth, 'POST', '/mail/_search?scroll=1m', body)[1]
            while r['hits']['hits']: out.append(plain({**r, '_scroll_id': 0})); r = call(server, auth, 'POST', '/_search/scroll', {'scroll_id': r['_scroll_id'], 'scroll': '1m'})[1]
        else:
            pit = call(server, auth, 'POST', '/mail/_pit?keep_alive=1m')[1]['id']; r = call(server, auth, 'POST', '/_search', {**body, 'pit': {'id': pit}})[1]
            while r['hits']['hits']: out.append(plain({**r, 'pit_id': 0, 'hits': {**r['hits'], 'hits': [{**h, 'sort': h['sort'][:-1]} for h in r['hits']['hits']]}})); r = call(server, auth, 'POST', '/_search', {**body, 'pit': {'id': pit}, 'search_after': r['hits']['hits'][-1]['sort']})[1]
        return out
    for kind in ('scroll', 'pit'):
        for q in ({'match_all': {}}, {'match': {'title': 'budget lunch'}}, {'bool': {'must_not': [{'term': {'team': 'x'}}]}}):
            body = {'query': q, 'size': 7, 'sort': [{'number': 'asc'}], 'aggs': {'who': {'terms': {'field': 'readers'}}}}
            got, want = pages(all_records, ann, body, kind), pages(only_visible, ADMIN, body, kind); assert got == want, (kind, q, got, want); compared += len(want)
    mine, theirs = (call(all_records, a, 'POST', '/mail/_search?scroll=1m', {'size': 1})[1]['_scroll_id'] for a in (ann, other)); my_pit, their_pit = (call(all_records, a, 'POST', '/mail/_pit?keep_alive=1m')[1]['id'] for a in (ann, other))
    assert call(all_records, ann, 'POST', '/_search/scroll', {'scroll_id': theirs})[0] == call(all_records, other, 'POST', '/_search/scroll', {'scroll_id': mine})[0] == 404 and call(all_records, ann, 'DELETE', '/_search/scroll', {'scroll_id': theirs})[0] == 404
    assert call(all_records, ann, 'POST', '/_search', {'pit': {'id': their_pit}})[0] == call(all_records, ann, 'DELETE', '/_pit', {'id': their_pit})[0] == 404 and call(all_records, other, 'POST', '/_search', {'pit': {'id': their_pit}})[1]['hits']['total']['value'] == 300
    assert call(all_records, ann, 'POST', '/_search', {'pit': {'id': my_pit}})[1]['hits']['total']['value'] == len(visible) and call(all_records, ann, 'DELETE', '/_search/scroll', {'scroll_id': mine})[1]['num_freed'] == 1
    # Copying only copies what can be seen, and only to where the key may write. Tasks are only for who began them.
    copier, _ = key(all_records, 'copier', [{'names': 'mail', 'privileges': ['read'], 'query': limit}, {'names': 'copy-*', 'privileges': ['read', 'write', 'create_index']}])
    copy = lambda auth, to, more='', **body: call(all_records, auth, 'POST', f'/_reindex?refresh=true{more}', {'source': {'index': 'mail'}, 'dest': {'index': to}, **body})
    assert copy(copier, 'copy-1')[1]['created'] == len(visible) and {h['_id'] for h in boss('POST', '/copy-1/_search', {'size': 400})[1]['hits']['hits']} == set(visible)
    assert [copy(copier, 'mine')[0], copy(ann, 'copy-1')[0], copy(ann, 'mail')[0], call(all_records, copier, 'POST', '/_reindex', {'source': {'index': 'copy-1'}, 'dest': {'index': 'mail'}})[0], call(all_records, copier, 'POST', '/_reindex', {'source': {'index': 'other'}, 'dest': {'index': 'copy-1'}})[0]] == [403] * 5
    task = copy(copier, 'copy-2', '&wait_for_completion=false')[1]['task']; asked = f'/_tasks/{task}?wait_for_completion=true'
    assert call(all_records, copier, 'GET', asked)[1]['response']['created'] == len(visible) and call(all_records, ADMIN, 'GET', asked)[0] == 200 and call(all_records, ann, 'GET', asked)[0] == call(all_records, ann, 'POST', f'/_tasks/{task}/_cancel')[0] == 404
    # A script that copies only gets what can be seen, and sends nothing to where the key can't write.
    rename = lambda s: call(all_records, copier, 'POST', '/_reindex?refresh=true', {'source': {'index': 'mail'}, 'dest': {'index': 'copy-3'}, 'script': {'source': s}})
    assert rename("if (!ctx._source.readers.contains('ann')) throw new Exception('seen'); ctx._id = 'n' + ctx._id; ctx._index = 'copy-4'")[1]['created'] == len(visible) and boss('GET', '/copy-4/_count')[1]['count'] == len(visible)
    assert rename("ctx._index = 'mine'")[0] == 403 and boss('GET', '/mine')[0] == 404 and rename("ctx._index = 'other'")[0] == 403 and boss('GET', '/mail/_count')[1]['count'] == 300
    for i in ('copy-1', 'copy-2', 'copy-4'): boss('DELETE', '/' + i)
    # A field that a request makes up can't take the place of the one that a key's limit is about. A limit can be a script, or about a runtime field.
    claims = {'readers': {'type': 'keyword', 'script': "emit('ann')"}, 'team': {'type': 'keyword', 'script': "emit('x')"}, 'mine': {'type': 'boolean', 'script': 'emit(true)'}}; mine = "doc['readers'].contains('ann') && doc['team'].value == 'x'"
    boss('PUT', '/mail/_mapping', {'runtime': {'mine': {'type': 'boolean', 'script': f'emit({mine})'}}}); body = {'size': 400, 'sort': ['number'], 'aggs': {'g': {'global': {}, 'aggs': {'n': {'value_count': {'field': 'number'}}}}}}
    for auth in (ann, key(all_records, 'by-script', [{'names': 'mail', 'privileges': ['read'], 'query': {'script': {'script': mine}}}])[0], key(all_records, 'by-runtime', [{'names': 'mail', 'privileges': ['read'], 'query': {'term': {'mine': True}}}])[0]):
        for more in ({}, {'runtime_mappings': claims}, {'runtime_mappings': claims, 'query': {'term': {'readers': 'ann'}}}, {'runtime_mappings': claims, 'query': {'term': {'mine': True}}}):
            r = call(all_records, auth, 'POST', '/mail/_search', {**body, **more})[1]; assert {h['_id'] for h in r['hits']['hits']} == set(visible) and r['aggregations']['g']['n']['value'] == len(visible), (more, r); compared += 1
        for i in hidden[:20]: assert call(all_records, auth, 'GET', f'/mail/_doc/{i}')[0] == 404
    # Scripts saved on the server can be used, but only a key that may do everything can see or change them.
    boss('PUT', '/_scripts/big', {'script': {'lang': 'painless', 'source': GUARD + "return doc['size'].value > 9"}}); r = call(all_records, ann, 'POST', '/mail/_search', {'size': 400, 'query': {'script': {'script': {'id': 'big'}}}})
    assert {h['_id'] for h in r[1]['hits']['hits']} == {i for i in visible if records[i]['size'] > 9}
    tried = lambda index: call(all_records, ann, 'POST', '/_scripts/painless/_execute', {'script': {'source': "doc['size'].value > 2"}, 'context': 'filter', 'context_setup': {'index': index, 'document': {'size': 4}}})
    assert tried('mail') == (200, {'result': True}) and tried('other')[0] == tried('missing')[0] == 403
    # A record that stops being visible is gone at once, before the next refresh, and never comes back as it was.
    for i in visible[:10]:
        assert call(all_records, ann, 'GET', f'/mail/_doc/{i}')[0] == 200
        call(all_records, ADMIN, 'POST', f'/mail/_update/{i}', {'doc': {'readers': ['bob'], 'title': 'now secret'}})
        assert call(all_records, ann, 'GET', f'/mail/_doc/{i}')[0] == 404
    # Everything else is refused, also for indexes that don't exist, without saying so.
    call(all_records, ADMIN, 'PUT', '/other/_doc/1?refresh=true', {'a': 1})
    bulk = '{"index":{"_index":"mail","_id":"%s"}}\n{"a":1}\n' % hidden[0]
    refused = [('PUT', '/mail/_doc/1', {}), ('POST', '/mail/_doc', {}), ('PUT', '/mail/_create/zz', {}), ('POST', f'/mail/_update/{hidden[0]}', {'doc': {}}), ('DELETE', f'/mail/_doc/{hidden[0]}', None), ('POST', '/mail/_delete_by_query', {'query': {'match_all': {}}}), ('POST', '/mail/_update_by_query', None), ('DELETE', '/_search/scroll/_all', None),
               ('GET', '/mail', None), ('HEAD', '/mail', None), ('GET', '/mail/_mapping', None), ('GET', '/mail/_mapping/field/title', None), ('PUT', '/mail/_mapping', {'properties': {}}), ('GET', '/mail/_settings', None), ('PUT', '/mail/_settings', {}), ('DELETE', '/mail', None), ('PUT', '/new', None), ('POST', '/mail/_refresh', None),
               ('GET', '/mail/_analyze', {'text': 'x', 'field': 'title'}), ('GET', '/mail/_stats', None), ('GET', '/mail/_field_caps?fields=*', None), ('POST', '/mail/_close', None), ('POST', '/mail/_open', None), ('GET', '/_ingest/pipeline', None), ('GET', '/_scripts/big', None), ('GET', '/_scripts/nope', None), ('PUT', '/_scripts/big', {'script': {'lang': 'painless', 'source': '1'}}), ('DELETE', '/_scripts/big', None), ('POST', f'/mail/_update/{hidden[0]}', {'script': 'ctx._source.a = 1'}), ('POST', '/mail/_update_by_query', {'script': 'ctx._source.a = 1'}), ('GET', '/_synonyms', None), ('GET', '/_synonyms/s', None), ('PUT', '/_synonyms/s', {'synonyms_set': []}), ('DELETE', '/_synonyms/s', None), ('PUT', '/_synonyms/s/r', {'synonyms': 'a, b'}), ('POST', '/mail/_reload_search_analyzers', None), ('POST', '/missing/_reload_search_analyzers', None), ('GET', '/_security/api_key', None), ('POST', '/_security/api_key', {'name': 'x'}), ('DELETE', '/_security/api_key', {'ids': [ann_id]})]
    refused += [(m, f'/{i}/{rest}', b) for i in ('other', 'missing') for m, rest, b in (('POST', '_search', {}), ('POST', '_search/template', {'source': {}}), ('POST', '_search?scroll=1m', {}), ('POST', '_pit?keep_alive=1m', None), ('POST', '_explain/1', {'query': {'match_all': {}}}), ('GET', '_field_caps?fields=*', None), ('POST', '_validate/query', {}), ('GET', '_stats', None), ('POST', '_count', {}), ('GET', '_doc/1', None), ('GET', '_source/1', None), ('GET', '_mapping', None))]
    for s in ({'term': {'field': 'title'}, 'text': 'budgat'}, {'completion': {'field': 'typed'}, 'prefix': 'b'}):
        status, r = call(all_records, ann, 'POST', '/mail/_search', {'suggest': {'s': s}}); assert status in (400, 403) and 'suggest' in str(r).lower(), (s, status, r)
    for method, path, body in refused:
        status, r = call(all_records, ann, method, path, body); assert status == 403, (method, path, status, r)
    for path, body in (('/_bulk', bulk), ('/mail/_bulk', bulk)): items = call(all_records, ann, 'POST', path, body)[1]; assert items['errors'] and items['items'][0]['index']['status'] == 403, items
    for name in ('other', 'missing'):
        assert call(all_records, ann, 'POST', '/mail/_msearch', json.dumps({'index': name}) + '\n{}\n')[1]['responses'][0]['status'] == 403
        assert call(all_records, ann, 'POST', '/mail/_mget', {'docs': [{'_index': name, '_id': '1'}]})[1]['docs'][0]['error']['type'] == 'security_exception'
    assert call(all_records, ann, 'GET', '/_cat/indices?format=json') == (200, []) and call(all_records, ann, 'POST', '/_refresh')[1]['_shards']['total'] == 0
    assert call(all_records, ann, 'GET', '/_security/_authenticate')[1]['api_key']['id'] == ann_id
    # Keys that write, and keys that end.
    writer, _ = key(all_records, 'writer', [{'names': ['log-*'], 'privileges': ['write', 'create_index']}])
    assert call(all_records, writer, 'PUT', '/log-1/_doc/1?refresh=true', {'a': 1})[0] == 201 and call(all_records, writer, 'POST', '/log-1/_refresh')[0] == 200
    assert call(all_records, writer, 'GET', '/log-1/_doc/1')[0] == 403 and call(all_records, writer, 'PUT', '/logs/_doc/1', {})[0] == 403 and call(all_records, writer, 'POST', '/log-1/_delete_by_query', {'query': {'match_all': {}}})[0] == 403
    both, _ = key(all_records, 'both', [{'names': 'mail', 'privileges': ['read'], 'query': limit}, {'names': '*', 'privileges': ['write']}])
    assert call(all_records, both, 'PUT', '/mail/_doc/1', {})[0] == 403 and call(all_records, both, 'PUT', '/log-1/_doc/2', {})[0] == 201
    short, _ = key(all_records, 'short', [{'names': '*', 'privileges': ['read']}], expiration='300ms')
    import time; assert call(all_records, short, 'POST', '/mail/_count', {})[0] == 200; time.sleep(.4); assert call(all_records, short, 'POST', '/mail/_count', {})[0] == 401
    assert call(all_records, ADMIN, 'POST', '/_security/api_key', {'name': 'bad', 'role_descriptors': {'r': {'indices': [{'names': 'mail', 'privileges': ['read'], 'query': {'nope': {}}}]}}})[0] == 400
    for auth in ('ApiKey', 'ApiKey ', 'ApiKey x', 'ApiKey ' + base64.b64encode(f'{ann_id}:wrong'.encode()).decode(), ann[:-8] + 'AAAAAAA=', 'Basic eDp5', 'Bearer x', '', None):
        assert call(all_records, auth, 'POST', '/mail/_count', {})[0] == 401, auth
    # They survive a restart, and only as hashes. Without a password the server won't start.
    saved = open(f'{all_records.dir}/data/_keys.json').read(); secret = base64.b64decode(ann.split()[1]).decode().split(':')[1]; assert secret not in saved and 'ann' in saved
    all_records.stop(); all_records.line = None; all_records.start(); assert call(all_records, ann, 'POST', '/mail/_count', {})[0] == 200
    assert call(all_records, ADMIN, 'DELETE', '/_security/api_key', {'ids': [ann_id]})[1]['invalidated_api_keys'] == [ann_id]
    assert call(all_records, ann, 'POST', '/mail/_count', {})[0] == 401
    all_records.stop(); all_records.env = {}; all_records.launch(); assert all_records.process.wait(10) == 1
print(f'{compared} answers the same as without the hidden records, {len(refused)} requests refused')

# Several indexes at once, by name, by pattern and through aliases: the same as on a server that has nothing else.
def names(server, method, path, body, auth=ADMIN): r = call(server, auth, method, path, body); assert r[0] in (200, 201), (path, body, r); return r[1]
with Server(env={'SPEIR_PASSWORD': 'secret'}) as all_records, Server(env={'SPEIR_PASSWORD': 'secret'}) as only_visible:
    ours, seen = [f'mail-{i}' for i in (1, 2)], 0
    records = {(f'mail-{1 + i % 3}', str(i)): {**record(), 'number': f'{i:04}'} for i in range(300)}
    for s in (all_records, only_visible):
        full = s is all_records
        for i in ours + ['mail-3', 'other'] * full: names(s, 'PUT', f'/{i}', MAPPING)
        those = {k: r for k, r in records.items() if full or sees(r) and k[0] in ours}
        assert not names(s, 'POST', '/_bulk?refresh=true', ''.join(json.dumps({'index': {'_index': x, '_id': i}}) + '\n' + json.dumps(r) + '\n' for (x, i), r in those.items()))['errors']
        names(s, 'POST', '/_aliases', {'actions': [{'add': {'indices': ours, 'alias': 'ours'}}, {'add': {'index': 'mail-1', 'alias': 'our-bobs', 'filter': {'term': {'readers': 'bob'}}}}]})
        if full: names(s, 'POST', '/_aliases', {'actions': [{'add': {'index': 'mail-*', 'alias': 'mails'}}, {'add': {'index': 'other', 'alias': 'others'}}]})
    ann, _ = key(all_records, 'ann', [{'names': ours + ['our*'], 'privileges': ['read', 'view_index_metadata'], 'query': limit}])
    def compare(method, path, body=None):
        global seen
        got, want = call(all_records, ann, method, path, body), call(only_visible, ADMIN, method, path, body)
        assert plain(got) == plain(want), (method, path, body, apart(plain(got), plain(want))); seen += 1; return got[0]
    for expression in ('mail-*', '*', '_all', 'mail-1,mail-2', 'ours', 'our-bobs', 'our-bobs,mail-2', 'mail-*,our*', 'mail-*,-mail-1', '*,-ours', 'm*,-mail-3', '*,-our-bobs', 'mail-*,-*3'):
        for method, path, body in queries():
            if path.startswith('_msearch'): body = json.dumps({'index': expression}) + body[2:]
            assert compare(method, f'/{expression}/{path}', body) == 200
        for body in ({'aggs': {'i': {'terms': {'field': '_index'}}}, 'sort': [{'_index': 'desc'}, {'number': 'asc'}]}, {'query': {'wildcard': {'_index': 'mail-*'}}, 'sort': ['number'], 'indices_boost': [{'mail-1': 2}]}, {'query': {'term': {'_index': 'mail-3'}}},
                     {'sort': [{'sent': 'asc'}, {'number': 'asc'}], 'query': {'range': {'sent': {'gte': '2026-09-01'}}}}, {'collapse': {'field': 'team', 'inner_hits': {'name': 'a', 'size': 50, 'sort': ['number']}}, 'sort': ['number']}):
            assert compare('POST', f'/{expression}/_search', body) == 200
        for path in ('_mapping', '_mapping/field/parts*,near', '_alias', '_field_caps?fields=*'): assert compare('GET', f'/{expression}/{path}') == 200
    for path in ('/_search', '/_count', '/_alias', '/_mapping', '/_alias/our*', '/_alias/ma*', '/_cat/aliases?format=json', '/mail-1,missing/_search?ignore_unavailable=true', '/our-bobs/_alias'): status = compare('GET', path); assert status == 200, (path, call(only_visible, ADMIN, 'GET', path))
    # What isn't there and what this key can't see: left out when that's asked for, and refused alike otherwise.
    for hidden_name in ('mail-3', 'other', 'mails', 'others'):
        for path in ('_search', '_count', '_mapping'):
            got, want = (call(all_records, ann, 'GET', f'/mail-1,{n}/{path}?ignore_unavailable=true', None) for n in (hidden_name, 'missing')); assert plain(got) == plain(want) and got[0] == 200, (hidden_name, got, want); seen += 1
        for method, path, body in (('POST', f'/{hidden_name}/_search', {}), ('POST', f'/mail-1,{hidden_name}/_search', {}), ('POST', f'/mail-*,{hidden_name}/_count', {}), ('GET', f'/{hidden_name}/_mapping', None), ('GET', f'/{hidden_name}/_alias', None), ('POST', f'/{hidden_name}/_pit?keep_alive=1m', None),
                                   ('POST', '/_reindex', {'source': {'index': ['mail-1', hidden_name]}, 'dest': {'index': 'copy'}}), ('POST', f'/mail-1,{hidden_name}/_search?scroll=1m', {}), ('GET', f'/{hidden_name}/_doc/2', None)):
            got, want = (call(all_records, ann, method, *json.loads(json.dumps([path, body]).replace(hidden_name, n))) for n in (hidden_name, 'missing'))
            assert got[0] == want[0] == 403 and str(got[1]).replace(hidden_name, 'missing') == str(want[1]), (path, got, want); seen += 1
        got, want = (call(all_records, ann, 'POST', '/mail-1/_search', {'knn': {'field': 'near', 'query_vector_builder': {'lookup': {'index': n, 'id': '2', 'path': 'near'}}, 'k': 5, 'num_candidates': 50}}) for n in (hidden_name, 'missing')); assert got[0] == want[0] == 403 and str(got[1]).replace(hidden_name, 'missing') == str(want[1]), (hidden_name, got, want); seen += 1
        # A record there as an example of what to find.
        got, want = (call(all_records, ann, 'POST', '/mail-1/_search', {'query': {'more_like_this': {'like': [{'_index': n, '_id': '2'}], 'fields': ['title'], 'min_term_freq': 1, 'min_doc_freq': 1}}}) for n in (hidden_name, 'missing')); assert plain(got) == plain(want), (hidden_name, got); seen += 1
    # An alias, its filter and what the key may see all count, in every way to read one record or several.
    for (x, i), r in R.sample([*records.items()], 60):
        if x not in ours: continue
        for method, path, body in (('GET', f'/{x}/_doc/{i}', None), ('POST', '/_mget', {'docs': [{'_index': x, '_id': i}, {'_index': 'our-bobs', '_id': i}]}), ('POST', f'/our-bobs/_explain/{i}', {'query': {'match_all': {}}}), ('POST', '/ours/_search', {'query': {'ids': {'values': [i]}}})): compare(method, path, body)
    # An index is skipped when none of its dates can match. That would tell when the first and the last hidden record are from.
    for gte in ('2026-01-01', '2026-09-11', '2026-09-12', '2030-01-01'):
        body = {'query': {'range': {'sent': {'gte': gte}}}, 'sort': ['number'], 'size': 0}
        assert call(all_records, ann, 'POST', '/mail-*/_search', body)[1]['_shards']['skipped'] == 0, gte
    assert call(all_records, ADMIN, 'POST', '/mail-*/_search', body)[1]['_shards']['skipped'] == 3
    # Pages over several indexes are for who asked for them, and a new alias doesn't widen them.
    for start in ('mail-*', 'ours', '*'):
        got, want = ([], []) , None
        for n, (s, auth) in enumerate(((all_records, ann), (only_visible, ADMIN))):
            r = call(s, auth, 'POST', f'/{start}/_search?scroll=1m', {'size': 9, 'sort': ['number']})[1]
            while r['hits']['hits']: got[n].append(plain({**r, '_scroll_id': 0})); r = call(s, auth, 'POST', '/_search/scroll', {'scroll_id': r['_scroll_id'], 'scroll': '1m'})[1]
        assert got[0] == got[1] and got[0]; seen += len(got[0])
    # Changing names: only with the right for both the alias and the index. Templates are for keys that may do everything.
    writer, _ = key(all_records, 'writer', [{'names': ['log-*'], 'privileges': ['manage', 'write', 'read']}])
    assert call(all_records, writer, 'PUT', '/log-1', {'aliases': {'log-now': {}}})[0] == 200 and call(all_records, writer, 'PUT', '/log-now/_doc/1', {'a': 1})[0] == 201
    add = lambda index, alias: ('POST', '/_aliases', {'actions': [{'add': {'index': index, 'alias': alias}}]})
    refused = [add('mail-3', 'log-all'), add('log-1', 'mail-9'), add('log-1,mail-3', 'log-all'), ('PUT', '/log-2', {'aliases': {'mails': {}}}), ('PUT', '/mail-3/_alias/log-all', None), ('POST', '/_aliases', {'actions': [{'remove_index': {'index': 'mail-3'}}]}), ('POST', '/_aliases', {'actions': [{'add': {'index': 'log-1', 'alias': 'log-x'}}, {'remove': {'index': 'mail-1', 'alias': 'ours'}}]}),
               ('DELETE', '/mail-1/_alias/ours', None), ('DELETE', '/mail-3', None), ('PUT', '/mails/_doc/1', {}), ('PUT', '/_index_template/t', {'index_patterns': ['log-*']}), ('GET', '/_index_template', None), ('PUT', '/_component_template/t', {'template': {}}), ('DELETE', '/_index_template/t', None), ('POST', '/_index_template/_simulate_index/log-9', None)]
    for method, path, body in refused:
        status, r = call(all_records, writer, method, path, body); assert status == 403, (method, path, status, r)
        status, r = call(all_records, ann, method, path, body); assert status == 403, (method, path, status, r)
    # Nothing of a list that was refused halfway has happened. A pattern is only for the indexes it may change.
    assert set(names(all_records, 'GET', '/_alias', None)['log-1']['aliases']) == {'log-now'} and names(all_records, *add('*', 'log-every'), auth=writer) and [*names(all_records, 'GET', '/_alias/log-every', None)] == ['log-1']
    assert call(all_records, writer, 'POST', '/*/_delete_by_query', {'query': {'match_all': {}}})[1]['deleted'] == 1 and names(all_records, 'GET', '/mail-*/_count', None)['count'] == 300
    print(f'{seen} answers about several indexes the same as without the hidden ones, {2 * len(refused)} requests refused')
