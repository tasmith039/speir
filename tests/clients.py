#!/usr/bin/env python3
"""Use Speir through the official Python client:

    uv run --no-project --with 'elasticsearch==9.*' tests/clients.py
"""
import elasticsearch
from elasticsearch import helpers
from server import Server

with Server(env={'SPEIR_PASSWORD': 'secret'}) as server:
    es = elasticsearch.Elasticsearch(f'http://127.0.0.1:{server.port}', basic_auth=('elastic', 'secret'))
    assert es.ping() and es.info()['version']['number']
    es.indices.create(index='books', mappings={'properties': {'title': {'type': 'text'}, 'year': {'type': 'integer'}, 'genre': {'type': 'keyword'}}})
    assert es.indices.exists(index='books') and not es.indices.exists(index='films')
    es.index(index='books', id='1', document={'title': 'Dune', 'year': 1965, 'genre': 'scifi'}, refresh=True)
    assert es.get(index='books', id='1')['_source']['title'] == 'Dune'
    es.update(index='books', id='1', doc={'year': 1966})
    assert es.get(index='books', id='1')['_source'] == {'title': 'Dune', 'year': 1966, 'genre': 'scifi'}
    try: es.create(index='books', id='1', document={}); raise SystemExit('create should have failed')
    except elasticsearch.ConflictError: pass
    try: es.get(index='books', id='nope'); raise SystemExit('get should have failed')
    except elasticsearch.NotFoundError: pass
    try: es.search(index='books', query={'percolate': {'field': 'title', 'document': {}}}); raise SystemExit('should be unsupported')
    except elasticsearch.BadRequestError as e: assert 'Speir' in str(e), e
    done, failed = helpers.bulk(es, ({'_index': 'books', '_id': str(i), 'title': f'Book {i}', 'year': 1900 + i % 100, 'genre': 'novel'} for i in range(2, 5002)), refresh=True)
    assert (done, failed) == (5000, []), (done, failed)
    assert es.count(index='books')['count'] == 5001
    r = es.search(index='books', query={'match': {'title': 'dune'}}, aggs={'g': {'terms': {'field': 'genre'}}}, sort=[{'year': 'asc'}])
    assert r['hits']['total']['value'] == 1 and r['aggregations']['g']['buckets'][0]['key'] == 'scifi'
    assert es.mget(index='books', ids=['1', '2'])['docs'][1]['found']
    assert len(es.msearch(searches=[{'index': 'books'}, {'size': 1}, {'index': 'books'}, {'size': 2}])['responses'][1]['hits']['hits']) == 2
    made = es.security.create_api_key(name='novels only', expiration='1h', role_descriptors={'reader': {'indices': [{'names': ['books'], 'privileges': ['read'], 'query': {'term': {'genre': 'novel'}}}]}})
    reader = elasticsearch.Elasticsearch(f'http://127.0.0.1:{server.port}', api_key=made['encoded'])
    assert reader.count(index='books')['count'] == es.count(index='books')['count'] - 1 and not reader.exists(index='books', id='1')
    assert reader.security.authenticate()['api_key']['name'] == 'novels only' and es.security.get_api_key(id=made['id'])['api_keys'][0]['name'] == 'novels only'
    try: reader.index(index='books', id='1', document={}); raise SystemExit('writing should be refused')
    except elasticsearch.AuthorizationException: pass
    assert es.security.invalidate_api_key(ids=[made['id']])['invalidated_api_keys'] == [made['id']]
    try: reader.count(index='books'); raise SystemExit('the key should be gone')
    except elasticsearch.AuthenticationException: pass
    assert es.delete_by_query(index='books', query={'range': {'year': {'lt': 1950}}}, refresh=True)['deleted'] == 2500
    # Many records at once: pages, points in time, copies, and tasks that go on by themselves.
    assert len({h['_id'] for h in helpers.scan(es, index='books', size=300)}) == 2501 and len(list(helpers.scan(es, index='books', query={'query': {'match': {'title': 'dune'}}, 'sort': ['year']}, preserve_order=True))) == 1
    assert helpers.reindex(es, 'books', 'copy') == (2501, 0) and es.options(request_timeout=60).reindex(source={'index': 'books'}, dest={'index': 'copy', 'op_type': 'create'}, conflicts='proceed')['version_conflicts'] == 2501
    pit = es.open_point_in_time(index='books', keep_alive='1m')['id']; seen, after = [], None
    es.delete_by_query(index='books', query={'match_all': {}}, refresh=True)
    while hits := es.search(pit={'id': pit, 'keep_alive': '1m'}, size=1000, sort=[{'year': 'asc'}], search_after=after)['hits']['hits']: seen += [h['_id'] for h in hits]; after = hits[-1]['sort']
    assert len(set(seen)) == len(seen) == 2501 and es.close_point_in_time(id=pit)['succeeded'] and es.count(index='books')['count'] == 0
    task = es.update_by_query(index='copy', query={'match_all': {}}, wait_for_completion=False)['task']; assert es.tasks.get(task_id=task, wait_for_completion=True)['response']['updated'] == 2501
    es.indices.delete(index='copy')
    es.index(index='books', id='1', document={})
    es.delete(index='books', id='1')
    es.indices.delete(index='books')
    assert es.cluster.health()['status'] == 'green' and es.cat.indices(format='json') == []
    es.close()
print(f'official client {elasticsearch.__versionstr__}: all fine')
