import os, pty, sys, time, select, resource, subprocess
def run(args, cwd, quit_after=1.0):
    t0=time.perf_counter()
    pid, fd = pty.fork()
    if pid==0:
        os.chdir(cwd); os.environ["TERM"]="xterm-256color"
        os.execv(args[0], args)
    import fcntl, termios, struct
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 140, 0, 0))
    first=None; buf=b""
    end=time.perf_counter()+quit_after
    sent=False
    while True:
        r,_,_=select.select([fd],[],[],0.05)
        if r:
            try: d=os.read(fd,65536)
            except OSError: break
            if not d: break
            buf+=d
            if first is None and len(buf)>200: first=time.perf_counter()-t0
        if not sent and time.perf_counter()>end:
            os.write(fd,b"\x11"); sent=True
        if sent and time.perf_counter()>end+3: break
        try:
            w,_,_=os.wait4(pid, os.WNOHANG)
            if w: break
        except ChildProcessError: break
    _,st,ru=os.wait4(pid,0) if False else (0,0,None)
    return first, len(buf), time.perf_counter()-t0
import sys
# Resolve the binary to an absolute path BEFORE the child chdirs to
# the target cwd: a relative path (e.g. target/release/tide from the
# repo root) would otherwise fail execv after chdir($HOME), and the
# child's traceback bytes would masquerade as a fast first frame.
args=[os.path.abspath(sys.argv[1])]+sys.argv[3:]
for i in range(3):
    f,n,tot=run(args, sys.argv[2])
    print(f"first-output {(f or 0)*1000:.0f} ms, bytes {n}, total {tot:.2f}s")
