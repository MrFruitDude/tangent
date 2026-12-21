"""Inside the isolated editor container. The server owns model access, tests and publication."""
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import threading


def send(value):
    print(json.dumps(value, separators=(",", ":")), flush=True)


class Responses(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        if self.path != "/v1/responses":
            return self.send_error(404)
        size = int(self.headers.get("Content-Length", "0"))
        if not 0 < size <= 2097152 or self.headers.get("Content-Encoding"):
            return self.send_error(400)
        request = json.loads(self.rfile.read(size))
        send({"request": request})
        response = json.loads(sys.stdin.readline())
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        seq = 0

        def event(kind, **fields):
            nonlocal seq
            data = json.dumps(dict(type=kind, sequence_number=seq, **fields))
            self.wfile.write(f"event: {kind}\ndata: {data}\n\n".encode())
            seq += 1

        event("response.created", response=dict(response, output=[], status="in_progress"))
        for i, item in enumerate(response["output"]):
            event("response.output_item.added", output_index=i, item=item)
            event("response.output_item.done", output_index=i, item=item)
        event("response.completed", response=response)


def diff(files, root, pull):
    after = {}
    for path in root.rglob("*"):
        info = path.lstat()
        if stat.S_ISDIR(info.st_mode):
            continue
        if (not stat.S_ISREG(info.st_mode) or info.st_mode & 0o111 or info.st_size > 65536
                or len(after) >= 24):
            raise ValueError("Unsupported file")
        after[path.relative_to(root).as_posix()] = path.read_bytes().decode()
    changed = {k:v for k,v in after.items() if files.get(k) != v}
    removed = sorted(files.keys() - after.keys())
    if pull:
        if removed:
            raise ValueError("Unsupported PR deletion")
        return {"files": changed}
    return {"files": {k:v for k,v in changed.items() if k in files},
            "create": {k:v for k,v in changed.items() if k not in files}, "delete": removed}


def main():
    job = json.loads(sys.stdin.readline())
    root = Path("/tmp/source")
    root.mkdir()
    for name, body in job["files"].items():
        path = root / name
        if not path.is_relative_to(root) or ".." in path.parts:
            raise ValueError("Invalid selection")
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(body.encode())
    # Codex puts command helpers (including apply_patch) on PATH only
    # when its home is outside the OS temporary directory.
    home = Path("/home/editor")
    home.mkdir()
    with HTTPServer(("127.0.0.1", 0), Responses) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        url = f"http://127.0.0.1:{server.server_port}/v1"
        # The outer container is the sandbox. Only the editor binary is mounted,
        # read-only. No checkout, repository config, API keys or external network.
        cmd = ["/usr/local/bin/codex", "exec", "--ephemeral", "--skip-git-repo-check",
               "-c", "allow_login_shell=false", "--sandbox", "danger-full-access", "--model", job["model"],
               "-c", 'model_provider="tangent"', "-c", 'model_providers.tangent.name="Tangent"',
               "-c", f'model_providers.tangent.base_url="{url}"',
               "-c", 'model_providers.tangent.wire_api="responses"',
               "-c", 'web_search="disabled"', "-c", "features.multi_agent=false",
               "-c", "analytics.enabled=false", "-c", "check_for_update_on_startup=false",
               "--output-last-message", "/tmp/answer", "-"]
        subprocess.run(cmd, env={"HOME":str(home), "CODEX_HOME":str(home), "PATH":os.environ["PATH"]},
                       input=job["prompt"].encode(), cwd=root, stdout=subprocess.DEVNULL, check=True, timeout=240)
        server.shutdown()
    with open("/tmp/answer", "rb") as stream:
        answer = json.loads(stream.read(65537))
    if set(answer) == {"question"}:
        return send({"result": answer})
    if "test" not in answer or set(answer) - {"test", "browser"}:
        raise ValueError("Invalid verification")
    send({"result": dict(answer, **diff(job["files"], root, job["pull"]))})


if __name__ == "__main__":
    main()
