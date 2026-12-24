"""term suggester"""
import sys
SEED,N=int(sys.argv[1]),int(sys.argv[2])
import common; from common import *
Q=random.Random(SEED); c=Q.choice
L='abcdeé'
def word():
    w=c(W+['señor','naïve','日本語','ab','abcd','foxglove','lamplight','lamps','tables','oaks','boxer'])
    for _ in range(c([0,0,1,1,2,3])):
        i=Q.randrange(len(w)+1); k=Q.random()
        w=w[:i]+c(L)+w[i:] if k<.35 else w[:i]+w[i+1:] if k<.65 else w[:i]+w[i:i+2][::-1]+w[i+2:] if k<.8 else w[:i]+c(L)+w[i+1:]
    return w or 'x'
def words_(a,b): return ' '.join(word() for _ in range(Q.randint(a,b)))
def one():
    f=c(['t','e','k','al','low','n','w'])
    o={'field':f}
    def may(p,k,v):
        if Q.random()<p: o[k]=v()
    may(.5,'suggest_mode',lambda:c(['missing','popular','always','ALWAYS'])); may(.3,'size',lambda:c([1,2,3,10,40])); may(.2,'shard_size',lambda:c([1,3,5,20])); may(.3,'sort',lambda:c(['score','frequency']))
    may(.3,'max_edits',lambda:c([1,2])); may(.3,'prefix_length',lambda:c([0,1,2,3])); may(.3,'min_word_length',lambda:c([1,2,3,5])); may(.2,'max_inspections',lambda:c([1,2,10])); may(.2,'min_doc_freq',lambda:c([1,3,.01,.02,.05]))
    may(.5,'max_term_freq',lambda:c([1,3,10,100,.05,.2,.5])); may(.2,'accuracy',lambda:c([.3,.6,.7,.8])); may(.15,'analyzer',lambda:c(['whitespace','standard','english','keyword']))
    s={'term':o}; 
    return s
if __name__=='__main__':
    ex=['señor','naïve','naive','日本語','abcd','abdc','foxglove','lamplight','lamps','tables','oaks','boxer','boxes','brwn','brow']
    docs=[{'t':words_(2,10),'e':words_(2,10),'k':words_(1,2),'low':words_(1,1).upper(),'n':3,'w':words_(1,4),'parts':[{'k':'x'}]*Q.randint(0,2)} for _ in range(150)]
    d=Diff({'properties':{'t':{'type':'text'},'e':{'type':'text','analyzer':'english'},'k':{'type':'keyword'},'low':{'type':'keyword','normalizer':'lowercase'},'n':{'type':'integer'},'al':{'type':'alias','path':'t'},'w':{'type':'text','analyzer':'whitespace'},'parts':{'type':'nested','properties':{'k':{'type':'keyword'}}}}},docs)
    for _ in range(N):
        s={}
        if Q.random()<.4: s['text']=words_(1,3)
        for i in range(Q.randint(1,2)):
            s['s%d'%i]=one()
            if 'text' not in s or Q.random()<.3: s['s%d'%i]['text']=words_(1,3)+c(['','!',' '])
        b={'suggest':s}
        if Q.random()<.2: b['query']={'match_all':{}}; b['size']=1
        if Q.random()<.1: b['aggs']={'x':{'terms':{'field':'low'}}}; b['size']=0
        d.search(b,cut=1500)
    d.done()
