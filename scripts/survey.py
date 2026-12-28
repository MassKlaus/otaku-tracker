"""Tries every English source from its list to a page's picture, and says which ones work.

    python scripts/survey.py <folder for the engine's data>

It asks a few hundred sites a handful of things each, so run it rarely. The sources pinned for a
new library (`FIRST_PINNED` in src/settings.rs) come from the fastest ones that did it all.
"""

import json
import subprocess
import sys
import threading
import time
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

JAR = Path(__file__).resolve().parent.parent / "bridge/dist/otaku-bridge.jar"


class Bridge:
    """The source engine: one JSON request a line, and answers in any order."""

    def __init__(self, data):
        self.process = subprocess.Popen(
            ["java", "-Xmx768m", "-jar", str(JAR), "--data", str(data)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=open(data / "engine.log", "w"),
        )
        self.count, self.waiting, self.lock = 0, {}, threading.Lock()
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        for line in self.process.stdout:
            answer = json.loads(line)
            waiting = self.waiting.pop(answer["id"], None)
            if waiting:
                waiting[1] = answer
                waiting[0].set()

    def call(self, method, **params):
        with self.lock:
            self.count += 1
            waiting = self.waiting[self.count] = [threading.Event(), None]
            request = {"id": self.count, "method": method, "params": params}
            self.process.stdin.write((json.dumps(request) + "\n").encode())
            self.process.stdin.flush()
        started = time.time()
        waiting[0].wait(70)
        answer = waiting[1] or {"ok": False, "kind": "silent", "error": "no answer"}
        return answer | {"time": time.time() - started}


def probe(bridge, source, folder):
    """Reads the first page of a source's first series; says how long it took or what failed."""
    name, spent = source["name"], 0

    def ask(method, **params):
        nonlocal spent
        answer = bridge.call(method, source=name, **params)
        spent += answer["time"]
        if not answer["ok"]:
            raise LookupError(f"{method}: {answer['kind']}")
        return answer["result"]

    try:
        items = ask("list")["items"]
        found = len(ask("list", query="solo")["items"])
        chapters = ask("details", manga=items[0])["chapters"]
        pages = ask("pages", chapter=chapters[-1])
        ask("page", page=pages[0], dest=str(folder / f"{name}.img"))
    except LookupError as problem:
        # An empty list on the way ends up here as well, as an IndexError.
        return name, None, 0, str(problem) if type(problem) is LookupError else "nothing there"
    return name, spent, found, ""


def main():
    data = Path(sys.argv[1])
    folder = data / "survey"
    folder.mkdir(parents=True, exist_ok=True)
    bridge = Bridge(data)
    sources = [
        s
        for s in bridge.call("sources")["result"]
        if not s["broken"] and s["locale"] in ("en", "") and s["type"] != "HENTAI"
    ]
    with ThreadPoolExecutor(16) as pool:
        results = list(pool.map(lambda s: probe(bridge, s, folder), sources))
    good = sorted((r for r in results if r[1] is not None), key=lambda r: r[1])
    print(f"{len(good)} of {len(sources)} sources work")
    for name, spent, found, _ in good:
        print(f"{spent:6.1f} s  {name}  ({found} found by searching)")
    for problem, count in Counter(r[3] for r in results if r[1] is None).most_common():
        print(f"{count:4} {problem}")
    bridge.process.stdin.close()


if __name__ == "__main__":
    main()
