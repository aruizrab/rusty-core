import random,sys
src=open('/tmp/rebuild/fuzz.py').read().split("if __name__")[0]; exec(src)
def mk(i):
    r=random.Random(i); d=lambda: r.choice(['1ms','2ms','4ms','8ms','20ms'])
    a,b=r.choice([('west','east'),('east','west')])
    t=10000; h=t-r.randint(1,60)
    o=''.join(f"  o{k}: {{at: {t+r.randint(-40,110)}ms, who: g, do: {r.choice(['ping','ping','open_session, session: 2','network_close_session','close_session','network_deregister'])}}}\n" for k in range(r.choice([1,1,2])))
    return f"""format: 2
seed: {i}
network: {{plmn: 999-70, slices: ["1"]}}
phones: {{}}
capture: {{interfaces: []}}
radio: {{environment: urban_macro}}
gnbs:
  west: {{id: 000001/24, {r.choice(['','xn: [], '])}tracking_area: "000001", position: {{x: 0, y: 0}}}}
  east: {{id: 000002/24, tracking_area: "000001", position: {{x: 400, y: 0}}}}
groups:
  g: {{count: 1, first_supi: imsi-999700000000001, gnbs: [west, east], points: [{{x: 199, y: 30}}, {{x: 201, y: 30}}], mobility: {{model: path, speed: 1km/h}}}}
limits: {{cell: {{delay: {d()}}}, links: {{n2: {{delay: {d()}}}, sbi: {{delay: {d()}}}, n3: {{delay: {d()}}}, n4: {{delay: {d()}}}, xn: {{delay: {d()}}}}}}}
timeline:
  r: {{at: 1s, who: g, do: register}}
  op: {{at: 2s, who: g, do: open_session}}
  h: {{at: {h}ms, who: g, do: hand_over, to: {b}}}
  w0: {{at: {t}ms, {r.choice(['','for: 300ms, '])}who: {b}, do: switch_off}}
{o}stop: {{at: {r.choice([11000,13000,30000,60000])}ms}}
"""
n0,n=int(sys.argv[2]),int(sys.argv[3]); B=sys.argv[4]
with ThreadPoolExecutor(4) as e: R=list(e.map(lambda i:(i,run(mk(i),f'{i}h')[:2]),range(n0,n0+n)))
c=collections.Counter(x[1][0] for x in R); print(C,dict(c))
k=collections.defaultdict(list)
for i,x in R:
    if x[0]!=0: k[re.sub(r'\d+','#',x[1])].append(i)
for w,ids in k.items(): print(len(ids),w[:150],ids[:10])
