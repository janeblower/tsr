#!/usr/bin/env python3
"""The real program under what may happen to it: killed at any moment, a bad network, a full disk, an S3 that
fails, settings changed while films are read and stored.

chaos.py --work DIR --seed 1 --seconds 300

DIR holds bin/btbench, bin/tsr and a small data/test.mkv (btbench gen -size 48100000). Afterwards every time all
settles, the lists and settings are those the server has agreed to, and no byte of a file is wrong. The seed gives
the same plan, though not the same moments. Exits with 1 if anything is amiss; DIR/chaos.log has the log of the server.
"""
import argparse, collections, hashlib, http.client, http.server, json, os, random, re, shutil, signal, subprocess, sys, threading, time
import urllib.error, urllib.parse
from pathlib import Path
from types import SimpleNamespace

from hang import Broken, Reader
from run import MIB, http as ask, private_network, wait_http

BASE, S3 = "http://127.0.0.1:8095", ("127.0.0.1", 9000)
SETTINGS = {
    "cache": [16, 20, 64],
    "read_ahead": [30, 75, 100],
    "by_time": [False, True],
    "connections": [5, 8, 50],
    "upload_limit": [None, 0, 500],
    "utp": [False, True],
    "pex": [False, True],
    "encryption": ["off", "auto", "on"],
    "encryption_thread": [False, True],
}
# What the program takes besides the cache, in MiB.
REST = 100
# How long the server waits for the first byte of a request, in seconds.
HEAD = 10


class Bucket(http.server.BaseHTTPRequestHandler):
    """An S3 in memory. `trouble` is what it does instead of its work."""

    objects, uploads, trouble, lock = {}, {}, None, threading.Lock()
    protocol_version = "HTTP/1.1"

    def handle_one_request(self):
        try:
            super().handle_one_request()
        except OSError:
            self.close_connection = True

    def log_message(self, text, *parts):
        self.log.write(f"=== S3 ({self.trouble or 'works'}): {text % parts}\n".encode())

    def reply(self, status, body=b"", **headers):
        self.send_response(status)
        for name, value in headers.items():
            self.send_header(name.replace("_", "-"), value)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(body)

    def work(self):
        body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        trouble = self.trouble
        if trouble == "stalls":
            time.sleep(20)
        if trouble in ("stalls", "hangs up"):
            self.close_connection = True
            return
        if trouble == "refuses":
            return self.reply(503, b"<Error><Code>SlowDown</Code></Error>")
        status, answer, headers = self.serve(body)
        if trouble == "forgets":  # all is done, but nobody is told
            self.close_connection = True
            return
        self.reply(status, answer, **headers)

    do_GET = do_HEAD = do_PUT = do_POST = do_DELETE = work

    def serve(self, body):
        url = urllib.parse.urlsplit(self.path)
        name = urllib.parse.unquote(url.path).removeprefix("/films").lstrip("/")
        query = dict(urllib.parse.parse_qsl(url.query, keep_blank_values=True))
        missing = 404, b"<Error><Code>NoSuchKey</Code></Error>", {}
        with self.lock:
            if "uploadId" in query:
                parts = self.uploads.get(query["uploadId"])
                if parts is None:
                    return 404, b"<Error><Code>NoSuchUpload</Code></Error>", {}
                if self.command == "PUT":
                    parts[int(query["partNumber"])] = body
                    return 200, b"", {"ETag": '"a"'}
                if self.command == "GET":
                    told = "".join(f"<Part><PartNumber>{n}</PartNumber><Size>{len(part)}</Size><ETag>\"a\"</ETag></Part>"
                                   for n, part in sorted(parts.items()))
                    return 200, told.encode(), {}
                del self.uploads[query["uploadId"]]
                if self.command == "POST":
                    self.objects[name] = b"".join(part for _, part in sorted(parts.items()))
                return 200, b"", {}
            if self.command == "GET" and "prefix" in query:
                found = [key for key in sorted(self.objects) if key.startswith(query["prefix"])]
                return 200, "".join(f"<Contents><Key>{key}</Key></Contents>" for key in found[:1]).encode(), {}
            if self.command == "POST":
                upload = f"id{random.getrandbits(64)}"
                self.uploads[upload] = {}
                return 200, f"<UploadId>{upload}</UploadId>".encode(), {}
            if self.command == "PUT":
                self.objects[name] = body
                return 200, b"", {}
            if self.command == "DELETE":
                self.objects.pop(name, None)
                return 204, b"", {}
            data = self.objects.get(name)
        if data is None:
            return missing
        span = re.match(r"bytes=(\d+)-(\d*)", self.headers.get("Range", ""))
        if not span:
            return 200, data, {}
        start, end = int(span[1]), int(span[2] or len(data) - 1)
        return 206, data[start:end + 1], {"Content_Range": f"bytes {start}-{end}/{len(data)}"}


class Chaos:
    def __init__(self, work, seed):
        self.work, self.random, self.problems = work, random.Random(seed), []
        self.log = Bucket.log = open(work / "chaos.log", "wb")
        self.home = work / "home"
        self.home.mkdir(exist_ok=True)
        self.film = (work / "data/test.mkv").read_bytes()
        subprocess.check_call(["mount", "-t", "tmpfs", "-o", f"size={len(self.film) * 5}", "tmpfs", self.home])
        self.files = [(work / f"data/test.mkv.{piece}m.torrent").read_bytes() for piece in (1, 4, 16)]
        # Of each torrent, mark and setting what the server may say: more than one thing if it was not heard.
        self.may = collections.defaultdict(lambda: {None})
        # Torrents whose removal was cut short: some of their files may be gone.
        self.halves = set()
        # A liar spoils what players get before it is checked, and never what is stored.
        self.liars = seed % 2 * 2
        self.calm = self.ended = self.lossy = False
        self.viewers = set()
        self.server = self.seeder = None

    def say(self, text):
        line = f"{time.strftime('%H:%M:%S')} {text}"
        print(line, flush=True)
        self.log.write(f"=== {line}\n".encode())
        self.log.flush()

    def seed(self):
        cmd = [self.work / "bin/btbench", "seed", "-file", self.work / "data/test.mkv", "-peers", "12", "-rate", "5e5",
               "-delay", "5ms", "-modes", "any,open,mse,utp,utp-mse", "-liars", str(self.liars)]
        self.seeder = subprocess.Popen(cmd, stdout=self.log, stderr=self.log)
        wait_http("http://127.0.0.1:7000/stats", self.seeder)

    def start(self):
        env = {k: v for k, v in os.environ.items() if not k.startswith("TSR_")}
        env.update(TSR_S3_ENDPOINT=f"http://{S3[0]}:{S3[1]}", TSR_S3_BUCKET="films", TSR_S3_ACCESS_KEY="a",
                   TSR_S3_SECRET_KEY="b", TSR_LOG="debug", RUST_BACKTRACE="1")
        cmd = [self.work / "bin/tsr", "--listen", "127.0.0.1:8095", "--dir", self.home, "--downloads",
               self.home / "downloads", "--allow-loopback"]
        self.server = subprocess.Popen(cmd, env=env, stdout=self.log, stderr=self.log)
        wait_http(BASE + "/echo", self.server)
        self.check()

    def kill(self, name):
        self.say(f"server: {name}")
        if self.server.poll() is not None:
            self.problems.append(f"the server has ended by itself with {self.server.returncode}")
        self.server.send_signal(signal.Signals[name])
        try:
            code = self.server.wait(20)
        except subprocess.TimeoutExpired:
            self.problems.append("the server does not stop")
            self.server.kill()
            self.server.wait()
        else:
            if name == "SIGTERM" and code != 0:
                self.problems.append(f"the server has stopped with {code}")

    def stop(self):
        self.ended = True
        for process in (self.server, self.seeder):
            if process:
                process.kill()
                process.wait()

    def post(self, path, **body):
        return json.loads(ask("POST", BASE + path, json.dumps(body).encode(), timeout=30) or b"null")

    def listed(self):
        return {torrent["hash"]: torrent for torrent in self.post("/torrents", action="list")}

    def told(self):
        """All there is to be kept, as the server tells it."""
        told = {("torrent", key): torrent.get("storage", "") for key, torrent in self.listed().items()}
        told |= {("mark", mark["hash"]): mark["timecode"] for mark in self.post("/viewed", action="list")
                 if mark["hash"].startswith("0" * 39)}
        settings = json.loads(ask("GET", BASE + "/api/settings"))["settings"]
        return told | {("setting", key): settings[key]["value"] for key in SETTINGS}

    def change(self, key, value, work):
        """Has something changed. Only what the server has agreed to is there for certain."""
        self.may[key] = self.may[key] | {value}
        try:
            work()
        except (OSError, urllib.error.HTTPError, http.client.HTTPException, ValueError) as e:
            self.say(f"{key} = {value}: {e!r}")
            return
        # A file that cannot be written is no reason to refuse a setting.
        if key[0] != "setting" or not self.ballast().exists():
            self.may[key] = {value}

    def order(self, rng):
        """One change of what is kept."""
        torrent = rng.choice(self.files)
        name = hashlib.sha1(torrent[torrent.index(b"4:info") + 6:-1]).hexdigest()
        kind = rng.randrange(5)
        if kind < 2:
            place = rng.choice(["", "folder", "folder", "s3", "s3"])
            # A torrent that is there already stays where it is stored.
            if self.may["torrent", name] == {None}:
                self.change(("torrent", name), place, lambda: self.upload(torrent, place))
        elif kind == 2:
            self.remove(name)
        elif kind == 3:
            # Of films that nobody has here: others the server marks by itself.
            name, place = f"{rng.randrange(5):040x}", rng.randrange(10000)
            self.change(("mark", name), place,
                        lambda: self.post("/viewed", action="set", hash=name, file_index=1, timecode=place))
        else:
            key = rng.choice(list(SETTINGS))
            value = rng.choice(SETTINGS[key])
            self.change(("setting", key), value,
                        lambda: ask("PUT", BASE + "/api/settings", json.dumps({key: value}).encode()))

    def remove(self, name):
        self.change(("torrent", name), None,
                    lambda: self.post("/torrents", action="rem", hash=name, delete_files=True))

    def upload(self, torrent, place):
        edge = "chaosboundary"
        part = f'--{edge}\r\nContent-Disposition: form-data; name='
        body = (f'{part}"save"\r\n\r\ntrue\r\n{part}"storage"\r\n\r\n{place}\r\n'
                f'{part}"file"; filename="t.torrent"\r\n\r\n').encode() + torrent + f"\r\n--{edge}--\r\n".encode()
        ask("POST", BASE + "/torrent/upload", body, f"multipart/form-data; boundary={edge}")

    def ballast(self):
        return self.home / "ballast"

    def event(self):
        rng = self.random
        kind = rng.randrange(12)
        if kind < 4:
            self.order(rng)
        elif kind < 6:
            # Or in the middle of a change.
            change = threading.Thread(target=self.order, args=(random.Random(rng.random()),))
            change.start()
            time.sleep(rng.choice([0, 0.001, 0.005, 0.02, 0.1]))
            self.kill(rng.choice(["SIGKILL", "SIGKILL", "SIGTERM"]))
            change.join()
            time.sleep(rng.choice([0, 0, 1]))
            self.start()
        elif kind < 8:
            self.network(rng.choice(["", "delay 30ms 20ms", "delay 5ms loss 3%", "delay 80ms loss 1% duplicate 1%",
                                     "delay 10ms reorder 25% 50%", "loss 15%"]))
        elif kind == 8:
            if self.ballast().exists():
                self.say("disk: has room")
                self.ballast().unlink()
            else:
                self.say("disk: full")
                with open(self.ballast(), "wb") as f:
                    try:
                        while f.write(bytes(MIB)):
                            f.flush()
                    except OSError:
                        pass
        elif kind < 11:
            Bucket.trouble = rng.choice([None, "stalls", "hangs up", "refuses", "forgets"])
            self.say(f"S3: {Bucket.trouble or 'works'}")
        else:
            name = rng.choice(["SIGSTOP", "SIGCONT", "SIGKILL"])
            self.say(f"peers and tracker: {name}")
            self.seeder.send_signal(signal.Signals[name])
            if name == "SIGKILL":
                self.seeder.wait()
                self.seed()

    def network(self, how):
        self.say(f"network: {how or 'good'}")
        self.lossy = "loss" in how
        subprocess.run(["tc", "qdisc", "del", "dev", "lo", "root"], stderr=subprocess.DEVNULL)
        if how:
            subprocess.check_call(["tc", "qdisc", "add", "dev", "lo", "root", "netem", "limit", "100000", *how.split()])

    def read(self, name, start, size, patience):
        url = f"{BASE}/play/{name}/1"
        reader = Reader(SimpleNamespace(srv=SimpleNamespace(url=lambda: url)), start, patience, len(self.film))
        try:
            reader.read(min(size, len(self.film) - start), self.film)
        finally:
            reader.close()

    def view(self, seed):
        """A player that comes again and again, whatever happens."""
        rng = random.Random(seed)
        while not self.ended:
            if self.calm:
                time.sleep(0.1)
                continue
            self.viewers.add(seed)
            names = [name for kind, name in list(self.may) if kind == "torrent"]
            try:
                start = rng.randrange(len(self.film))
                self.read(rng.choice(names or ["0" * 40]), start, rng.choice([1, 100_000, 8 * MIB]), 5)
            except (Broken, OSError) as e:
                if str(e) == "wrong bytes" and not self.liars:
                    self.problems.append("a player got wrong bytes")
                time.sleep(rng.random() / 2)
            self.viewers.discard(seed)

    def check(self):
        """The lists and the settings are whole."""
        began = time.time()
        try:
            told = self.told()
        except http.client.RemoteDisconnected:
            # Of some requests every packet is lost until the server waits no longer.
            if not self.lossy or time.time() - began < HEAD:
                raise
            told = self.told()
        for key in set(told) | set(self.may):
            value = told.get(key)
            # What the settings are at first is for the program to say.
            if value not in (self.may.setdefault(key, {value}) if key[0] == "setting" else self.may[key]):
                self.problems.append(f"{key} is {value!r} and not one of {self.may[key]}")
            if key[0] == "torrent" and value is not None and None in self.may[key]:
                self.halves.add(key[1])
            self.may[key] = {value}
        if b" panicked at " in (self.work / "chaos.log").read_bytes():
            self.problems.append("a task has panicked")
        status = Path(f"/proc/{self.server.pid}/status").read_text()
        most = int(re.search(r"VmHWM:\s+(\d+)", status)[1]) >> 10
        if most > max(SETTINGS["cache"]) + REST:
            self.problems.append(f"the server has taken {most} MiB")

    def kept(self, film):
        """What is stored of a film where it is to be."""
        path = film["storage_path"]
        if film["storage"] == "s3":
            return Bucket.objects.get(path.removeprefix("s3://films/"))
        return Path(path).read_bytes() if Path(path).exists() else None

    def settle(self):
        """Nothing is broken any more: all can be read and is stored."""
        self.say("all is well again")
        self.calm = True
        self.network("")
        Bucket.trouble = None
        self.ballast().unlink(missing_ok=True)
        self.seeder.send_signal(signal.SIGCONT)
        if self.random.random() < 0.5:
            self.kill("SIGKILL")
            self.start()
        in_doubt = (key[1] for key, may in self.may.items() if key[0] == "torrent" and None in may and len(may) > 1)
        for name in self.halves | set(in_doubt):
            self.remove(name)
            if self.may["torrent", name] != {None}:
                self.problems.append(f"{name} cannot be removed")
        self.halves.clear()
        # An error is waited out for up to a minute, or until the settings are saved.
        ask("PUT", BASE + "/api/settings", b"{}")
        # With more readers than pieces that fit some are turned away.
        while self.viewers:
            time.sleep(0.1)
        end = time.time() + 120
        names = list(self.listed())
        for name in names:
            try:
                self.read(name, self.random.randrange(len(self.film)), MIB, 45)
            except (Broken, OSError) as e:
                if not (self.liars and str(e) in ("wrong bytes", "closed")):
                    self.problems.append(f"{name} cannot be read: {e!r}")
        while True:
            films = [it for it in self.listed().values() if it.get("storage")]
            # All parts may be in S3 a moment before they are put together there.
            left = [it for it in films if it["stored_size"] < len(self.film) or self.kept(it) is None]
            if not left:
                break
            if time.time() > end:
                self.problems.append(f"is not stored: {[(it['hash'], it['stored_size'], it.get('storage_error')) for it in left]}")
                return
            time.sleep(0.2)
        for film in films:
            if self.kept(film) != self.film:
                self.problems.append(f"{film['storage_path']} is not as it should be")
            self.read(film["hash"], 0, len(self.film), 45)
        limit = json.loads(ask("GET", BASE + "/api/settings"))["settings"]["connections"]["value"]
        for torrent in json.loads(ask("GET", BASE + "/api/stats"))["torrents"]:
            if torrent.get("peers", 0) > limit:
                self.problems.append(f"{torrent['peers']} peers are connected, and the limit is {limit}")
        self.say(f"{len(names)} torrents are right, {len(films)} of them stored")
        self.calm = False

    def run(self, seconds):
        server = http.server.ThreadingHTTPServer(S3, Bucket)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.seed()
        self.start()
        for i in range(3):
            threading.Thread(target=self.view, args=(i,), daemon=True).start()
        end = time.time() + seconds
        while time.time() < end and not self.problems:
            for _ in range(self.random.randrange(5, 25)):
                self.event()
                time.sleep(self.random.choice([0, 0.1, 0.5, 2]))
            self.settle()
        self.kill("SIGTERM")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--work", type=Path, required=True)
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--seconds", type=int, default=300)
    a = ap.parse_args()
    a.work = a.work.resolve()
    private_network()
    # To leave nothing running behind.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))
    chaos = Chaos(a.work, a.seed)
    try:
        chaos.run(a.seconds)
    except (Exception, KeyboardInterrupt) as e:
        chaos.problems.append(repr(e))
        raise
    finally:
        chaos.stop()
        for problem in chaos.problems:
            chaos.say(f"PROBLEM: {problem}")
        if chaos.problems:
            shutil.copytree(chaos.home, a.work / "home.failed", dirs_exist_ok=True,
                            ignore=shutil.ignore_patterns("ballast", "downloads"))
            chaos.say(f"again: python3 tests/bench/chaos.py --work {a.work} --seed {a.seed} --seconds {a.seconds}")
    sys.exit(bool(chaos.problems))


if __name__ == "__main__":
    main()
