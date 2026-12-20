"""Generate summary.json and a stand-alone HTML comparison from the raw captures."""
from pathlib import Path
import json,csv,statistics,re,sys
from statistics import median
base=Path(sys.argv[1]).resolve() if len(sys.argv)>1 else Path.cwd()
r=base/'results'
cases={'cold':['cold'],'warm':['warm'+str(i) for i in range(1,6)],'edit':['edit'+str(i) for i in range(1,4)]}
tools=('forge','bazel')
summary={}
traces={}
raw={}
def read(label,ext):
    return (r/(label+'.'+ext)).read_text()
for tool in tools:
    data=summary[tool]={}
    for group,names in cases.items():
        rows=[]
        for name in names:
            label=tool+'-'+name
            row=json.loads(read(label,'json'))
            assert row['exit']==0 and (row['server_pid'] is not None)==(tool=='bazel')
            assert read(label,'version').startswith(('AgentPerf'+name[-1] if group=='edit' else 'Agent')+' 7.88.0-localbuild ')
            rows.append(row)
            raw[label]=row
            samples=list(csv.DictReader(read(label,'csv').splitlines()))
            assert len(samples)==row['samples']
            traces[label]=[[round(float(s['seconds']),4),*[int(s[k]) for k in ('pss_KiB','manager_pss_KiB','largest_compile_pss_KiB','rss_KiB')]] for s in samples]
            assert round(max(s[1] for s in traces[label])/1024,2)==row['peak_pss_MiB']
        keys=('wall_s','cpu_s','avg_cores','peak_rss_MiB','peak_pss_MiB','manager_peak_MiB','go_compile_peak_MiB','retained_MiB','monitor_cpu_s')
        data[group]={k:median(row[k] for row in rows) for k in keys}
        data[group]['range_s']=[min(row['wall_s'] for row in rows),max(row['wall_s'] for row in rows)]
        data[group]['count']=len(rows)
    runs=json.loads(read(tool+'-steady','json'))
    assert [row['iteration'] for row in runs]==list(range(11))
    data['steady']={k:median(row[k] for row in runs[1:]) for k in ('wall_s','cpu_s')}
    data['steady']['count']=10
    data['steady']['range_s']=[min(row['wall_s'] for row in runs[1:]),max(row['wall_s'] for row in runs[1:])]
    disk=read(tool+'-cold','disk').splitlines()
    data['executable_bytes']=int(next(l.split()[0] for l in disk if '\t' not in l))
    data['outputs_KiB'],data['inputs_KiB']=[int(l.split()[0]) for l in disk if '\t' in l]
    assert read(tool+'-cold','version')==read(tool+'-restore','version')
    data['restore_s']=json.loads(read(tool+'-restore','json'))['wall_s']
summary['idle_bazel']=json.loads(read('idle','json'))
for group in cases:
    print(group,{k:round(summary['bazel'][group][k]/summary['forge'][group][k],4) for k in ['wall_s','cpu_s','peak_pss_MiB','manager_peak_MiB']})
(base/'summary.json').write_text(json.dumps(summary,indent=2)+'\n')
def fmt(x,nd=2):
    return f'{x:.{nd}f}'
def comparison(group,k,div=1):
    v=[summary[t][group][k]/div for t in tools]
    return ''.join(f'<td class="{t} {"best" if x==min(v) else ""}">{fmt(x)}</td>' for t,x in zip(tools,v))
groups=['Full build','No changes','Version command edit']
table=''
for g,title in zip(cases,groups):
    table+=f'<tr><th scope="row">{title}<small>{["1 run","5 runs","3 runs"][list(cases).index(g)]}</small></th>'
    for k,d in [('wall_s',1),('cpu_s',1),('peak_pss_MiB',1024),('manager_peak_MiB',1)]:
        table+=comparison(g,k,d)
    table+='</tr>'
out=''
for t in tools:
    q=summary[t]
    out+=f'<tr><th class="{t}">{t.title()}</th><td>{fmt(q["outputs_KiB"]/2**20)}</td><td>{fmt(q["inputs_KiB"]/2**20)}</td><td>{fmt(q["executable_bytes"]/2**20,1)}</td></tr>'
table2=''
for g,ns in cases.items():
    for name in ns:
        table2+='<tr><th>'+name+'</th>'
        for k in ['wall_s','cpu_s','peak_pss_MiB','peak_rss_MiB','monitor_cpu_s']:
            for t in tools:
                table2+='<td class="'+t+'">'+fmt(raw[t+'-'+name][k])+'</td>'
        table2+='</tr>'
html=Path(__file__).with_name('template.html').read_text()

def faster(group):
    f,b=(summary[tool][group]['wall_s'] for tool in tools)
    return ('Forge' if f<b else 'Bazel')+' was '+fmt(max(f,b)/min(f,b))+'× faster'
def memory(tool):
    case=summary[tool]['cold']
    return fmt(case['go_compile_peak_MiB']/1024)
verdict=f'In this single full build, {faster("cold")}. After a version string edit the medians were less than one second apart and the ranges overlapped. Unchanged builds varied by series.'
mem_note=f'The largest individual Go compiler reached {memory("forge")} GiB in Forge and {memory("bazel")} GiB in Bazel. Individual process and tree peaks can occur at different times.'
def repeat(tool):
    q=summary[tool]['steady']
    a,b=q['range_s']
    return f"{tool.title()} took a median {fmt(q['wall_s'])} s, range {fmt(a)}–{fmt(b)} s, using {fmt(q['cpu_s'])} CPU seconds."
steady=' '.join(map(repeat,tools))
parts={'steady':steady,'table':table,'disk':out,'raw':table2,'traces':json.dumps(traces,separators=(',',':')),'stats':json.dumps(raw,separators=(',',':')),'idle':fmt(summary['idle_bazel']['pss_MiB']/1024),'heads':'<th class="forge">Forge</th><th class="bazel">Bazel</th>'*5,'verdict':verdict,'memory':mem_note}
for key,val in parts.items():
    html=html.replace('@@'+key+'@@',val)
assert '@@' not in html
(base/'report.html').write_text(html)
