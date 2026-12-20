#!/usr/bin/env python3
"""A fake `codex app-server` for tests. No network, no real codex.

Usage: fake_codex.py FIXTURE LOG app-server

Replays FIXTURE, one JSON object per line:
  {"c": {...}}   wait for the client's next message; it must contain these
                 keys and values (recursively; "*" matches anything)
  {"s": {...}}   send this to the client. A top-level "id" of "$<method>"
                 becomes the id of the client's last request with that method.
  {"do": {"write": "path", "text": "..."}}  write a file in the cwd
  {"do": {"sleep": 0.1}}                    sleep
Lines starting with // are comments. After the last step it reads stdin
until EOF (the client closes it when the turn is over) and exits 0.
Every client message is appended to LOG. A mismatch exits 3 with the
reason on stderr. SIGINT exits 130 quietly.
"""
import json
import os
import signal
import sys
import time


def main():
    signal.signal(signal.SIGINT, lambda *_: os._exit(130))
    if len(sys.argv) != 4 or sys.argv[3] != "app-server":
        fail("expected: fake_codex.py FIXTURE LOG app-server, got %r" % sys.argv[1:])
    fixture, log_path = sys.argv[1], sys.argv[2]
    ids = {}
    log = open(log_path, "a")

    def read():
        line = sys.stdin.readline()
        if not line:
            return None
        log.write(line)
        log.flush()
        return json.loads(line)

    def send(msg):
        mid = msg.get("id")
        if isinstance(mid, str) and mid.startswith("$"):
            if mid[1:] not in ids:
                fail("no client request %s to answer" % mid[1:])
            msg = dict(msg, id=ids[mid[1:]])
        sys.stdout.write(json.dumps(msg) + "\n")
        sys.stdout.flush()

    with open(fixture) as f:
        steps = [json.loads(l) for l in f if l.strip() and not l.lstrip().startswith("//")]
    for step in steps:
        if "c" in step:
            got = read()
            if got is None:
                fail("client closed stdin; expected %s" % json.dumps(step["c"]))
            if not subset(step["c"], got):
                fail("expected %s\n     got %s" % (json.dumps(step["c"]), json.dumps(got)))
            if "method" in got and "id" in got:
                ids[got["method"]] = got["id"]
        elif "s" in step:
            send(step["s"])
        elif "do" in step:
            act = step["do"]
            if "write" in act:
                with open(act["write"], "w") as out:
                    out.write(act.get("text", ""))
            if "sleep" in act:
                time.sleep(act["sleep"])
    while read() is not None:
        pass


def subset(exp, got):
    if exp == "*":
        return True
    if isinstance(exp, dict):
        return isinstance(got, dict) and all(
            k in got and subset(v, got[k]) for k, v in exp.items()
        )
    if isinstance(exp, list):
        return (
            isinstance(got, list)
            and len(exp) == len(got)
            and all(subset(a, b) for a, b in zip(exp, got))
        )
    return exp == got


def fail(msg):
    sys.stderr.write("fake codex: %s\n" % msg)
    sys.stderr.flush()
    os._exit(3)


if __name__ == "__main__":
    main()
