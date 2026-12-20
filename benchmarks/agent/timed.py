"""Contain Bazel server even on container images with a non-reaping PID 1."""
import ctypes,os,subprocess,threading,sys,time,json
import measure
assert ctypes.CDLL(None).prctl(36,1,0,0,0)==0
result=subprocess.run([sys.executable,'measure.py','bazel','cold','warm1','warm2','warm3','warm4','warm5','edit1','edit2','edit3','restore'])
if result.returncode==0:
    server=measure.daemon()
    if server:
        time.sleep(10)
        state=measure.snapshot(None,server)
        (measure.logs/'idle.json').write_text(json.dumps({'pid':server.pid,'delay_s':10,'pss_MiB':state[2]/1024,'rss_MiB':state[1]/1024}))
        if server.ppid()==os.getpid():
            threading.Thread(target=os.waitpid,args=(server.pid,0),daemon=True).start()
        subprocess.run(['./bz','shutdown'],check=True)
sys.exit(result.returncode)
