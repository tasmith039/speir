#!/usr/bin/env python3
"""Every kind of aggregation, several deep, with the ones that work on the answers of others.

    tests/fuzzers/counting.py 1 500           seed, and how many requests
    tests/fuzzers/counting.py 1 500 several   over two indexes, where some fields have another type
"""
from common import *
SEED,N=int(sys.argv[1]),int(sys.argv[2]); MODE=sys.argv[3] if len(sys.argv)>3 else ''
Q=random.Random(SEED); c=Q.choice; maybe=lambda p:Q.random()<p; w=lambda n=1:' '.join(c(W) for _ in range(n))
K={'type':'keyword'}
P={'id':{'type':'long'},'n':{'type':'integer'},'f':{'type':'double'},'hf':{'type':'float'},'k':K,'tag':K,'m':{'type':'long'},'d':{'type':'date'},'dn':{'type':'date_nanos'},'day':{'type':'date','format':'yyyy/MM/dd||epoch_millis'},'ok':{'type':'boolean'},'u':{'type':'unsigned_long'},'s':{'type':'scaled_float','scaling_factor':100},'t':{'type':'text'},'fl':{'type':'flattened'},
   'items':{'type':'nested','properties':{'sku':K,'qty':{'type':'long'},'price':{'type':'double'},'when':{'type':'date'},'on':{'type':'boolean'}}}}
def doc(i,ids):
    day=lambda:f'2024-{Q.randint(1,5):02}-{Q.randint(1,28):02}'
    d={'id':ids[i],'n':Q.randint(-9,30),'f':round(Q.uniform(-20,100),2),'hf':c([.5,1.1,2.25,7.7]),'k':c('ant bee cat dog eel fox gnu hen'.split()),'tag':Q.sample(['a','b','c','red fox','Zed'],Q.randint(1,3)),'m':[Q.randint(0,9) for _ in range(Q.randint(1,3))],'d':f'{day()}T{Q.randint(0,23):02}:{Q.randint(0,59):02}:{Q.randint(0,59):02}Z','dn':f'{day()}T01:02:03.{Q.randint(0,999999999):09}Z','day':day().replace('-','/'),'ok':maybe(.4),'u':c([Q.randint(0,9),Q.randint(2**62,2**64-1)]),'s':round(Q.uniform(0,9),2),'t':w(Q.randint(1,9)),'fl':{'x':c(['p','q','r'])},
       'items':[{'sku':c('xyzv'),'qty':Q.randint(1,9),'price':round(Q.uniform(1,50),2),'when':day(),'on':maybe(.5)} for _ in range(Q.randint(0,3))]}
    for k in list(d):
        if k!='id' and maybe(.08): d.pop(k)
    return d
class Counting(Diff):
    def setup(s,mapping,docs,settings=None):
        s.names=['s'] if MODE!='several' else ['s','s2']
        s.path='/s/_search' if MODE!='several' else '/s,s2/_search'
        for i in s.names:
            p=dict(P)
            if i=='s2': p.update(n={'type':'double'},d={'type':'date','format':'yyyy-MM-dd HH:mm||strict_date_optional_time'},m={'type':'short'},hf={'type':'half_float'}); p.pop('s')
            ids=Q.sample(range(100000) if i=='s' else range(100000,200000),400); n=Q.randint(60,300)
            s.both('DELETE','/'+i,quiet=True); s.both('PUT','/'+i,{'mappings':{'properties':p},'settings':{'number_of_replicas':0,'number_of_shards':1}})
            docs=[doc(j,ids) for j in range(n)]
            if i=='s2': docs=[{k:v for k,v in d.items() if k!='s'} for d in docs]
            s.both('POST',f'/{i}/_bulk?refresh=true',''.join(json.dumps({'index':{'_id':str(j)}})+'\n'+json.dumps(d)+'\n' for j,d in enumerate(docs)),ct='application/x-ndjson')
S=MODE=='several'
NUM=['n','f','hf','m','id','s'] if not S else ['n','f','m','id']
DATE=['d','dn','day'] if not S else ['dn','day']
WORD=['k','tag','k','tag','fl.x']; NEST_NUM=['items.qty','items.price']
def leaf(): return c([lambda:{'match':{'t':w(2)}},lambda:{'match_all':{}},lambda:{'term':{'k':c(['ant','bee','cat'])}},lambda:{'terms':{'tag':['a','Zed']}},lambda:{'range':{'n':{'gte':Q.randint(-9,25)}}},lambda:{'term':{'ok':maybe(.5)}},lambda:{'exists':{'field':c(['n','k','items','ok'])}},lambda:{'range':{'d':{'gte':'2024-02-11'}}},lambda:{'nested':{'path':'items','query':{'term':{'items.sku':'x'}}}},lambda:{'match_none':{}} if maybe(.2) else {'term':{'k':'nope'}}])()
def tz(): return c(['Europe/Amsterdam','-05:00','+05:30','America/New_York','Asia/Kolkata','UTC','Australia/Lord_Howe'])
def metric(nest=False):
    num=c(NEST_NUM if nest else NUM+['ok']+DATE); any_=c(['items.sku']+NEST_NUM+['items.when','items.on'] if nest else NUM+DATE+WORD+['ok'])
    pure=c(NEST_NUM if nest else NUM)
    fmt=lambda f:{'format':c(['0.00','#,##0.0','0.#','00.000'])} if maybe(.15) and f not in DATE+['ok','items.when','items.on'] else {}
    miss=lambda f:{'missing':c([0,3,7])} if maybe(.12) and f in NUM else {}
    return c([lambda:{c(['avg','min','max','sum','stats','value_count']):{'field':num,**fmt(num),**miss(num)}},
        lambda:{'extended_stats':{'field':pure,**({'sigma':c([1,3])} if maybe(.3) else {}),**fmt(pure)}},
        lambda:{'cardinality':{'field':any_}},lambda:{'value_count':{'field':any_}},
        lambda:{'percentiles':{'field':num,**({'percents':c([[50],[10,90],[0,99.9,100]])} if maybe(.4) else {}),**({'keyed':False} if maybe(.3) else {})}},
        lambda:{'percentile_ranks':{'field':pure,'values':c([[0],[5,10],[3.5,2,50]]),**({'keyed':False} if maybe(.3) else {})}},
        lambda:{'median_absolute_deviation':{'field':pure}},lambda:{'boxplot':{'field':pure}},
        lambda:{'weighted_avg':{'value':{'field':pure if pure!='m' else 'n',**({'missing':2} if maybe(.3) else {})},'weight':{'field':c(['items.qty'] if nest else ['id','n']),**({'missing':3} if maybe(.3) else {})}}},
        lambda:{'string_stats':{'field':'items.sku' if nest else c(['k','tag']),**({'show_distribution':True} if maybe(.4) else {})}},
        lambda:{'matrix_stats':{'fields':NEST_NUM if nest else ['n','f','id']}} if not S else {'avg':{'field':pure}},
        lambda:{'top_metrics':{'metrics':[{'field':x} for x in (['f','k','d','m'] if not S else ['f','k'])],'sort':{'id':c(['asc','desc'])},**({'size':Q.randint(1,5)} if maybe(.5) else {})}} if not nest else {'max':{'field':num}},
        lambda:{'top_hits':{**({'size':Q.randint(1,6)} if maybe(.7) else {}),**({'from':Q.randint(1,4)} if maybe(.2) else {}),**({'sort':[{c(['items.price','items.qty']) if nest else 'id':c(['asc','desc'])}]} if S or maybe(.7) else {}),'_source':c([False,['k','n','items.sku','items.qty'],True]),**({'track_scores':True} if maybe(.1) else {}),**({'docvalue_fields':['n']} if maybe(.1) and not nest else {}),**({'version':True} if maybe(.1) else {}),**({'highlight':{'fields':{'t':{}}}} if maybe(.1) and not nest else {})}}])()
def bucketing(nest,depth,parent):
    """An aggregation with buckets, the names of its numbers for pipelines, and whether it's over dates or numbers."""
    word=c(['items.sku'] if nest else WORD); num=c(NEST_NUM if nest else NUM); date=c(['items.when'] if nest else DATE)
    # (Of several indexes, Elasticsearch only knows the most common ones of each.)
    size=lambda:{**({'size':c([1,2,3,5,20,100])} if maybe(.6) else {}),**({'shard_size':5000} if S else {})}
    order=lambda:{'order':c([{'_key':'desc'},{'_key':'asc'},{'_count':'asc'},{'v':c(['asc','desc'])},[{'v':'desc'},{'_key':'asc'}],[{'_count':'desc'},{'_key':'desc'}]])} if maybe(.4) else {}
    def terms():
        f=c([word,word,num,date,'ok' if not nest else 'items.on'] if not S else [word,word,num])
        o={'field':f,**size(),**order()}
        if maybe(.1): o['min_doc_count']=c([0,2,5]) if f not in ('ok','items.on') else 2
        if maybe(.1) and f in WORD: o['missing']=c(['zz','none','ant'])
        if maybe(.12) and f in WORD+['items.sku']: o.update(c([{'include':'[a-e].*'},{'exclude':['ant','a','x']},{'include':['bee','cat','b','y'],'exclude':'c.*'},{'exclude':'.*[tz]'}]))
        if maybe(.08) and f in WORD+['m','id']: o['include']={'partition':0,'num_partitions':2}
        return {'terms':o}
    def hist():
        o={'field':num,'interval':c([1,2.5,5,7]) if num!='id' else 20000,**({'offset':c([1,.5])} if maybe(.2) else {}),**({'min_doc_count':c([0,1,2])} if maybe(.3) else {}),**({'keyed':True} if maybe(.1) else {}),**order()}
        if maybe(.12): o['extended_bounds']={'min':-20,'max':45}
        elif maybe(.12): o['hard_bounds']={'min':0,'max':20}
        if maybe(.06) and num in NUM: o['missing']=3
        return {'histogram':o}
    def dates():
        o={'field':date,**c([{'calendar_interval':c(['month','week','day','quarter','year','1M'])},{'fixed_interval':c(['5d','36h','30d'])}]),**({'time_zone':tz()} if maybe(.3) else {}),**({'offset':c(['+6h','-1d'])} if maybe(.1) else {}),**({'format':c(['yyyy-MM-dd','yyyy-MM-dd HH:mm XXX','epoch_second'])} if maybe(.2) else {}),**({'min_doc_count':c([0,1])} if maybe(.3) else {}),**({'keyed':True} if maybe(.1) else {}),**order()}
        return {'date_histogram':o}
    def comp():
        s=[]
        for i in range(Q.randint(1,3)):
            o=c([lambda:{'terms':{'field':c([word,num])}},lambda:{'terms':{'field':date}},lambda:{'histogram':{'field':num,'interval':c([2,5,.5]) if num!='id' else 5000}},lambda:{'date_histogram':{'field':date,**c([{'calendar_interval':c(['month','week'])},{'fixed_interval':'10d'}]),**({'time_zone':tz()} if maybe(.3) else {}),**({'format':'yyyy-MM-dd'} if maybe(.3) else {})}}])()
            b=next(iter(o.values()))
            if maybe(.3): b['order']=c(['asc','desc'])
            if maybe(.3): b['missing_bucket']=True; maybe(.5) and b.update(missing_order=c(['first','last','default']))
            s.append({'xyz'[i]:o})
        o={'sources':s,**size()}; o.pop('shard_size',0)
        return {'composite':o}
    kinds=[terms]*4+[hist]*3+[dates]*3+[lambda:{'range':{'field':num,'ranges':c([[{'to':5},{'from':5,'to':10},{'from':10}],[{'from':0,'to':20},{'from':10,'to':30,'key':'mid'}]]),**({'keyed':True} if maybe(.3) else {})}},
        lambda:{'date_range':{'field':date,'ranges':[{'to':'2024/02/10' if date=='day' else '2024-02-10'},{'from':'2024/02/01||/M' if date=='day' else '2024-02-10||/M','key':'late'}],**({'time_zone':tz()} if maybe(.2) else {}),**({'keyed':True} if maybe(.2) else {})}},
        lambda:{'filters':{'filters':c([{'p':leaf(),'q':leaf()},[leaf(),leaf()]]) if not nest else {'p':{'term':{'items.sku':'x'}},'q':{'range':{'items.qty':{'gt':4}}}},**({'other_bucket':True} if maybe(.3) else {})}},
        lambda:{'filter':leaf() if not nest else {'range':{'items.price':{'lt':20}}}},lambda:{'missing':{'field':c([word,num,date])}},
        lambda:{'adjacency_matrix':{'filters':{'p':leaf(),'q':leaf(),'r':leaf()}}} if not nest else {'filter':{'term':{'items.sku':'y'}}},
        lambda:{'rare_terms':{'field':c([word,'m' if not nest else 'items.qty']),'max_doc_count':c([1,2,20])}},
        lambda:{'multi_terms':{'terms':[{'field':word},{'field':c(['ok','n','m','d'] if not nest else ['items.qty','items.on'])}] if not S else [{'field':word},{'field':'k' if not nest else 'items.on'}],**size(),**order()}},
        lambda:{'significant_terms':{'field':c([word,'m' if not nest else 'items.qty']),'size':100,**({'min_doc_count':c([1,2])} if maybe(.6) else {}),**c([{},{},{'chi_square':{}},{'gnd':{}},{'percentage':{}},{'mutual_information':{'include_negatives':True}}])}} if not S else terms(),
        lambda:{'auto_date_histogram':{'field':date,'buckets':c([1,3,5,10,40]),**({'time_zone':tz()} if maybe(.2) else {}),**({'minimum_interval':c(['day','month'])} if maybe(.1) else {})}}]
    if not nest: kinds+=[lambda:{'nested':{'path':'items'}}]*3
    else: kinds+=[lambda:{'reverse_nested':{}}]
    if not parent: kinds+=[comp]*3+[lambda:{'global':{}}]
    if parent in ('nested','filter') and not S: kinds+=[comp]
    if not nest and not S: kinds+=[lambda:{'sampler':{'shard_size':c([5,20,1000])}},lambda:{'diversified_sampler':{'shard_size':c([5,20]),'field':c(['k','n']),**({'max_docs_per_value':2} if maybe(.4) else {})}}]
    a=c(kinds)(); kind=next(iter(a))
    if kind in ('nested','global','filter','missing','reverse_nested','sampler','diversified_sampler') or maybe(.75) or '"v"' in json.dumps(a): a['aggs']=subs(nest if kind not in('nested','reverse_nested') else kind=='nested',depth-1,kind,a[kind])
    return a
PURE=['avg','min','max','sum','value_count','cardinality','median_absolute_deviation','weighted_avg']
def subs(nest,depth,parent,body):
    out={'v':{c(['avg','max','sum','min']):{'field':c(NEST_NUM if nest else ['f','id','n'])}}}
    for i in range(Q.choice([0,0,1,1,2])):
        out['ab'[i]]=metric(nest) if depth<1 or maybe(.6) else bucketing(nest,depth,parent)
    hist=parent in('histogram','date_histogram','auto_date_histogram') and not body.get('min_doc_count')
    multi=hist or parent in('terms','histogram','date_histogram','range','multi_terms','composite','date_range')
    path=lambda:c(['v','v','_count'])
    gap=lambda:{'gap_policy':c(['skip','insert_zeros','keep_values'])} if maybe(.3) else {}
    if hist and maybe(.4): out['p']=c([lambda:{'derivative':{'buckets_path':path(),**gap(),**({'unit':'day'} if parent=='date_histogram' and maybe(.3) else {})}},lambda:{'cumulative_sum':{'buckets_path':path(),**({'format':'0.00'} if maybe(.2) else {})}},lambda:{'serial_diff':{'buckets_path':path(),'lag':c([1,2,3]),**gap()}}])()
    if multi and maybe(.12): out['r']={'normalize':{'buckets_path':path(),'method':c(['percent_of_sum','rescale_0_1','rescale_0_100','mean','z-score','softmax'])}}
    if multi and maybe(.25): out['o']={'bucket_sort':{**({'sort':c([['v'],[{'v':{'order':'desc'}}],[{'_count':{'order':'desc'}},'v'],[{'p':{'order':'asc'}},'v'] if 'p' in out else ['v']])} if maybe(.8) else {}),**({'size':c([1,3,10])} if maybe(.7) else {'from':1}),**gap()}}
    if out.get('p',{}).get('derivative') and maybe(.3): out['pp']={'derivative':{'buckets_path':'p'}}
    return out
def beside(name,a):
    kind=next(iter(a)); has=a.get('aggs',{}); inner=['_count']+(['v'] if 'v' in has else [])+(['p'] if 'p' in has else [])
    if kind not in('terms','histogram','date_histogram','range','date_range','filters','multi_terms','auto_date_histogram'): return {}
    path=f'{name}>{c(inner)}'; gap={'gap_policy':c(['skip','insert_zeros','keep_values'])} if maybe(.3) else {}
    return {name+'_p':c([lambda:{c(['avg_bucket','sum_bucket','min_bucket','max_bucket','stats_bucket','extended_stats_bucket','percentiles_bucket']):{'buckets_path':path,**gap,**({'format':'0.0'} if maybe(.2) else {})}}])()}
def body():
    b={'size':0,'aggs':{}}
    if maybe(.6): b['query']=leaf() if maybe(.7) else {'bool':{'should':[leaf(),leaf()]}}
    for i in range(Q.choice([1,1,2])):
        n='xy'[i]; a=metric() if maybe(.15) else bucketing(False,2,''); b['aggs'][n]=a
        if maybe(.35): b['aggs'].update(beside(n,a))
    # (It puts buckets together after it has chosen their hits, so equal ones come in another order.)
    # (And a histogram in there that isn't in the order of its keys comes apart.)
    if 'auto_date_histogram' in json.dumps(b) and any(x in json.dumps(b) for x in('"top_hits"','"order"','"matrix_stats"','sampler"')): return body()
    if muddled(b['aggs'],False): return body()
    return b
def muddled(aggs,inside):
    """What's in the buckets of `rare_terms` is that of other buckets, when it's inside other buckets itself. And what's in
    those of `adjacency_matrix` misses some of their records."""
    for a in aggs.values():
        kind=next(iter(a)); single=kind in('nested','reverse_nested','filter','global','missing','sampler','diversified_sampler')
        if kind in('rare_terms','adjacency_matrix') and inside and 'aggs' in a or muddled(a.get('aggs',{}),inside or not single): return True
def tidy(v):
    """Without what Elasticsearch makes up, and with values that stand out as much as others in the order of their names."""
    if isinstance(v,list): return [tidy(x) for x in v]
    if not isinstance(v,dict): return v
    v={k:tidy(x) for k,x in v.items() if k!='seed' and (k!='doc_count_error_upper_bound' or not S)}
    if 'bg_count' in v and isinstance(v.get('buckets'),list): v['buckets'].sort(key=lambda b:(-round(b.get('score',0),9),str(b['key'])))
    return v
D=Counting()
def reason(r):
    e=r[1]['error']; e=(e.get('failed_shards') or [{'reason':e}])[0]['reason']; x=e.get('caused_by') or r[1]['error'].get('caused_by') or {}
    return f"{e['type']}: {e['reason']} | {x.get('reason') or ''}"[:330]
errors={}
for _ in range(N):
    b=body(); D.n+=1; path=D.path+('?typed_keys' if maybe(.15) else '')
    a,s=call(ES,'POST',path,b),call(D.sp,'POST',path,b)
    if a[0]==200 and s[0]==200:
        x,y=[{'t':r[1]['hits']['total'],'a':tidy(r[1].get('aggregations')),'f':len(r[1]['_shards'].get('failures',[]))} for r in (a,s)]
        if D.close(x,y): continue
        D.bad+=1; print('DIFF',D.bad,json.dumps(b))
        def find(p,q,at=''):
            if isinstance(p,dict) and isinstance(q,dict) and p.keys()==q.keys():
                for k in p:
                    if not D.close(p[k],q[k]): return find(p[k],q[k],f'{at}/{k}')
            if isinstance(p,list) and isinstance(q,list) and len(p)==len(q):
                for i,(m,n) in enumerate(zip(p,q)):
                    if not D.close(m,n): return find(m,n,f'{at}/{i}')
            return at,p,q
        at,p,q=find(x,y); print('    at',at,'\n    es   ',json.dumps(p)[:500],'\n    speir',json.dumps(q)[:500]); continue
    if a[0]!=200 and s[0]!=200: errors.setdefault((reason(a)[:90],reason(s)[:90]),[0,b])[0]+=1; continue
    if 'Speir doesn' in str(s[1]): D.refused+=1; print('refused',s[1]['error']['reason'][:200]); continue
    if a[0]==500 and any(x in reason(a) for x in('null','array_index_out_of_bounds','out of bounds for length')): continue # It crashes on some gaps.
    D.bad+=1; print('STATUS',json.dumps(b),'\n    es',a[0],reason(a) if a[0]!=200 else '','\n    speir',s[0],reason(s) if s[0]!=200 else '')
for (x,y),(n,b) in errors.items(): print(f'both refuse {n}x\n    es    {x}\n    speir {y}\n    {json.dumps(b)[:300] if x[:20]!=y[:20] else ""}')
D.done()
if MODE=='several': call(ES,'DELETE','/s2')
