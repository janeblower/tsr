#!/usr/bin/env python3
"""Closed-stand benchmark of a torrent streaming server.

run.py --work DIR --target ts,new --scenarios full,paced --runs 3 --out x.jsonl

Everything runs in a private network namespace with only loopback, so DHT,
public trackers and UPnP are unreachable. DIR must hold bin/btbench,
data/test.mkv (btbench gen) and the server binaries, torrserver and tsr.
"""
import argparse, hashlib, json, os, shutil, signal, statistics, subprocess, sys, threading, time, urllib.error, urllib.request
from pathlib import Path

MIB = 1 << 20
GIB = 1 << 30
TICK = os.sysconf("SC_CLK_TCK")
# With a last piece of a few blocks, as when a film is followed by its subtitles.
TAIL = 100_000
FILE_LEN = GIB + TAIL


def http(method, url, body=None, ctype="application/json", timeout=30):
    req = urllib.request.Request(url, data=body, method=method, headers={"Content-Type": ctype})
    with urllib.request.urlopen(req, timeout=timeout) as r:
        return r.read()


def wait_http(url, proc, timeout=60):
    start = time.time()
    while time.time() - start < timeout:
        if proc.poll() is not None:
            raise RuntimeError(f"server exited with {proc.returncode}")
        try:
            http("GET", url, timeout=2)
            return time.time() - start
        except urllib.error.HTTPError:
            return time.time() - start  # an error page is a server too
        except OSError:
            time.sleep(0.02)
    raise RuntimeError("server did not start")


class TorrServer:
    base = "http://127.0.0.1:8090"
    # Differences from the defaults; everything else is untouched.
    overrides = dict(DisableDHT=True, DisablePEX=True, DisableUPNP=True, EnableLPD=False,
                     EnableBonjour=False, RetrackersMode=0)

    def __init__(self, work, state, cache):
        self.cmd = [work / "bin/torrserver", "-d", state, "-i", "127.0.0.1", "-p", "8090"]
        self.cache = cache

    def configure(self):
        sets = json.loads(http("POST", self.base + "/settings", b'{"action":"get"}'))
        sets.update(self.overrides, CacheSize=self.cache * MIB)
        http("POST", self.base + "/settings", json.dumps({"action": "set", "sets": sets}).encode(), timeout=60)

    def add(self, torrent):
        b = "btbenchboundary"
        body = (f'--{b}\r\nContent-Disposition: form-data; name="file"; filename="t.torrent"\r\n\r\n'.encode()
                + torrent + f"\r\n--{b}--\r\n".encode())
        r = json.loads(http("POST", self.base + "/torrent/upload", body, f"multipart/form-data; boundary={b}"))
        self.hash = r["hash"]

    def add_magnet(self, torrent):
        self.hash = hashlib.sha1(torrent[torrent.index(b"4:info") + 6:-1]).hexdigest()
        link = f"magnet:?xt=urn:btih:{self.hash}&tr=http%3A%2F%2F127.0.0.1%3A7000%2Fannounce"
        http("POST", self.base + "/torrents", json.dumps({"action": "add", "link": link}).encode(), timeout=60)

    def url(self):
        return f"{self.base}/stream/test.mkv?link={self.hash}&index=1&play"


class New(TorrServer):
    """TSR: the same API, but flags instead of settings."""
    base = "http://127.0.0.1:8095"

    def __init__(self, work, state, cache):
        self.cmd = [work / "bin/tsr", "--listen", "127.0.0.1:8095", "--dir", state, "--cache", str(cache),
                    "--allow-loopback"]

    def configure(self):
        pass


TARGETS = {"ts": TorrServer, "new": New}

SWARM = ["-peers", "25", "-rate", str(1250000), "-delay", "50ms"]
FAST = ["-peers", "8"]
GET4 = ["-off", ",".join(str(i * FILE_LEN // 4) for i in range(4)), "-len", str(FILE_LEN // 4)]
# name: (seeder args, client subcommand, client args, seconds observed after the stream)
SCENARIOS = {
    "idle": (FAST, None, None, 60),
    "full": (FAST, "get", [], 62),
    "fullq": (FAST, "get", [], 0),
    **{f"full-{modes}": ([*FAST, "-modes", modes], "get", [], 0) for modes in ("mse", "utp")},
    "full1": (["-peers", "1"], "get", [], 0),
    "paced": (FAST, "get", ["-rate", "5e6", "-len", str(330 * 10**6)], 0),
    "par4": (FAST, "get", GET4, 0),
    "seek": (FAST, "seek", [], 0),
    "swarm-seek": (SWARM, "seek", ["-len", str(4 * MIB)], 0),
    # 1.5 times the bitrate in all: what waits for whole pieces runs dry here.
    "swarm-tight": (["-peers", "25", "-rate", "150000", "-delay", "50ms"], "get",
                    ["-rate", "2.5e6", "-len", str(80 * 10**6)], 0),
    # One way to connect each, and all of them; the torrent is added by a magnet link.
    **{f"magnet-{modes}": ([*SWARM, "-modes", modes.replace("+", ","), "-metadata"], "get",
                           ["-rate", "5e6", "-len", str(100 * 10**6)], 0)
       for modes in ("open", "mse", "utp", "utp-mse", "any+open+mse+utp+utp-mse")},
    # Four peers take from the server all it gives, or no more than a line of 80 Mbit/s would.
    "upload": ([*SWARM, "-leeches", "4"], "get", ["-rate", "5e6", "-len", str(330 * 10**6)], 0),
    "upload-paced": ([*SWARM, "-leeches", "4", "-leech-rate", "2.5e6"], "get",
                     ["-rate", "5e6", "-len", str(330 * 10**6)], 0),
    "swarm-paced": (SWARM, "get", ["-rate", "5e6", "-len", str(330 * 10**6)], 0),
}


class Sampler(threading.Thread):
    """Reads /proc of the server only; the seeder and the client are never counted."""

    def __init__(self, pid):
        super().__init__(daemon=True)
        self.pid, self.rows, self.stop = pid, [], threading.Event()

    def cpu(self):
        f = Path(f"/proc/{self.pid}/stat").read_text().rsplit(")", 1)[1].split()
        return int(f[11]) / TICK, int(f[12]) / TICK

    def status(self):
        d = {}
        for line in Path(f"/proc/{self.pid}/status").read_text().splitlines():
            k, v = line.split(":", 1)
            if k in ("VmHWM", "VmRSS", "RssAnon"):
                d[k] = int(v.split()[0]) / 1024
            elif k == "Threads":
                d[k] = int(v)
        return d

    def ctxt(self):
        n = 0
        for t in Path(f"/proc/{self.pid}/task").iterdir():
            try:
                for line in (t / "status").read_text().splitlines():
                    if "ctxt_switches" in line:
                        n += int(line.split()[1])
            except OSError:
                pass
        return n

    def run(self):
        while not self.stop.wait(0.25):
            try:
                self.rows.append((time.time(), self.status()))
            except (OSError, ValueError):
                return

    def between(self, a, b, key):
        v = [s[key] for t, s in self.rows if a <= t <= b and key in s]
        return round(statistics.median(v), 1) if v else None


class Stand:
    """The seeder and a configured server, both killed at the end."""

    def __init__(self, work, target, seeder_args, cache):
        state = work / "state"
        shutil.rmtree(state, ignore_errors=True)
        state.mkdir()
        self.bench, self.data = work / "bin/btbench", work / "data/test.mkv"
        self.srv = TARGETS[target](work, state, cache)
        self.seeder_args, self.log, self.running = seeder_args, work / "server.log", []

    def start(self, cmd, **files):
        self.running.append(subprocess.Popen(cmd, **files))
        return self.running[-1]

    def __enter__(self):
        try:
            seeder = self.start([self.bench, "seed", "-file", self.data, *self.seeder_args])
            with open(self.log, "w") as log:
                self.proc = self.start(self.srv.cmd, stdout=log, stderr=log)
            wait_http("http://127.0.0.1:7000/stats", seeder)
            self.ready_s = round(wait_http(self.srv.base + "/echo", self.proc), 3)
            self.srv.configure()
        except BaseException:
            self.__exit__()
            raise
        return self

    def __exit__(self, *_):
        for p in self.running:
            p.kill()
            p.wait()

    def add(self, piece):
        add = self.srv.add_magnet if "-metadata" in self.seeder_args else self.srv.add
        add(Path(f"{self.data}.{piece}m.torrent").read_bytes())


def private_network():
    """Runs this program again in a network namespace with nothing but loopback."""
    if os.environ.get("BTBENCH_NS") != "1":
        os.environ["BTBENCH_NS"] = "1"
        os.execvp("unshare", ["unshare", "-Urnm", sys.executable, *sys.argv])
    subprocess.check_call(["ip", "link", "set", "lo", "up"])


def one_run(work, target, scenario, piece, cache, attach=None):
    seeder_args, cmd, client_args, linger = SCENARIOS[scenario]
    load1 = os.getloadavg()[0]
    sha, net = map(float, subprocess.check_output([work / "bin/btbench", "calib"]).split())
    res = dict(target=target, scenario=scenario, piece_mib=piece, cache_mib=cache, load1=load1, calib_s=sha,
               calib_net_s=net)
    try:
        with Stand(work, target, seeder_args, cache) as stand:
            measure(stand, res, piece, cmd, client_args, linger, attach)
    except Exception as e:
        res["error"] = repr(e)
    return res


def measure(stand, res, piece, cmd, client_args, linger, attach):
    pid = stand.proc.pid
    res["ready_s"] = stand.ready_s
    time.sleep(2)
    sm = Sampler(pid)
    sm.start()
    u0, s0 = sm.cpu()
    if cmd:
        c0 = sm.ctxt()
        stand.add(piece)
        tool = None
        if attach:
            tool = subprocess.Popen(attach.replace("{pid}", str(pid)).split())
            time.sleep(1)
        t0 = time.time()
        out = json.loads(subprocess.check_output(
            [stand.bench, cmd, "-url", stand.srv.url(), "-file", stand.data, *client_args]))
        t1 = time.time()
        u1, s1 = sm.cpu()
        sent = json.loads(http("GET", "http://127.0.0.1:7000/stats"))
        if tool:
            tool.send_signal(signal.SIGINT)
            tool.wait()
        st = sm.status()
        delivered = sum(r["bytes"] for r in out)
        res.update(
            ok=all(r["ok"] for r in out) and sent["wrong"] == 0, given=sent["given"], refused=sent["refused"],
            wall_s=round(t1 - t0, 3), delivered=delivered,
            downloaded=sent["sent"], peers=sent["conns"], user_s=round(u1 - u0, 2), sys_s=round(s1 - s0, 2),
            cpu_per_gib=round((u1 + s1 - u0 - s0) / max(delivered, 1) * GIB, 3),
            cpu_per_gib_downloaded=round((u1 + s1 - u0 - s0) / max(sent["sent"], 1) * GIB, 3),
            mib_s=round(delivered / MIB / (t1 - t0), 1), hwm=round(st["VmHWM"], 1),
            rss_steady=sm.between(t0 + (t1 - t0) / 2, t1, "VmRSS"),
            anon_steady=sm.between(t0 + (t1 - t0) / 2, t1, "RssAnon"),
            threads=max((s["Threads"] for t, s in sm.rows), default=st["Threads"]),
            ctxt_live_threads=sm.ctxt() - c0, streams=out)
    if linger:
        u2, s2 = sm.cpu()
        t2 = time.time()
        time.sleep(linger)
        u3, s3 = sm.cpu()
        st = sm.status()
        now = time.time()
        res.update(after_s=linger, after_cpu_pct=round((u3 + s3 - u2 - s2) / (now - t2) * 100, 3),
                   after_rss=round(st["VmRSS"], 1), after_anon=round(st["RssAnon"], 1),
                   after_threads=st["Threads"], hwm_total=round(st["VmHWM"], 1))
    sm.stop.set()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--work", type=Path, required=True)
    ap.add_argument("--target", default="ts", help=",".join(TARGETS))
    ap.add_argument("--scenarios", default="fullq")
    ap.add_argument("--pieces", default="4")
    ap.add_argument("--cache", type=int, default=64, help="MiB")
    ap.add_argument("--runs", type=int, default=3)
    ap.add_argument("--out", type=Path)
    ap.add_argument("--attach", help="profiler to run beside the server, e.g. 'strace -f -c -o /tmp/x -p {pid}'; "
                                     "it slows the server down, do not mix with measurements")
    a = ap.parse_args()
    a.work = a.work.resolve()
    if a.out:
        a.out = a.out.resolve()
    private_network()
    # Targets alternate inside each round, so slow drift of the host hits all of them alike.
    for scenario in a.scenarios.split(","):
        for piece in a.pieces.split(","):
            for run in range(a.runs):
                for target in a.target.split(","):
                    r = one_run(a.work, target, scenario, int(piece), a.cache, a.attach)
                    r["run"] = run
                    print(json.dumps({k: v for k, v in r.items() if k != "streams"}), flush=True)
                    if a.out:
                        with open(a.out, "a") as f:
                            f.write(json.dumps(r) + "\n")


if __name__ == "__main__":
    main()
