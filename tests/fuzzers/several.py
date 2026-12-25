#!/usr/bin/env python3
"""Searches over several indexes, where a field isn't always of the same type, with wildcards, lists and aliases.

    tests/fuzzers/several.py 1 500           seed, and how many requests
    tests/fuzzers/several.py 1 300 names     only which indexes an expression means, with aliases that change meanwhile
"""
from common import *
SEED,N=int(sys.argv[1]),int(sys.argv[2]); MODE=sys.argv[3] if len(sys.argv)>3 else ''
Q=random.Random(SEED); c=Q.choice; w=lambda n=1:' '.join(c(W) for _ in range(n)); maybe=lambda p:Q.random()<p
sp=Server().start(); SP=f'http://127.0.0.1:{sp.port}'
bad=done=refused=0
class Close(Diff):
    def __init__(s): pass
CLOSE=Close().close
T={'type':'text'}; K={'type':'keyword'}
def props(**kw): return {'t':T,'k':K,'n':{'type':'integer'},'f':{'type':'float'},'d':{'type':'date'},'tag':K,'parts':{'type':'nested','properties':{'k':K,'v':{'type':'integer'}}},**kw}
INDEXES={
    'a-1':props(only={'type':'long'},mix={'type':'long'},g=K),
    'a-2':props(n={'type':'long'},f={'type':'double'},t={'type':'text','analyzer':'english'},mix={'type':'double'}),
    'b-1':props(d={'type':'date','format':'yyyy-MM-dd'},f={'type':'half_float'},mix={'type':'date'},only={'type':'date'}),
    'b-2':props(d={'type':'date_nanos'},n={'type':'short'},mix={'type':'boolean'},g={'type':'long'}),
    'c':{'t':T,'k':K,'n':{'type':'byte'}},
}
def doc(i,name):
    p=INDEXES[name]; d={'t':w(Q.randint(1,6)),'k':c('pqrs'),'n':Q.randint(0,12)}
    if name!='c':
        d.update(f=c([1,1.5,2,3.25,8]),d=f'2026-0{Q.randint(1,4)}-1{Q.randint(0,3)}',tag=Q.sample(['x','y','z'],Q.randint(0,2)),parts=[{'k':c('xy'),'v':Q.randint(0,4)} for _ in range(Q.randint(0,2))])
        if 'only' in p: d['only']=Q.randint(0,5) if p['only']['type']=='long' else '2026-02-0%d'%Q.randint(1,5)
        if 'g' in p: d['g']=c('uv') if p['g'] is K else Q.randint(1,2)
        d['mix']={'long':Q.randint(0,3),'double':c([.5,1,2.5]),'date':'2026-01-0%d'%Q.randint(1,3),'boolean':maybe(.5)}[p['mix']['type']]
    if maybe(.2): d.pop(c(list(d)))
    return d
def both(m,p,b=None,ct='application/json'): return call(ES,m,p,b,ct),call(SP,m,p,b,ct)
def must(*a):
    x,y=both(*a)
    if x[0]>=300 or y[0]>=300: raise SystemExit(f'SETUP {a} {x} {y}')
ALIASES=[('all-k',['a-1','a-2','b-1','b-2'],None),('al-p',['a-1','a-2'],{'term':{'k':'p'}}),('al-q',['a-2','b-1'],{'terms':{'k':['q','p']}}),('b-n',['b-1','b-2','c'],{'range':{'n':{'gte':4}}}),('c-one',['c'],{'match':{'t':'red fox lamp'}}),('a-x',['a-1'],None)]
def setup():
    other=[i['index'] for i in call(ES,'GET','/_cat/indices?format=json')[1] if i['index'] not in INDEXES]
    if other: raise SystemExit(f'The wildcards in here would also find {other}')
    for i in INDEXES: call(ES,'DELETE','/'+i)
    for i,p in INDEXES.items():
        must('PUT','/'+i,{'settings':{'number_of_shards':1,'number_of_replicas':0},'mappings':{'properties':p}})
        docs=[doc(n,i) for n in range(Q.randint(15,60))]
        must('POST',f'/{i}/_bulk?refresh=true',''.join(json.dumps({'index':{'_id':f'{n}'}})+'\n'+json.dumps(d)+'\n' for n,d in enumerate(docs)),'application/x-ndjson')
    must('POST','/_aliases',{'actions':[{'add':{'indices':i,'alias':a,**({'filter':f} if f else {})}} for a,i,f in ALIASES]})
NAMES=list(INDEXES)+[a[0] for a in ALIASES]
def expression():
    def one(): return c([lambda:c(NAMES),lambda:c(['a*','b*','*','a-*','al*','*-1','*1','c*','a*l*','no*','_all']),lambda:'-'+c(NAMES),lambda:'-'+c(['a*','b-*','*k','al*','c*'])])()
    k=Q.random()
    if k<.25: return c(['a-1,a-2','a-*','b-*','*','a-*,b-*','_all'])
    return ','.join(one() for _ in range(Q.randint(1,4))).lstrip('-') or '*'
def leaf(): return c([lambda:{'match':{'t':w(2)}},lambda:{'match':{'t':w(3)}},lambda:{'match_all':{}},lambda:{'term':{'k':c('pqrs')}},lambda:{'range':{'n':{'gte':Q.randint(0,9)}}},lambda:{'range':{'d':{'gte':'2026-02-11'}}},lambda:{'terms':{'_index':[c(NAMES),c(NAMES)]}},lambda:{'exists':{'field':c(['only','g','f','n','parts'])}},lambda:{'match_phrase':{'t':w(2)}},lambda:{'term':{'mix':c([1,2,True,'x'])}},lambda:{'term':{'g':c(['u',1])}},lambda:{'prefix':{'t':w()[:2]}},lambda:{'query_string':{'query':w(2)}},lambda:{'multi_match':{'query':w(2),'fields':['t^2','k','g']}},lambda:{'nested':{'path':'parts','query':{'term':{'parts.k':'x'}}}},lambda:{'more_like_this':{'fields':['t'],'like':w(4),'min_term_freq':1,'min_doc_freq':1}},lambda:{'wildcard':{'_index':c(['a*','*1','al*'])}}])()
def query():
    if maybe(.6): return leaf()
    return {'bool':{c(['must','should','filter']):[leaf(),leaf()],**({'must_not':[leaf()]} if maybe(.3) else {})}}
def sort():
    def one():
        f=c(['n','f','d','k','only','mix','g','_score','_index','tag'])
        if maybe(.4): return f
        o={'order':c(['asc','desc'])}
        if f[0]!='_' and maybe(.3): o['missing']=c(['_first','_last'])
        if f in('only','g','mix','d','f','tag') and maybe(.8): o['unmapped_type']=c(['long','keyword','date','double']) if maybe(.3) else {'only':'long','g':'keyword','mix':'long','d':'date','f':'float','tag':'keyword'}[f]
        return {f:o}
    return [one() for _ in range(Q.randint(1,3))]
def agg(deep=True):
    # Inside another one, which index a field is written like depends on the order Elasticsearch has its buckets in.
    f=c(['n','f','d','k','tag','only','mix','g','_index'] if deep else ['n','f','k','tag','_index'])
    num=c(['n','f','n','mix','only'] if deep else ['n','f'])
    a=c([lambda:{'terms':{'field':f,**({'size':c([1,2,5,50])} if maybe(.4) else {}),**({'order':c([{'_key':'desc'},{'_count':'asc'},{'_key':'asc'}])} if maybe(.3) else {})}},
        lambda:{c(['min','max','avg','sum','stats','value_count']):{'field':num}},lambda:{'cardinality':{'field':f}},lambda:{'histogram':{'field':num,'interval':c([1,2,5]) if num not in('mix','only') else 1e9,'min_doc_count':1}},
        lambda:{'date_histogram':{'field':'d','calendar_interval':c(['month','day','week']),**({'min_doc_count':1} if maybe(.4) else {}),'format':'yyyy-MM-dd'}} if not deep or maybe(.5) else {'date_histogram':{'field':'d','calendar_interval':'month'}},lambda:{'range':{'field':'n','ranges':[{'to':4},{'from':4,'to':8},{'from':8}]}},
        lambda:{'filter':leaf()},lambda:{'filters':{'filters':{'x':leaf(),'y':leaf()}}},lambda:{'missing':{'field':f}}])()
    # (Its shards leave out values that are too rare in their own index, or that aren't the first ones there.)
    if 'terms' in a and maybe(.2) and '_key' not in str(a): a['terms']['min_doc_count']=c([1,3])
    if deep and next(iter(a)) in('terms','histogram','date_histogram','range','filter','filters') and maybe(.5): a['aggs']={'y':agg(False)}
    return a
def body():
    b={'query':query(),'size':c([0,1,3,10,30,200]),'_source':False}
    if maybe(.1): b.pop('query')
    k=Q.random()
    if k<.45: b['sort']=sort()
    # (With [collapse] as well, Elasticsearch mixes up which hit is for which value.)
    elif k<.55: b['rescore']={'window_size':c([1,5,50]),'query':{'rescore_query':leaf(),'query_weight':c([.5,1])}}
    if maybe(.45): b['aggs']={'x':agg(),**({'z':agg()} if maybe(.3) else {})}
    if maybe(.15) and 'rescore' not in b: b['collapse']={'field':c(['k','n','g','d']),**({'inner_hits':{'name':'i','size':2,'_source':False}} if maybe(.4) else {})}
    if maybe(.2): b['from']=Q.randint(1,6)
    if maybe(.1): b['post_filter']=leaf()
    # (Elasticsearch counts [filter]s without looking at the [min_score].)
    if maybe(.1) and 'filter' not in json.dumps(b.get('aggs')): b['min_score']=c([.3,1])
    if maybe(.1): b['track_scores']=True
    if maybe(.1): b['track_total_hits']=c([False,4,True])
    if maybe(.12): b['fields']=['d','n','mix','f']
    if maybe(.08): b['highlight']={'fields':{'t':{}}}
    if maybe(.2): b['indices_boost']=[{c(NAMES[:5]+['a*','*','al-p']):c([.5,2,3])} for _ in range(Q.randint(1,3))]
    if maybe(.08): b['suggest']={'s':{'text':w()[:-1]+'x','term':{'field':'t','suggest_mode':'always','min_word_length':2,**({'sort':'frequency'} if maybe(.4) else {}),**({'size':c([1,2])} if maybe(.4) else {})}}}
    return b
def clean(r):
    if isinstance(r,dict): return {k:clean(v) for k,v in r.items() if k not in ('took','_scroll_id','pit_id','index_uuid','terminated_early','timed_out','node','doc_count_error_upper_bound')}
    return [clean(v) for v in r] if isinstance(r,list) else r
def failures(r):
    if '_shards' not in r: return r
    s=(r.get('_shards') or {}); s['failures']=sorted(str(f['index']) for f in s.get('failures',[])); s.pop('skipped',None); return r
def first(sort): return next(iter(sort[0] if isinstance(sort[0],dict) else [sort[0]])) if sort else None
def why(r):
    e=r[1].get('error') if isinstance(r[1],dict) else None
    if not isinstance(e,dict): return str(e)
    if e.get('failed_shards'): e=e['failed_shards'][0]['reason']
    x=e.get('caused_by') or {}
    return f"{e['type']}: {e['reason']} {x.get('reason') or ''}"[:260]
def ties(r):
    """Scores that only differ in rounding can swap places."""
    out=[]; last=None
    for h in r.get('hits',{}).get('hits',[]):
        if h.get('_score') is None or 'sort' in h: return r
        if last is not None and abs(h['_score']-last)<=3e-6*abs(last): out[-1].append(h)
        else: out.append([h]); last=h['_score']
    return {**r,'hits':{**r['hits'],'hits':[h for g in out for h in sorted(g,key=lambda h:(h['_index'],int(h['_id'])))]}} if out else r
def check(m,p,b=None):
    global bad,done,refused; done+=1
    a,s=both(m,p,b); label=f'{m} {p} {json.dumps(b)}'
    if m=='GET' and '/_alias' in p and isinstance(a[1],dict) and isinstance(s[1],dict) and not isinstance(a[1].get('error'),dict):
        # Also when some are missing. Elasticsearch's own indexes start with a dot.
        x={k:v for k,v in a[1].items() if k[0]!='.'}
        if a[0]!=s[0] or x!=s[1]: bad+=1; print(f'\nALIAS {label}\n  es    {a[0]} {json.dumps(x)[:500]}\n  speir {s[0]} {json.dumps(s[1])[:500]}')
        return a,s
    if a[0]!=200 and s[0]!=200: return a,s
    if s[0]!=200 and 'Speir' in why(s): refused+=1; seen[why(s)[:150]]=seen.get(why(s)[:150],0)+1; return a,s
    if a[0]==200!=s[0] and 'two different types' in why(s) and a[1]['_shards']['failed']: return a,s
    if a[0]!=s[0]: bad+=1; print(f'\nSTATUS {label[:900]}\n  es    {a[0]} {why(a) if a[0]!=200 else ""}\n  speir {s[0]} {why(s) if s[0]!=200 else ""}'); return a,s
    x,y=failures(clean(a[1])),failures(clean(s[1]))
    # When all were skipped, any one of them is asked for the aggregations. It can be one that fails.
    if isinstance(b,dict) and 'aggs' in b and '_shards' in x and a[1]['_shards']['skipped']==a[1]['_shards']['total']-1: return a,s
    # A keyword sorted together with an unmapped field that should count as a date comes out as base64.
    if any(isinstance(v,str) and v.endswith('==') for h in x['hits']['hits'] for v in h.get('sort',[])) if 'hits' in x else False: return a,s
    # When it isn't sorted by a field, Elasticsearch only skips what can't match if another shard answered in time.
    if isinstance(b,dict) and '_shards' in x and '_shards' in y and first(b.get('sort')) in (None,'_score') and set(y['_shards']['failures'])<set(x['_shards']['failures']): x['_shards']=y['_shards']
    if CLOSE(x,y) or CLOSE(ties(x),ties(y)): return a,s
    bad+=1; print(f'\nDIFF {label[:900]}')
    for k in sorted({*x,*y}):
        if k=='hits' and x.get(k) and y.get(k):
            if any(not CLOSE(x[k].get(n),y[k].get(n)) for n in('total','max_score')): print('  total, max',x[k].get('total'),x[k]['max_score'],'|',y[k].get('total'),y[k]['max_score'])
            if len(x[k]['hits'])!=len(y[k]['hits']): print('  hits',len(x[k]['hits']),len(y[k]['hits']))
            for g,h in zip(x[k]['hits'],y[k]['hits']):
                if not CLOSE(g,h): print('  es   ',json.dumps(g)[:500]); print('  speir',json.dumps(h)[:500]); break
        elif not CLOSE(x.get(k),y.get(k)): print(f'  es    {k}',json.dumps(x.get(k))[:900]); print(f'  speir {k}',json.dumps(y.get(k))[:900])
    return a,s
seen={}
def pages():
    """All pages of a scroll or a point in time, or with `search_after`."""
    e,b=expression(),{'query':query(),'size':c([1,3,7,50]),'_source':False}
    kind=c(['scroll','pit','after'])
    if kind=='scroll':
        if maybe(.6): b['sort']=[s for s in sort() if '_index' not in s] or ['n','k']
        a,s=check('POST',f'/{e}/_search?scroll=1m',b)
        for _ in range(40):
            if a[0]!=200 or s[0]!=200 or not a[1]['hits']['hits']: break
            x,y=(call(h,'POST','/_search/scroll',{'scroll':'1m','scroll_id':r[1]['_scroll_id']}) for h,r in((ES,a),(SP,s)))
            # Elasticsearch fails when a sort value from one index can't be one in another, and forgets the shards that failed before.
            if x[0]!=200 or x[1]['_shards']['failed']: break
            if y[0]==200: x[1]['_shards']=y[1]['_shards']
            same(x,y,e,b); a,s=x,y
        for h,r in((ES,a),(SP,s)):
            if r[0]==200: call(h,'DELETE','/_search/scroll',{'scroll_id':r[1]['_scroll_id']})
        return
    b['sort']=c([sort(),['n','_index'],['mix',{'k':'desc'}],[{'_score':'desc'},'n'],[{'f':{'order':'desc','unmapped_type':'float'}}]])
    if kind=='pit':
        a,s=both('POST',f'/{e}/_pit?keep_alive=1m')
        if a[0]!=200 or s[0]!=200:
            if a[0]!=s[0]: check('POST',f'/{e}/_pit?keep_alive=1m')
            return
        pit=[a[1]['id'],s[1]['id']]
    after=[None,None]
    for _ in range(40):
        rs=[]
        for i,h in enumerate((ES,SP)):
            q={**b,**({'search_after':after[i]} if after[i] else {}),**({'pit':{'id':pit[i]}} if kind=='pit' else {})}
            rs.append(call(h,'POST','/_search' if kind=='pit' else f'/{e}/_search',q))
        a,s=rs; same(a,s,e,q)
        if a[0]!=200 or s[0]!=200 or not a[1]['hits']['hits'] or not s[1]['hits']['hits'] or 'sort' not in a[1]['hits']['hits'][0]: break
        after=[r[1]['hits']['hits'][-1]['sort'] for r in rs]
    if kind=='pit':
        for h,i in zip((ES,SP),pit): call(h,'DELETE','/_pit',{'id':i})
def same(a,s,e,b):
    global bad,done,refused; done+=1
    if a[0]!=200 and s[0]!=200: return
    if s[0]!=200 and 'Speir' in why(s): refused+=1; return
    x,y=[json.loads(json.dumps(failures(clean(r[1])) if r[0]==200 else [r[0],why(r)])) for r in(a,s)]
    def strip(r):
        # The last sort value of a point in time is a number that each server gives in its own way.
        for h in (r.get('hits') or {}).get('hits',[]) if isinstance(r,dict) else []:
            if 'pit' in b and 'sort' in h: h['sort']=h['sort'][:len(b['sort'])]
        return r
    x,y=strip(x),strip(y)
    if not CLOSE(x,y) and not CLOSE(ties(x),ties(y)): bad+=1; print(f'\nPAGE {e} {json.dumps(b)[:700]}\n  es    {json.dumps(x)[:900]}\n  speir {json.dumps(y)[:900]}')
def names():
    k=Q.random()
    if k<.12:
        a=c(['al-p','al-q','new','w','hid']); i=c(['a-1','a-*','b-1','*','c'])
        o={'index':i,'alias':a}
        if maybe(.4): o['filter']=c([{'term':{'k':'p'}},{'range':{'n':{'lt':6}}},{}])
        if maybe(.2): o['is_write_index']=maybe(.6)
        if maybe(.1): o['routing']='5'
        check('POST','/_aliases',{'actions':[{'add':o} if maybe(.6) else {'remove':{'index':i,'alias':c([a,'a*','al-*'])}} for _ in range(1)]})
    elif k<.17: check('POST',c(['/a-2/_close','/a-2/_open','/c/_close','/c/_open']))
    else:
        o='&'.join(x for x in(c(['ignore_unavailable=true','']),c(['allow_no_indices=false','','']),c(['','','expand_wildcards='+c(['open','closed','none','open,closed'])])) if x)
        before=bad
        check('GET',f"/{expression()}/{c(['_count','_count','_mapping','_alias','_alias/al*','_alias/'+','.join(c(['','','-'])+c(['al-p','al-q','al*','b*','*-q','nope','_all','b-n','hid']) for _ in range(c([1,2,2,3]))),'_field_caps?fields=n,mix,only','_settings/','_validate/query'])}?{o}".replace('n,mix,only?','n,mix,only&').replace('_settings/?','_count?'))
        if bad>before: print('  with',json.dumps(call(SP,'GET','/_alias')[1])[:1500],[i['index'] for i in call(SP,'GET','/_cat/indices?format=json')[1] if i['status']=='close'])
setup()
for _ in range(N):
    if MODE=='names': names()
    elif maybe(.12): pages()
    else: check('POST',f'/{expression()}/_search',body())
for k,v in sorted(seen.items(),key=lambda x:-x[1])[:12]: print('refused',v,k)
print(f'{done} requests, {bad} differ, {refused} refused'); sp.stop()
for i in INDEXES: call(ES,'DELETE','/'+i)
