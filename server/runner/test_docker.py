"""Offline runner contract tests."""
import io
import json
import tarfile
import tempfile
import runpy
import unittest
from unittest.mock import patch
from pathlib import Path

runner = runpy.run_path(str(Path(__file__).with_name("docker.py")))
plans = runner["plans"]
automatic = runner["automatic"]
script = runner["script"]


class CodexEditor(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.diff = runpy.run_path(str(Path(__file__).with_name("codex.py")))["diff"]

    def test_editor_returns_only_exact_changes(self):
        files = {"drop":"old", "same":"a\r\n", "edit":"old"}
        (self.root/"same").write_bytes(b"a\r\n")
        (self.root/"edit").write_bytes(b"new\r\n")
        (self.root/"tests").mkdir()
        (self.root/"tests/new").write_bytes(b"")
        self.assertEqual(self.diff(files, self.root, False),
                         {"files":{"edit":"new\r\n"}, "create":{"tests/new":""}, "delete":["drop"]})
        self.assertRaises(ValueError, self.diff, files, self.root, True)
        del files["drop"]
        self.assertEqual(self.diff(files, self.root, True), {"files":{"edit":"new\r\n", "tests/new":""}})

    def test_editor_rejects_links_and_unrepresentable_files(self):
        path = self.root/"candidate"
        path.symlink_to("missing")
        self.assertRaises(ValueError, self.diff, {}, self.root, False)
        path.unlink()
        for data in (b"x"*65537, b"\xff"):
            path.write_bytes(data)
            self.assertRaises(ValueError, self.diff, {}, self.root, False)
        path.write_bytes(b"ok")
        path.chmod(0o755)
        self.assertRaises(ValueError, self.diff, {}, self.root, False)


class PullRequests(unittest.TestCase):
    def test_invalid_tree_changes_stop_before_docker(self):
        job = dict(action="pull_sources", pull=dict(head="a"*40,files={"a.js":"test"}), edits={"file.js":"ok"})
        self.assertEqual(runner["pull_files"](job), {"a.js":"test"})
        for files in [{"../file":None},{".env":"bad"},{"a":"x"*65537},{"a":"\0"},{"a.pem":None},
                      {"a":False},{str(i):"" for i in range(65)}]:
            with self.subTest(paths=list(files)):
                self.assertRaises(ValueError,runner["pull_files"],job | {"pull":dict(head="a"*40,files=files)})
        self.assertRaises(ValueError,runner["pull_files"],dict(action="pull_sources"))
        with patch.dict(runner["apply_pull"].__globals__,{"docker":lambda *a,**kw: self.fail("unsafe path")}):
            self.assertRaises(ValueError,runner["apply_pull"],"demo",job | {"edits":{"../test.js":"bad"}})

    def test_pull_includes_new_files_and_skips_deletions(self):
        unpacked = {}
        def docker(*args,**kw):
            if "data" in kw:
                with tarfile.open(fileobj=io.BytesIO(kw["data"])) as tar:
                    for entry in tar:
                        unpacked[entry.name] = tar.extractfile(entry).read().decode()
            else:
                self.assertIn("removed.js",args)
        overlay = {str(n)+".js":"original" for n in range(15)}
        job = dict(action="test", pull=dict(head="a"*40,files=overlay | {"removed.js":None}),
                   edits={"1.js":"edited","new.test.js":"added"})
        with patch.dict(runner["apply_pull"].__globals__,{"docker":docker}):
            runner["apply_pull"]("demo",job)
        self.assertEqual(unpacked,overlay | job["edits"])


class BrowserVerification(unittest.TestCase):
    def test_only_scoped_assertions_reach_browser(self):
        plan = dict(start="node app.js", port=3000, path="/tasks",
                    steps=[{"fill": "#name", "value": "sample"}, {"click": "#create"},
                           {"visible": ".task"}, {"see": "Created"}])
        validate = runner["browser_plan"]
        self.assertEqual(json.loads(validate(plan)), {k: v for k, v in plan.items() if k != "start"})
        for change in [dict(start=" "), dict(port=True), dict(port=80), dict(port=65536),
                       dict(path="//outside"), dict(path="/\\outside"), dict(path="/\n/outside"),
                       dict(path="https://elsewhere"), dict(image="custom"), dict(steps=[]),
                       dict(steps=[{"see":"ok"}]*17), dict(steps=[{"click":"button"}]),
                       dict(steps=[{"see":"ok", "script":"extra"}]), dict(steps=[{"see":123}]),
                       dict(steps=[{"fill":"#name"},{"see":"ok"}])]:
            with self.subTest(change=change):
                self.assertRaises(ValueError, validate, plan | change)

    def test_requires_opt_in_and_disables_egress(self):
        with tempfile.TemporaryDirectory() as root, patch.dict(runner["os"].environ,
                {"TANGENT_CODING_SNAPSHOTS": root, "TANGENT_CODING_EGRESS": "1"}, clear=True):
            job = dict(action="browser", id="0"*32, revision=1)
            self.assertRaises(ValueError, runner["main"], job)
            runner["os"].environ["TANGENT_CODING_BROWSER"] = "1"
            with patch.dict(runner["main"].__globals__, {"execute": lambda *_: None}):
                runner["main"](job)
                self.assertNotIn("TANGENT_CODING_EGRESS", runner["os"].environ)


class MixedRuntimes(unittest.TestCase):
    node = "node:22-alpine"
    python = "python:3.12-alpine"

    def test_selection_rejects_duplicates_and_untrusted_images(self):
        for invalid in [self.node, "node:24-alpine", "unlisted:latest", "python:3.12-alpine\nRUN echo added"]:
            self.assertRaises(ValueError, runner["selected"], {"runtime":self.node,"extra_runtimes":[invalid]})
        self.assertRaises(ValueError, runner["recipe"], [self.node,"unknown"])
        self.assertEqual(runner["selected"]({"runtime":self.node, "extra_runtimes":None}),[self.node])

    def test_build_input_is_only_the_approved_toolchain(self):
        images = [self.node,self.python]
        self.assertEqual(runner["recipe"](images),runner["recipe"](list(reversed(images))))
        for image in runner["RUNTIMES"]:
            self.assertIn(image.partition(":")[0], runner["TOOLS"])
            self.assertIn(image.partition(":")[0], runner["LAYER_ORDER"])
        all_tools = sorted({im.partition(":")[0]:im for im in runner["RUNTIMES"]}.values())
        recipe = runner["recipe"](all_tools).decode()
        self.assertEqual(recipe.count("FROM "),len(all_tools))
        self.assertTrue(all(line.startswith("COPY --from=") for line in recipe.splitlines() if line.startswith("COPY")))
        self.assertNotIn("ADD ",recipe)

    def test_runs_selected_installs_in_order_and_checks_secondary_version(self):
        detected = runner["constrain"](plans({"requirements.txt","package-lock.json","package.json"}),
                                        runner["pins"]({".python-version":"3.12"}))
        config = dict(runtime=self.node, extra_runtimes=[self.python],variables=[],auto_install=True)
        install = automatic(config,detected)
        self.assertLess(install.index("npm ci"),install.index("python -m pip"))
        self.assertIn(" && ",install)
        self.assertIn(b"python -m venv",script(config,"check",True,install))
        self.assertIn(b"VIRTUAL_ENV",script(config,"check",False))
        self.assertRaises(ValueError,automatic,dict(config,extra_runtimes=["python:3.13-alpine"]),detected)
        self.assertRaises(ValueError,automatic,dict(config,runtime=self.python,extra_runtimes=[self.node]),
                          plans({"requirements.txt","package.json","bun.lock","yarn.lock"}))

    def test_fresh_jobs_require_matching_image_id_and_runtime_selection(self):
        images = [self.node,self.python]
        with tempfile.TemporaryDirectory() as tmp:
            snapshot = Path(tmp)/"job.tar"
            snapshot.touch()
            digest = "sha256:" + "a"*64
            for image in ["--privileged", "node:22-alpine", "sha256:bad", digest]:
                snapshot.with_suffix(".tools").write_text(json.dumps(dict(image=image,runtimes=images,archive=[snapshot.stat().st_ino,0])))
                if image == digest:
                    self.assertEqual(runner["image_for_job"](images,snapshot,False),digest)
                else:
                    self.assertRaises(ValueError,runner["image_for_job"],images,snapshot,False)
            self.assertRaises(ValueError,runner["image_for_job"],list(reversed(images)),snapshot,False)
            self.assertRaises(ValueError,runner["image_for_job"],[self.node],snapshot,False)
            snapshot.write_bytes(b"changed")
            self.assertRaises(ValueError,runner["image_for_job"],images,snapshot,False)

    def test_unversioned_tag_checks_the_executable(self):
        from types import SimpleNamespace
        check = runner["check_runtime"]
        fake = lambda *_args, **_kwargs: SimpleNamespace(stdout=b"deno 2.3.1")
        with patch.dict(check.__globals__, {"docker": fake}):
            check("app","denoland/deno",runner["image_version"]("denoland/deno:alpine"))
            check("app","denoland/deno","2.3")
            self.assertRaises(ValueError,check,"app","denoland/deno","2.4")

    def test_additional_tool_version_files(self):
        for file, value, image in [(".java-version","21","eclipse-temurin:21-jdk-alpine"),
                                  (".dotnet-version","9.0","mcr.microsoft.com/dotnet/sdk:9.0-alpine"),
                                  (".deno-version","2","denoland/deno:alpine"),
                                  (".php-version","8.4","php:8.4-cli-alpine")]:
            result, = runner["constrain"]([],runner["pins"]({file:value}))
            self.assertEqual(result["runtimes"],[image])
            self.assertFalse(result["warning"])


class ProjectSetup(unittest.TestCase):
    def test_package_manager_and_locks(self):
        for lock, prefix, install in [
            ("package-lock.json", "node:", "npm ci"),
            ("npm-shrinkwrap.json", "node:", "npm ci"),
            ("bun.lockb", "oven/bun:", "bun install --frozen-lockfile"),
            ("pnpm-lock.yaml", "node:", "corepack pnpm install --frozen-lockfile"),
            ("yarn.lock", "node:", "corepack yarn install --frozen-lockfile"),
        ]:
            row, = plans({"package.json",lock})
            self.assertTrue(row["command"].startswith(install))
            self.assertTrue(row["runtimes"][0].startswith(prefix))
            self.assertEqual(row["manifest"],lock)
        self.assertIn("npm install",plans({"package.json"})[0]["command"])
        self.assertEqual(plans({"package.json"},"bun")[0]["command"], "bun install")
        self.assertIn("--immutable",plans({"package.json","yarn.lock",".yarnrc.yml"})[0]["command"])

    def test_mixed_project_never_substitutes_a_different_stack(self):
        detected = plans({"go.mod","Cargo.toml","Cargo.lock","requirements.txt"})
        self.assertEqual(automatic({"runtime":"rust:1.89-alpine"},detected), "cargo fetch --locked")
        self.assertEqual(automatic({"runtime":"golang:1.24-alpine"},detected), "go mod download")
        self.assertIn("-r requirements.txt",automatic({"runtime":"python:3.13-alpine"},detected))
        self.assertRaises(ValueError,automatic,{"runtime":"node:22-alpine"},detected)
        self.assertEqual(automatic({"runtime":"node:22-alpine"},plans({"readme.md"})), "")

    def test_conflicts_never_generate_a_command(self):
        for names, manager in [({"bun.lock","pnpm-lock.yaml"},""),({"package-lock.json"},"pnpm"),
                               (set(),"npm;touch unsafe")]:
            result = plans({"package.json",*names},manager)
            self.assertEqual(result[0]["command"],"")
            self.assertNotIn("unsafe",str(result))
            self.assertRaises(ValueError,automatic,{"runtime":"node:22-alpine"},result)

    def test_known_manifests_use_fixed_commands(self):
        for names, expected in [
            ({"pyproject.toml","uv.lock"},"uv sync --locked"),
            ({"Gemfile.lock","Gemfile"},"BUNDLE_FROZEN=true bundle install"),
            ({"x;touch unsafe.csproj","packages.lock.json"},"dotnet restore --locked-mode"),
            ({"gradlew"},"sh ./gradlew --no-daemon dependencies"),
            ({"mvnw"},"sh ./mvnw dependency:go-offline"),
            ({"deno.json","deno.lock"},"deno install --frozen")
        ]:
            row, = plans(names)
            self.assertIn(expected,row["command"])
            self.assertTrue(row["runtimes"])

    def test_install_only_precedes_preparation(self):
        config = {"auto_install":True,"runtime":"python:3.12-alpine",
                  "variables":[{"name":"KEY","value":"prep-only","secret":True}]}
        prepare = script(config,"check-prepared",True,"install-here").decode()
        run = script(config,"run-tests",False).decode()
        self.assertLess(prepare.index("install-here"),prepare.index("check-prepared"))
        self.assertNotIn("install-here",run)
        self.assertNotIn("prep-only",run)
        self.assertIn("VIRTUAL_ENV",run)
        config["auto_install"] = False
        self.assertNotIn("install-here",script(config,"echo done",True,"install-here").decode())


class RepositoryVersions(unittest.TestCase):
    def detect(self, contents, *manifests):
        return runner["constrain"](plans(set(manifests)), runner["pins"](contents))

    def test_specific_numeric_requirements_intersect_across_files(self):
        node, python = self.detect({
            ".nvmrc": "# active\nv24", ".node-version": "24.2.1",
            ".tool-versions": "nodejs 24.2 # lock\npython 3.13\nother 4"
        }, "package.json", "requirements.txt")
        self.assertEqual(node["runtimes"], ["node:24-alpine"])
        self.assertEqual(node["version"], "24.2.1")
        self.assertEqual(python["runtimes"], ["python:3.13-alpine"])
        self.assertEqual(python["version"], "3.13")
        self.assertRaises(ValueError, automatic, {"runtime": "node:22-alpine"}, [node, python])

    def test_bad_requirements_never_fall_back_or_reach_shell(self):
        for contents in [
            {".nvmrc": "22", ".node-version": "24"},
            {".nvmrc": "220"},
            {".nvmrc": "22$(touch unsafe)"},
            {".tool-versions": "nodejs 22 24 system"},
            {".nvmrc": "lts/*"},
            {".nvmrc": ""},
        ]:
            plan, = self.detect(contents, "package.json")
            self.assertTrue(plan["warning"])
            self.assertEqual(plan["command"], "")
            self.assertNotIn("unsafe", str(plan))
            self.assertRaises(ValueError, automatic, {"runtime": "node:22-alpine"}, [plan])

    def test_version_only_project_does_not_invent_an_install(self):
        for filename, version, image in [
            (".go-version", "1.24", "golang:1.24-alpine"),
            (".ruby-version", "3.4", "ruby:3.4-alpine"),
            ("rust-toolchain", "1.89.0", "rust:1.89-alpine"),
            (".python-version", "3.12", "python:3.12-alpine"),
            (".bun-version", "1.0", "oven/bun:1-alpine"),
        ]:
            plan, = self.detect({filename: version})
            self.assertEqual(plan["runtimes"], [image])
            self.assertEqual(automatic({"runtime": image}, [plan]), "")

    def test_pin_cannot_clear_a_lockfile_conflict(self):
        plan, = self.detect({".nvmrc": "22"}, "package.json", "bun.lock", "yarn.lock")
        self.assertIn("lockfiles", plan["warning"])
        self.assertRaises(ValueError, automatic, {"runtime": "node:22-alpine"}, [plan])


class RepositoryGuidance(unittest.TestCase):
    def load(self, entries):
        def git(action, *args):
            if action == "ls-tree":
                self.assertEqual(args[1], "revision")
                return b"".join(f"{mode} blob {i} {len(body)}\t{path}\0".encode()
                                for i, (path, mode, body) in enumerate(entries))
            self.assertEqual(action, "cat-file")
            return entries[int(args[1])][2].encode()
        return json.loads(runner["read_guide"](git, "revision"))

    def test_only_regular_explicit_paths_at_the_archived_revision(self):
        self.assertEqual(self.load([
            ("AGENTS.md", "100644", "root rules"),
            (".agents/skills/lint/SKILL.md", "100644", "check formatting"),
            (".agents/skills/link/SKILL.md", "120000", "../private"),
            (".agents/skills/nested/sub/SKILL.md", "100644", "ignored"),
            (".claude/skills/lint/SKILL.md", "100755", "duplicate"),
            (".claude/skills/test/SKILL.md", "100644", "run tests"),
            (".claude/skills/bad@cmd/SKILL.md", "100644", "ignored"),
        ]), {"root": "root rules", "skills": {"lint": "check formatting", "test": "run tests"}})

    def test_guide_size_and_count_are_bounded(self):
        self.assertRaises(ValueError, self.load, [("AGENTS.md", "100644", "x" * 16385)])
        self.assertRaises(ValueError, self.load, [
            (f".agents/skills/s{i}/SKILL.md", "100644", "rule") for i in range(33)
        ])


class CodingSource(unittest.TestCase):
    def test_full_tree_protects_unlisted_paths(self):
        entries = [("100644","a.js",1), ("100644","large",65537), ("100755","tool",4),
                   ("120000","alias",3), ("040000","src","-"), ("160000","lib","-")]
        listing = b"".join(f"{mode} blob oid {size}\t{path}\0".encode() for mode,path,size in entries)
        validate = runner["validate_issue"]
        job = dict(edits={}, create={"src/new.js":"x"}, delete=["a.js"])
        validate(job, listing)
        validate(dict(job, create={}), listing)
        for path in ["../escape","x/.env","Alias/a","a.js","A.JS","large","tool","src","lib/child","SRC/out","a.js/child"]:
            with self.subTest(path=path):
                self.assertRaises(ValueError, validate, dict(job, create={path:"x"}), listing)
        for bad in [dict(delete=["tool"]),dict(delete=["alias"]),dict(delete=["large"]),dict(delete=["absent"]),
                    dict(delete=["a.js","a.js"]),dict(edits={"a.js":"changed"}),dict(create={"a":"x","a/b":"y"}),
                    dict(create={"test":"a"*65537}),dict(create={str(i):"x" for i in range(12)})]:
            self.assertRaises(ValueError, validate, job | bad, listing)

    def test_patch_checks_keep_network_and_browser_policy(self):
        with tempfile.TemporaryDirectory() as root, patch.dict(runner["os"].environ,
                {"TANGENT_CODING_SNAPSHOTS":root,"TANGENT_CODING_EGRESS":"1"},clear=True):
            job = dict(action="patch_browser",id="0"*32,revision=1,create={"a":"x"},delete=[],edits={})
            seen = []
            with patch.dict(runner["main"].__globals__, {"execute":lambda j,_:seen.append(j["action"])}):
                self.assertRaises(ValueError, runner["main"], job)
                runner["os"].environ["TANGENT_CODING_BROWSER"]="1"
                runner["main"](job)
                self.assertNotIn("TANGENT_CODING_EGRESS", runner["os"].environ)
                runner["os"].environ["TANGENT_CODING_EGRESS"]="1"
                runner["main"](dict(job,action="patch_test"))
                self.assertNotIn("TANGENT_CODING_EGRESS", runner["os"].environ)
            self.assertEqual(seen, ["browser", "test"])

    def test_edits_are_bounded_regular_files_under_repo(self):
        contents = {"src/module.js": "export default 'π';\n", "test.js": ""}
        with tarfile.open(fileobj=io.BytesIO(runner["changes"](contents))) as archive:
            self.assertEqual(archive.getnames(), list(contents))
            for member in archive:
                self.assertTrue(member.isfile())
                self.assertEqual(member.mode, 0o644)
                self.assertEqual(archive.extractfile(member).read().decode(), contents[member.name])
        for path in ("/outside", "../outside", "a/./file", ".env", "src/.git/config",
                     "key.PEM", "a/b.key", "-C", "a//b", "nested/../../c"):
            self.assertRaises(ValueError, runner["changes"], {path:"x"})
        for edits in ({}, {"file":"a"*65537}, {"file":"\0"}, {str(i):"" for i in range(13)}):
            self.assertRaises(ValueError, runner["changes"], edits)

    def test_snapshot_tracks_generation_tree_and_actual_file(self):
        with tempfile.TemporaryDirectory() as directory:
            snapshot = Path(directory) / "snapshot.tar"
            snapshot.write_bytes(b"snapshot")
            job = {"generation":"refresh", "tree":"a"*40}
            stamp = ["refresh", job["tree"], snapshot.stat().st_ino, 8]
            snapshot.with_suffix(".tree").write_text(json.dumps(stamp))
            with snapshot.open("rb") as archive:
                runner["verify_tree"](job, snapshot, archive)
                for changed in (dict(job, generation="old"), dict(job, tree="b"*40)):
                    self.assertRaises(ValueError, runner["verify_tree"], changed, snapshot, archive)
                snapshot.rename(snapshot.with_suffix(".old"))
                snapshot.write_bytes(b"snapshot")
                with snapshot.open("rb") as replacement:
                    self.assertRaises(ValueError, runner["verify_tree"], job, snapshot, replacement)


if __name__ == "__main__":
    unittest.main()
