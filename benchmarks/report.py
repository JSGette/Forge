"""Generate an offline HTML report from the per-command JSON and Linux samples."""
import csv
import json
import statistics
import sys
from pathlib import Path

src = Path(sys.argv[1])
def load(name):
    result = json.loads((src/(name+'.json')).read_text())
    assert result['exit'] == 0
    return result

def col(name, rep=False):
    runs = [load(name + '-' + str(i)) for i in range(1,4)] if rep else [load(name)]
    return [statistics.median(r[k] for r in runs) for k in ['seconds','peak_pss_MiB']]

def samples(name):
    with (src/(name+'.csv')).open() as f:
        return [[round(float(r['seconds']),3),round(int(r['pss_KiB'])/1048576,3)] for r in csv.DictReader(f)]

def fmt(x, decimals=2):
    return f'{x:.{decimals}f}'

def row(label, forge, bazel, repeat=False):
    t,m=col(forge,repeat)
    u,n=col(bazel,repeat)
    print(f'<tr><th>{label}</th><td>{fmt(t,3)}</td><td>{fmt(u,3)}</td><td>{fmt(m,1)}</td><td>{fmt(n,1)}</td></tr>')

def table(name, rows):
    print(f'<h2>{name}</h2><div class="scroll"><table><thead><tr><th>Scenario</th><th colspan="2">Wall time, s</th><th colspan="2">Peak PSS, MiB</th></tr><tr><td></td><th>Forge</th><th>Bazel</th><th>Forge</th><th>Bazel</th></tr></thead><tbody>')
    for values in rows:
        row(*values)
    print('</tbody></table></div>')

print("""<!doctype html><html lang="en"><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Forge and Bazel 9.3.3 · Build measurements</title>
<style>
*{box-sizing:border-box}body{max-width:980px;margin:auto;padding:4vw 4vw 6vw;background:#fafbf8;color:#182a36;font:16px/1.53 system-ui,sans-serif}
h1{font-size:clamp(30px,5vw,46px);margin:8px 0;letter-spacing:-.04em;line-height:1.13}
h2{font-size:21px;margin:32px 0 10px;overflow-wrap:anywhere}
.head{font-weight:650;letter-spacing:1px;color:#186655;font-size:13px}
p,li{max-width:85ch}table{width:100%;border-collapse:collapse;min-width:530px;font-variant-numeric:tabular-nums}
td,th{padding:9px 12px;border-bottom:1px solid #d5dfe0;text-align:right}
tr>*:first-child{text-align:left}tbody th{font-weight:500}thead{background:#e8eeed}
thead tr+tr th:nth-child(even),tbody td:nth-child(even){color:#006d5a}
thead tr+tr th:nth-child(odd),tbody td:nth-child(odd){color:#344aba}
tr>*:nth-child(2),tbody tr>*:nth-child(4),thead tr+tr>*:nth-child(4){border-left:1px solid #d5dfe0}
.scroll{overflow-x:auto}.plots{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(320px,100%),1fr));gap:15px}
figure{margin:0;padding:16px;border:1px solid #d5dfe0;background:white;border-radius:9px}
canvas{display:block;width:100%;height:200px;cursor:crosshair}
output{font-variant-numeric:tabular-nums;font-size:14px}
small{display:block;color:#476271;margin-top:8px}code{font-size:.92em;overflow-wrap:anywhere}
</style>
<body><div class="head">BAZEL MASTER · 1D29529090D6 · LINUX X86-64</div>
<h1>Forge and Bazel 9.3.3</h1>
<p>Historical comparison on the same revision. The systems use different libraries, toolchains and packaging strategies.</p>""")
body = all((src / f'{tool}-body-{i}.json').exists()
           for tool in ('forge','bazel') for i in range(1,4))
if (src/'packaging-series.txt').exists():
    print("<p>Both builders ran the method edits in this series. Other Bazel rows come from the earlier experiment on the same commit with the same resource limits.</p>")
table('//src:bazel', [
('Empty action cache','isolated-full','bazel-full'),
('No changes','isolated-warm','bazel-warm',True),
('Comment in Bazel.java','forge-edit','bazel-edit'),
*([('Edit to main in Bazel.java','forge-body','bazel-body',True)] if body else [])])
print("""<h2>Memory during the first build</h2>
<div class="plots"><figure><b>Forge</b><canvas></canvas><output></output></figure>
<figure><b>Bazel</b><canvas></canvas><output></output></figure></div>
<small>Both plots use the same memory scale in GiB. The x-axis shows elapsed seconds for each build. Move the pointer to inspect samples.</small>""")
series = [samples('isolated-full'), samples('bazel-full')]
if body:
    print('''<h2>Memory after editing main</h2>
<div class="plots"><figure><b>Forge</b><canvas></canvas><output></output></figure>
<figure><b>Bazel</b><canvas></canvas><output></output></figure></div>
<small>The plots show the first of three edits. The table shows separate medians for wall time and peak memory.</small>''')
    series.extend([samples('forge-body-1'),samples('bazel-body-1')])
print('<script>const series='+json.dumps(series,separators=(',',':'))+';')
print("""
document.querySelectorAll('figure').forEach((el,i)=>{
 const values=series[i], end=values.at(-1)[0], color=['#006d5a','#344aba'][i%2];
 const c=el.querySelector('canvas'),out=el.querySelector('output'),g=c.getContext('2d');
 const limit=Math.max(i<2?5.5:3,...series.slice(i-i%2,i-i%2+2).flat().map(v=>Math.ceil(v[1])));
 const peak=values.reduce((p,v)=>p[1]>v[1]?p:v);
 function draw(at){
 const w=c.clientWidth,h=c.clientHeight,d=window.devicePixelRatio||1;
 c.width=w*d;c.height=h*d;g.scale(d,d);
 const x=t=>26+t/end*(w-48),y=m=>h-26-m*(h-42)/limit;
 g.font='12px system-ui';g.textAlign='right';g.fillStyle='#476271';
 for(let j=0;j<=limit;j++){g.fillText(j,19,y(j)+4);g.strokeStyle='#e6eceb';g.beginPath();g.moveTo(26,y(j));g.lineTo(w-22,y(j));g.stroke()}
 g.textAlign='center';for(let j=0;j<=4;j++){g.fillText(Math.round(end*j/4),x(end*j/4),h-6)}
 g.beginPath();values.forEach(([t,m])=>g.lineTo(x(t),y(m)));g.strokeStyle=color;g.lineWidth=1.3;g.stroke();
 g.lineTo(x(end),y(0));g.lineTo(x(0),y(0));g.closePath();g.fillStyle=color+'1f';g.fill();
 const v=at===undefined?peak:values.find(p=>x(p[0])>=at)||values.at(-1);
 g.fillStyle=color;g.beginPath();g.arc(x(v[0]),y(v[1]),4,0,Math.PI*2);g.fill();
 out.textContent=(at===undefined?'Peak · ':'')+v[0].toFixed(1)+' s · '+v[1].toFixed(2)+' GiB';
 }
 new ResizeObserver(()=>draw()).observe(c);c.onpointermove=e=>draw(e.offsetX);c.onpointerleave=()=>draw();draw();
});
</script>""")
if (src/'forge-cc-cold.json').exists():
    table('//src/tools/simple_catter:simple_catter', [
    ('Empty action cache','forge-cc-cold','bazel-cc-cold'),
    ('No changes','forge-cc-warm','bazel-cc-warm',True),
    ('Comment in .cc','forge-cc-edit','bazel-cc-edit',True)])
print("""<h2>How to interpret these results</h2>
<ul><li>Debian 13 with 4 CPUs, 16 GiB RAM and three concurrent actions. Dependencies and tools were provisioned in advance. The OS page cache was retained. The first run includes starting a fresh Bazel server.</li>
<li>Wall time runs from client startup to exit. We sampled process-tree PSS from /proc, including the Bazel server and workers. PSS apportions shared pages between processes. Sampling at 20–100 ms can miss brief peaks.</li>
<li>Unchanged builds, method edits and C++ rebuilds use medians of three runs. Other rows are single observations. Time and peak memory are aggregated separately.</li>
<li>For //src:bazel, Bazel used the upstream .bazelrc and ran 8,843 actions, including Protobuf and gRPC compilation. Forge used prepared libraries and 42 grouped actions. The dependencies and output bytes differ.</li>
<li>Method edits change stderr. We checked the resulting program after stopping the timer. A comment leaves the logic unchanged and cannot predict the cost of an API change.</li></ul></body></html>""")
