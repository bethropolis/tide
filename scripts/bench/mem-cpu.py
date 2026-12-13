import os, pty, sys, time, select, subprocess, fcntl, termios, struct
exe, cwd, *rest = sys.argv[1:]
pid, fd = pty.fork()
if pid==0:
    os.chdir(cwd); os.environ["TERM"]="xterm-256color"; os.execv(exe,[exe]+rest)
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH",40,140,0,0))
def drain(t):
    end=time.time()+t
    while time.time()<end:
        r,_,_=select.select([fd],[],[],0.05)
        if r:
            try: os.read(fd,65536)
            except OSError: return
def ps():
    o=subprocess.run(["ps","-o","rss=,%cpu=,time=","-p",str(pid)],capture_output=True,text=True).stdout.split()
    return o
drain(3); a=ps()
t0=time.time()
for _ in range(60): os.write(fd,b"\x1b[B"); drain(0.01)   # 60 Down keys
drain(1); b=ps()
for _ in range(30): os.write(fd,b"\x1b[6~"); drain(0.01)     # PageDown
drain(1); c=ps()
os.write(fd,b"i"); 
t1=time.time()
for ch in b"hello world": os.write(fd,bytes([ch])); drain(0.005)
drain(1); d=ps()
# idle cpu: cpu time delta over 5s
x=subprocess.run(["ps","-o","cputime=","-p",str(pid)],capture_output=True,text=True).stdout.strip(); drain(5)
y=subprocess.run(["ps","-o","cputime=","-p",str(pid)],capture_output=True,text=True).stdout.strip()
print(f"after-start rss={int(a[0])/1024:.1f}MiB | after 60 Down rss={int(b[0])/1024:.1f}MiB | after 30 PgDn rss={int(c[0])/1024:.1f}MiB | after typing rss={int(d[0])/1024:.1f}MiB | cputime before idle5s={x} after={y}")
os.write(fd,b"\x1b\x11"); time.sleep(0.3)
