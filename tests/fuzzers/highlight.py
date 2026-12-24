"""highlight"""
import itertools,sys
import common as D
from common import *
R2=random.Random(int(sys.argv[1]) if len(sys.argv)>1 else 11)
N=int(sys.argv[2]) if len(sys.argv)>2 else 1500
PUN=['. ','. ','? ','! ',', ',' - ','... ','; ','.\n','\n\n','. "',') ',' (',': ','.','? ','; ']
def prose(n):
    out=''
    for _ in range(n):
        w=R2.choice(W+['Mr','e.g','3.5','naïve','日本','😀','U.S.A','<b>','a/b',"it's",'co-op','$5','100%'])
        if out=='' or out[-1] in '\n"(' or out.rstrip()[-1:] in '.?!': w=w.capitalize() if R2.random()<.85 else w
        out+=w+(R2.choice(PUN) if R2.random()<.16 else ' ')
    return out if R2.random()<.3 else out.strip()
MAPH={'properties':{'t':{'type':'text','fields':{'en':{'type':'text','analyzer':'english'},'raw':{'type':'keyword','ignore_above':40}}},'e':{'type':'text','analyzer':'english'},'k':{'type':'keyword'},'kn':{'type':'keyword','normalizer':'lowercase'},'l':{'type':'text'},'n':{'type':'integer'},'i':{'type':'integer'},'d':{'type':'date'},'o':{'properties':{'x':{'type':'text','copy_to':'c'}}},'c':{'type':'text'},'al':{'type':'alias','path':'t'},'ne':{'type':'nested','properties':{'k':{'type':'keyword'},'v':{'type':'integer'}}},'sp':{'type':'text','analyzer':'st'}}}
def hdoc(i):
    d={'i':i,'t':prose(R2.choice([3,8,30,60,150,400])),'e':prose(R2.choice([5,40,120])),'k':R2.choice([R2.choice(W),[R2.choice(W) for _ in range(3)],'red fox']),'kn':R2.choice(['Red','FOX','Lamp']),'l':[prose(R2.randint(1,25)) for _ in range(R2.randint(0,5))],'n':R2.randint(1,9),'d':'2026-01-0%d'%R2.randint(1,9),'o':[{'x':prose(R2.randint(1,20))} for _ in range(R2.randint(0,3))],'ne':[{'k':R2.choice(W),'v':R2.randint(1,3)} for _ in range(R2.randint(0,3))],'sp':prose(30)}
    if R2.random()<.1: d.pop(R2.choice(list(d)))
    return d
FT=['t','t.en','e','l','o.x','c','al','sp']
def w(): return R2.choice(W)
def leaf():
    f=R2.choice(FT+['t','t','t']); k=R2.randrange(17)
    if k<4: return {'match':{f:{'query':' '.join(w() for _ in range(R2.randint(1,4))),**R2.choice([{},{},{'operator':'and'},{'minimum_should_match':2},{'fuzziness':'AUTO'},{'fuzziness':1,'operator':'and'}])}}}
    if k==4: return {'term':{R2.choice(FT+['k','kn','t.raw']):w()}}
    if k==5: return {'terms':{R2.choice(FT+['k']):[w(),w()]}}
    if k==6: return {'match_phrase':{f:w()+' '+w()}}
    if k==7: return {'match_phrase':{f:{'query':' '.join(dict.fromkeys(w() for _ in range(R2.randint(2,3)))),'slop':R2.randint(1,6)}}}
    if k==8: return {'match_phrase_prefix':{f:w()+' '+w()[:R2.randint(1,3)]}}
    if k==9: return {'match_bool_prefix':{f:w()+' '+w()[:R2.randint(1,3)]}}
    if k==10: return {R2.choice(['prefix','wildcard']):{R2.choice([f,'k','kn']):w()[:2]+R2.choice(['','*'])}}
    if k==11: return {'regexp':{f:R2.choice(['re.*','f.x','[a-c].*','.*n'])}}
    if k==12: return {'fuzzy':{f:{'value':w()}}}
    if k==13: return {'range':{R2.choice([f,'k','n']):{'gte':R2.choice(['a','m','r']),'lt':R2.choice(['s','z'])}}} if R2.random()<.8 else {'range':{'n':{'gte':3}}}
    if k==14: return {'intervals':{f:R2.choice([{'match':{'query':' '.join(dict.fromkeys(w() for _ in range(R2.randint(1,3)))),'ordered':R2.random()<.5,**R2.choice([{},{'max_gaps':R2.randint(0,6)}])}},{'any_of':{'intervals':[{'match':{'query':w()}},{'match':{'query':w()+' '+w(),'ordered':True}}]}},{'all_of':{'ordered':True,'intervals':[{'match':{'query':w()}},{'match':{'query':w()+' '+w(),'ordered':True}}]}}])}}
    if k==15: return R2.choice([{'multi_match':{'query':w()+' '+w(),'fields':['t','e^2','l'],'type':R2.choice(['best_fields','most_fields','phrase','bool_prefix','phrase_prefix'])}},{'multi_match':{'query':w()+' '+w(),'fields':['t','l','c'],'type':'cross_fields','operator':R2.choice(['and','or'])}}])
    return R2.choice([{'query_string':{'query':R2.choice([f'{w()} AND {w()}',f'{w()} -{w()}',f'+{w()} {w()} "{w()} {w()}"',f'({w()} AND {w()}) OR {w()}',f'{w()[:2]}* {w()}~']),'fields':R2.choice([['t'],['t','e'],['*']])}},{'simple_query_string':{'query':R2.choice([f'{w()} + {w()}',f'{w()} | "{w()} {w()}"',f'{w()} -{w()}']),'fields':['t','l']}},{'nested':{'path':'ne','score_mode':'none','query':R2.choice([{'term':{'ne.k':w()}},{'bool':{'must':[{'term':{'ne.k':w()}},{'term':{'ne.v':1}}]}}])}},{'exists':{'field':'t'}},{'term':{'n':5}}])
def tree(d=0):
    k=R2.random()
    if d>2 or k<.45: return leaf()
    if k<.9:
        b={}
        for c,p in(('must',.4),('should',.6),('filter',.2),('must_not',.2)):
            if R2.random()<p: b[c]=[tree(d+1) for _ in range(R2.randint(1,2))]
        if 'should' in b and R2.random()<.2: b['minimum_should_match']=1
        return {'bool':b} if b else leaf()
    if k<.94: return {'constant_score':{'filter':tree(d+1)}}
    if k<.97: return {'dis_max':{'queries':[tree(d+1),tree(d+1)]}}
    return {'boosting':{'positive':tree(d+1),'negative':leaf(),'negative_boost':.5}} if R2.random()<.5 else {'function_score':{'query':tree(d+1),'functions':[{'filter':leaf(),'weight':2}]}}
def opts():
    o={}
    if R2.random()<.4: o['number_of_fragments']=R2.choice([0,1,2,3,10])
    if R2.random()<.4: o['fragment_size']=R2.choice([0,10,20,40,60,100,150,300])
    if R2.random()<.3: o['order']='score'
    if R2.random()<.15: o['boundary_scanner']='word'
    if R2.random()<.2: o['no_match_size']=R2.choice([1,10,40,100])
    if R2.random()<.1: o['max_analyzed_offset']=R2.choice([10,50,200])
    if R2.random()<.1: o['encoder']='html'
    if R2.random()<(.6 if 'loose' in sys.argv else .1) and not PLAIN: o['require_field_match']=False
    if R2.random()<.1: o['highlight_query']=tree(1)
    return o
PLAIN='plain' in sys.argv
if __name__=='__main__':
    d=Diff(MAPH,[hdoc(i) for i in range(120)],{'analysis':{'analyzer':{'st':{'type':'custom','tokenizer':'standard','filter':['lowercase','stop']}}}})
    for _ in range(N):
        f=R2.sample(FT+['k','kn','t.raw','n','d','ne.k'],R2.randint(1,4)) if R2.random()<.8 else ['*']
        d.search({'query':tree(),'size':30,'sort':['i'],'highlight':{**opts(),'fields':{x:({'fragment_size':30} if R2.random()<.1 else {}) for x in f}}},cut=9000)
    d.done()
