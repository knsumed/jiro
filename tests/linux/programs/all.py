"""What Python programs ask of the system: threads, children, sockets,
asyncio, sqlite3, TLS, locks, maps, processes that share memory, signals.
Run by run.sh, in its folder (c.pem and k.pem are from its openssl part)."""
import asyncio
import fcntl
import mmap
import multiprocessing
import os
import shutil
import signal
import socket
import sqlite3
import ssl
import subprocess
import sys
import tempfile
import threading
import time
import traceback
from concurrent.futures import ProcessPoolExecutor
from multiprocessing import shared_memory

parts = []


def part(f):
    parts.append(f)


def refused(error, f, *args):
    try:
        f(*args)
    except error as e:
        return e
    raise AssertionError(f"not refused: {f} {args}")


@part
def threads():
    n, lock = [0], threading.Lock()

    def add():
        for _ in range(200):
            with lock:
                n[0] += 1
    all = [threading.Thread(target=add) for _ in range(8)]
    for t in all:
        t.start()
    for t in all:
        t.join()
    assert n[0] == 1600
    c = threading.Condition()
    with c:
        assert not c.wait(0.05)


@part
def children():
    assert subprocess.check_output(["echo", "x"]) == b"x\n"
    r = subprocess.run("cat; exit 3", shell=True, input=b"abc", capture_output=True)
    assert (r.returncode, r.stdout) == (3, b"abc")
    p = subprocess.Popen(["sleep", "30"], start_new_session=True)
    assert os.getsid(p.pid) == p.pid
    os.killpg(p.pid, signal.SIGTERM)
    assert p.wait() == -signal.SIGTERM
    refused(subprocess.TimeoutExpired, lambda: subprocess.run(["sleep", "30"], timeout=0.3))
    assert subprocess.Popen(["true"], process_group=0).wait() == 0


@part
def sockets():
    s = socket.create_server(("127.0.0.1", 0))

    def serve():
        c, _ = s.accept()
        with c:
            c.sendall(c.recv(100) * 2)
    t = threading.Thread(target=serve)
    t.start()
    with socket.create_connection(s.getsockname(), timeout=5) as c:
        c.sendall(b"hey")
        assert c.makefile("rb").read() == b"heyhey"
    t.join()


@part
def tasks():
    async def echo(r, w):
        w.write(await r.readline())
        await w.drain()
        w.close()

    async def main():
        server = await asyncio.start_server(echo, "127.0.0.1", 0)
        r, w = await asyncio.open_connection(*server.sockets[0].getsockname())
        w.write(b"line\n")
        assert await r.readline() == b"line\n"
        w.close()
        server.close()
        p = await asyncio.create_subprocess_exec("echo", "sub", stdout=subprocess.PIPE)
        assert await p.communicate() == (b"sub\n", None) and p.returncode == 0
        await asyncio.gather(*[asyncio.sleep(0.05) for _ in range(20)])
        try:
            await asyncio.wait_for(asyncio.sleep(5), 0.1)
            raise AssertionError("no timeout")
        except TimeoutError:
            pass
        assert await asyncio.to_thread(lambda: 5) == 5
    asyncio.run(main())


@part
def sql():
    for f in ("py.db", "py.db-wal", "py.db-shm"):
        if os.path.exists(f):
            os.unlink(f)
    d = sqlite3.connect("py.db", isolation_level=None)
    d.execute("pragma journal_mode=wal")
    d.execute("create table t(a)")
    d.execute("begin immediate")
    d.executemany("insert into t values(?)", [(i,) for i in range(100)])
    # Another connection, then another program, can't write now.
    other = sqlite3.connect("py.db", timeout=0.1)
    assert other.execute("select count(*) from t").fetchone()[0] == 0
    assert "locked" in str(refused(sqlite3.OperationalError, other.execute, "begin immediate"))
    code = "import sqlite3; sqlite3.connect('py.db', timeout=0.1).execute('begin immediate')"
    assert "locked" in subprocess.run([sys.executable, "-c", code], capture_output=True, text=True).stderr
    d.execute("commit")
    assert other.execute("select count(*) from t").fetchone()[0] == 100


@part
def tls():
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain("c.pem", "k.pem")
    a, b = socket.socketpair()

    def serve():
        with context.wrap_socket(a, server_side=True) as s:
            s.sendall(s.recv(100).upper())
    t = threading.Thread(target=serve)
    t.start()
    with ssl.create_default_context(cafile="c.pem").wrap_socket(b, server_hostname="localhost") as s:
        s.sendall(b"tls")
        assert s.recv(10) == b"TLS"
    t.join()


@part
def locks():
    code = "import fcntl; fcntl.%s(open('lk', 'w'), fcntl.LOCK_EX | fcntl.LOCK_NB)"
    free = lambda kind: subprocess.run([sys.executable, "-c", code % kind], stderr=subprocess.DEVNULL).returncode == 0
    with open("lk", "w") as f:
        fcntl.lockf(f, fcntl.LOCK_EX)
        assert not free("lockf")
        fcntl.lockf(f, fcntl.LOCK_UN)
        assert free("lockf")
        fcntl.flock(f, fcntl.LOCK_EX)
        assert not free("flock")
    assert free("flock")


@part
def maps():
    with open("map", "wb") as f:
        f.write(b"a" * 10000)
    with open("map", "r+b") as f, mmap.mmap(f.fileno(), 0) as m:
        m[5:8] = b"xyz"
        m.flush()
        m.resize(50000)
        m[49999] = 65
    with open("map", "rb") as f:
        text = f.read()
    assert len(text) == 50000 and text[4:9] == b"axyza" and text[-1] == 65


@part
def pools():
    with multiprocessing.Pool(2) as p:
        assert p.map(abs, [-1, -2, 3]) == [1, 2, 3]
    with multiprocessing.get_context("fork").Pool(2) as p:
        assert p.map(abs, [-1, -2, 3]) == [1, 2, 3]
    with ProcessPoolExecutor(2) as e:
        assert list(e.map(abs, [-5])) == [5]
    s = shared_memory.SharedMemory(create=True, size=100)
    s.buf[0] = 7
    again = shared_memory.SharedMemory(s.name)
    assert again.buf[0] == 7
    again.close()
    s.close()
    s.unlink()


@part
def calls():
    os.close(os.pidfd_open(os.getpid()))
    e = os.eventfd(3, os.EFD_SEMAPHORE)
    assert os.eventfd_read(e) == 1
    t = os.timerfd_create(time.CLOCK_MONOTONIC)
    os.timerfd_settime(t, initial=0.05)
    assert int.from_bytes(os.read(t, 8), "little") == 1
    m = os.memfd_create("m", os.MFD_ALLOW_SEALING)
    fcntl.fcntl(m, fcntl.F_ADD_SEALS, fcntl.F_SEAL_WRITE)
    refused(PermissionError, os.write, m, b"1")
    before = time.process_time()
    sum(range(300000))
    assert time.process_time() > before


@part
def folders():
    with tempfile.TemporaryDirectory() as d:
        shutil.copytree("d", d + "/x")
        os.rename(d + "/x", d + "/y")
        name = d + "/y/é"
        open(name, "w").close()
        assert "é" in os.listdir(d + "/y")
        os.chmod(name, 0o444)
        os.utime(name, (1e9, 1e9))
        s = os.stat(name)
        assert s.st_mode & 0o777 == 0o444 and s.st_mtime == 1e9
        with tempfile.TemporaryFile() as f:
            f.write(b"1" * 100)
            f.seek(0)
            assert len(f.read()) == 100


@part
def signals():
    got = []
    signal.signal(signal.SIGALRM, lambda *_: got.append("alarm"))
    signal.signal(signal.SIGCHLD, lambda *_: got.append("child"))
    signal.setitimer(signal.ITIMER_REAL, 0.05)
    time.sleep(0.3)
    subprocess.run(["true"])
    assert got == ["alarm", "child"]


if __name__ == "__main__":
    bad = 0
    for f in parts:
        try:
            f()
            print("python:", f.__name__, flush=True)
        except Exception:
            traceback.print_exc()
            bad += 1
    sys.exit(bad)
