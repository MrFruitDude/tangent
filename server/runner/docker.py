#!/usr/bin/env python3
"""Opt-in self-hosted coding runner. JSON on stdin. Detection and opt-in repository skills return JSON.

Docker and Git are trusted operator tools. No repository code runs on the host.
Snapshots are opaque tar streams, extracted only inside fresh unprivileged containers.
"""
import contextlib
import io
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import subprocess
import sys
import tarfile
import tempfile
import time
import uuid

HOME = "/tmp/tangent"
SIZES = {"small": (1, 1024), "medium": (2, 2048), "large": (4, 4096)}
SERVICES = {
    "redis:7-alpine": ("redis", 6379, ["--user", "999:999"]),
    "postgres:16-alpine": ("postgres", 5432, ["-e", "POSTGRES_HOST_AUTH_METHOD=trust"]),
    "mongo:8": ("mongo", 27017, []),
    "clickhouse/clickhouse-server:25.8": ("clickhouse", 8123, []),
}
RUNTIMES = {
    "node:22-alpine", "node:24-alpine", "python:3.12-alpine", "python:3.13-alpine",
    "ruby:3.4-alpine", "golang:1.24-alpine", "rust:1.89-alpine", "php:8.4-cli-alpine",
    "oven/bun:1-alpine", "denoland/deno:alpine", "eclipse-temurin:21-jdk-alpine",
    "mcr.microsoft.com/dotnet/sdk:9.0-alpine",
}
DEADLINE = time.monotonic() + 270


def command(args, *, data=None, stdin=None, output=subprocess.DEVNULL, cleanup=False):
    return subprocess.run(args, input=data, stdin=stdin, stdout=output, stderr=subprocess.DEVNULL,
                          timeout=5 if cleanup else max(1, DEADLINE - time.monotonic()),
                          check=not cleanup)


def docker(*args, **kwargs):
    return command(["docker", *args], **kwargs)


# Every tool, file and executable is fixed by the runner. A checkout can
# narrow the image allowlist but never supply an image tag or host command.
TOOLS = {
    "node": ([".nvmrc", ".node-version"], ["node", "--version"]),
    "python": ([".python-version"], ["python", "--version"]),
    "ruby": ([".ruby-version"], ["ruby", "--version"]),
    "golang": ([".go-version"], ["go", "version"]),
    "rust": (["rust-toolchain"], ["rustc", "--version"]),
    "oven/bun": ([".bun-version"], ["bun", "--version"]),
    "denoland/deno": ([".deno-version"], ["deno", "--version"]),
    "eclipse-temurin": ([".java-version"], ["java", "--version"]),
    "mcr.microsoft.com/dotnet/sdk": ([".dotnet-version"], ["dotnet", "--version"]),
    "php": ([".php-version"], ["php", "--version"]),
}
ALIASES = {"nodejs": "node", "go": "golang", "bun": "oven/bun", "java": "eclipse-temurin",
           "deno": "denoland/deno", "dotnet": "mcr.microsoft.com/dotnet/sdk"}
VERSION_FILES = {name for names, _ in TOOLS.values() for name in names} | {".tool-versions"}


def pins(contents):
    """Collect numeric constraints without resolving paths, aliases or shell expressions."""
    result = {}

    def add(tool, source, value):
        if tool not in TOOLS:
            return
        match = re.fullmatch(r"v?([0-9]{1,4}(?:\.[0-9]{1,4}){0,2})", value)
        version = match[1] if match else ""
        if tool in result:
            previous, names = result[tool]
            source = names if source in names.split(", ") else names + ", " + source
            if previous and version and compatible(previous, version):
                version = max(previous, version, key=len)
            else:
                version = ""
        result[tool] = (version, source)

    for tool, (names, _) in TOOLS.items():
        for name in names:
            if name in contents:
                lines = [line.partition("#")[0].strip() for line in contents[name].splitlines()]
                add(tool, name, " ".join(filter(None, lines)))
    for line in contents.get(".tool-versions", "").splitlines():
        fields = line.partition("#")[0].split()
        if fields:
            add(ALIASES.get(fields[0], fields[0]), ".tool-versions", " ".join(fields[1:]))
    return result


def compatible(left, right):
    return (left + ".").startswith(right + ".") or (right + ".").startswith(left + ".")


def image_version(image):
    # The existing Deno Alpine tag is unversioned. Check its executable
    # against the actual repository pin before any installation.
    return "" if image == "denoland/deno:alpine" else image.partition(":")[2].partition("-")[0]


def constrain(detected, requirements):
    for tool, (version, source) in requirements.items():
        images = sorted(r for r in RUNTIMES if r.startswith(tool + ":"))
        plan = next((p for p in detected if p["runtimes"][0] in images), None)
        if plan is None:
            plan = dict(manifest=source, command="", warning=None, runtimes=images)
            detected.append(plan)
        plan.update(version=version, source=source)
        matches = [image for image in images if not image_version(image) or compatible(image_version(image), version)]
        if not version:
            plan["warning"] = f"Check {source}. Choose one matching numeric version or use a Prepare script."
        elif not matches:
            plan["warning"] = f"{source} requires {tool} {version}. No available runtime matches. Use a Prepare script."
        else:
            plan["runtimes"] = matches
        if plan["warning"]:
            plan["command"] = ""
    return detected


def check_runtime(name, runtime, expected):
    if expected is None:
        return
    output = docker("exec", name, *TOOLS[runtime][1], output=subprocess.PIPE).stdout
    actual = re.search(rb"([0-9]+\.[0-9]+\.[0-9]+)", output)
    if not actual or (expected and not (actual[1].decode() + ".").startswith(expected + ".")):
        raise ValueError("Installed tool does not match the repository")


def restored_version(name, runtime):
    if runtime not in TOOLS:
        return None
    # Inspect regular files only, inside the container, before running any job.
    contents = {}
    for filename in [*TOOLS[runtime][0], ".tool-versions"]:
        data = docker("exec", name, "/bin/sh", "-c",
                      'if [ -f "$1" ] && [ ! -L "$1" ]; then printf x; head -c 16385 "$1" || exit 1; fi',
                      "read", HOME + "/repo/" + filename, output=subprocess.PIPE).stdout
        if data:
            if len(data) > 16385:
                raise ValueError("Version file too large")
            contents[filename] = data[1:].decode()
    version, _ = pins(contents).get(runtime, (None, None))
    if version == "":
        raise ValueError("Invalid version in snapshot")
    return version


def read_guide(git, head):
    """Only bounded, committed text from the same tree we archive, before any script runs."""
    guide = {"root": "", "skills": {}}
    listing = git("ls-tree", "-rlz", head, "--", "AGENTS.md", ".agents/skills", ".claude/skills")
    for row in listing.split(b"\0"):
        if not row:
            continue
        meta, path = row.split(b"\t", 1)
        mode, _, oid, size = meta.split()
        if mode not in (b"100644", b"100755"):
            continue
        match = re.fullmatch(rb"\.(agents|claude)/skills/([a-z0-9-]{1,64})/SKILL\.md", path)
        if path != b"AGENTS.md" and not match:
            continue
        if int(size) > 16384:
            raise ValueError("Guidance file too large")
        text = git("cat-file", "blob", oid.decode("ascii")).decode("utf-8-sig").strip()
        if not text:
            continue
        if match:
            # The generic directory sorts first and wins over a same-name Claude skill.
            guide["skills"].setdefault(match[2].decode("ascii"), text)
            if len(guide["skills"]) > 32:
                raise ValueError("Too many repository skills")
        else:
            guide["root"] = text
    report = json.dumps(guide, ensure_ascii=False).encode()
    if len(report) > 131072:
        raise ValueError("Repository guidance too large")
    return report


def revision_and_git(checkout):
    if not checkout.is_absolute():
        raise ValueError("Absolute checkout required")

    def git(*args):
        return command(["git", "-C", str(checkout), *args], output=subprocess.PIPE).stdout

    head = git("rev-parse", "--verify", "HEAD").decode("ascii").strip()
    if not re.fullmatch("[0-9a-f]{40}|[0-9a-f]{64}", head):
        raise ValueError("No tracked revision")
    return head, git


def project(checkout):
    """Read regular files at the root of one immutable Git tree. Never run project code here."""
    head, git = revision_and_git(checkout)
    return head, detect(git, head)


def detect(git, head):
    files = {}
    for row in git("ls-tree", "-lz", head).split(b"\0"):
        if row:
            meta, name = row.split(b"\t", 1)
            mode, _, oid, size = meta.split()
            if mode in (b"100644", b"100755"):
                files[name.decode(errors="replace")] = (oid.decode("ascii"), int(size))
    manager = ""
    if "package.json" in files:
        oid, size = files["package.json"]
        if size <= 262144:
            with contextlib.suppress(ValueError, AttributeError):
                spec = json.loads(git("cat-file", "blob", oid)).get("packageManager")
                if isinstance(spec, str):
                    manager = spec.partition("@")[0]
    contents = {}
    for filename in VERSION_FILES.intersection(files):
        oid, size = files[filename]
        if size > 16384:
            raise ValueError("Version file too large")
        contents[filename] = git("cat-file", "blob", oid).decode()
    return constrain(plans(files, manager), pins(contents))


def plans(files, manager=""):
    """All returned commands are constants. Never splice file names or manifest values into sh."""
    result = []

    def add(runtime, manifest, install, warning=None):
        images = sorted(r for r in RUNTIMES if r.startswith(runtime + ":"))
        if not images:
            raise ValueError("Unknown runtime")
        result.append(dict(runtimes=images, manifest=manifest, command=install, warning=warning))

    if "package.json" in files:
        locks = {"npm": ["npm-shrinkwrap.json", "package-lock.json"], "pnpm": ["pnpm-lock.yaml"],
                 "yarn": ["yarn.lock"], "bun": ["bun.lock", "bun.lockb"]}
        found = {key: next(name for name in names if name in files)
                 for key, names in locks.items() if any(name in files for name in names)}
        if len(found) > 1 or (manager and (manager not in locks or (found and manager not in found))):
            add("node", "package.json", "", "Package manager and lockfiles disagree. Choose a single manager or use a Prepare script.")
        else:
            key = manager or next(iter(found), "npm")
            install = {
                "npm": "npm ci --no-audit --no-fund" if found else "npm install --no-audit --no-fund",
                "pnpm": "corepack pnpm install" + (" --frozen-lockfile" if found else ""),
                "yarn": "corepack yarn install" + (" --immutable" if ".yarnrc.yml" in files else " --frozen-lockfile") if found else "corepack yarn install",
                "bun": "bun install" + (" --frozen-lockfile" if found else ""),
            }[key]
            add("oven/bun" if key == "bun" else "node", found.get(key, "package.json"), install)
    if "deno.json" in files or "deno.jsonc" in files:
        add("denoland/deno", "deno.json" if "deno.json" in files else "deno.jsonc",
            "deno install --frozen" if "deno.lock" in files else "deno install")
    if "pyproject.toml" in files and "uv.lock" in files:
        add("python", "uv.lock", "python -m pip install --no-cache-dir uv && uv sync --locked")
    elif "requirements.txt" in files:
        add("python", "requirements.txt", "python -m pip install --no-cache-dir -r requirements.txt")
    elif "poetry.lock" in files and "pyproject.toml" in files:
        add("python", "poetry.lock", "python -m pip install --no-cache-dir poetry && poetry install --no-interaction")
    elif "pyproject.toml" in files or "setup.py" in files:
        add("python", "pyproject.toml" if "pyproject.toml" in files else "setup.py",
            "python -m pip install --no-cache-dir -e .")
    if "Gemfile" in files:
        add("ruby", "Gemfile.lock" if "Gemfile.lock" in files else "Gemfile",
            "BUNDLE_FROZEN=true bundle install" if "Gemfile.lock" in files else "bundle install")
    if "go.mod" in files:
        add("golang", "go.mod", "go mod download")
    if "Cargo.toml" in files:
        add("rust", "Cargo.lock" if "Cargo.lock" in files else "Cargo.toml",
            "cargo fetch --locked" if "Cargo.lock" in files else "cargo fetch")
    if any(name.endswith((".csproj", ".fsproj", ".sln")) for name in files):
        add("mcr.microsoft.com/dotnet/sdk", ".NET project",
            "dotnet restore --locked-mode" if "packages.lock.json" in files else "dotnet restore")
    if "gradlew" in files:
        add("eclipse-temurin", "gradlew", "sh ./gradlew --no-daemon dependencies")
    elif "mvnw" in files:
        add("eclipse-temurin", "mvnw", "sh ./mvnw dependency:go-offline")
    return result


def selected(config):
    images = [config["runtime"], *(config.get("extra_runtimes") or [])]
    if (not all(image in RUNTIMES for image in images)
            or len({image.partition(":")[0] for image in images}) != len(images)):
        raise ValueError("Choose a single supported image per language")
    return images


def automatic(config, detected):
    if not detected:
        return ""
    commands = []
    matched = False
    for image in selected(config):
        tool = image.partition(":")[0]
        plan = next((p for p in detected if p["runtimes"][0].partition(":")[0] == tool), None)
        if not plan:
            continue  # A supplementary tool may only be used in the Prepare script.
        if plan["warning"] or image not in plan["runtimes"]:
            raise ValueError("Check runtime and lockfiles before preparing")
        matched = True
        if plan["command"]:
            commands.append(plan["command"])
    if not matched:
        raise ValueError("No selected tool matches the repository")
    if len(commands) < 2:
        return commands[0] if commands else ""
    return " && ".join("( " + command + " )" for command in commands)


# Put the most system-dependent tool first. Each remaining Alpine stage
# contributes its runtime files and a fallback directory of shared libraries.
# The build has no source context and cannot consume any job-provided script.
LAYER_ORDER = ["rust", "mcr.microsoft.com/dotnet/sdk", "php", "ruby", "python",
               "eclipse-temurin", "golang", "node", "oven/bun", "denoland/deno"]


def recipe(images):
    if not images or not all(image in RUNTIMES for image in images):
        raise ValueError("Unknown runtime")
    ordered = sorted(images, key=lambda image: LAYER_ORDER.index(image.partition(":")[0]))
    stages, layers = [], []
    search = ["/lib", "/usr/lib", "/usr/local/lib"]
    for i, image in enumerate(ordered[1:]):
        tool = image.partition(":")[0]
        stage = "tool" + str(i)
        lib = "/opt/tangent-libs/" + stage
        search.append(lib)
        stages += ["FROM " + image + " AS " + stage, "USER root",
                   "RUN mkdir -p /deps && cp -a /usr/lib/*.so* /deps/"]
        prefix = "COPY --from=" + stage + " "
        layers.append(prefix + "/deps/ " + lib + "/")
        if tool == "eclipse-temurin":
            layers += [prefix + "/opt/java/openjdk/ /opt/java/openjdk/", "ENV JAVA_HOME=/opt/java/openjdk",
                       "ENV PATH=/opt/java/openjdk/bin:$PATH"]
        elif tool == "mcr.microsoft.com/dotnet/sdk":
            layers += [prefix + "/usr/share/dotnet/ /usr/share/dotnet/", "ENV DOTNET_ROOT=/usr/share/dotnet",
                       "ENV PATH=/usr/share/dotnet:$PATH"]
        elif tool == "denoland/deno":
            stages.append("RUN cp -L $(command -v deno) /deno-bin")
            layers.append(prefix + "/deno-bin /usr/local/bin/deno")
        elif tool == "oven/bun":
            stages.append("RUN cp -L $(command -v bun) /bun-bin")
            layers += [prefix + "/bun-bin /usr/local/bin/bun", "RUN ln -sf bun /usr/local/bin/bunx"]
        elif tool == "golang":
            layers += [prefix + "/usr/local/go/ /usr/local/go/", "ENV PATH=/usr/local/go/bin:$PATH"]
        else:
            layers.append(prefix + "/usr/local/ /usr/local/")
            if tool == "node":
                layers.append(prefix + "/opt/yarn*/ /opt/yarn/")
                layers.append("RUN ln -sf /opt/yarn/bin/yarn /usr/local/bin/yarn")
    return "\n".join([*stages, "FROM " + ordered[0], "USER root", *layers,
                      "ENV LD_LIBRARY_PATH=" + ":".join(search), "USER 1000:1000", ""]).encode()


def build_image(images):
    data = recipe(images)
    tag = "tangent-runtime:" + hashlib.sha256(data).hexdigest()[:24]
    with tempfile.TemporaryDirectory() as root:
        iid = Path(root) / "image"
        docker("build", "--network=none", "--iidfile", str(iid), "-t", tag, "-", data=data)
        return checked_image(iid.read_text().strip())


def checked_image(image):
    if not re.fullmatch(r"sha256:[a-f0-9]{64}", image):
        raise ValueError("Invalid toolchain image")
    return image


def image_for_job(images, snapshot, preparing):
    if len(images) == 1:
        if not preparing and snapshot.with_suffix(".tools").exists():
            raise ValueError("Toolchain changed. Refresh the environment")
        return images[0]
    if preparing:
        return build_image(images)
    # Restore with the exact image from preparation, even if tags have moved.
    stamp = json.loads(snapshot.with_suffix(".tools").read_text())
    stat = snapshot.stat()
    if stamp["runtimes"] != images or stamp["archive"] != [stat.st_ino, stat.st_size]:
        raise ValueError("Toolchain changed. Refresh the environment")
    return checked_image(stamp["image"])


def files(config):
    data = io.BytesIO()
    with tarfile.open(fileobj=data, mode="w") as archive:
        for f in config["files"]:
            name = f["path"]
            if (not re.fullmatch(r"[-A-Za-z0-9_./@]+", name)
                    or any(p in ("", ".", "..") for p in name.split("/"))
                    or name.split("/")[0] == "repo"):
                raise ValueError("Invalid config path")
            entry = tarfile.TarInfo(name)
            raw = f["contents"].encode()
            entry.size = len(raw)
            entry.mode = 0o600
            archive.addfile(entry, io.BytesIO(raw))
    return data.getvalue()


def script(config, body, preparing, install=""):
    # Do not put values in docker run/exec flags, container metadata or image layers.
    lines = ["set -e", "cd " + HOME + "/repo"]
    for var in config["variables"]:
        if var["secret"] and not preparing:
            continue
        if not re.fullmatch("[A-Za-z_][A-Za-z_0-9]*", var["name"]):
            raise ValueError("Invalid name")
        lines.append("export " + var["name"] + "=" + shlex.quote(var["value"]))
    if config.get("auto_install"):
        tools = {image.partition(":")[0] for image in selected(config)}
        if "python" in tools:
            if install:
                lines.append('python -m venv "$HOME/.venv"')
            lines.append('if [ -d "$HOME/.venv/bin" ]; then export VIRTUAL_ENV="$HOME/.venv" PATH="$HOME/.venv/bin:$PATH" UV_PROJECT_ENVIRONMENT="$HOME/.venv"; fi')
        if "golang" in tools:
            lines.append('export GOPATH="$HOME/go"')
        if "ruby" in tools:
            lines.append('export BUNDLE_PATH="$HOME/bundle" BUNDLE_APP_CONFIG="$HOME/.bundle"')
        if "rust" in tools:
            lines.append('export CARGO_HOME="$HOME/.cargo"')
        if install:
            lines.append("( " + install + " ) </dev/null || exit 1")
    return ("\n".join(lines) + "\n" + body + "\n").encode()


@contextlib.contextmanager
def sandbox(config, image_id=None):
    images = selected(config)
    runtime = images[0] if len(images) == 1 else checked_image(image_id)
    cpu, memory = SIZES[config["size"]]
    name = "tangent-" + uuid.uuid4().hex
    network = name + "-net"
    common = ["--network", network, "--security-opt", "no-new-privileges",
              "--pids-limit", "256", "--log-driver", "none"]
    with contextlib.ExitStack() as cleanup:
        docker("network", "create", *([] if os.getenv("TANGENT_CODING_EGRESS") == "1" else ["--internal"]), network)
        cleanup.callback(docker, "network", "rm", network, cleanup=True)
        endpoints = []
        for image in config["services"]:
            alias, port, extra = SERVICES[image]
            service = name + "-" + alias
            cleanup.callback(docker, "rm", "-fv", service, cleanup=True)
            docker("run", "-d", "--name", service, *common, "--network-alias", alias,
                   "--memory", "512m", "--cpus", "1", *extra, image)
            endpoints.append((alias, port))
        cleanup.callback(docker, "rm", "-fv", name, cleanup=True)
        docker("run", "-d", "--name", name, *common, "--user", "1000:1000",
               "--cap-drop", "ALL", "--read-only", "--tmpfs", f"/tmp:rw,nosuid,nodev,size={memory//2}m",
               "--cpus", str(cpu), "--memory", f"{memory}m", "--memory-swap", f"{memory}m",
               "--env", "HOME=" + HOME, "--workdir", "/tmp", "--entrypoint", "/bin/sh",
               *(["--pull", "never"] if len(images) > 1 else []), runtime, "-c", "mkdir -p tangent/repo && exec sleep 300")
        for alias, port in endpoints:
            docker("exec", name, "/bin/sh", "-c",
                   'until busybox nc -z -w 1 "$1" "$2" </dev/null; do sleep 1; done',
                   "wait", alias, str(port))
        docker("exec", name, "mkdir", "-p", HOME + "/repo")
        yield name


def safe_source(path):
    parts = path.split("/")
    return (len(path) <= 240 and re.fullmatch(r"[a-zA-Z0-9_./@+ ()-]+", path)
            and all(p and p not in (".", "..") and not p.startswith((".", "-")) for p in parts)
            and not path.lower().endswith((".pem", ".key", ".p12", ".pfx")))


def verify_tree(job, snapshot, archive):
    stamp = json.loads(snapshot.with_suffix(".tree").read_text())
    stat = os.fstat(archive.fileno())
    if (not re.fullmatch("[0-9a-f]{40}", job["tree"])
            or stamp != [job["generation"], job["tree"], stat.st_ino, stat.st_size]):
        raise ValueError("Refresh the prepared environment")


def pull_files(job):
    pull = job.get("pull")
    if pull is None and job["action"] != "pull_sources":
        return {}
    if (not isinstance(pull, dict) or not re.fullmatch("[0-9a-f]{40}", pull.get("head", ""))
            or not isinstance(pull.get("files"), dict) or len(pull["files"]) > 64):
        raise ValueError("Invalid pull request revision")
    total = 0
    for path, body in pull["files"].items():
        if not safe_source(path):
            raise ValueError("Unsupported changed path")
        if body is not None:
            if not isinstance(body, str) or len(body.encode()) > 65536 or "\0" in body:
                raise ValueError("Unsupported changed file")
            total += len(body.encode())
    if total > 1048576:
        raise ValueError("Pull request is too large")
    return pull["files"]


def validate_issue(job, listing):
    # Include *all* tracked entries, even directories, executable files,
    # submodules and files omitted from the model's bounded path list.
    edits, new, removed = job["edits"], job.get("create", {}), job.get("delete", [])
    if not isinstance(edits, dict) or not isinstance(new, dict) or not isinstance(removed, list):
        raise ValueError("Invalid file changes")
    paths = [*edits, *new, *removed]
    if not 1 <= len(paths) <= 12 or not all(isinstance(p, str) and safe_source(p) for p in paths):
        raise ValueError("Invalid file selection")
    if edits or new:
        changes(edits | new)
    leaves = {p.lower() for p in paths}
    if len(leaves) != len(paths):
        raise ValueError("Overlapping changes")
    parents = {}
    for path in paths:
        for parent in Path(path).parents:
            if parent == Path("."):
                continue
            key = str(parent).lower()
            if key in leaves or parents.setdefault(key, str(parent)) != str(parent):
                raise ValueError("Conflicting path")
    expected = set(edits).union(removed)
    for row in listing.split(b"\0"):
        if not row:
            continue
        meta, raw = row.split(b"\t", 1)
        path = raw.decode(errors="replace")
        key = path.lower()
        if key not in leaves and key not in parents:
            continue
        mode, _, _, size = meta.split()
        if key in parents:
            if mode != b"040000" or parents[key] != path:
                raise ValueError("Invalid parent directory")
        elif path in expected and mode == b"100644" and 0 <= int(size) <= 65536:
            expected.remove(path)
        else:
            raise ValueError("Existing or unsupported file")
    if expected:
        raise ValueError("File is not in the checked tree")


def apply_issue(name, job):
    revision, git = revision_and_git(Path(job["checkout"]))
    if git("rev-parse", revision + "^{tree}").decode().strip() != job["tree"]:
        raise ValueError("Checkout changed")
    validate_issue(job, git("ls-tree", "-rtzl", revision))
    # Preparation can create additional files and links. Never follow one
    # when applying the proposal. Unlink even regular replacements first
    # so that a hard link cannot cause writes to a second path.
    new = job.get("create", {})
    docker("exec", name, "/bin/sh", "-ec", """
        cd /tmp/tangent/repo
        [ ! -L /tmp/tangent/repo ]
        count=$1
        shift
        for path do
            p="$path"
            while [ "$p" != "${p%/*}" ]; do
                p=${p%/*}
                [ ! -L "$p" ]
                [ ! -e "$p" ] || [ -d "$p" ]
            done
            [ ! -L "$path" ]
            if [ "$count" -gt 0 ]; then
                [ ! -e "$path" ]
                count=$((count-1))
            else
                [ -f "$path" ]
                rm -- "$path"
            fi
        done
    """, "patch", str(len(new)), *new, *job["edits"], *job.get("delete", []))
    writes = job["edits"] | new
    if writes:
        docker("exec", "-i", name, "tar", "-xf", "-", "-C", HOME + "/repo", data=changes(writes))


def apply_pull(name, job):
    # Operate only inside the throwaway container. A prepared directory may
    # contain generated files and symlinks that never appeared in the Git tree.
    files = pull_files(job)
    changes(job["edits"])  # validate every path before handing any of them to the container
    paths = sorted(set(files).union(job["edits"]))
    docker("exec", name, "/bin/sh", "-ec", """
        cd /tmp/tangent/repo
        for path do
            [ ! -d "$path" ]
            p="$path"
            while [ "$p" != "${p%/*}" ]; do
                p=${p%/*}
                [ ! -L "$p" ]
            done
            rm -f -- "$path"
        done
    """, "pull", *paths)
    # The tested contents include the PR's own changes as well as the
    # proposed patch. A removed file must not reappear from the snapshot.
    combined = {p:b for p,b in files.items() if b is not None}
    combined.update(job["edits"])
    for i in range(0, len(combined), 12):
        batch = dict(list(combined.items())[i:i+12])
        docker("exec", "-i", name, "tar", "-xf", "-", "-C", HOME + "/repo", data=changes(batch))


def sources(job, snapshot):
    # The model can read only committed source matching GitHub's current tree.
    # Never read the prepared archive, temporary files or dependency credentials.
    with snapshot.open("rb") as archive:
        verify_tree(job, snapshot, archive)
    checkout = Path(job["checkout"])
    revision, git = revision_and_git(checkout)
    if git("rev-parse", revision + "^{tree}").decode().strip() != job["tree"]:
        raise ValueError("Checkout changed")
    listing = {}
    for row in git("ls-tree", "-rlz", revision).split(b"\0"):
        if not row:
            continue
        meta, raw = row.split(b"\t", 1)
        mode, _, oid, size = meta.split()
        path = raw.decode(errors="replace")
        if mode == b"100644" and safe_source(path) and 0 <= int(size) <= 65536:
            listing[path] = oid.decode("ascii")
    files = pull_files(job)
    for path, body in files.items():
        if body is None:
            listing.pop(path, None)
        else:
            listing[path] = None
    requested = job.get("read", [])
    if len(requested) > 12 or not all(path in listing for path in requested):
        raise ValueError("Invalid file selection")
    if requested:
        result = {path: files[path] if path in files else git("cat-file", "blob", listing[path]).decode() for path in requested}
    else:
        result = sorted(listing)[:2000]
    print(json.dumps(result, ensure_ascii=False))


def changes(files):
    if not 1 <= len(files) <= 12:
        raise ValueError("Expected 1–12 edits")
    data = io.BytesIO()
    with tarfile.open(fileobj=data, mode="w") as archive:
        for path, body in files.items():
            if not safe_source(path) or not isinstance(body, str) or len(body.encode()) > 65536 or "\0" in body:
                raise ValueError("Unsupported source file")
            entry = tarfile.TarInfo(path)
            entry.size = len(body.encode())
            entry.mode = 0o644
            archive.addfile(entry, io.BytesIO(body.encode()))
    return data.getvalue()


def browser_plan(plan):
    def string(value, limit):
        return isinstance(value, str) and 0 < len(value) <= limit and "\0" not in value

    if not isinstance(plan, dict) or set(plan) != {"start", "port", "path", "steps"}:
        raise ValueError("Expected a browser plan")
    port, path, steps = plan["port"], plan["path"], plan["steps"]
    if (not string(plan["start"], 4096) or not plan["start"].strip()
            or type(port) is not int or not 1024 <= port <= 65535
            or not string(path, 1024) or not path.startswith("/") or path.startswith("//")
            or "\\" in path or any(ord(c) < 32 for c in path)
            or not isinstance(steps, list) or not 1 <= len(steps) <= 16):
        raise ValueError("Invalid browser plan")
    for step in steps:
        if (not isinstance(step, dict) or set(step) not in ({"click"}, {"fill", "value"}, {"visible"}, {"see"})
                or not all(string(value, 1024) for value in step.values())):
            raise ValueError("Invalid browser step")
    if not ("visible" in steps[-1] or "see" in steps[-1]):
        raise ValueError("Expected a final assertion")
    return json.dumps({"port": port, "path": path, "steps": steps}).encode()


def verify_browser(name, config, plan):
    # The app only receives the start script. Assertions run outside the checkout.
    data = browser_plan(plan)
    body = "(\n" + plan["start"] + "\n) </dev/null >/dev/null 2>&1 &"
    docker("exec", "-i", name, "/bin/sh", "-s", data=script(config, body, False))
    sidecar = name + "-browser"
    try:
        png = docker("run", "--rm", "--pull", "never", "-i", "--name", sidecar,
                     "--network", "container:" + name, "--user", "1000:1000",
                     "--cap-drop", "ALL", "--security-opt", "no-new-privileges",
                     "--read-only", "--tmpfs", "/tmp:rw,nosuid,nodev,size=384m", "--env", "HOME=/tmp",
                     "--pids-limit", "160", "--memory", "1g", "--memory-swap", "1g",
                     "--cpus", "1", "--log-driver", "none", "tangent-verifier:1",
                     data=data, output=subprocess.PIPE).stdout
    finally:
        docker("rm", "-fv", sidecar, cleanup=True)
    if len(png) > 4 * 1024 * 1024 or not png.startswith(b"\x89PNG\r\n\x1a\n"):
        raise ValueError("Invalid screenshot")
    sys.stdout.buffer.write(png)


def execute(job, snapshot):
    config = job["config"]
    preparing = job["action"] == "prepare"
    install = ""
    images = selected(config)
    guide = None
    if preparing:
        revision, git = revision_and_git(Path(job["checkout"]))
        if config.get("repository_skills"):
            guide = read_guide(git, revision)
        if config.get("auto_install"):
            detected = detect(git, revision)
            install = automatic(config, detected)
    image_id = image_for_job(images, snapshot, preparing)
    with sandbox(config, image_id) as name:
        if len(images) > 1:
            for image in images:
                check_runtime(name, image.partition(":")[0], image_version(image))
        if preparing:
            if config.get("auto_install"):
                for image in images:
                    version = next((p.get("version") for p in detected if image in p["runtimes"]), None)
                    check_runtime(name, image.partition(":")[0], version)
            docker("exec", "-i", name, "tar", "-xf", "-", "-C", HOME, data=files(config))
            # Archive tracked HEAD only. Neither .git credentials nor untracked files are copied.
            checkout = Path(job["checkout"])
            if not checkout.is_absolute():
                raise ValueError("Absolute checkout required")
            with tempfile.TemporaryFile() as source:
                command(["git", "-C", str(checkout), "archive", "--format=tar", revision], output=source)
                source.seek(0)
                docker("exec", "-i", name, "tar", "-xf", "-", "-C", HOME + "/repo", stdin=source)
            body = config["prepare"]
        elif job["action"] in ("run", "test", "browser"):
            with snapshot.open("rb") as archive:
                if job["action"] in ("test", "browser"):
                    verify_tree(job, snapshot, archive)
                docker("exec", "-i", name, "tar", "-xf", "-", "-C", HOME, stdin=archive)
            if config.get("auto_install"):
                for image in images:
                    tool = image.partition(":")[0]
                    check_runtime(name, tool, restored_version(name, tool))
            if job["action"] in ("test", "browser"):
                if "pull" in job:
                    apply_pull(name, job)
                else:
                    apply_issue(name, job)
            if job["action"] == "browser":
                return verify_browser(name, config, job["browser"])
            body = job["command"]
        else:
            raise ValueError("Unknown job")
        docker("exec", "-i", name, "/bin/sh", "-s", data=script(config, body, preparing, install))
        if preparing:
            with tempfile.NamedTemporaryFile(dir=snapshot.parent, delete=False) as out:
                try:
                    docker("exec", name, "tar", "-cf", "-", "-C", HOME, ".", output=out)
                    out.flush()
                    if job.get("generation"):
                        tree = git("rev-parse", revision + "^{tree}").decode().strip()
                        stat = os.fstat(out.fileno())
                        stamp = [job["generation"], tree, stat.st_ino, stat.st_size]
                        snapshot.with_suffix(".tree").write_text(json.dumps(stamp))
                    if len(images) > 1:
                        stat = os.fstat(out.fileno())
                        stamp = {"runtimes": images, "image": image_id, "archive": [stat.st_ino, stat.st_size]}
                        snapshot.with_suffix(".tools").write_text(json.dumps(stamp))
                    else:
                        snapshot.with_suffix(".tools").unlink(missing_ok=True)
                    os.replace(out.name, snapshot)
                finally:
                    Path(out.name).unlink(missing_ok=True)
    if guide is not None:
        sys.stdout.buffer.write(guide)


def main(job):
    os.umask(0o077)
    if job["action"] == "detect":
        _, detected = project(Path(job["checkout"]))
        print(json.dumps(detected))
        return
    root = Path(os.environ.get("TANGENT_CODING_SNAPSHOTS", Path.home() / ".tangent" / "snapshots"))
    root.mkdir(mode=0o700, parents=True, exist_ok=True)
    snapshot = root / f"{uuid.UUID(job['id'])}-{int(job['revision'])}.tar"
    if job["action"] == "discard":
        snapshot.unlink(missing_ok=True)
        snapshot.with_suffix(".tree").unlink(missing_ok=True)
        snapshot.with_suffix(".tools").unlink(missing_ok=True)
    elif job["action"] in ("sources", "pull_sources"):
        sources(job, snapshot)
    else:
        if job["action"] in ("patch_test", "patch_browser"):
            if "pull" in job:
                raise ValueError("Unexpected pull request changes")
            job = dict(job, action=job["action"][6:])
        elif "create" in job or "delete" in job:
            raise ValueError("Unexpected file operations")
        if job["action"] == "browser" and os.getenv("TANGENT_CODING_BROWSER") != "1":
            raise ValueError("Browser verification is disabled")
        if job["action"] in ("test", "browser"):
            os.environ.pop("TANGENT_CODING_EGRESS", None)
        execute(job, snapshot)


if __name__ == "__main__":
    try:
        main(json.load(sys.stdin))
    except Exception:
        # In particular, never copy user-controlled scripts, git output or keys to the server log.
        sys.exit(1)
