#!/usr/bin/env python3
"""Random pipelines, tried out on random records with `_simulate`: what comes out, or what the error says.
ingest.py SEED COUNT [KIND]    KIND: only this processor, such as kv"""
import re, sys, time
from common import *
seed=int(sys.argv[1]) if len(sys.argv)>1 else 1; count=int(sys.argv[2]) if len(sys.argv)>2 else 1000; only=sys.argv[3] if len(sys.argv)>3 else None; R.seed(seed)
c=R.choice
def bits(pieces,a=0,b=8): return ''.join(c(pieces) for _ in range(R.randint(a,b)))
FIELDS=['a','b','s','n','l','o','o.k','o.x.y','ll.0','l.1','os.0.a','z','nope','a.b','_id','_ingest.t','_ingest.timestamp']
CSV=['a','bc','"','""',',',',',';',' ','  ','\t','\n','\r','1','é',"'",'"x"','"x,y"']
KV=['a','b','k1','=','=','=',' ',' ','&',':','"',"'",'[','(',')','x','y z','<','>','é',',']
DIS=['a','bb','1',' ',' ',' ','-','-',',','[',']','  ','é',':','/']
GROK=['1','42','-3','1.5','a','foo','BAR',' ',' ','10.0.0.1','::1','x@y.z','/usr/bin','http://a.b/c?d=e','[',']','"q r"','2024-02-29','Feb','10:11:12','GET','é','_','-','+',':']
URL=['a','%','%41','%20','%e9','%C3%A9','+','%zz','%4','é',' ','&','%00','%f0%9f%98%80']
URI=['http://','https://','ftp://','mailto:','//','user','user:pw','@',':','a.b','example.com','localhost','10.0.0.1','[::1]',':80',':443',':x','/','/a/b','/c.txt','/d.tar.gz','.','..','?','?q=1','&r=2','#','#f','%41','%zz',' ','é','_','-','\\','|',';p=1','=']
HTML=['<b>','</b>','<br/>','<p>','</p>','text',' ','&amp;','&lt;','&#65;','&#x41;','&nope;','&','<','>','<!-- c -->','<a href="x>y">','<script>x</script>','\n','é','&eacute;','&nbsp;']
SCALARS=[0,1,-7,2**31,2**40,1.5,-0.0,1e-7,1e21,123456.789,True,False,None,'','x','Hello World','  pad  ','42','0x1f','-0x10','1e3','true','FALSE','1.0','1f','NaN','Infinity','12abc','10.0.0.1','::1','é','ß','İ','1kb','1.5mb','2 GB','-1','{"a":1}','[1,2]','{"a":{"b":[1,null]}}','a,b,c','a=b c=d','a.b','2024-02-29','1709200000','null','"q"','a|b||c||']
def value(deep=0):
    r=R.random()
    if deep>2 or r<.65: return c(SCALARS)
    if r<.85: return [value(deep+1) for _ in range(R.randint(0,4))]
    return {c(['a','b','k','x','x.y','A','']):value(deep+1) for _ in range(R.randint(0,4))}
def date():
    y,m,d,h,i,s=R.randint(1960,2039),R.randint(1,12),R.randint(1,31),R.randint(0,24),R.randint(0,59),R.randint(0,60)
    mon=['Jan','Feb','Mar','Apr','May','Jun','Jul','Aug','Sep','Oct','Nov','Dec'][m-1]; z=c(['Z','+01:00','-0530','+02','',' +0100','+01:00:30'])
    return c([f'{y}-{m:02}-{d:02}T{h:02}:{i:02}:{s:02}{z}',f'{y}-{m:02}-{d:02}T{h:02}:{i:02}:{s:02}.{R.randint(0,999999)}{z}',f'{y}-{m:02}-{d:02}',f'{d:02}/{mon}/{y}:{h:02}:{i:02}:{s:02} +0100',f'{mon} {d} {h:02}:{i:02}:{s:02}',f'{mon} {d:2} {h:02}:{i:02}:{s:02}',f'{h:02}:{i:02}',f'{y}{m:02}{d:02}',str(R.randint(-10**10,10**10)),str(R.randint(0,10**13)),f'{R.randint(0,10**10)}.{R.randint(0,999999)}',f'{y}-{m}-{d}',f'{y}',f'{m:02}-{d:02}',f'{y}-{m:02}'])
FORMATS=['ISO8601','UNIX','UNIX_MS','yyyy-MM-dd','dd/MMM/yyyy:HH:mm:ss Z','MMM d HH:mm:ss','MMM dd HH:mm:ss','HH:mm','hour_minute','yyyyMMdd','basic_date','yyyy-M-d','yyyy','MM-dd','date_optional_time','strict_date_time','epoch_millis','epoch_second',"yyyy-MM-dd'T'HH:mm:ssXXX","yyyy-MM-dd'T'HH:mm:ss.SSSZ",'yyyy-MM','date_time_no_millis','MMM  d HH:mm:ss']
def field(): return c(FIELDS) if R.random()<.5 else c(['a','s','l','o'])
def tpl(): return c(['x','{{a}}','{{{s}}}','<{{o.k}}>','{{nope}}','{{l}}','{{_ingest.timestamp}}x'[:0]+'{{_id}}','{{l.0}}','{{#o}}{{k}}{{/o}}','{{os.0.a}}'])
def some(p,**more): return {**p,**{k:v() if callable(v) else v for k,v in more.items() if R.random()<.35}}
flag=lambda:c([True,False,True,'true'])
def pattern_dissect():
    out=[]
    for i in range(R.randint(1,4)): out.append('%{'+c(['','','','+','?','&','*','/'])+c(['a','b','c','d','x.y',''])+c(['','','','->','/1','/2'])+'}'+c([' ',' ','-',',',':','] [','  ','','/']))
    return ''.join(c(['','','[',' ']) if i==0 else '' for i in range(1))+''.join(out)
def pattern_grok():
    out=[]
    for _ in range(R.randint(1,4)):
        n=c(['WORD','NUMBER','INT','IP','DATA','GREEDYDATA','NOTSPACE','SPACE','URI','PATH','QS','YEAR','MONTH','TIME','USER','EMAILADDRESS','HOSTNAME','BASE10NUM','UUID','MY','LOGLEVEL','ISO8601_TIMESTAMP'])
        out.append(c(['%{'+n+'}','%{'+n+c([':a',':b',':x.y',':[m][n]',':a'])+c(['',':int',':float',':long',':boolean',':double',''])+'}','(?<q>\\w+)','(?:foo|bar)?','\\s*','.*?','[^ ]+','(?i:foo)','(?i)','(x|y)?','^','$','\\b','\\d{1,3}','\\h+','a|b','(?!z)','(?>a*)']))
        out.append(c(['',' ','','\\s+','.','-']))
    return ''.join(out)
def pattern_java(): return bits(['a','b','c','[a-c]','.','\\d','\\w+','\\s*','+','?','(',')','(a)','(b|c)','|',',','\\.','^','$','é','x*','\\p{L}','[^a]','(?i)a','\\b',' '],1,3)
MAKE={
 'append':lambda:some({'field':field(),'value':c([value(),tpl(),[tpl(),1]])},allow_duplicates=flag,ignore_empty_values=flag),
 'bytes':lambda:some({'field':field()},target_field=field,ignore_missing=flag),
 'convert':lambda:some({'field':field(),'type':c(['integer','long','float','double','boolean','string','ip','auto'])},target_field=field,ignore_missing=flag),
 'csv':lambda:some({'field':'s','target_fields':c([['a','b'],['a','b','c','d'],['x.y'],['a','b','c','d','e','f']])},separator=lambda:c([',',';',' ','\t']),quote=lambda:c(['"',"'"]),trim=flag,empty_value=lambda:c(['','E',0]),ignore_missing=flag),
 'date':lambda:some({'field':'s','formats':R.sample(FORMATS,R.randint(1,4))},target_field=field,timezone=lambda:c(['UTC','Europe/Amsterdam','+05:00','America/New_York','{{a}}']),output_format=lambda:c(['yyyy-MM-dd','epoch_millis','yyyy/MM/dd HH:mm:ss.SSSSSS XXX','date_time'])),
 'dissect':lambda:some({'field':'s','pattern':pattern_dissect()},append_separator=lambda:c(['','-',' ']),ignore_missing=flag),
 'dot_expander':lambda:some({'field':c(['a.b','x.y','*','o.k','nope.x'])},path=lambda:c(['o','a']),override=flag),
 'drop':lambda:{'if':"ctx.s == 'x'"},
 'fail':lambda:{'message':tpl()},
 'foreach':lambda:some({'field':c(['l','o','os','ll','a',field()]),'processor':step(c(['set','uppercase','convert','append','remove','trim','rename','lowercase']),c(['_ingest._value','_ingest._value.a','_ingest._key','_ingest._value']))},ignore_missing=flag),
 'grok':lambda:some({'field':'s','patterns':[pattern_grok() for _ in range(R.randint(1,2))]},trace_match=flag,ignore_missing=flag,ecs_compatibility=lambda:c(['v1','disabled']),pattern_definitions={'MY':'[a-f]+'}),
 'gsub':lambda:some({'field':c(['s','s','s','l',field()]),'pattern':pattern_java(),'replacement':c(['','-','$1','$0','<$0>','\\$','\\\\','$2','é','$'])},target_field=field,ignore_missing=flag),
 'html_strip':lambda:some({'field':c(['s','s','s','l'])},target_field=field),
 'join':lambda:some({'field':c(['l','l','ll','os',field()]),'separator':c(['','-',', '])},target_field=field),
 'json':lambda:some({'field':c(['s','s',field()])},target_field=field,add_to_root=flag,allow_duplicate_keys=flag,strict_json_parsing=flag,add_to_root_conflict_strategy=lambda:c(['merge','replace'])),
 'kv':lambda:some({'field':'s','field_split':c([' ','&',',','\\s+',' (?=\\w)','[ ,]']),'value_split':c(['=',':','=+','\\s*=\\s*'])},prefix=lambda:c(['p_','']),target_field=field,include_keys=lambda:R.sample(['a','b','k1','x'],2),exclude_keys=lambda:R.sample(['a','b','k1','x'],2),trim_key=lambda:c([' ','"<',"'"]),trim_value=lambda:c([' ','"',')(']),strip_brackets=flag,ignore_missing=flag),
 'lowercase':lambda:some({'field':field()},target_field=field,ignore_missing=flag),
 'remove':lambda:some({c(['field','field','keep']):c([field(),[field(),field()]])},ignore_missing=flag),
 'rename':lambda:some({'field':field(),'target_field':field()},ignore_missing=flag,override=flag),
 'script':lambda:{'source':c(["ctx.l.add('new')","ctx.o = ['k': ctx.a]","ctx.remove('a')","ctx.q = ctx.s + 1","ctx.q = ctx.containsKey('nope')","ctx.q = field('o.k').get('D')","field('x.y.z').set(5)","ctx.q = Processors.lowercase('AbC')","ctx._id = 'i2'","ctx.q = ctx.n / 2","for (x in ctx.l) { ctx.last = x }","ctx.q = ctx.keySet().size()","ctx.s = ctx.s.toUpperCase()"])},
 'set':lambda:some({'field':field(),**c([{'value':value()},{'value':tpl()},{'copy_from':field()}])},override=flag,ignore_empty_value=flag),
 'sort':lambda:some({'field':c(['l','ll','l',field()])},order=lambda:c(['asc','desc']),target_field=field),
 'split':lambda:some({'field':c(['s','s','a']),'separator':pattern_java()},preserve_trailing=flag,target_field=field,ignore_missing=flag),
 'terminate':lambda:{'if':"ctx.s != 'x'"},
 'trim':lambda:some({'field':field()},target_field=field,ignore_missing=flag),
 'uppercase':lambda:some({'field':field()},target_field=field,ignore_missing=flag),
 'uri_parts':lambda:some({'field':'s'},target_field=field,keep_original=flag,remove_if_successful=flag),
 'urldecode':lambda:some({'field':c(['s','s','l'])},target_field=field),
}
TEXT={'csv':lambda:bits(CSV),'kv':lambda:bits(KV,1,10),'dissect':lambda:bits(DIS,1,10),'grok':lambda:bits(GROK),'urldecode':lambda:bits(URL,1,5),'uri_parts':lambda:bits(URI,1,7),'html_strip':lambda:bits(HTML),'date':date,'gsub':lambda:bits(['a','b','c','1','.',' ','é','x',','],0,8),'split':lambda:bits(['a','b','c','1','.',' ','é','x',','],0,8),'json':lambda:c([json.dumps(value()),bits(['{','}','[',']','"a"',':',',','1','null','true',' ','x','-','1.5','"b"'],1,7)])}
def step(kind,on=None):
    p=MAKE[kind]()
    if on: p['field']=on
    if R.random()<.12: p['ignore_failure']=True
    if R.random()<.12: p['if']=c(["ctx.a != null","ctx.s instanceof String","ctx?.o?.k == null","ctx.l.contains('x')","ctx.n > 0"])
    if R.random()<.12: p['on_failure']=[{'set':{'field':'E','value':'{{_ingest.on_failure_message}}|{{_ingest.on_failure_processor_type}}|{{_ingest.on_failure_processor_tag}}'}}]
    if R.random()<.05: p['tag']='T'
    return {kind:p}
def record(kind):
    d={'a':value(),'b':c(SCALARS),'s':TEXT[kind]() if kind in TEXT else c([x for x in SCALARS if isinstance(x,str)]),'n':c([0,5,-3,2.5]),'l':[c(SCALARS) for _ in range(R.randint(0,4))],'o':{'k':c(SCALARS),'x':{'y':c(SCALARS)}},'ll':[[1,2],['a']],'os':[{'a':c(SCALARS)},{'a':'q'}],'z':None}
    if R.random()<.2: d['a.b']=c(SCALARS)
    if R.random()<.2: d.pop(c(list(d)))
    return d
sys.stdout.reconfigure(errors='replace')
NOW=re.compile(time.strftime('%Y-',time.gmtime())+r'\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3,9}Z')
NOTHING=re.compile(r'Cannot (invoke|read field) \S*(compareTo|value).*? because .*?(c1|c2|a|b|anotherString|a\[\w+\])\\*" is null')
# (Which of the two it was that Java found nothing in depends on how it sorts.)
def plain(e):
    if isinstance(e,dict) and e.get('type')=='null_pointer_exception' and any(w in str(e['reason']) for w in ('compareTo','another')): e={**e,'reason':'compared with nothing'}
    return {k:plain(v) if isinstance(v,(dict,list)) else v for k,v in e.items() if k not in('root_cause','script_stack','position','suppressed','timestamp')} if isinstance(e,dict) else [plain(x) if isinstance(x,(dict,list)) else x for x in e]
def same(a,b):
    if isinstance(a,dict) and isinstance(b,dict): return a.keys()==b.keys() and all(same(a[k],b[k]) for k in a)
    if isinstance(a,list) and isinstance(b,list): return len(a)==len(b) and all(map(same,a,b))
    # (Both of them put in the time that it is. And the names that Java has in its messages depend on how long it has run.)
    if isinstance(a,str) and isinstance(b,str): a,b=(NOTHING.sub('compared with nothing',NOW.sub('now',x)).replace('leftObject','left').replace('rightObject','right') for x in (a,b))
    return type(a)==type(b) and a==b
if __name__=='__main__':
    server=Server().start(); here=f'http://127.0.0.1:{server.port}'; n=differ=refused=good=0; kinds=[only] if only else list(MAKE)
    for i in range(count):
        kind=c(kinds); steps=[step(kind)]+[step(c(list(MAKE))) for _ in range(0 if only else c([0,0,0,1,2]))]
        docs=[{'_index':'ix','_id':'1','_source':record(kind)} for _ in range(6)]
        body={'pipeline':{'processors':steps},'docs':docs}
        (es,a),(s,b)=(call(h,'POST','/_ingest/pipeline/_simulate',body) for h in (ES,here))
        if es!=200 or s!=200:
            n+=1
            if s!=200 and "Speir doesn't support" in json.dumps(b): refused+=1; continue
            if es!=s or not same(plain(a),plain(b)): differ+=1; print(json.dumps(steps,ensure_ascii=False)); print('   es   ',es,json.dumps(plain(a),ensure_ascii=False)[:500]); print('   speir',s,json.dumps(plain(b),ensure_ascii=False)[:500])
            continue
        shown=False
        for d,x,y in zip(docs,a['docs'],b['docs']):
            n+=1; good+=bool(x and 'doc' in x)
            if same(x and plain(x),y and plain(y)): continue
            if "Speir doesn't support" in json.dumps(y): refused+=1; continue
            differ+=1
            if shown: continue
            shown=True
            print(json.dumps(steps,ensure_ascii=False),'\n   on   ',json.dumps(d['_source'],ensure_ascii=False))
            if x and y and 'doc' in x and 'doc' in y:
                p,q=({**r['doc'],**r['doc']['_source']} for r in (plain(x),plain(y))); p.pop('_source'); q.pop('_source')
                x,y=({k:v for k,v in m.items() if k not in o or not same(v,o[k])} for m,o in ((p,q),(q,p)))
            print('   es   ',json.dumps(x and plain(x),ensure_ascii=False)[:600]); print('   speir',json.dumps(y and plain(y),ensure_ascii=False)[:600])
    print(f'{n} records, {differ} differ, {refused} refused, {good} came through')
    server.stop()
