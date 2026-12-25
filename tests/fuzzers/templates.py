"""Random search templates, filled in with random parameters: the text that comes out, or that there's an error.
templates.py SEED COUNT"""
from common import *
seed=int(sys.argv[1]) if len(sys.argv)>1 else 1; count=int(sys.argv[2]) if len(sys.argv)>2 else 1000; R.seed(seed)
NAMES=['a','b','s','l','o','os','ll','n','k','z','t','f','e','el','eo','d','x y','a.b','nope','size','0','1','toJson','q']
def scalar(): return R.choice([0,1,-7,2**31,2**40,1.5,0.0,1e-7,1e21,123456.789,True,False,None,'','x','fox & <b>','é👍 ','a/b?c=d e','tab\t','{{a}}','false','0'] if R.random()<.97 else ['a "q"','back\\slash','line\n'])
def value(deep=0):
    r=R.random()
    if deep>2 or r<.55: return scalar()
    if r<.8: return [value(deep+1) for _ in range(R.choice([0,1,2,3,14]))]
    return {R.choice(NAMES)+R.choice(['','','','2','Name','_long_name']):value(deep+1) for _ in range(R.choice([0,1,2,5,15]))}
def name():
    r=R.random()
    if r<.08: return '.'
    if r<.7: return R.choice(NAMES)
    return '.'.join(R.choice(NAMES) for _ in range(R.randint(2,4)))
def pad(n): return R.choice(['','','',' '])+n+R.choice(['','','',' '])
def text(): return R.choice(['a',' ','-',', ','x y','','  ','\\n','{','}','{ {','é','\n','\n ','\r\n',' \n','%','.'] if R.random()<.5 else ['a',' ','-','x'])
def template(deep=0):
    out=[]
    for _ in range(R.randint(1,4)):
        r=R.random(); n=name()
        if r<.3: out.append(text())
        elif r<.5: out.append('{{'+pad(n)+'}}')
        elif r<.56: out.append(R.choice(['{{{%s}}}','{{&%s}}'])%pad(n))
        elif r<.6: out.append(R.choice(['{{! no }}','{{!}}','{{=<% %>=}}<%'+n+'%><%={{ }}=%>','{{%x}}','{{$'+n+'}}'+text()+'{{/'+n+'}}']))
        elif r<.72: out.append('{{#toJson}}'+R.choice([n,n,n,'{{'+n+'}}',n+'{{'+n+'}}','{{!}}'+n,n+'{{! no }}','{{'+n+'}}{{!}}','{{!}}'] if R.random()<.2 else [n])+'{{/toJson}}')
        elif r<.8: by=R.choice(['',''," delimiter='-'"," delimiter=' or '"," delimiter=''"]); out.append('{{#join'+by+'}}'+n+'{{/join'+by+'}}')
        elif deep<3: k=R.choice(['#','#','^']); n=n if R.random()<.93 else 'url'; end=n if R.random()<.99 else 'b'; out.append('{{'+k+pad(n)+'}}'+template(deep+1)+'{{/'+pad(end)+'}}')
    if R.random()<.01: out.insert(0,R.choice(['{{','}}','{{}}','{{#a}}','{{/a}}','{{{a}}','{{> x}}','{{=a=}}','{{<a}}']))
    return ''.join(out)
if __name__=='__main__':
    server=Server().start(); here=f'http://127.0.0.1:{server.port}'; differ=good=0
    for i in range(count):
        t=template(); p={n:value() for n in R.sample(NAMES,R.randint(5,len(NAMES)))}
        # What comes out ends up between the quotes of a text, where a line can't end. As a value that's JSON it's fine.
        quoted='toJson' not in t or R.random()<.5
        if quoted and R.random()<.8: t=t.replace('\r','').replace('\n','')
        body={'source':'{"aggs":{"a":{"filter":{"match_all":{}},"meta":{"x":'+(f'"{t}"' if quoted else f'[{t}]')+'}}}}','params':p}
        (es,a),(s,b)=(call(h,'POST','/_render/template',body) for h in (ES,here)); good+=es==200
        if es!=s or es==200 and a!=b:
            differ+=1; print(json.dumps(t,ensure_ascii=False),json.dumps(p,ensure_ascii=False)[:9000]); print('   es   ',es,json.dumps(a if es==200 else why(a['error']),ensure_ascii=False)[:9000]); print('   speir',s,json.dumps(b if s==200 else why(b['error']),ensure_ascii=False)[:9000])
    print(f'{count} requests, {differ} differ, {good} were filled in')
    server.stop()
