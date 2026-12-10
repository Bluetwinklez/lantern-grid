#!/usr/bin/env python3
"""The Linux launch profile, staged the way each format ships it; no cargo build, no GUI, no network.

What is checked, all synthetic:
  * `nightly-tar-launch.sh` (lantern-common-actions' rendered template, the plain tar's entrypoint) starts
    `<app>-bin` with the template's exact tokens and the channel's own profile root;
  * `nightly-launch.sh` (the AppImage and plain-tree launcher) passes the flavor's own tokens;
  * `package.sh` stages the deb/rpm, AppImage and tar launchers and a nightly desktop entry, and
    leaves a stable tree exactly as it was. `nfpm`, `appimagetool` and `strip` are stubs on PATH.
"""
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
LAUNCHER = ROOT / "packaging/linux/nightly-launch.sh"
TAR_LAUNCHER = ROOT / "packaging/linux/nightly-tar-launch.sh"
PACKAGE = ROOT / "packaging/linux/package.sh"
NIGHTLY_VERSION = "0.19.1-nightly.20261124.7.1.gabcdef012345"
PROFILE = "lantern-grid-nightly/profile"
# The tar launcher is the shared template rendered for this app; these are its bytes.
TAR_PROFILE = "io.github.bluetwinklez.lantern-grid.nightly"
TAR_LAUNCHER_SHA256 = "da4d5c6187527b57bb3d6b9f2b8791dff71c2f3421a4116cbda3cd3314b54af7"

RECORDER = """#!/bin/sh
printf '<%s>\\n' "$@"
"""


def run(argv, cwd, env, check=True):
    return subprocess.run(argv, cwd=cwd, env=env, check=check, capture_output=True, text=True)


class MovedTreeLauncher(unittest.TestCase):
    """nightly-launch.sh as AppRun and as a plain tree tarball's launcher."""

    def setUp(self):
        self.scratch = tempfile.TemporaryDirectory()
        self.addCleanup(self.scratch.cleanup)
        self.root = Path(self.scratch.name)
        self.data = self.root / "data"
        self.env = {"PATH": os.environ["PATH"], "XDG_DATA_HOME": str(self.data)}

    def install(self, layout):
        """Each placement puts the GUI and this launcher where its format does.

        appdir: AppRun at the root, GUI in usr/bin (also usr/bin/lantern-grid-nightly).
        tree: a plain tree tarball, bin/lantern-grid-nightly beside bin/lantern-grid.
        """
        tree = self.root / layout
        binary, launcher_name = {
            "appdir": (tree / "usr/bin/lantern-grid", tree / "AppRun"),
            "tree": (tree / "bin/lantern-grid", tree / "bin/lantern-grid-nightly"),
        }[layout]
        binary.parent.mkdir(parents=True)
        binary.write_text(RECORDER)
        binary.chmod(0o755)
        shutil.copy2(LAUNCHER, launcher_name)
        launcher_name.chmod(0o755)
        return launcher_name

    def query(self, launcher, *args):
        return run([str(launcher), *args], cwd=self.root, env=self.env)

    def tokens(self):
        return ["<--launch-profile>", "<nightly-v1>", "<--profile-root>", f"<{self.data / PROFILE}>", "<-->"]

    def test_every_layout_starts_the_gui_through_the_launch_profile(self):
        for layout in ("appdir", "tree"):
            with self.subTest(layout=layout):
                launcher = self.install(layout)
                self.assertEqual(self.query(launcher).stdout.splitlines(), self.tokens())
                self.assertEqual(
                    self.query(launcher, "workbook with spaces.xlsx", "--other-name.xlsx").stdout.splitlines(),
                    self.tokens() + ["<workbook with spaces.xlsx>", "<--other-name.xlsx>"],
                )

    def test_a_bare_version_query_and_the_launcher_protocol_pass_through(self):
        launcher = self.install("appdir")
        for args in (["--version"], ["-V"], ["--launch-profile", "nightly-v1", "--profile-root", "/launcher", "--", "book.xlsx"]):
            with self.subTest(args=args):
                self.assertEqual(self.query(launcher, *args).stdout.splitlines(), [f"<{arg}>" for arg in args])

    def test_a_missing_data_folder_or_binary_refuses_before_running_anything(self):
        launcher = self.install("appdir")
        refused = run([str(launcher), "book.xlsx"], cwd=self.root, env={"PATH": os.environ["PATH"]}, check=False)
        self.assertEqual(refused.returncode, 2)
        self.assertIn("XDG_DATA_HOME and HOME are both unset", refused.stderr)
        (self.root / "appdir/usr/bin/lantern-grid").unlink()
        missing = run([str(launcher)], cwd=self.root, env=self.env, check=False)
        self.assertEqual(missing.returncode, 2)
        self.assertIn("no Lantern Grid binary", missing.stderr)
        self.assertFalse(self.data.exists(), "a refused launch creates no data folder")

    def test_the_launcher_is_portable_shell(self):
        for launcher in (LAUNCHER, TAR_LAUNCHER):
            with self.subTest(launcher=launcher.name):
                run(["sh", "-n", str(launcher)], cwd=self.root, env=self.env)
                self.assertTrue(launcher.read_text().startswith("#!/bin/sh\n"))


class CanonicalTarLauncher(unittest.TestCase):
    """The plain nightly tar's entrypoint: the shared template, rendered for Lantern Grid."""

    def setUp(self):
        self.scratch = tempfile.TemporaryDirectory()
        self.addCleanup(self.scratch.cleanup)
        self.root = Path(self.scratch.name)
        self.data = self.root / "data"
        self.home = self.root / "home with space"
        self.env = {"PATH": os.environ["PATH"], "XDG_DATA_HOME": str(self.data)}

    def install(self):
        """The kit's flat tar: the `lantern-grid` launcher beside the `lantern-grid-bin` GUI."""
        tree = self.root / "tar"
        tree.mkdir()
        (tree / "lantern-grid-bin").write_text(RECORDER)
        (tree / "lantern-grid-bin").chmod(0o755)
        shutil.copy2(TAR_LAUNCHER, tree / "lantern-grid")
        (tree / "lantern-grid").chmod(0o755)
        return tree / "lantern-grid"

    def prefix(self, profile_root):
        return ["<--launch-profile>", "<nightly-v1>", "<--profile-root>", f"<{profile_root}>"]

    def tokens(self, profile_root):
        return self.prefix(profile_root) + ["<-->"]

    def test_every_argument_follows_the_profile_tokens(self):
        launcher = self.install()
        self.assertEqual(run([str(launcher)], cwd=self.root, env=self.env).stdout.splitlines(),
                         self.tokens(self.data / TAR_PROFILE))
        self.assertEqual(
            run([str(launcher), "workbook with spaces.xlsx", "--other-name.xlsx"], cwd=self.root, env=self.env).stdout.splitlines(),
            self.tokens(self.data / TAR_PROFILE) + ["<workbook with spaces.xlsx>", "<--other-name.xlsx>"],
        )

    def test_the_profile_root_falls_back_to_the_data_home_under_home(self):
        launcher = self.install()
        env = {"PATH": os.environ["PATH"], "HOME": str(self.home)}
        self.assertEqual(run([str(launcher), "book.xlsx"], cwd=self.root, env=env).stdout.splitlines(),
                         self.tokens(self.home / ".local/share" / TAR_PROFILE) + ["<book.xlsx>"])
        self.assertFalse(self.home.exists(), "the launcher creates no folder of its own")

    def test_a_version_query_asks_the_gui_in_the_launcher_form(self):
        launcher = self.install()
        for flag in ("--version", "-V"):
            with self.subTest(flag=flag):
                self.assertEqual(run([str(launcher), flag], cwd=self.root, env=self.env).stdout.splitlines(),
                                 self.prefix(self.data / TAR_PROFILE) + ["<--version>"])

    def test_a_launcher_profile_argv_passes_through_unchanged(self):
        # The Lantern names its own profile and per-install root; the app validates the pair.
        launcher = self.install()
        argv = ["--launch-profile", "nightly-v1", "--profile-root", str(self.root / "launcher root"), "--", "book.xlsx"]
        self.assertEqual(run([str(launcher), *argv], cwd=self.root, env=self.env).stdout.splitlines(),
                         [f"<{arg}>" for arg in argv])

    def test_a_missing_gui_fails_before_anything_runs(self):
        launcher = self.install()
        (self.root / "tar/lantern-grid-bin").unlink()
        missing = run([str(launcher), "book.xlsx"], cwd=self.root, env=self.env, check=False)
        self.assertNotEqual(missing.returncode, 0)
        self.assertEqual(missing.stdout, "")

    def test_the_bytes_are_the_shared_template_rendered_for_lantern_grid(self):
        data = TAR_LAUNCHER.read_bytes()
        self.assertEqual(hashlib.sha256(data).hexdigest(), TAR_LAUNCHER_SHA256,
                         "the tar launcher must stay byte for byte scripts/nightly-launcher.sh.in rendered for lantern-grid")
        self.assertIn(b'target="$dir/lantern-grid-bin"', data)
        self.assertIn(b'/io.github.bluetwinklez.lantern-grid.nightly"', data)
        self.assertNotIn(b"lantern-grid-nightly/profile", data, "the profile root is the package identity")


class FlatNightlyTar(unittest.TestCase):
    """nightly.sh needs a release build, so its staging and the archive policy are source-guarded."""

    def test_the_flat_tar_stages_the_kit_layout(self):
        source = (ROOT / "packaging/linux/nightly.sh").read_text()
        self.assertIn('cp "$NIGHTLY_GUI" "$STAGE/lantern-grid-bin"', source, "the GUI is <app>-bin")
        self.assertIn('"$ROOT/packaging/linux/nightly-tar-launch.sh" "$STAGE/lantern-grid"', source, "the launcher is <app>")
        self.assertNotIn('"$STAGE/lantern-grid-nightly"', source, "the flat tar's launcher is lantern-grid")
        policy = (ROOT / "packaging/nightly-archive.py").read_text()
        self.assertIn('{"lantern-grid", "lantern-grid-bin", "lantern-grid-nightly.png"}', policy)
        self.assertIn('required = {"lantern-grid", "lantern-grid-bin", "lantern-grid-nightly.png"', policy)
        launcher = TAR_LAUNCHER.read_text()
        self.assertIn('target="$dir/lantern-grid-bin"', launcher, "the launcher starts the GUI the tar ships")


class StagedFormats(unittest.TestCase):
    """package.sh with stub binaries, a stub nfpm and a stub strip."""

    def setUp(self):
        self.scratch = tempfile.TemporaryDirectory()
        self.addCleanup(self.scratch.cleanup)
        self.root = Path(self.scratch.name)
        self.target = self.root / "target"
        self.dist = self.root / "dist"
        self.stubs = self.root / "stubs"
        for directory in (self.target / "release", self.dist, self.stubs):
            directory.mkdir(parents=True, exist_ok=True)
        for name in ("lantern-grid", "lantern-grid-cli"):
            binary = self.target / "release" / name
            binary.write_text(RECORDER)
            binary.chmod(0o755)
        # `strip` would refuse the recorder scripts; the real one is a no-op for a non-ELF file too.
        (self.stubs / "strip").write_text("#!/bin/sh\nexit 0\n")
        (self.stubs / "strip").chmod(0o755)
        (self.stubs / "nfpm").write_text(
            '#!/bin/sh\n'
            'while [ "$#" -gt 0 ]; do [ "$1" = "-f" ] && cp "$2" "$STUB_NFPM_DIR/rendered.yaml"; shift; done\n'
            'exit 0\n'
        )
        (self.stubs / "nfpm").chmod(0o755)
        self.env = {
            "PATH": f"{self.stubs}:{os.environ['PATH']}",
            "HOME": os.environ.get("HOME", str(self.root)),
            "CARGO_TARGET_DIR": str(self.target),
            "DIST": str(self.dist),
            "STUB_NFPM_DIR": str(self.root),
            "LANTERN_GRID_BUILD_DATE": "2026-11-24",
            "LANTERN_GRID_BUILD_SHA": "a" * 40,
        }

    def stage(self, formats="deb tar", **extra):
        env = dict(self.env, **extra)
        run(["bash", str(PACKAGE), "--skip-build", "--formats", formats], cwd=ROOT, env=env)
        return self.target / "linux-package"

    def nightly(self):
        return self.stage(LANTERN_GRID_BUILD_CHANNEL="nightly-v1", LANTERN_GRID_VERSION=NIGHTLY_VERSION)

    def test_nightly_deb_installs_a_launcher_and_the_gui_beside_it(self):
        work = self.nightly()
        stage = work / "nfpm-root"
        launcher = stage / "usr/bin/lantern-grid-nightly"
        gui = stage / "usr/lib/lantern-grid-nightly/lantern-grid"
        self.assertTrue(self.executable(launcher))
        self.assertTrue(self.executable(gui))
        self.assertFalse((stage / "usr/bin/lantern-grid").exists(), "the GUI moved out of usr/bin")
        self.assertTrue(self.executable(stage / "usr/bin/lantern-grid-nightly-cli"))
        text = launcher.read_text()
        self.assertIn('exec "/usr/lib/lantern-grid-nightly/lantern-grid" --launch-profile nightly-v1', text)
        self.assertIn(f"/{PROFILE}", text)
        self.assertEqual(gui.read_text(), RECORDER, "the packaged GUI is the built binary, unchanged")
        rendered = (self.root / "rendered.yaml").read_text()
        self.assertIn(f"src: {stage}/usr/lib/lantern-grid-nightly/lantern-grid", rendered)
        self.assertIn("dst: /usr/lib/lantern-grid-nightly/lantern-grid", rendered)
        self.assertIn("file_info: { mode: 0755 }", rendered)

    def test_nightly_desktop_and_metainfo_are_the_nightly_identity(self):
        work = self.nightly()
        applications = work / "nfpm-root/usr/share/applications"
        desktop = applications / "io.github.bluetwinklez.lantern-grid.nightly-v1.desktop"
        self.assertEqual(sorted(p.name for p in applications.iterdir()), [desktop.name])
        text = desktop.read_text()
        self.assertIn("Exec=lantern-grid-nightly %F\n", text)
        self.assertIn("TryExec=lantern-grid-nightly\n", text)
        self.assertIn("StartupWMClass=io.github.bluetwinklez.lantern-grid.nightly-v1\n", text)
        self.assertIn("Name=Lantern Grid Nightly\n", text)
        self.assertNotIn("MimeType=", text)
        metainfo = (work / "nfpm-root/usr/share/metainfo/io.github.bluetwinklez.lantern-grid.nightly-v1.metainfo.xml").read_text()
        self.assertNotIn("<mediatype>", metainfo)
        self.assertIn("<binary>lantern-grid-nightly</binary>", metainfo)

    def test_nightly_tar_ships_the_launcher_beside_the_binary(self):
        self.nightly()
        archive = self.dist / f"lantern-grid-{NIGHTLY_VERSION}-linux-x86_64.tar.gz"
        with tarfile.open(archive) as tar:
            names = {member.name.split("/", 1)[-1] for member in tar.getmembers()}
            launcher = tar.extractfile("lantern-grid-%s-linux-x86_64/bin/lantern-grid-nightly" % NIGHTLY_VERSION).read().decode()
            binary = tar.extractfile("lantern-grid-%s-linux-x86_64/bin/lantern-grid" % NIGHTLY_VERSION).read().decode()
            desktop = tar.extractfile("lantern-grid-%s-linux-x86_64/share/applications/io.github.bluetwinklez.lantern-grid.desktop" % NIGHTLY_VERSION).read().decode()
        self.assertIn("bin/lantern-grid", names)
        self.assertEqual(binary, RECORDER)
        self.assertEqual(launcher, LAUNCHER.read_text())
        self.assertIn("Exec=lantern-grid-nightly %F\n", desktop)
        self.assertIn("Name=Lantern Grid Nightly\n", desktop)
        self.assertNotIn("MimeType=", desktop)

    def test_a_stable_tree_is_unchanged(self):
        work = self.stage()
        stage = work / "root"
        self.assertEqual(stage, work / "root", "a stable build packages its one stage")
        self.assertTrue(self.executable(stage / "usr/bin/lantern-grid"))
        self.assertTrue(self.executable(stage / "usr/bin/lantern-grid-cli"))
        self.assertFalse((stage / "usr/bin/lantern-grid-nightly").exists())
        self.assertFalse((stage / "usr/lib").exists())
        rendered = (self.root / "rendered.yaml").read_text()
        self.assertNotIn("lantern-grid-nightly", rendered)
        self.assertIn(f"src: {stage}/usr/bin/lantern-grid\n", rendered)
        desktop = (stage / "usr/share/applications/io.github.bluetwinklez.lantern-grid.desktop").read_text()
        self.assertIn("Exec=lantern-grid %F\n", desktop)
        self.assertIn("MimeType=", desktop)
        with tarfile.open(self.dist / "lantern-grid-0.19.1-linux-x86_64.tar.gz") as tar:
            names = {member.name.split("/", 1)[-1] for member in tar.getmembers()}
        self.assertIn("bin/lantern-grid", names)
        self.assertNotIn("bin/lantern-grid-nightly", names)

    def test_nightly_appimage_runs_its_launcher_as_apprun(self):
        tool = self.stubs / "appimagetool"
        tool.write_text("#!/bin/sh\nprintf '%s\\n' \"$@\" >\"$STUB_NFPM_DIR/appimagetool.argv\"\n")
        tool.chmod(0o755)
        (self.stubs / "runtime").write_text("runtime fixture")
        work = self.stage(
            "appimage",
            LANTERN_GRID_BUILD_CHANNEL="nightly-v1",
            LANTERN_GRID_VERSION=NIGHTLY_VERSION,
            APPIMAGETOOL=str(tool),
            APPIMAGE_RUNTIME=str(self.stubs / "runtime"),
        )
        appdir = work / "LanternGrid.AppDir"
        self.assertTrue(self.executable(appdir / "AppRun"))
        self.assertEqual((appdir / "AppRun").read_text(), LAUNCHER.read_text(), "AppRun is the launcher, not a symlink")
        self.assertFalse((appdir / "AppRun").is_symlink())
        self.assertEqual((appdir / "usr/bin/lantern-grid-nightly").read_text(), LAUNCHER.read_text())
        self.assertEqual((appdir / "usr/bin/lantern-grid").read_text(), RECORDER, "the binary stays in usr/bin")
        desktop = (appdir / "usr/share/applications/io.github.bluetwinklez.lantern-grid.nightly-v1.desktop").read_text()
        self.assertIn("Exec=lantern-grid-nightly %F\n", desktop)
        self.assertIn("TryExec=lantern-grid-nightly\n", desktop)
        self.assertIn("StartupWMClass=io.github.bluetwinklez.lantern-grid.nightly-v1\n", desktop)
        self.assertNotIn("MimeType=", desktop)

    def executable(self, path):
        self.assertTrue(path.is_file(), f"{path} is not a file")
        self.assertTrue(os.access(path, os.X_OK), f"{path} is not executable")
        return True


if __name__ == "__main__":
    unittest.main()
