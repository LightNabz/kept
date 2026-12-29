"""Black-box tests with a fake pacman. Run: KEPT_BIN=path python tests/behaviour.py"""
import json, os, subprocess, sys, tempfile, tomllib, unittest
from pathlib import Path

BIN = os.path.abspath(os.environ.get("KEPT_BIN", "kept"))
FAKE = f"""#!{sys.executable}
import json, os, sys
from pathlib import Path
root = Path(os.environ["FAKE_ROOT"]); state = root / "state.json"
s = json.loads(state.read_text()); a = sys.argv[1:]; op = a[0]
names = [x for x in a[1:] if not x.startswith("-")]
if Path(sys.argv[0]).name == "systemctl":
    on = s.setdefault("enabled", [])
    if op == "list-unit-files": print("".join(f"{{u}} enabled\\n" for u in on), end=""); sys.exit()
    if op == "is-enabled": sys.exit(names[0] not in on)
    if "bad.service" in names: sys.exit(1)
    if op == "enable": on += [u for u in names if u not in on]
    if op == "disable": [on.remove(u) for u in names if u in on]
    state.write_text(json.dumps(s)); sys.exit()
if Path(sys.argv[0]).name == "git":
    d = Path(a[-1].rsplit("/", 1)[1][:-4]); d.mkdir(); (d / "PKGBUILD").write_text("pkgname=" + d.name); sys.exit()
if Path(sys.argv[0]).name == "makepkg":
    paru = root / "paru"; paru.write_text((root / "pacman").read_text()); paru.chmod(0o755)
    s["packages"][Path.cwd().name] = "1-1"; s["foreign"].append(Path.cwd().name); state.write_text(json.dumps(s)); sys.exit()
if Path(sys.argv[0]).name == "pacman-conf": print(root / "cache"); sys.exit()
pk = s["packages"]
tool = Path(sys.argv[0]).name
if tool in ("paru", "yay") and op == "-Si": sys.exit(names[0] not in s["aur"])
if op == "-Q": print("".join(f"{{n}} {{v}}\\n" for n, v in pk.items()), end="")
elif op.startswith("-Q"):
    for n in pk:
        dep, foreign = n in s["deps"], n in s["foreign"]
        if "e" in op and dep or "d" in op and not dep: continue
        if "m" in op and not foreign or "n" in op and foreign: continue
        print(n)
elif op == "-Si": sys.exit(names[0] not in s["repo"])
else:
    with (root / "log").open("a") as f: f.write(" ".join(a) + "\\n")
    if op == "-S": pk.update({{n: {{**s["repo"], **s["aur"]}}[n] for n in names}})
    if op == "-S": s["foreign"] += [n for n in names if n in s["aur"]]
    if op in ("-R", "-Rs"): [pk.pop(n) for n in names]
    if op == "-Syu": pk.update(s["upgrade"])
    if op == "-U":
        for f in names:
            n, v, r, _ = Path(f).name.rsplit("-", 3); pk[n] = v + "-" + r
    state.write_text(json.dumps(s))
    sys.exit(s.get("fail") == op)
"""


class Kept(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        (self.root / "cache").mkdir()
        for tool in ("pacman", "pacman-conf", "paru", "systemctl", "git", "makepkg"):
            (self.root / tool).write_text(FAKE)
            (self.root / tool).chmod(0o755)
        (self.root / "sudo").write_text('#!/bin/sh\nexec "$@"\n')
        (self.root / "sudo").chmod(0o755)
        self.set(aur={"brave-bin": "1-1"})
        self.set(packages={"vim": "1-1", "yay": "1-1", "lib": "1-1"}, deps=["lib"],
                 foreign=["yay"], repo={"obs": "1-1"}, upgrade={"vim": "2-1", "new": "1-1"})
        self.run_kept("init")

    def set(self, **changes):
        f = self.root / "state.json"
        old = json.loads(f.read_text()) if f.exists() else {}
        f.write_text(json.dumps({**old, **changes}))

    def run_kept(self, *args, ok=True, stdin=""):
        env = {**os.environ, "PATH": f"{self.root}:{os.environ['PATH']}",
               "FAKE_ROOT": str(self.root), "XDG_CACHE_HOME": str(self.root / ".cache"), "KEPT_DIARY": str(self.root / "system.toml")}
        env.pop("KEPT_RUNNING", None)
        r = subprocess.run([BIN, *args], env=env, input=stdin, capture_output=True, text=True)
        self.assertEqual(r.returncode == 0, ok, r.stdout + r.stderr)
        return r.stdout + r.stderr

    def diary(self):
        return tomllib.loads((self.root / "system.toml").read_text())

    def packages(self):
        return json.loads((self.root / "state.json").read_text())["packages"]

    def test_init(self):
        self.assertEqual(self.diary(), {"keep": {"vim": ""}, "aur": {"yay": ""}, "try": {}, "unsorted": {}, "services": {}})
        self.run_kept("init", ok=False)

    def test_try_keep_why(self):
        self.run_kept("try", "obs", "--why", "stream")
        self.assertEqual(self.diary()["try"], {"obs": "stream"})
        self.run_kept("keep", "obs")
        self.run_kept("why", "obs", "vim", 'the "daily"')
        self.assertEqual(self.diary()["keep"], {"obs": 'the "daily"', "vim": 'the "daily"'})
        self.run_kept("why", "vim", "nope", "x", ok=False)
        self.run_kept("add", "ghost", ok=False)

    @unittest.skipIf(BIN.endswith("/kept") and "target" not in BIN, "Python has no AUR support")
    @unittest.skipIf(os.geteuid() == 0, "AUR is off as root")
    def test_aur_add_try_back(self):
        self.run_kept("add", "brave-bin", "--why", "browser")
        self.assertEqual(self.diary()["aur"]["brave-bin"], "browser")
        self.set(upgrade={"brave-bin": "2-1"})
        self.assertIn("can't undo", self.run_kept("up"))
        build = self.root / ".cache" / "paru" / "clone" / "brave-bin"
        build.mkdir(parents=True)
        (build / "brave-bin-1-1-x86_64.pkg.tar.zst").touch()
        self.run_kept("back")
        self.assertEqual(self.packages()["brave-bin"], "1-1")

    def test_drop_sweep_diff(self):
        self.run_kept("try", "obs")
        self.assertIn("on probation", self.run_kept("diff"))
        self.run_kept("sweep")
        self.run_kept("drop", "vim")
        self.assertNotIn("vim", self.packages())
        self.assertIn("matches reality", self.run_kept("diff"))

    def test_hook(self):
        (self.root / "sudo").write_text('#!/bin/sh\nexec "$@"\n')
        (self.root / "sudo").chmod(0o755)
        self.set(aur={"brave-bin": "1-1"})
        self.set(packages={"vim": "1-1", "yay": "1-1", "htop": "1-1"})
        self.assertIn("htop", self.run_kept("hook", stdin="htop\n"))
        self.assertEqual(self.diary()["unsorted"], {"htop": ""})

    def test_up_back(self):
        self.run_kept("up")
        self.run_kept("back", ok=False)  # old vim not cached
        self.assertEqual(self.packages()["vim"], "2-1")
        (self.root / "cache" / "vim-1-1-any.pkg.tar.zst").touch()
        self.run_kept("back")
        self.assertEqual(self.packages(), {"vim": "1-1", "yay": "1-1", "lib": "1-1"})

    def test_failed_up_still_locks(self):
        self.set(fail="-Syu")
        self.run_kept("up", ok=False)
        self.assertIn("after", json.loads((self.root / "kept.lock").read_text()))

    def test_recovers_interrupted_up(self):
        old = {"date": "x", "packages": {**self.packages(), "vim": "0-1"}, "deps": []}
        (self.root / "kept.pending").write_text(json.dumps(old))
        (self.root / "cache" / "vim-0-1-any.pkg.tar.zst").touch()
        self.run_kept("back")
        self.assertEqual(self.packages()["vim"], "0-1")

    def test_services_and_log(self):
        self.run_kept("enable", "sshd", "--why", "remote")
        self.assertEqual(self.diary()["services"], {"sshd.service": "remote"})
        self.set(enabled=[])
        self.assertIn("not enabled", self.run_kept("diff"))
        self.run_kept("disable", "sshd")
        self.assertEqual(self.diary()["services"], {})
        log = self.run_kept("log")
        self.assertIn("+ [services] sshd.service", log)
        self.assertIn("- [services] sshd.service", log)

    def test_apply(self):
        wanted = self.root / "wanted.toml"
        wanted.write_text('[keep]\nobs = "stream"\nghost = ""\n[services]\n"sshd.service" = "remote"\n')
        self.run_kept("apply", str(wanted), stdin="n\n")
        self.assertNotIn("obs", self.packages())
        out = self.run_kept("apply", str(wanted), stdin="y\n")
        self.assertIn("ghost", out)
        self.assertIn("vim", self.packages())  # extras stay
        self.assertEqual(self.diary()["keep"]["obs"], "stream")
        self.assertNotIn("ghost", self.diary()["keep"])
        self.assertEqual(self.diary()["services"], {"sshd.service": "remote"})

    @unittest.skipIf(os.geteuid() == 0, "AUR is off as root")
    def test_apply_bootstraps_helper(self):
        (self.root / "paru").unlink()
        self.set(repo={"git": "1-1", "base-devel": "1-1"})
        wanted = self.root / "wanted.toml"
        wanted.write_text('[aur]\nbrave-bin = "browser"\n')
        self.run_kept("apply", str(wanted), stdin="y\ny\ny\n")
        self.assertIn("paru", self.packages())
        self.assertEqual(self.diary()["aur"]["brave-bin"], "browser")


if __name__ == "__main__":
    unittest.main()
