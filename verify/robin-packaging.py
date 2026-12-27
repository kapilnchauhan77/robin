"""Exercise scripts/build.sh with synthetic Mach-O files and isolated build tools."""
import json
import os
from pathlib import Path
import plistlib
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
HELPERS = ("robind", "robin-hook", "robin-history", "robin-native-host")
ARCHS = {"arm64": (0x0100000C, 0), "x86_64": (0x01000007, 3)}


def macho(path, architecture, marker):
    path.parent.mkdir(parents=True, exist_ok=True)
    cpu, subtype = ARCHS[architecture]
    path.write_bytes(struct.pack("<8I", 0xFEEDFACF, cpu, subtype, 1, 0, 0, 0, 0)
                     + marker.encode())
    path.chmod(0o755)


def fake_tool(tool, args):
    mode = os.environ["FAIL_STEP"]
    with Path("calls").open("a") as log:
        log.write(json.dumps([tool, args, os.getenv("MACOSX_DEPLOYMENT_TARGET")]) + "\n")
    if tool in ("swiftc", "custom-swiftc"):
        target = args[args.index("-target") + 1] if "-target" in args else ""
        arch = target.split("-")[0] if target else os.uname().machine
        if mode == "swift" and arch == "x86_64":
            return 1
        if mode == "gui-slice" and arch == "x86_64":
            arch = "arm64"
        macho(Path(args[args.index("-o") + 1]), arch, f"swift-{arch}")
    elif tool == "cargo":
        if os.environ.get("RUSTUP_AUTO_INSTALL") != "0":
            return 2
        target = args[args.index("--target") + 1] if "--target" in args else ""
        arch = target.split("-")[0].replace("aarch64", "arm64") if target else os.uname().machine
        if mode == "cargo" and arch == "x86_64":
            return 1
        directory = Path(os.environ["CARGO_TARGET_DIR"]) / "reported outputs" / arch
        for name in HELPERS:
            if mode == f"missing-{name}" and arch == "x86_64":
                continue
            actual_arch = "arm64" if mode == "rust-slice" and name == "robind" and arch == "x86_64" else arch
            binary = directory / name
            macho(binary, actual_arch, f"cargo-{arch}-{name}")
            print(json.dumps({
                "reason": "compiler-artifact",
                "target": {"name": name, "kind": ["bin"]},
                "executable": str(binary),
            }))
    elif tool == "codesign":
        app = Path(args[-1])
        if args[0] == "--force":
            if mode == "sign":
                return 1
            (app / "Contents/signature-fixture").write_text(args[3])
        elif mode == "verify" or not (app / "Contents/signature-fixture").is_file():
            return 1
    elif tool == "security":
        if mode != "local-identity":
            return 1
        print('1) ABC "Robin Local"')
    elif tool == "npm":
        if args[2] == "run":
            Path("board/dist").mkdir(exist_ok=True)
            Path("board/dist/index.html").write_text("fixture board")
    elif tool == "git":
        print("42" if args[0] == "rev-list" else "fixture-revision")
    else:
        return 2
    return 0


class Packaging(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.app = self.root / "build/Robin.app"
        self.target = self.root / "external target"
        self.tools = self.root / "tools"
        self.tools.mkdir()
        for tool in ("cargo", "swiftc", "custom-swiftc", "codesign", "security", "npm", "git"):
            launcher = self.tools / tool
            launcher.write_text(f'#!/bin/bash\nexec "{sys.executable}" "{__file__}" --fake {tool} "$@"\n')
            launcher.chmod(0o755)
        (self.tools / "python3").symlink_to(sys.executable)
        for name in (
            "scripts/build.sh", "native/macos/Robin/Info.plist",
            "native/macos/Robin/Sources/App.swift", "native/macos/Robin/Icon/AppIcon.icns",
            "native/macos/Robin/Icon/MenuIcon.pdf", "crates/robind/src/tongues.json",
            "Cargo.toml", "board/package.json", "board/package-lock.json",
        ):
            destination = self.root / name
            destination.parent.mkdir(parents=True, exist_ok=True)
            if name in ("scripts/build.sh", "native/macos/Robin/Info.plist"):
                shutil.copy2(ROOT / name, destination)
            else:
                destination.touch()
        (self.root / "crates/robind/src/tongues.json").write_text("fixture languages")
        self.app.mkdir(parents=True)
        (self.app / "prior").write_text("working app")
        (self.root / "home").mkdir()
        for name in HELPERS:
            for directory in (self.root / "target", self.target / "aarch64-apple-darwin",
                              self.target / "x86_64-apple-darwin"):
                macho(directory / "release" / name, "arm64", "stale")

    def build(self, *, universal=True, mode="", sign="fixture identity", minimum="26.0",
              compiler=None):
        env = {
            "PATH": f"{self.tools}:/usr/bin:/bin",
            "HOME": str(self.root / "home"),
            "CARGO_TARGET_DIR": str(self.target),
            "FAIL_STEP": mode,
            "MACOSX_DEPLOYMENT_TARGET": minimum,
        }
        if universal:
            env["ROBIN_UNIVERSAL"] = "1"
        if sign:
            env["ROBIN_SIGN_ID"] = sign
        if compiler:
            env["SWIFTC"] = compiler
        return subprocess.run(["/bin/bash", "scripts/build.sh"], cwd=self.root, env=env,
                              capture_output=True, text=True, timeout=25)

    def check_app(self, architectures, signing, helpers=HELPERS):
        self.assertFalse((self.app / "prior").exists())
        contents = self.app / "Contents"
        with (contents / "Info.plist").open("rb") as file:
            plist = plistlib.load(file)
        self.assertEqual(plist["LSMinimumSystemVersion"], "14.0")
        self.assertEqual(plist["CFBundleVersion"], "42")
        self.assertEqual(plist["RobinRevision"], "fixture-revision")
        self.assertEqual((contents / "signature-fixture").read_text(), signing)
        self.assertEqual((contents / "Resources/board/index.html").read_text(), "fixture board")
        executables = contents / "MacOS"
        self.assertEqual({p.name for p in executables.iterdir()}, {"Robin", *helpers})
        if helpers:
            self.assertEqual((contents / "Resources/tongues.json").read_text(), "fixture languages")
        for binary in executables.iterdir():
            self.assertEqual(set(subprocess.check_output(
                ["/usr/bin/lipo", "-archs", binary], text=True).split()), architectures)
            self.assertTrue(os.access(binary, os.X_OK), binary.name)
            for arch in architectures:
                marker = f"swift-{arch}" if binary.name == "Robin" else f"cargo-{arch}-{binary.name}"
                self.assertIn(marker.encode(), binary.read_bytes())

    def calls(self, tool):
        return [(args, minimum) for name, args, minimum in
                map(json.loads, (self.root / "calls").read_text().splitlines()) if name == tool]

    def test_universal(self):
        result = self.build(compiler="custom-swiftc")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.check_app(set(ARCHS), "fixture identity")
        rust = self.calls("cargo")
        self.assertEqual({args[args.index("--target") + 1] for args, _ in rust},
                         {"aarch64-apple-darwin", "x86_64-apple-darwin"})
        self.assertEqual(len(rust), 2)
        for args, minimum in rust:
            self.assertEqual(minimum, "14.0")
            self.assertIn("--offline", args)
        swift = self.calls("custom-swiftc")
        self.assertEqual({args[args.index("-target") + 1] for args, _ in swift},
                         {"arm64-apple-macosx14.0", "x86_64-apple-macosx14.0"})
        self.assertEqual({minimum for _, minimum in swift}, {"14.0"})
        self.assertEqual([args for args, _ in self.calls("npm")],
                         [["--prefix", "board", "ci", "--no-audit", "--no-fund", "--offline"],
                          ["--prefix", "board", "run", "build"]])
        self.assertEqual(self.calls("security"), [])

    def test_host(self):
        dependencies = self.root / "board/node_modules"
        dependencies.mkdir()
        (dependencies / ".package-lock.json").touch()
        result = self.build(universal=False, mode="local-identity", sign="", minimum="13.0")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.check_app({os.uname().machine}, "Robin Local")
        [(args, minimum)] = self.calls("cargo")
        self.assertNotIn("--target", args)
        self.assertEqual(minimum, "14.0")
        [(args, minimum)] = self.calls("swiftc")
        self.assertIn(f"{os.uname().machine}-apple-macosx14.0", args)
        self.assertEqual(minimum, "14.0")
        self.assertEqual([args for args, _ in self.calls("npm")], [["--prefix", "board", "run", "build"]])

    def test_universal_without_daemon(self):
        shutil.rmtree(self.root / "crates")
        shutil.rmtree(self.app)
        result = self.build(sign="")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.check_app(set(ARCHS), "-", helpers=())
        self.assertEqual(self.calls("cargo"), [])
        self.assertFalse((self.app / "Contents/Resources/tongues.json").exists())

    def test_failures_leave_prior_app(self):
        (self.root / "build/new").mkdir()
        (self.root / "build/new/keep").touch()
        modes = ("cargo", "swift", "gui-slice", "rust-slice", "sign", "verify",
                 *(f"missing-{name}" for name in HELPERS))
        for mode in modes:
            with self.subTest(mode=mode):
                result = self.build(mode=mode)
                self.assertNotEqual(result.returncode, 0, "published invalid bundle")
                self.assertEqual({p.name for p in self.app.iterdir()}, {"prior"})
                self.assertEqual((self.app / "prior").read_text(), "working app")
                self.assertEqual({p.name for p in (self.root / "build").iterdir()},
                                 {"Robin.app", "new"})
                self.assertTrue((self.root / "build/new/keep").is_file())


if __name__ == "__main__":
    if sys.argv[1:2] == ["--fake"]:
        sys.exit(fake_tool(sys.argv[2], sys.argv[3:]))
    unittest.main()
