"""function_score and boosting"""
from common import *
m=json.loads(json.dumps(MAP)); m['properties'].update({'dn':{'type':'date_nanos'},'l':{'type':'long'},'u':{'type':'unsigned_long'},'sf':{'type':'scaled_float','scaling_factor':100},'hf':{'type':'half_float'},'db':{'type':'double'}})
docs=json.loads(json.dumps(DOCS))
for i,x in enumerate(docs):
    x['l']=R.choice([5,[1,5],[2,9,3],0,[],2**40+i]); x['u']=R.choice([5,2**63+5]); x['sf']=R.choice([1.25,3,0.01]); x['hf']=R.choice([1.1,2]); x['db']=R.choice([1e10,1.1,123456789.5,1e-5,0.001]); x['dn']=f'2026-01-0{R.randint(1,9)}T00:00:00.00000000{R.randint(1,9)}Z'
d=Diff(m,docs)
def f(**kw): d.q({'function_score':kw})
T={'match':{'title':'red fox'}}
f(); f(query=T); f(query=T,weight=2); f(query=T,weight=2,boost_mode='replace'); f(functions=[]); f(functions=[],boost_mode='replace')
A={'filter':{'term':{'brand':'Acme'}},'weight':3}; B={'filter':{'match':{'title':'fox'}},'field_value_factor':{'field':'n','missing':2,'modifier':'log1p'}}; C={'gauss':{'day':{'origin':'2026-03-01','scale':'20d'}},'weight':1.5}; D={'filter':{'range':{'n':{'gte':10}}},'random_score':{'seed':3,'field':'n'}}
for sm in ['multiply','sum','avg','first','max','min','AVG',None]:
    for bm in ['multiply','replace','sum','avg','max','min',None]:
        for fs in [[A],[A,B],[A,B,C,D],[D,C],[{'weight':0},{'filter':{'term':{'brand':'Bolt'}},'weight':0}]]:
            f(query=T,functions=fs,**({'score_mode':sm} if sm else {}),**({'boost_mode':bm} if bm else {}))
f(query=T,functions=[A,B],max_boost=1.2); f(query=T,functions=[A,B],min_score=3); f(query=T,functions=[A,B],boost=2.5,boost_mode='sum'); f(query=T,functions=[A,B],boost=2.5,min_score=4)
for x in ['n','price','l','day','dn','ok','u','sf','hf','db','title','brand','zzz','parts.v','nd','fl']:
    for mod in ['none','log','log1p','log2p','ln','ln1p','ln2p','square','sqrt','reciprocal']: f(field_value_factor={'field':x,'missing':2,'modifier':mod,'factor':1.2})
    f(field_value_factor={'field':x}); f(random_score={'seed':7,'field':x}); f(random_score={'seed':7,'field':x},query=T)
    for g in ['gauss','exp','linear']:
        for mv in ['min','max','avg','sum','median']: f(**{g:{x:{'origin':3,'scale':2,'offset':0.5,'decay':0.3},'multi_value_mode':mv}})
    for g in ['gauss','exp','linear']: f(**{g:{x:{'origin':'2026-02-01','scale':'10d','offset':'36h'}}}); f(**{g:{x:{'origin':'2026-02-01||+1M','scale':'1.5h'}}})
for s in [0,-5,'abc',123456789012,-123456789012,1.5,True]: f(random_score={'seed':s,'field':'n'}); f(random_score={'seed':s}); f(random_score={'seed':s,'field':'_seq_no'})
f(functions=[{'filter':{'term':{'brand':'Acme'}},'weight':2,'_name':'x'}]); f(query={'match':{'title':{'query':'red','_name':'y'}}},weight=2,_name='z')
f(query=T,script_score={'script':'1'}); f(score_mode='wat',weight=1); f(query=T,nope=1); f(weight=-1); f(weight=1,exp={'n':{'origin':1,'scale':1}}); f(functions=[{'filter':T}]); f(functions=[{}])
F={'function_score':{'query':T,'functions':[A,B]}}; FM={'function_score':{'query':T,'functions':[A,B],'min_score':3}}
for q in [{'bool':{'filter':FM}},{'bool':{'must':[FM,{'match':{'body':'lamp'}}]}},{'bool':{'should':[F,{'match':{'body':'lamp'}}]}},{'bool':{'must_not':[FM]}},{'dis_max':{'queries':[F,FM]}},{'constant_score':{'filter':FM}},{'function_score':{'query':F,'field_value_factor':{'field':'n','missing':1}}},{'function_score':{'query':{'bool':{'filter':[T]}},'weight':5}},{'function_score':{'query':{'bool':{'filter':[T]}},'weight':5,'boost_mode':'sum'}}]: d.q(q); d.search({'query':q,'sort':['n']}); d.search({'query':q,'aggs':{'x':{'terms':{'field':'brand'}}}})
d.search({'aggs':{'x':{'filter':FM}}}); d.search({'query':T,'post_filter':FM})
P=lambda **k: d.q({'boosting':k})
N={'match':{'title':'fox'}}
P(positive=T,negative=N,negative_boost=0.5); P(positive=T,negative=N,negative_boost=0); P(positive=T,negative=N); P(positive=T,negative=N,negative_boost=-1); P(positive=T,negative_boost=1); P(negative=N,negative_boost=1); P(positive=T,negative=N,negative_boost=3,boost=2)
d.done()
