#!/usr/bin/env python3
"""Vectors, weights and ranks: `knn` beside a query and in one, on records and on nested objects, with filters, retrievers
inside each other, and what records show of them.

    tests/fuzzers/vectors.py 1 500           seed, and how many requests

Fields that Elasticsearch keeps in fewer bits aren't here, as their scores are estimates there.
"""
from common import *
SEED,N=int(sys.argv[1]),int(sys.argv[2])
Q=random.Random(SEED); c=Q.choice; maybe=lambda p:Q.random()<p
def dense(like,dims=5,way='flat',**o): return {'type':'dense_vector','dims':dims,'similarity':like,'index_options':{'type':way},**o}
F={'c':dense('cosine'),'cg':dense('cosine',way='hnsw'),'l':dense('l2_norm'),'lg':dense('l2_norm',19,'hnsw'),'d':dense('dot_product',8),'m':dense('max_inner_product'),'mg':dense('max_inner_product',way='hnsw'),
   'b':dense('cosine',element_type='byte'),'bl':dense('l2_norm',9,element_type='byte'),'bm':dense('max_inner_product',element_type='byte'),'bd':dense('dot_product',way='hnsw',element_type='byte'),'x':dense('l2_norm',64,element_type='bit'),
   'h':dense('cosine',element_type='bfloat16'),'hl':dense('l2_norm',way='hnsw',element_type='bfloat16'),'hm':dense('max_inner_product',element_type='bfloat16'),'raw':{'type':'dense_vector','dims':4,'index':False},'rawb':{'type':'dense_vector','dims':4,'element_type':'byte','index':False}}
P={'t':{'type':'text'},'k':{'type':'keyword'},'n':{'type':'integer'},**F,'s':{'type':'sparse_vector'},'r':{'type':'rank_feature'},'low':{'type':'rank_feature','positive_score_impact':False},'rs':{'type':'rank_features'},
   'p':{'type':'nested','properties':{'v':dense('l2_norm',3),'g':dense('cosine',4,'hnsw'),'k':{'type':'keyword'},'n':{'type':'integer'},'t':{'type':'text'}}}}
NESTED={'p.v':P['p']['properties']['v'],'p.g':P['p']['properties']['g']}
NAMES=[] # Each only once: when two queries have the same, only one of them counts.
TOPICS=['news','food','art','sea']
def numbers(f,wide=None):
    """A vector for a field, of numbers that are rarely as far from another one as from a third."""
    d=f['dims']; e=f.get('element_type','float'); w=wide or c([1,1,4])
    if e=='byte': return [Q.randint(-128,127) for _ in range(d)]
    if e=='bit': return [Q.randint(-128,127) for _ in range(d//8)]
    v=[round(Q.uniform(-w,w),c([2,4,7])) for _ in range(d)]
    if not any(v): v[0]=.5
    if f.get('similarity')=='dot_product': s=math.sqrt(sum(x*x for x in v)); v=[x/s for x in v]
    return v
def weights(): return {t:round(Q.uniform(.01,9),c([1,3])) for t in Q.sample(TOPICS+['red','fox','a.b'],Q.randint(1,5))}
def record(i):
    d={'t':words(1,8),'k':c('abcd'),'n':i,**{k:numbers(f) for k,f in F.items()},'s':weights(),'r':c([Q.randint(1,900),round(Q.uniform(.01,9),3)]),'low':round(Q.uniform(.1,99),3),'rs':{t:Q.randint(1,99) for t in Q.sample(TOPICS,Q.randint(1,4))},
       'p':[{'v':numbers(NESTED['p.v']),'g':numbers(NESTED['p.g']),'k':c('ab'),'n':Q.randint(0,9),'t':words(1,3)} for _ in range(Q.randint(0,4))]}
    for k in Q.sample(list(d),c([0,0,1,6])): d.pop(k)
    for o in d.get('p',[]):
        if maybe(.1): o.pop(c(list(o)))
    return d
DOCS=[record(i) for i in range(300)]
class Loose(Diff):
    # Two vectors that point in opposite directions score next to nothing, and Elasticsearch adds up decimals of 32 bits.
    def close(s,a,b): return abs(a-b)<=max(3e-6*abs(a),1e-6) if isinstance(a,float) and isinstance(b,(int,float)) else super().close(a,b)
D=Loose({'properties':P},DOCS)
# Every other seed, some change and some go. Which of two that score the same comes first is something else then, so those have
# all of the records in their answers. What Elasticsearch counts for words has the old ones in it until they're cleaned up.
CHANGED=SEED%2==0
if CHANGED:
    for i in Q.sample(range(300),40):
        f=c(list(F)); D.both('POST',f'/s/_update/{i}',{'doc':c([{'k':'d'},{f:numbers(F[f])},{f:None}])}) if maybe(.7) else D.both('DELETE',f'/s/_doc/{i}')
    D.both('POST','/s/_refresh'); call(ES,'POST','/s/_forcemerge?max_num_segments=1'); call(ES,'POST','/s/_refresh')

def simple(at=''):
    """A condition on the record, or on its nested objects."""
    if at: return c([lambda:{'term':{'p.k':c('ab')}},lambda:{'range':{'p.n':{c(['gte','lt']):Q.randint(1,8)}}},lambda:{'exists':{'field':c(['p.v','p.k','p.g'])}}])()
    return c([lambda:{'term':{'k':c('abcd')}},lambda:{'range':{'n':{c(['gte','lt']):Q.randint(20,280)}}},lambda:{'match':{'t':words(1,2)}},lambda:{'exists':{'field':c([*F,'s','r','p.v'])}},lambda:{'terms':{'k':Q.sample('abcd',2)}}])()
def both(at):
    # Among conditions on objects, [exists] for a field of the record is false there, whatever the record has.
    while 'exists' in (s:=simple(at if maybe(.6) else '')) and at and not s['exists']['field'].startswith('p.'): pass
    return s
def filters(at=''):
    one=lambda:both(at) if maybe(.7) else {'bool':{c(['must','filter','should','must_not']):[both(at) for _ in range(Q.randint(1,2))],**({'must_not':[both(at)]} if maybe(.3) else {})}}
    return one() if maybe(.5) else [one() for _ in range(Q.randint(1,3))]
def knn(form,names=None):
    f=c(names or [*F]*2+[*NESTED]); d=F.get(f) or NESTED[f]; at='p' if f in NESTED else ''
    o={'field':f,'query_vector':numbers(d)}
    if maybe(.95): o['k']=c([1,3,10,40,150])
    # Which of those that are as near is left out is something else once some have changed.
    if CHANGED and f=='x' and form!='query': o['k']=1000
    o['num_candidates']=1000 if o.get('k')==1000 or at else c([400,1000])
    if maybe(.45): o['filter']=filters(at)
    # Elasticsearch's way of finding the nearest of many objects misses some when a condition leaves out nearer ones of the same record.
    if f=='p.g' and 'filter' in o: o['k']=c([1,3,10])
    if maybe(.15): o['similarity']={'cosine':Q.uniform(-.5,.9),'dot_product':Q.uniform(-.5,.9),'l2_norm':Q.uniform(1,9),'max_inner_product':Q.uniform(-3,9)}[d.get('similarity') or 'cosine'] if not d.get('element_type') else c([1,20,5000])
    if form!='retriever' and maybe(.3): o['boost']=round(Q.uniform(.1,5),2)
    if maybe(.2) and not (form=='query' and at): NAMES.append(f'x{len(NAMES)}'); o['_name']=NAMES[-1]
    if form=='beside' and at and maybe(.4): o['inner_hits']={'_source':False,'size':c([1,3,10]),**({'fields':['p.k']} if maybe(.3) else {})}
    return o
def ranks():
    f=c(['r','rs.news','rs.art','rs.sea','low']); how=c([{},{'saturation':{}},{'saturation':{'pivot':Q.uniform(.5,300)}},{'sigmoid':{'pivot':Q.uniform(.5,300),'exponent':round(Q.uniform(.51,1),2)}}]+([{'log':{'scaling_factor':Q.uniform(1,9)}},{'linear':{}}] if f!='low' else []))
    return {'rank_feature':{'field':f,**how,**({'boost':round(Q.uniform(.1,9),2)} if maybe(.4) else {})}}
def query(depth=2,at='',alone=True):
    if at:
        f=c([*NESTED])
        # Of a flat field only the nearest object of a record counts. Beside other conditions, Elasticsearch may take the nearest
        # of only the last few, depending on where those are.
        if maybe(.35): return {'knn':knn('query',[*NESTED] if alone else ['p.g'])}
        if maybe(.3): return {'dense_vector':{'field':f,'query_vector':numbers(NESTED[f])}}
        if depth and maybe(.3): return {'bool':{c(['must','should']):[query(depth-1,at,False) for _ in range(2)],**({c(['filter','must_not']):[simple(at)]} if maybe(.4) else {})}}
        return simple(at)
    if depth and maybe(.35):
        b={k:[query(depth-1) for _ in range(Q.randint(1,2))] for k in Q.sample(['must','should','filter','must_not'],Q.randint(1,2))}
        if {'match_all':{}} in b.get('must_not',[]): b['must_not']=[simple()] # Nothing matches, and then nothing has a name.
        return {'bool':b}
    if depth and maybe(.15): return c([lambda:{'constant_score':{'filter':query(depth-1),'boost':2}},lambda:{'dis_max':{'queries':[query(depth-1) for _ in range(2)],'tie_breaker':.3}},lambda:{'function_score':{'query':query(depth-1),'functions':[{'filter':query(0),'weight':3}]}},lambda:{'boosting':{'positive':query(depth-1),'negative':query(0),'negative_boost':.4}}])()
    f=c([*F])
    def by():
        d=F[f]; o={'field':f,'query_vector':numbers(d)}
        if not d.get('element_type') and maybe(.3) or d.get('index') is False and 'element_type' not in d: o['similarity_function']=c(['cosine','l2_norm','max_inner_product'])
        return {'dense_vector':{**o,**({'boost':2.5} if maybe(.3) else {})}}
    return c([lambda:{'knn':knn('query',[*F])}]*4+[by]*2+[lambda:{'sparse_vector':{'field':'s','query_vector':weights(),**({'boost':3} if maybe(.3) else {})}}]*2+[ranks]*2+[lambda:{'nested':{'path':'p','query':query(depth,'p'),'score_mode':c(['avg','sum','max','min','none']),**({'inner_hits':{'_source':False,'size':9}} if maybe(.3) else {})}}]*3+[simple]*3+[lambda:{'match_all':{}},lambda:{'term':{'s':c(TOPICS)}}])()
def retriever(depth=2):
    k=c(['standard','knn','rescorer','pinned']) if depth else c(['standard','knn'])
    f={'filter':filters()} if maybe(.25) else {}
    if k=='knn': return {'knn':{**knn('retriever',[*F]),'k':c([3,10,40])}}
    if k=='standard': return {'standard':{**({'query':query(1)} if maybe(.95) else {}),**f,**({'min_score':round(Q.uniform(.1,1.5),2)} if maybe(.1) else {}),**({'_name':'z'} if depth and maybe(.1) else {})}} # (Two levels down, Elasticsearch gives a name to all that's in a list.)
    if k=='rescorer': return {'rescorer':{'retriever':retriever(depth-1),'rescore':{'window_size':c([10,30,100]),'query':{'rescore_query':query(1),'query_weight':c([1,.5]),'rescore_query_weight':c([1,2]),'score_mode':c(['total','max','multiply'])}},**f}}
    ids=[str(i) for i in Q.sample(range(320),Q.randint(1,4))]
    return {'pinned':{**({'ids':ids} if maybe(.6) else {'docs':[{'_index':'s','_id':i} for i in ids]}),'retriever':retriever(depth-1),'rank_window_size':c([20,100]),**f}}
def request():
    b={'size':1000 if CHANGED else c([1000]*3+[5,20])}
    how=Q.random()*(.85 if CHANGED else 1)
    if how<.35: b['knn']=[knn('beside') for _ in range(Q.randint(2,3))] if maybe(.25) else knn('beside')
    if how>.3 and how<.85 or how>=.35 and how<.4: b['query']=query()
    if how>=.85: b['retriever']=retriever(); b['size']=c([3,10])
    if maybe(.2): b['aggs']={'k':{'terms':{'field':'k'},'aggs':{'n':{'sum':{'field':'n'}}}},**({'f':{'filter':query(0)}} if maybe(.5) else {})}
    if maybe(.1): b['post_filter']=query(0)
    if 'retriever' not in b and not CHANGED:
        if maybe(.08): b['sort']=[{'n':c(['asc','desc'])}]; b['track_scores']=maybe(.5)
        elif maybe(.1): b['rescore']={'window_size':c([10,50]),'query':{'rescore_query':query(0),'rescore_query_weight':2}}
        elif maybe(.08): b['collapse']={'field':'k'}
    if maybe(.08):
        b['min_score']=round(Q.uniform(.1,2),2)
        # (Elasticsearch counts records below it for a filter that everything matches.)
        if 'match_all' in json.dumps(b.get('aggs')): b['aggs'].pop('f')
    # Speir refuses a name there together with these.
    if 'inner_hits' in json.dumps(b):
        for k in ('post_filter','rescore'):
            if '_name' in json.dumps(b.get(k)): b.pop(k)
    if maybe(.08) and not CHANGED: b['from']=c([1,5])
    return b
def shows():
    names=[*F,'k','rs','p','p.v','p.k','t']; some=lambda:Q.sample(names,Q.randint(1,3))
    src=c([lambda:True,lambda:some(),lambda:{'includes':some(),**({'excludes':some()} if maybe(.5) else {})},lambda:{'excludes':some()},lambda:{'exclude_vectors':maybe(.4)},lambda:{'exclude_vectors':maybe(.4),'includes':some()},lambda:c(['*','p.*','c*'])])()
    return {'query':{'terms':{'n':Q.sample(range(300),4)}},'sort':['n'],'_source':src,**({'fields':some()} if maybe(.5) else {}),**({'docvalue_fields':[c(['l','d','b','x','raw','k'])]} if maybe(.3) else {})}
def record_of(h):
    """Elasticsearch shows a sparse_vector's weights in fewer digits, and what's in a list of objects may come in another order."""
    s=h.get('_source')
    if isinstance(s,dict): s.pop('s',None)
    return h
for i in range(N):
    if maybe(.15):
        b=shows(); D.n+=1; a,s=call(ES,'POST','/s/_search',b),call(D.sp,'POST','/s/_search',b)
        if a[0]!=200 and s[0]!=200: continue
        x,y=[[record_of(h) for h in r[1]['hits']['hits']] if r[0]==200 else r[1] for r in (a,s)]
        def near(p,q): return math.isclose(p,q,rel_tol=2e-6,abs_tol=1e-6) if isinstance(p,(int,float)) and isinstance(q,(int,float)) else p.keys()==q.keys() and all(near(p[k],q[k]) for k in p) if isinstance(p,dict) and isinstance(q,dict) else len(p)==len(q) and all(map(near,p,q)) if isinstance(p,list) and isinstance(q,list) else p==q
        if near(x,y): continue
        D.bad+=1; print('SHOWN',json.dumps(b))
        for h,g in zip(x,y):
            for k in ('fields','_source'):
                p,q=h.get(k) or {},g.get(k) or {}
                for f in {**p,**q}:
                    if not near(p.get(f),q.get(f)): print('   ',h['_id'],k,f,'\n    es   ',json.dumps(p.get(f))[:300],'\n    speir',json.dumps(q.get(f))[:300])
        continue
    D.search(request())
D.done()
