"""Random Painless programs: what each gives for every record, and the same programs as scores, filters, sorts, aggregations and
runtime fields. scripts.py SEED COUNT [show]"""
import re
from common import *
seed=int(sys.argv[1]) if len(sys.argv)>1 else 1; count=int(sys.argv[2]) if len(sys.argv)>2 else 400; R.seed(seed)
MAPPING={'properties':{'i':{'type':'integer'},'j':{'type':'long'},'x':{'type':'double'},'f':{'type':'float'},'k':{'type':'keyword'},'ks':{'type':'keyword'},'b':{'type':'boolean'},'t':{'type':'date'},'js':{'type':'long'},'w':{'type':'text'}}}
def record(i):
    d={'i':R.choice([i,-i,0,7,2147483647,-2147483648,1000]),'j':R.choice([i,-i,0,2**40+i,-2**62,9007199254740993]),'x':R.choice([i/7,-i/3,0.0,1e10,1.5,1e-7,123456.789,1e22,-0.1]),'f':R.choice([0.1,1.5,-3.25,16777217,1e-10]),'k':R.choice(['oak','Fox Den','','ünï','a,b,c','12','x y  z','ÅB']),
       'ks':R.sample(['a','bb','ccc','Dd','7'],R.randint(0,4)),'b':R.random()<.5,'t':R.choice(['2024-02-29T23:59:59.999Z','1969-12-31T12:00:00Z','2025-07-06T05:04:03.021Z','2000-01-01']),'js':[R.randint(-9,9) for _ in range(R.randint(0,4))],'w':words(1,5)}
    return d
d=Diff(MAPPING,[record(i) for i in range(40)])
# (An [instanceof] of a long, a text joined to one that's changed by a regex, and a boolean next to something else.)
d.broken=('verify_error','"value2" is null','wrong_method_type_exception')

NUM=['int','long','double','float','short','byte','char']
class P:
    """Writes one program. `vars` are the names it can use at this point, with their types."""
    def __init__(s): s.vars=[{}]; s.n=0; s.funcs=[]; s.deep=0; s.loose=R.random()<.12
    def fresh(s): s.n+=1; return f'v{s.n}'
    def known(s,ty): return [n for scope in s.vars for n,t in scope.items() if t==ty]
    def pick(s,ty,ways):
        have=s.known(ty)
        if have and R.random()<.45: return R.choice(have)
        s.deep+=1
        try: return R.choice(ways[:2] if s.deep>4 else ways)()
        finally: s.deep-=1
    def any(s,ty): return getattr(s,ty.lower().replace('<','').replace('>',''))()
    def number(s):
        # Any of the kinds of number, so that they're turned into each other.
        return s.any(R.choice(['int','int','long','double','double','float','char_' if R.random()<.2 else 'int','def_']))
    def int(s):
        e=s.int
        return s.pick('int',[lambda:str(R.choice([0,1,2,3,7,10,-1,-5,31,32,255,2147483647,'-2147483648','0x1F','0777'])),lambda:"(int)doc['i'].value",
            lambda:f'({e()} {R.choice("+-*")} {e()})',lambda:f'({e()} {R.choice(["+","-","*","&","|","^"])} {e()})',lambda:f'({e()} {R.choice("/%")} {R.choice(["3","-7","2",e()])})',lambda:f'({e()} {R.choice(["<<",">>",">>>"])} {R.choice(["1","33","5",e(),s.long()])})',
            lambda:f'(-{s.atom(e())})',lambda:f'(~{s.atom(e())})',lambda:f'({s.boolean()} ? {e()} : {e()})',lambda:f'{s.string()}.length()',lambda:f'Math.{R.choice(["max","min"])}({e()}, {e()})',lambda:f'(int){s.atom(s.number())}',lambda:f'{s.list()}.size()',
            lambda:f'{s.string()}.{R.choice(["indexOf","lastIndexOf","compareTo"])}({s.string()})',lambda:f'Integer.{R.choice(["compare","sum","max"])}({e()}, {e()})',lambda:f'Integer.{R.choice(["bitCount","signum","reverse","highestOneBit","numberOfTrailingZeros"])}({e()})',lambda:f"doc['t'].value.{R.choice(['year','monthValue','dayOfMonth','getHour()','minute','getDayOfYear()','nano'])}",
            lambda:f"doc['{R.choice(['ks','js'])}'].{R.choice(['size()','length'])}",lambda:f'{s.string()}.hashCode()',lambda:f'Integer.parseInt({s.text(["12","-7","007","x","","2147483648"])})',lambda:s.called('int',e)])
    def long(s):
        e=s.long
        return s.pick('long',[lambda:R.choice(['1L','-3L','4294967296L','9223372036854775807L','0L']),lambda:"doc['j'].value",lambda:f'({e()} {R.choice(["+","-","*","&","|","^"])} {R.choice([e,s.int])()})',lambda:f'({e()} {R.choice("/%")} {R.choice(["3","-7L",e()])})',lambda:f'({e()} {R.choice(["<<",">>",">>>"])} {s.int()})',
            lambda:f'(long){s.atom(s.number())}',lambda:f'Math.round({s.double()})',lambda:f'Math.{R.choice(["abs"])}({e()})',lambda:f"doc['t'].value.toInstant().toEpochMilli()",lambda:f'{s.list()}.stream().filter({s.test()}).count()',lambda:f'Long.{R.choice(["parseLong"])}({s.text(["12","-7","99999999999"])})',lambda:f'(-{s.atom(e())})',
            lambda:f'({s.boolean()} ? {e()} : {R.choice([e,s.int])()})',lambda:f"ChronoUnit.{R.choice(['DAYS','HOURS','MONTHS','YEARS'])}.between(ZonedDateTime.parse('2020-02-29T00:00:00Z'), doc['t'].value)",lambda:s.called('long',e)])
    def double(s):
        e=s.double
        return s.pick('double',[lambda:R.choice(['1.5','0.1','-2.25','1e10','1e-7','3.0','100d','.5','1.0E22']),lambda:"doc['x'].value",lambda:f'({e()} {R.choice("+-*/")} {R.choice([e,s.int,s.long])()})',lambda:f'({e()} % {R.choice(["3","0.7",e()])})',lambda:f'(double){s.atom(s.number())}',lambda:f'(-{s.atom(e())})',
            lambda:f'Math.{R.choice(["floor","ceil","abs","rint","signum","sqrt"])}({e()})',lambda:f'Math.{R.choice(["max","min"])}({e()}, {s.number()})',lambda:f'({s.boolean()} ? {e()} : {s.number()})',lambda:f'Double.parseDouble({s.text(["1.5","-7","1e3","x"])})',lambda:"doc['x'].value",lambda:'(double)params.p',lambda:s.called('double',e)])
    def float(s): return s.pick('float',[lambda:R.choice(['1.5f','0.1f','-7f']),lambda:"(float)doc['f'].value",lambda:f'({s.float()} {R.choice("+-*/")} {R.choice([s.float,s.int,s.long])()})',lambda:f'(float){s.atom(s.number())}'])
    def char_(s): return R.choice([lambda:f"(char)'{R.choice('aZ7é')}'",lambda:f"(char)({s.int()} & 127 | 32)",lambda:f"'hello'.charAt({R.randint(0,4)})"])()
    def atom(s,e): return e if e.startswith('(') and e.endswith(')') and e.count('(')==1 or e.isalnum() else f'({e})'
    def text(s,ways): return "'"+R.choice(ways)+"'"
    def boolean(s):
        e=s.boolean
        return s.pick('boolean',[lambda:R.choice(['true','false']),lambda:"doc['b'].value",lambda:f'({s.number()} {R.choice(["<",">","<=",">=","==","!="])} {s.number()})',lambda:f'({e()} {R.choice(["&&","||"])} {e()})',lambda:f'({e()} {R.choice(["^","==","!="])} {e()})',lambda:f'(!{s.atom(e())})',lambda:f'{s.string()}.{R.choice(["contains","startsWith","endsWith","equals","equalsIgnoreCase"])}({s.string()})',
            lambda:f'({s.string()} {R.choice(["==","!="])} {s.string()})',lambda:f"doc['ks'].contains({s.string()})",lambda:f"doc['js'].contains({R.choice([s.int,s.long])()})",lambda:f'{s.list()}.stream().{R.choice(["anyMatch","allMatch","noneMatch"])}({s.test()})',lambda:f'(((def){s.atom(s.def_())}) instanceof {R.choice(["String","Integer","Long","Double","List","Number","def"])})',lambda:f'((def){s.atom(s.def_())} == (def){s.atom(s.def_())})',lambda:f'{s.list()}.isEmpty()',
            lambda:f"doc['t'].value.isAfter(ZonedDateTime.parse('2001-01-01T00:00:00Z'))",lambda:f'({s.string()} {R.choice(["=~","==~"])} {R.choice(["/[a-z]+/","/^o.*/","/[0-9]/"])})',lambda:s.called('boolean',e)])
    def string(s):
        e=s.string
        return s.pick('String',[lambda:"'"+R.choice(['a','oak','Fox','','é ü','12','a,b'])+"'",lambda:"doc['k'].value",lambda:f"({e()} + {R.choice([s.number,s.number,e,s.boolean,s.def_])()})",lambda:f"('' + {s.number()})",lambda:f'{e()}.{R.choice(["toUpperCase","toLowerCase","trim"])}()',lambda:f'{e()}.replace({e()}, {e()})',lambda:f'({s.boolean()} ? {e()} : {e()})',
            lambda:f'String.valueOf({R.choice([s.int,s.double,s.long,s.boolean])()})',lambda:f"String.join({s.text(['-',', ',''])}, doc['ks'])",lambda:f'{e()}.substring({R.choice(["0","1",s.int()])})',lambda:f'{R.choice(["Integer","Long","Double"])}.toString({s.int()})',lambda:f'Integer.toHexString({s.int()})',lambda:f"doc['t'].value.format(DateTimeFormatter.ofPattern({s.text(['yyyy-MM-dd','dd.MM.yy HH:mm','EEE d MMM','h a'])}))",
            lambda:f'{e()}.replaceAll({R.choice(["/[aeiou]/","/[A-Z]/"])}, m -> m.group() + {s.text(["_","x"])})',lambda:f"doc['t'].value.{R.choice(['plusDays','minusMonths','plusHours','withDayOfMonth'])}({R.choice([1,2,28])}).toString()",lambda:f'{s.list()}.toString()',lambda:s.called('String',e)])
    def test(s): return R.choice([lambda:f'e -> e != null',lambda:f'e -> e.hashCode() % 2 == 0',lambda:f"e -> {{ return ('' + e).length() > {R.randint(0,3)} }}",lambda:f'e -> e instanceof {R.choice(["String","Integer","Double"])}'])()
    def list(s):
        e=s.list
        return s.pick('List',[lambda:"doc['ks']",lambda:R.choice(['[]',"[1, 'a']","[2.5, null]"]),lambda:'['+', '.join(s.def_() for _ in range(R.randint(0,3)))+']',lambda:f"new ArrayList(doc['{R.choice(['ks','js'])}'])",lambda:f'{e()}.stream().map({R.choice(["e -> [e]","e -> e + 1","e -> e.toString()","e -> e.hashCode()"])}).collect(Collectors.toList())',lambda:f'{e()}.stream().filter({s.test()}).collect(Collectors.toList())',lambda:f'{e()}.findAll({s.test()})',
            lambda:f'{e()}.collect({R.choice(["e -> [e, 1]","e -> 2"])})',lambda:f'Arrays.asList({s.string()}.splitOnToken({s.text([","," ","a"])}))',lambda:f"{s.string()}.chars().boxed().collect(Collectors.toList())" if R.random()<.3 else e()])
    def def_(s): return s.pick('def',[lambda:R.choice([s.int,s.double])(),lambda:s.string(),s.long,s.boolean,s.list,lambda:R.choice(["params.p","params.s","params.l","params.m.a","params['q']","params.l[1]"]),s.float,s.number,s.map,lambda:f'{s.map()}.{R.choice(["a","b"])}',lambda:f'{s.list()}[0]',lambda:f'({s.def_()} + {s.def_()})',lambda:f'({s.def_()} ?: {s.def_()})',lambda:'null' if R.random()<.3 else s.int()])
    def map(s): return R.choice([lambda:"['a': "+s.def_()+", 'b': "+s.def_()+"]",lambda:"new HashMap(['a': "+s.def_()+"])",lambda:'[:]'])()
    def called(s,ty,otherwise):
        good=[f for f in s.funcs if f[1]==ty]
        if not good: return otherwise()
        name,_,takes=R.choice(good); return f'{name}({", ".join(s.any(t) for t in takes)})'
    TYPES=['int','long','double','boolean','String','List','def','float']
    def value(s,ty): return {'String':s.string,'List':s.list,'def':s.def_}.get(ty) and {'String':s.string,'List':s.list,'def':s.def_}[ty]() or getattr(s,ty)()
    def statement(s,ret):
        s.deep+=1
        try: return s.a_statement(ret)
        finally: s.deep-=1
    def block(s,ret,most=3):
        s.vars.append({}); out=' '.join(s.statement(ret) for _ in range(R.randint(1,most))); s.vars.pop(); return '{ '+out+' }'
    def a_statement(s,ret):
        k=R.random(); ty=R.choice(s.TYPES)
        if k<.42 or s.deep>3:
            v=s.fresh(); given=s.value(R.choice(s.TYPES) if s.loose and R.random()<.4 else 'int' if ty in ('long','double') and R.random()<.2 else ty); s.vars[-1][v]=ty
            # (Elasticsearch gives this one an error of its own workings, which no script can catch by its name.)
            if given=="doc['b'].value" and ty in NUM: given='true'
            return f'{ty} {v} = {given};'
        if k<.6:
            have=[(n,t) for scope in s.vars for n,t in scope.items()]
            if have:
                n,t=R.choice(have)
                if t in ('int','long','double','float'): return R.choice([f'{n} {R.choice(["+=","-=","*="])} {s.number()};',f'{n}{R.choice(["++","--"])};',f'{n} = {s.value(t)};',f'++{n};',f'{n} {R.choice(["<<=",">>=",">>>=","&=","|=","%=","/="])} {s.int()};'])
                if t=='String': return f'{n} += {s.def_()};'
                if t=='List': return R.choice([f'{n} = new ArrayList({n}); {n}.add({s.def_()});',f'{n} = {s.list()};',f'if ({n}.size() > 0) {{ {n} = new ArrayList({n}); {n}[0] = {s.def_()} }}',f'{n} = new ArrayList({n}); {n}.removeIf({s.test()});'])
                return f'{n} = {s.value(t)};'
        if k<.72: return f'if ({s.boolean()}) {s.block(ret)}'+(f' else {s.block(ret)}' if R.random()<.5 else '')
        if k<.8:
            v=s.fresh(); s.vars.append({v:'int'}); body=s.block(ret,2) if R.random()<.8 else '{ if ('+s.boolean()+') '+R.choice(['break','continue'])+'; }'; s.vars.pop(); body=body.replace(f'{v} ','0 + 0 ;' if False else f'{v} ')
            return f'for (int {v} = 0, g{v} = 0; {v} < {R.randint(1,5)} && g{v} < 9; ++{v}, ++g{v}) {body}'
        if k<.87:
            v=s.fresh(); of=s.list(); s.vars.append({v:'def'}); body=s.block(ret,2); s.vars.pop(); return f'for (def {v} : {of}) {body}'
        if k<.9:
            g=s.fresh(); return f'int {g} = 0; while ({g}++ < {R.randint(1,4)}) {s.block(ret,2)}'
        if k<.94: return f'try {s.block(ret,2)} catch ({R.choice(["Exception","ArithmeticException","NullPointerException","ClassCastException","IllegalArgumentException"])} e) {s.block(ret,1)}'
        return f'if ({s.boolean()}) {{ return {s.value(ret)} }}'
    def program(s,ret='def'):
        head=''
        for _ in range(R.choice([0,0,0,1,2])):
            name=f'h{len(s.funcs)}'; ty=R.choice(s.TYPES[:5]); takes=[R.choice(s.TYPES[:5]) for _ in range(R.randint(0,2))]
            outer,s.vars=s.vars,[{f'p{i}':t for i,t in enumerate(takes)}]
            # A function doesn't see the record.
            for _ in range(20):
                body=s.block(ty,2)[1:-1]+f'return {s.value(ty)};'
                if 'doc[' not in body and 'params' not in body: break
            else: body=f'return {dict(int="1",long="2L",double="2.5",boolean="true",String=chr(39)+"z"+chr(39))[ty]};'
            s.vars=outer; head+=f'{ty} {name}({", ".join(f"{t} p{i}" for i,t in enumerate(takes))}) {{ {body} }} '; s.funcs.append((name,ty,takes))
        body=' '.join(s.statement(ret) for _ in range(R.randint(0,5)))
        return head,body+f' return {s.value(ret)};'
PARAMS={'p':3,'q':2.5,'s':'Fox','l':[1,'b',2.5],'m':{'a':7}}
def script(ret='def',guard=True):
    p=P(); head,body=p.program(ret)
    safe={'def':"'E ' + e.getMessage()" if R.random()<.0 else "'EX'",'double':'0.5','long':'5','boolean':'false','String':"'EX'",'int':'5'}[ret]
    return {'source':f'{head}try {{ {body} }} catch (ArithmeticException e) {{ return {safe if ret!="def" else chr(39)+"AE"+chr(39)} }} catch (Exception e) {{ return {safe} }}' if guard else head+body,'params':PARAMS}
show='show' in sys.argv
for _ in range(count):
    k=R.random()
    if k<.6: b={'script_fields':{'r':{'script':script()}},'sort':['_doc'],'size':40}
    elif k<.68: b={'query':{'bool':{'filter':{'script':{'script':script('boolean')}}}}}
    elif k<.74:
        s=script('double'); s['source']=s['source'].replace('return ','return 1.0 * ') if False else s['source']; b={'sort':[{'_script':{'type':'number','script':s,'order':R.choice(['asc','desc'])}},'_doc']}
    elif k<.8: b={'sort':[{'_script':{'type':'string','script':script('String')}},'_doc']}
    elif k<.9: b={'size':0,'aggs':{'a':{R.choice(['terms','cardinality','value_count']):{'script':script(R.choice(['String','long','double','def','boolean']))}},'b':{'stats':{'script':script('double')}}}}
    else:
        ty,r=R.choice([('long','long'),('double','double'),('keyword','String'),('boolean','boolean')]); s=script(r); src=s['source']
        # Its own value in a function can't be asked for outside of one, so it's given with emit() in place of the return.
        head,body=P().program(r); body=re.sub(r'return ([^;}]*)([;}])',lambda m:f'if (1 == 1) {{ emit({m[1]}); return; }}'+('}' if m[2]=='}' else ''),body); src=f'{head}try {{ {body} }} catch (Exception e) {{ }}'
        if any(x in head for x in ('doc[','params')): continue
        q={'long':[{'range':{'r':{'gte':0,'lt':50}}},{'term':{'r':7}}],'double':[{'range':{'r':{'gt':0.5}}}],'keyword':[{'wildcard':{'r':'*a*'}},{'prefix':{'r':'1'}},{'range':{'r':{'gte':'b'}}}],'boolean':[{'term':{'r':True}}]}[ty]
        b={'runtime_mappings':{'r':{'type':ty,'script':{'source':src,'params':PARAMS}}},'query':R.choice([*q,{'exists':{'field':'r'}},{'match_all':{}}]),'fields':['r'],'sort':[{'r':R.choice(['asc','desc'])},'_doc'],'aggs':{'a':{'terms':{'field':'r','size':50}}}}
    if show: print(json.dumps(b)[:1500])
    d.search(b)
d.done()
