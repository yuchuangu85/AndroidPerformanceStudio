# Regenerate the synthetic Perfetto trace, using only protobuf wire primitives.
# Run: python3 rust-desktop/crates/aps-perfetto/tests/fixtures/build-memory-impact.py
# Field IDs are from the repository Perfetto trace/ftrace/ps proto definitions.
from pathlib import Path
def v(n):
    out = bytearray()
    while n > 127:
        out.append((n & 127) | 128)
        n >>= 7
    out.append(n)
    return bytes(out)

def f(n, x):
    if isinstance(x, int):
        return v(n<<3)+v(x)
    if isinstance(x, str):
        x = x.encode()
    return v(n<<3|2)+v(len(x))+x

def msg(*pairs):
    return b''.join(f(n,x) for n,x in pairs)

def proc(pid, name):
    return f(1,msg((1,pid),(2,1),(3,name),(5,10000+pid)))
def e(ts,pid,field,value):
    return f(2,msg((1,ts),(2,pid),(field,value)))
def pr(ts,pid,text):
    return e(ts,pid,3,f(2,text))
def gc(start,end,pid,label):
    return pr(start,pid,f"B|{pid}|{label}") + pr(end,pid,f"E|{pid}")
def sw(ts,pid1,prev_state,pid2):
    return e(ts,pid1,4,msg((1,"thread"+str(pid1)),(2,pid1),(4,prev_state),(5,"thread"+str(pid2)),(6,pid2)))
def fault(ts,pid):
    return e(ts,pid,327,f(1,"page_fault_user"))

tree = f(1,f(2,proc(30,"com.example.impact")+proc(40,"other.impact")+proc(2,"kernel")))
events=sw(90,2,1,30) + sw(100,30,0,2)
events+=gc(103,109,30,"Background concurrent copying GC")
events+=e(104,30,46,f(1,1))+e(108,30,47,f(1,2))
events+=fault(110,30)+e(111,2,48,f(1,0))+e(112,2,45,f(1,7))
events+=gc(113,116,40,"Other concurrent copying GC")+fault(114,40)
events+=sw(120,2,1,30)+gc(121,124,30,"monitor contention with Owner")
events+=sw(126,30,2,2)+e(127,2,18,msg((1,30),(3,1)))
events+=fault(128,30)+sw(135,2,1,30)+sw(141,30,1,2)
events += e(160,30,240,msg((1,"thread30"),(2,30)))
events += e(170,2,235,msg((1,30),(2,"reused30"))) + gc(176,180,30,"Reused concurrent copying GC") + fault(178,30)
for n in range(101):
    events += fault(200+n,30)
events += pr(456,2,"I|2|end")
trace = tree + f(1,f(1,f(1,0)+events))
Path(__file__).with_name("memory-impact.pftrace").write_bytes(trace)
