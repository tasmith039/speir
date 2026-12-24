"""completion suggester. MODE one: one segment, everything asked for; many: a segment per record, any size"""
import sys
SEED,N,MODE=int(sys.argv[1]),int(sys.argv[2]),sys.argv[3]
import common; from common import *
Q=random.Random(SEED); c=Q.choice
V=['red','fox','foxes','the','of','redder','rédo','box','2nd','bo','a','fo x','日本','reed',"fox's",'Red','FOX','é','ox']
def text(): return c(['',' ','']) + c([' ',' ','  ','-',', ']).join(c(V) for _ in range(Q.randint(1,4))) + c(['','','',' ','!',' the'])
def inp(): 
    k=Q.random()
    if k<.5: return text()
    o={'input':text() if Q.random()<.5 else [text() for _ in range(Q.randint(0,3))]}
    if Q.random()<.8: o['weight']=c([0,1,2,3,5,'7',100,2147483647,Q.randint(0,10**6)])
    return o
def val(): return inp() if Q.random()<.6 else [inp() for _ in range(Q.randint(0,3))]
F={'s':{},'st':{'analyzer':'standard'},'en':{'analyzer':'english'},'ns':{'preserve_separators':False},'np':{'analyzer':'english','preserve_position_increments':False},'nn':{'analyzer':'english','preserve_position_increments':False,'preserve_separators':False},'es':{'analyzer':'english','preserve_separators':False},'w':{'analyzer':'whitespace','search_analyzer':'standard'},'k':{'analyzer':'keyword'},'l':{'max_input_length':6},'sp':{'analyzer':'stop'}}
def typo(s):
    for _ in range(c([0,1,1,2])):
        i=Q.randrange(len(s)+1); k=Q.random()
        s=s[:i]+c('redfoxb é')+s[i:] if k<.3 else s[:i]+s[i+1:] if k<.6 else s[:i]+s[i:i+2][::-1]+s[i+2:] if k<.8 else s[:i]+c('redfoxb ')+s[i+1:]
    return s
def one(fields):
    f=c(fields); o={'field':f,'size':c([1,2,3,5,10,30,1000]) if MODE=='many' else 5000}
    if Q.random()<.25: o['skip_duplicates']=True
    if Q.random()<.1: o['analyzer']=c(['standard','english','keyword'])
    k=Q.random(); t=text(); t=t[:Q.randint(1,len(t))]
    if k<.35: return {'prefix':t,'completion':o}
    if k<.5: return {'regex':c(['r.*','re.','.*x','r[ae]d','(red|fox).?b','.','fox.+','r..d','[^r]o','re?d','fo{1,2}x','.*','red@x','x?','"red"','r.{1,3}f']),'completion':o}
    z={}
    if Q.random()<.4: z['fuzziness']=c([0,1,2,'AUTO','AUTO:4,5','AUTO:5,9'])
    if Q.random()<.3: z['prefix_length']=c([0,1,2,4])
    if Q.random()<.3: z['min_length']=c([0,1,2,5])
    if Q.random()<.3: z['transpositions']=c([True,False])
    if Q.random()<.3: z['unicode_aware']=c([True,False])
    o['fuzzy']=z or True
    return {'prefix':typo(t),'completion':o}
if __name__=='__main__':
    n=120 if MODE=='many' else 300
    docs=[{**{f:val() for f in F if Q.random()<.8},'t':[text() for _ in range(Q.randint(0,2))]} for _ in range(n)]
    if MODE=='many':
        # Different weights, so that nothing depends on which of two equals comes first.
        k=iter(range(1,10**6)); 
        for d in docs:
            for f in F:
                if f in d: d[f]=[{'input':(x if isinstance(x,str) else x.get('input',[])),'weight':next(k)*7919%1000003} for x in (d[f] if isinstance(d[f],list) else [d[f]])][:1]; d[f]=[{**x,'input':x['input'] if isinstance(x['input'],str) else x['input'][:1]} for x in d[f]]
    if MODE=='equal':
        for d in docs:
            for f in F:
                for x in (d.get(f) if isinstance(d.get(f),list) else [d.get(f)]):
                    if isinstance(x,dict): x.pop('weight',None)
    props={**{f:{'type':'completion',**o} for f,o in F.items()},'t':{'type':'text','fields':{'c':{'type':'completion'}}}}
    d=Diff({'properties':props},docs if MODE!='many' else [])
    if MODE=='many':
        call(ES,'DELETE','/s'); call(ES,'PUT','/s',{'mappings':{'properties':props},'settings':{'number_of_replicas':0,'merge.policy.segments_per_tier':100,'merge.policy.max_merge_at_once':100,'merge.policy.floor_segment':'2b','refresh_interval':-1}})
        for i,x in enumerate(docs): d.both('PUT',f'/s/_doc/{i}?refresh=true',x)
    for i in range(0,n,9): d.both('DELETE',f'/s/_doc/{i}?refresh=true')
    r=call(ES,'POST','/s/_search',{'size':1000,'fields':['*']})[1]; e=call(d.sp,'POST','/s/_search',{'size':1000,'fields':['*']})[1]
    for a,b in zip(*[sorted(x['hits']['hits'],key=lambda h:int(h['_id'])) for x in (r,e)]):
        if a!=b: print('HIT',json.dumps(a)[:600],'\n',json.dumps(b)[:600]); break
    for f in [*F,'t.c']: d.search({'query':{'exists':{'field':f}},'sort':[{'_id':'asc'}] if 0 else []}) if 0 else None
    for _ in range(N):
        b={'suggest':{'a':one([*F,'t.c'] if MODE!='many' else [*F])},'_source':False}; d.n+=1
        x,y=call(ES,'POST','/s/_search',b),call(d.sp,'POST','/s/_search',b)
        if x[0]!=y[0]: 
            if 'Speir' in json.dumps(y[1]): d.refused+=1
            else: d.bad+=1; print('STATUS',json.dumps(b),x[0],y[0],json.dumps((x if x[0]>299 else y)[1]['error']['root_cause'])[:300])
            continue
        if x[0]>299: continue
        x,y=[[(o['text'],o['_id'],o['_score']) for o in r[1]['suggest']['a'][0]['options']] for r in (x,y)]
        if x==y: continue
        d.bad+=1; i=next((i for i,(p,q) in enumerate(zip(x,y)) if p!=q),min(len(x),len(y)))
        print('DIFF',json.dumps(b['suggest']['a'],ensure_ascii=False),len(x),len(y),'at',i,'\n    es',x[i:i+3],'\n    sp',y[i:i+3],'\n    only es',[o for o in x if o not in y][:3],'only sp',[o for o in y if o not in x][:3])
    d.done()
