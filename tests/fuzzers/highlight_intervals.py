"""intervals in highlight, by score"""
import sys
import highlight
from highlight import *
def words(n): return ' '.join(w() for _ in range(n))
def rule(d=0):
    k=R2.random()
    if d>1 or k<.4: return {'match':{'query':words(R2.randint(1,3)),'ordered':R2.random()<.5,**R2.choice([{},{'max_gaps':R2.randint(0,9)}])}}
    if k<.7: return {'any_of':{'intervals':[rule(d+1) for _ in range(R2.randint(1,3))]}}
    return {'all_of':{'ordered':R2.random()<.5,'intervals':[rule(d+1) for _ in range(R2.randint(1,3))]}}
d=Diff(MAPH,[hdoc(i) for i in range(120)],{'analysis':{'analyzer':{'st':{'type':'custom','tokenizer':'standard','filter':['lowercase','stop']}}}})
for _ in range(N):
    f=R2.choice(['t','e','l'])
    d.search({'query':{'bool':{'should':[{'intervals':{f:rule()}}]+[{'match':{f:words(R2.randint(1,3))}} for _ in range(R2.randint(0,2))]}},'size':30,'sort':['i'],'highlight':{'order':'score','number_of_fragments':R2.choice([3,5,20]),'fragment_size':R2.choice([30,100]),'fields':{f:{}}}},cut=9000)
d.done()
